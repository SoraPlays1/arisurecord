//! Plays an edited clip in the window, with its sound.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Media::Audio::{
    IAudioClock, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::Result;

use crate::audio::{RATE, Stream};
use crate::clock::{self, SECOND};
use crate::edit::Edit;
use crate::encoder::MediaFoundation;
use crate::reel::{Band, Reel};
use crate::video::Picture;

/// So much sound waits in line. A clip has no one waiting for it, so it can be a lot.
const LINE: i64 = SECOND * 3 / 10;
/// How often the sound is topped up, and how often there can be another picture.
const SOUND_EVERY: Duration = Duration::from_millis(50);
const PICTURE_EVERY: Duration = Duration::from_millis(4);

pub struct Player {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    /// Says that the state has changed.
    changed: Condvar,
    picture: Mutex<Option<Picture>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

struct State {
    edit: Arc<Edit>,
    /// Counts how often there was another edit, and how often another time was chosen.
    edits: u64,
    jumps: u64,
    playing: bool,
    volume: f32,
    /// The time in the clip, and when that was. While it plays, the time since then is added.
    at: i64,
    since: i64,
    problem: bool,
    quit: bool,
}

impl State {
    fn time(&self) -> i64 {
        let passed = if self.playing { (clock::now() - self.since).max(0) } else { 0 };
        (self.at + passed).clamp(0, self.edit.length())
    }

    fn set_time(&mut self, time: i64) {
        (self.at, self.since) = (time, clock::now());
    }
}

impl State {
    /// What a thread has to look at again when it is different.
    fn news(&self) -> News {
        (self.edits, self.jumps, self.playing)
    }
}

type News = (u64, u64, bool);

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Waits until there is something else than what the thread has `seen`, or if the clip plays, at
    /// most for a moment. Does not wait at all for what has come in the meantime.
    fn wait<'a>(
        &self,
        state: MutexGuard<'a, State>,
        seen: News,
        moment: Duration,
    ) -> MutexGuard<'a, State> {
        if state.quit || state.news() != seen {
            state
        } else if state.playing {
            self.changed.wait_timeout(state, moment).unwrap().0
        } else {
            self.changed.wait(state).unwrap()
        }
    }
}

impl Player {
    /// `wake` is called whenever there is a new picture, and at the end.
    pub fn start(edit: Edit, volume: f32, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let state = State {
            edit: Arc::new(edit),
            edits: 0,
            jumps: 0,
            playing: false,
            volume,
            at: 0,
            since: 0,
            problem: false,
            quit: false,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            changed: Condvar::new(),
            picture: Mutex::default(),
            wake: Box::new(wake),
        });
        let start = |name: &str, work: fn(&Shared)| {
            let shared = shared.clone();
            let work = move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let _media = MediaFoundation::start();
                work(&shared);
            };
            thread::Builder::new()
                .name(name.into())
                .spawn(work)
                .expect("Windows could not start a thread")
        };
        let threads = vec![start("clip pictures", show), start("clip sound", play)];
        Self { shared, threads }
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.shared.state());
        self.shared.changed.notify_all();
    }

    /// Goes on with a changed edit.
    pub fn use_edit(&self, edit: &Edit) {
        self.change(|state| {
            let time = state.time().min(edit.length());
            state.edit = Arc::new(edit.clone());
            state.edits += 1;
            state.set_time(time);
        });
    }

    /// Plays from here on. At the end it begins again.
    pub fn play(&self) {
        self.change(|state| {
            if state.time() >= state.edit.length() - SECOND / 60 {
                state.at = 0;
            }
            let time = state.at;
            state.playing = state.edit.length() > 0;
            state.jumps += 1;
            state.set_time(time);
        });
    }

    pub fn pause(&self) {
        self.change(|state| {
            let time = state.time();
            state.playing = false;
            state.set_time(time);
        });
    }

    pub fn is_playing(&self) -> bool {
        self.shared.state().playing
    }

    pub fn time(&self) -> i64 {
        self.shared.state().time()
    }

    pub fn go_to(&self, time: i64) {
        self.change(|state| {
            let time = time.clamp(0, state.edit.length());
            state.jumps += 1;
            state.set_time(time);
        });
    }

    pub fn set_volume(&self, volume: f32) {
        self.change(|state| state.volume = volume);
    }

    /// The newest picture, if there is one that was not taken yet.
    pub fn take_picture(&self) -> Option<Picture> {
        self.shared.picture.lock().unwrap().take()
    }

    /// Whether the clip at this time cannot be read.
    pub fn has_problem(&self) -> bool {
        self.shared.state().problem
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.change(|state| state.quit = true);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Brings the pictures.
fn show(shared: &Shared) {
    let mut reel = Reel::new(shared.state().edit.clone());
    let mut edits = 0;
    let mut state = shared.state();
    while !state.quit {
        let (seen, time) = (state.news(), state.time());
        let edit = state.edit.clone();
        drop(state);
        if edits != seen.0 {
            reel.use_edit(edit);
            edits = seen.0;
        }
        let found = reel.go_to(time);
        if let Ok(true) = found {
            *shared.picture.lock().unwrap() = reel.picture();
            (shared.wake)();
        }
        state = shared.state();
        if state.problem != found.is_err() {
            state.problem = found.is_err();
            (shared.wake)();
        }
        state = shared.wait(state, seen, PICTURE_EVERY);
    }
}

/// Plays the sound, and says what time it is while it does.
fn play(shared: &Shared) {
    let mut band = Band::new(shared.state().edit.clone());
    let mut speakers: Option<Speakers> = None;
    let mut before = shared.state().news();
    let mut state = shared.state();
    while !state.quit {
        let seen = state.news();
        let (edit, volume) = (state.edit.clone(), state.volume);
        drop(state);
        let (edits, jumps, playing) = seen;
        if before.0 != edits {
            band.use_edit(edit.clone());
        }
        if !playing {
            speakers = None;
        } else if speakers.is_none() || before.1 != jumps {
            // Without any speakers the pictures still go on.
            speakers = Speakers::open().ok();
            // Opening them can take long, and the pictures have not waited for it.
            let time = shared.state().time();
            if let Some(speakers) = &mut speakers {
                speakers.begin_at(time * i64::from(RATE) / SECOND);
            }
        }
        before = seen;
        let heard = speakers.as_mut().and_then(|speakers| {
            let heard = speakers.fill(|from, frames| {
                let mut mix = band.mix(from, frames);
                let loud = volume * volume;
                mix.iter_mut()
                    .for_each(|frame| *frame = frame.map(|s| (s * loud).clamp(-1.0, 1.0)));
                mix
            });
            heard.ok()
        });
        if heard.is_none() {
            speakers = None;
        }

        state = shared.state();
        if state.news() != seen {
            continue;
        }
        if let Some((frame, when)) = heard.flatten() {
            (state.at, state.since) = (frame * SECOND / i64::from(RATE), when);
        }
        if playing && state.time() >= edit.length() {
            state.playing = false;
            state.set_time(edit.length());
            shared.changed.notify_all();
            (shared.wake)();
        }
        state = shared.wait(state, seen, SOUND_EVERY);
    }
}

/// The default output of the PC, playing from a certain frame on.
struct Speakers {
    stream: Stream,
    render: IAudioRenderClient,
    clock: IAudioClock,
    /// How fast the clock counts.
    speed: u64,
    size: u32,
    first: i64,
    next: i64,
    started: bool,
}

impl Speakers {
    fn open() -> Result<Self> {
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let stream = Stream::with_line(device.Activate(CLSCTX_ALL, None)?, 0, LINE)?;
            let render = stream.client.GetService()?;
            let clock: IAudioClock = stream.client.GetService()?;
            let (speed, size) = (clock.GetFrequency()?.max(1), stream.client.GetBufferSize()?);
            Ok(Self { stream, render, clock, speed, size, first: 0, next: 0, started: false })
        }
    }

    /// Chooses the first frame. Only possible before there was any sound.
    fn begin_at(&mut self, frame: i64) {
        (self.first, self.next) = (frame, frame);
    }

    /// Fills the line with sound. Returns which frame was heard last, and when, once it is known.
    fn fill(
        &mut self,
        mut mix: impl FnMut(i64, usize) -> Vec<[f32; 2]>,
    ) -> Result<Option<(i64, i64)>> {
        unsafe {
            let room = self.size - self.stream.client.GetCurrentPadding()?;
            if room > 0 {
                let sound = mix(self.next, room as usize);
                let data = self.render.GetBuffer(room)?;
                std::ptr::copy_nonoverlapping(sound.as_ptr(), data.cast(), room as usize);
                self.render.ReleaseBuffer(room, 0)?;
                self.next += i64::from(room);
            }
            if !self.started {
                self.stream.client.Start()?;
                self.started = true;
            }
            let (mut position, mut when) = (0, 0);
            self.clock.GetPosition(&mut position, Some(&mut when))?;
            let heard = (u128::from(position) * u128::from(RATE) / u128::from(self.speed)) as i64;
            Ok((heard > 0).then_some((self.first + heard, when as i64)))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::clips::VideoType;
    use crate::edit::{Part, Piece};
    use crate::footage::tests::{Folder, SIZE, clip, number};

    fn wait_for<T>(mut what: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(found) = what() {
                return found;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "it never came");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Closing it must never miss a thread that is just about to wait.
    #[test]
    fn it_always_stops() {
        let (send, done) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for round in 0..400u64 {
                let player = Player::start(Edit::default(), 0.0, || ());
                if round % 2 == 0 {
                    player.play();
                }
                thread::sleep(Duration::from_micros(round * 7 % 900));
                drop(player);
            }
            send.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(20)).expect("a player did not stop");
    }

    #[test]
    fn pictures_come_when_it_is_their_time() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("player");
        let path = folder.0.join("a.mp4");
        clip(&path, VideoType::Mp4, 3, SIZE);
        let mut edit = Edit::default();
        edit.add(Piece::new(path, 3 * SECOND, SIZE));
        // Silent, because somebody may be sitting at this PC.
        let player = Player::start(edit.clone(), 0.0, || ());
        assert_eq!(number(&wait_for(|| player.take_picture())), 0);
        assert!(!player.is_playing());

        // While it stands still, any moment can be looked at.
        player.go_to(2 * SECOND + SECOND / 200);
        assert_eq!(number(&wait_for(|| player.take_picture())), 0);
        player.go_to(SECOND + SECOND / 200);
        assert_eq!(number(&wait_for(|| player.take_picture())), 60 % 40);

        player.play();
        let (start, from) = (Instant::now(), player.time());
        let (mut count, mut late) = (0, 0);
        while player.is_playing() {
            if let Some(picture) = player.take_picture() {
                count += 1;
                let expected = (player.time() * 60 / SECOND) % 40;
                let apart = (expected - number(&picture)).rem_euclid(40);
                late += i32::from((3..38).contains(&apart));
            }
            assert!(start.elapsed() < Duration::from_secs(5), "it never ended");
            thread::sleep(Duration::from_millis(1));
        }
        println!("{count} pictures in {:?}, {late} at the wrong time", start.elapsed());
        assert!(from >= SECOND && player.time() == 3 * SECOND);
        // Speakers take a moment to begin.
        assert!((1900..2700).contains(&start.elapsed().as_millis()), "{:?}", start.elapsed());
        assert!(count > 90 && late < 12);

        // At the end it begins again, and a change does not stop it.
        player.play();
        wait_for(|| (player.time() > SECOND / 5).then_some(()));
        edit.split(SECOND);
        edit.remove(Part::Piece(1));
        player.use_edit(&edit);
        assert!(player.is_playing());
        wait_for(|| (!player.is_playing()).then_some(()));
        assert_eq!(player.time(), SECOND);
        player.play();
        player.pause();
        assert!(!player.is_playing() && player.time() < SECOND / 2);
        assert!(!player.has_problem());

        edit.pieces[0].file = folder.0.join("gone.mp4");
        player.use_edit(&edit);
        wait_for(|| player.has_problem().then_some(()));
    }
}
