//! Records clips: whatever happens from now on, or what happened in the last moments.
//!
//! A session runs only while something is being recorded or the last moments are kept. It takes in
//! pictures and sound, and has one thread that encodes them. The last moments wait in memory as
//! finished video, so saving them only means writing a file.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Media::MediaFoundation::IMFMediaType;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Result;

use crate::audio::Listener;
use crate::capture::{self, End, Frame, Pool, Shape, Subject};
use crate::clip_file::ClipFile;
use crate::clips::{self, Clips, Style, VideoType};
use crate::clock::{self, Pace, SECOND};
use crate::encoder::{Encoder, MediaFoundation, Packet};
use crate::pc_sound::{self, Sounds};
use crate::track::Mix;

/// Sound reaches this app a little after it was heard, and the filter of a microphone needs another
/// eighth of a second. A busy PC can take longer, so the end of a clip waits for it.
const SOUND_COMES_WITHIN: i64 = SECOND * 4 / 10;
/// A silent PC sends no sound at all. After this long, that is certain.
const SILENT_AFTER: i64 = SECOND * 4 / 10;
/// A screen on which nothing moves sends no pictures, so the last one is used again this often.
const REPEAT_AFTER: i64 = SECOND / 10;
/// Sound is written in pieces of at least this many frames.
const SOUND_PIECE: i64 = 4800;
/// If nothing at all has happened for this long, the PC was asleep.
const ASLEEP: i64 = SECOND * 10;

/// Something the window should know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Saved(PathBuf),
    /// There is no clip, with the reason in words. Everything else goes on.
    NotSaved(String),
    /// The recording is over, with the reason in words. The last moments are still being kept.
    Ended(String),
    /// Nothing can be recorded or kept any more, with the reason in words.
    Failed(String),
    /// The window or screen that was recorded no longer exists. What there was has been saved.
    Gone,
}

enum Input {
    Picture(Frame),
    Sound(i64, Vec<f32>),
    /// What one of the voices said.
    Voice(u64, i64, Vec<f32>),
    Ended(Result<End>),
    Record {
        goal: Goal,
        at: i64,
    },
    Stop {
        at: i64,
    },
    SaveLast {
        goal: Goal,
        at: i64,
    },
    Keep(Option<i64>),
    Quit,
}

/// Where a file goes, and what kind it is.
#[derive(Clone, Debug)]
struct Goal {
    folder: PathBuf,
    video_type: VideoType,
}

type Events = Arc<Mutex<Vec<Event>>>;
type Wake = Arc<dyn Fn() + Send + Sync>;

/// The recording side of the app.
pub struct Recorder {
    session: Option<Session>,
    /// Sessions that are still writing their files.
    closing: Vec<Session>,
    events: Events,
    wake: Wake,
}

struct Session {
    subject: Subject,
    style: Style,
    keep: Option<i64>,
    /// When the recording began, if there is one.
    recording: Option<Instant>,
    feed: Feed,
    thread: Option<JoinHandle<()>>,
}

/// Where the viewer's pictures and sound go, because no one else can capture those, and the voices.
#[derive(Clone)]
pub struct Feed {
    pub id: u64,
    pub pool: Arc<Pool>,
    inbox: Sender<Input>,
}

impl Feed {
    /// One that leads nowhere, together with a way to look at its next picture.
    #[cfg(test)]
    pub fn for_test() -> (Self, impl Fn() -> Option<Frame>) {
        let (inbox, messages) = channel();
        let next = move || match messages.recv_timeout(Duration::from_millis(100)) {
            Ok(Input::Picture(frame)) => Some(frame),
            _ => None,
        };
        (Self { id: 7, pool: Arc::default(), inbox }, next)
    }

    pub fn picture(&self, frame: Frame) {
        let _ = self.inbox.send(Input::Picture(frame));
    }

    pub fn listener(&self) -> Listener {
        let inbox = self.inbox.clone();
        Box::new(move |time, sound| {
            let _ = inbox.send(Input::Sound(time, sound.to_vec()));
        })
    }

    /// `voice` is a number that no other voice has.
    pub fn voice_listener(&self, voice: u64) -> Listener {
        let inbox = self.inbox.clone();
        Box::new(move |time, sound| {
            let _ = inbox.send(Input::Voice(voice, time, sound.to_vec()));
        })
    }
}

impl Recorder {
    /// `wake` is called whenever there is an event.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self { session: None, closing: Vec::new(), events: Arc::default(), wake: Arc::new(wake) }
    }

    /// Starts or ends keeping the last moments, as the settings say.
    pub fn refresh(&mut self, clips: &Clips) {
        self.closing.retain(|session| session.is_running());
        let keep = clips.keep.then(|| i64::from(clips.seconds) * SECOND);
        if let Some(session) = &mut self.session {
            let recording = session.recording.is_some();
            // A recording that has begun stays as it is until its end.
            let other = session.subject != clips.subject || session.style != clips.style();
            if !session.is_running() || (other && !recording) || !(recording || keep.is_some()) {
                self.close();
            } else if session.keep != keep {
                session.keep = keep;
                session.feed.send(Input::Keep(keep));
            }
        }
        if self.session.is_none() && keep.is_some() {
            self.open(clips, keep);
        }
    }

    /// How long the recording has been going on, if there is one.
    pub fn recording(&self) -> Option<Duration> {
        self.session.as_ref()?.recording.map(|start| start.elapsed())
    }

    pub fn start(&mut self, clips: &Clips) {
        if self.recording().is_some() {
            return;
        }
        self.refresh(clips);
        // A new session begins with its very first picture.
        let mut at = clock::now();
        if self.session.is_none() {
            self.open(clips, None);
            at = 0;
        }
        if let Some(session) = &mut self.session {
            session.recording = Some(Instant::now());
            let goal = Goal { folder: clips.folder(), video_type: clips.video_type };
            session.feed.send(Input::Record { goal, at });
        }
    }

    /// Ends the recording and saves it.
    pub fn stop(&mut self) {
        if let Some(session) = &mut self.session
            && session.recording.take().is_some()
        {
            session.feed.send(Input::Stop { at: clock::now() });
        }
    }

    /// Saves the last moments.
    pub fn save_last(&mut self, clips: &Clips) {
        if let Some(session) = self.session.as_ref().filter(|session| session.keep.is_some()) {
            let goal = Goal { folder: clips.replay_folder(), video_type: clips.video_type };
            session.feed.send(Input::SaveLast { goal, at: clock::now() });
        }
    }

    /// Where to send the viewer's pictures and sound while they are being recorded.
    pub fn viewer(&self) -> Option<Feed> {
        self.running().find(|s| s.subject == Subject::Viewer).map(|session| session.feed.clone())
    }

    /// Where to send the voices while anything is being recorded.
    pub fn voices(&self) -> Option<Feed> {
        self.running().next().map(|session| session.feed.clone())
    }

    /// The newest session first. The end of a clip is still needed after its session was told to
    /// close.
    fn running(&self) -> impl Iterator<Item = &Session> {
        self.session.iter().chain(self.closing.iter().rev()).filter(|session| session.is_running())
    }

    /// What has happened since the last call.
    pub fn events(&mut self) -> Vec<Event> {
        let events = std::mem::take(&mut *self.events.lock().unwrap());
        if events.iter().any(|event| matches!(event, Event::Failed(_) | Event::Gone)) {
            self.close();
        }
        if let Some(session) = &mut self.session
            && events.iter().any(|event| matches!(event, Event::Ended(_)))
        {
            session.recording = None;
        }
        events
    }

    fn open(&mut self, clips: &Clips, keep: Option<i64>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (inbox, messages) = channel();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let feed = Feed { id, pool: Arc::default(), inbox };
        let (subject, style) = (clips.subject.clone(), clips.style());
        let (for_thread, of) = (feed.clone(), subject.clone());
        let (events, wake) = (self.events.clone(), self.wake.clone());
        let thread = thread::Builder::new()
            .name("clips".into())
            .spawn(move || {
                Worker::new(&of, style, keep, events, wake).run(&of, for_thread, &messages)
            })
            .expect("Windows could not start a thread");
        let thread = Some(thread);
        self.session = Some(Session { subject, style, keep, recording: None, feed, thread });
    }

    fn close(&mut self) {
        if let Some(session) = self.session.take() {
            session.feed.send(Input::Quit);
            self.closing.push(session);
        }
    }
}

impl Drop for Recorder {
    /// Waits until every file is complete.
    fn drop(&mut self) {
        self.close();
        for mut session in self.closing.drain(..) {
            if let Some(thread) = session.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

impl Feed {
    fn send(&self, input: Input) {
        let _ = self.inbox.send(input);
    }
}

impl Session {
    fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }
}

/// A recording that has been asked for.
struct Recording {
    goal: Goal,
    from: i64,
    until: Option<i64>,
    /// The file, once there is a picture it can begin with.
    file: Option<(PathBuf, ClipFile)>,
    /// Whether a picture that stands alone was asked for, because the file has to begin with one.
    asked: bool,
}

struct Worker {
    label: String,
    style: Style,
    pace: Pace,
    keep: Option<i64>,
    events: Events,
    wake: Wake,
    encoder: Option<(Encoder, (u32, u32))>,
    /// What the encoder makes, as files need to know it.
    kind: Option<IMFMediaType>,
    /// The last moments.
    packets: VecDeque<Arc<Packet>>,
    newest: Option<Frame>,
    /// The time of the picture that was encoded last.
    last: i64,
    key_wanted: bool,
    sound: Mix,
    recording: Option<Recording>,
    save: Option<(Goal, i64)>,
    jobs: Vec<JoinHandle<()>>,
    /// When this last had a look around.
    awake: i64,
    /// Pictures and sound from before this are too old to use.
    since: i64,
}

impl Worker {
    fn new(subject: &Subject, style: Style, keep: Option<i64>, events: Events, wake: Wake) -> Self {
        Self {
            label: clips::label(subject),
            style,
            pace: Pace::new(style.fps),
            keep,
            events,
            wake,
            encoder: None,
            kind: None,
            packets: VecDeque::new(),
            newest: None,
            last: 0,
            key_wanted: false,
            sound: Mix::default(),
            recording: None,
            save: None,
            jobs: Vec::new(),
            awake: clock::now(),
            since: 0,
        }
    }

    fn run(mut self, subject: &Subject, feed: Feed, inbox: &Receiver<Input>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let quit = Arc::new(AtomicBool::new(false));
        let sources = start_sources(subject, &feed, &quit);
        // Otherwise the inbox could never run dry, because this thread would hold it open itself.
        drop(feed);
        match MediaFoundation::start() {
            Ok(_media) => {
                if let Err(error) = self.work(inbox) {
                    self.fail(&format!("Recording stopped: {}", error.message()));
                }
                // Closed before Media Foundation is.
                self.encoder = None;
                self.kind = None;
                for job in self.jobs.drain(..) {
                    let _ = job.join();
                }
            }
            Err(_) => self.fail("This Windows has no Media Foundation, which clips need."),
        }
        quit.store(true, Ordering::Release);
        for source in sources {
            let _ = source.join();
        }
    }

    fn work(&mut self, inbox: &Receiver<Input>) -> Result<()> {
        let mut quitting = false;
        loop {
            // While the encoder opens, pictures and sound wait in line. Until they have had their
            // turn, it is too early to say that anything is missing.
            let next = match inbox.try_recv() {
                Ok(input) => Ok(input),
                Err(_) => {
                    self.fill_gaps()?;
                    inbox.recv_timeout(Duration::from_millis(40))
                }
            };
            self.look_around(clock::now())?;
            match next {
                Ok(Input::Picture(frame)) if frame.time < self.since => {}
                Ok(Input::Sound(time, _) | Input::Voice(_, time, _)) if time < self.since => {}
                Ok(Input::Picture(frame)) => {
                    // Never backwards, even if an old picture was used again in the meantime.
                    let time = frame.time.max(self.last + SECOND / 250);
                    if self.pace.is_due(time) {
                        self.pace.take(time);
                        self.encode(&frame, time)?;
                    }
                    self.newest = Some(frame);
                }
                Ok(Input::Sound(time, sound)) => self.sound.push(time, &sound),
                Ok(Input::Voice(voice, time, sound)) => self.sound.push_voice(voice, time, &sound),
                Ok(Input::Record { goal, at }) => {
                    let recording =
                        Recording { goal, from: at, until: None, file: None, asked: false };
                    self.recording = Some(recording);
                }
                Ok(Input::Stop { at }) => {
                    if let Some(recording) = &mut self.recording {
                        recording.until.get_or_insert(at);
                    }
                }
                Ok(Input::SaveLast { goal, at }) => self.save = Some((goal, at)),
                Ok(Input::Keep(keep)) => self.keep = keep,
                Ok(Input::Ended(Ok(End::Asked))) => {}
                Ok(Input::Ended(Ok(End::Gone))) => {
                    if self.recording.as_ref().is_some_and(|recording| recording.file.is_some()) {
                        self.end_recording(clock::now())?;
                    }
                    self.report(Event::Gone);
                    return Ok(());
                }
                Ok(Input::Ended(Err(error))) => {
                    self.end_recording(clock::now())?;
                    return Err(error);
                }
                Ok(Input::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    quitting = true;
                    if let Some(recording) = &mut self.recording {
                        recording.until.get_or_insert(clock::now());
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick()?;
            if quitting && self.recording.is_none() && self.save.is_none() {
                return Ok(());
            }
        }
    }

    /// Starts afresh after the PC was asleep. Otherwise hours of silence would have to be filled in.
    fn look_around(&mut self, now: i64) -> Result<()> {
        let before = std::mem::replace(&mut self.awake, now);
        if now - before < ASLEEP {
            return Ok(());
        }
        if self.recording.is_some() {
            self.end_recording(before)?;
            self.report(Event::Ended("The recording ended when your PC went to sleep.".into()));
        }
        self.since = now;
        self.sound = Mix::default();
        self.packets.clear();
        self.newest = None;
        self.key_wanted = true;
        Ok(())
    }

    /// Makes up for a source that sends nothing because nothing changes.
    fn fill_gaps(&mut self) -> Result<()> {
        let now = clock::now();
        self.sound.silent_until(now - SILENT_AFTER);
        if now - self.last > REPEAT_AFTER
            && let Some(newest) = self.newest.take()
        {
            // A little in the past, because the next real picture may already be on its way.
            let time = (now - REPEAT_AFTER / 2).max(self.last + SECOND / 250);
            self.encode(&newest, time)?;
            self.newest = Some(newest);
        }
        Ok(())
    }

    /// Everything that is due by now.
    fn tick(&mut self) -> Result<()> {
        let now = clock::now();
        self.write_sound(SOUND_PIECE, i64::MAX)?;

        let until = self.recording.as_ref().and_then(|recording| recording.until);
        if let Some(until) = until.filter(|until| now >= until + SOUND_COMES_WITHIN) {
            self.end_recording(until)?;
        }
        if let Some((goal, at)) = self.save.take_if(|(_, at)| now >= *at + SOUND_COMES_WITHIN) {
            self.save_last(goal, at);
        }

        let oldest = now - self.keep.unwrap_or(0) - SECOND;
        // Whole groups go at once, because the first picture must be one that stands alone.
        while let Some(second_key) = self.packets.iter().skip(1).position(|p| p.key).map(|i| i + 1)
            && self.packets[second_key].time < oldest
        {
            self.packets.drain(..second_key);
        }
        if self.keep.is_none() {
            self.packets.clear();
        }
        let first_picture = self.packets.front().map_or(oldest, |packet| packet.time);
        // A recording reads its sound soon after it was heard.
        self.sound.forget_before(first_picture.min(now - 3 * SECOND));
        Ok(())
    }

    fn encode(&mut self, frame: &Frame, time: i64) -> Result<()> {
        if self.encoder.as_ref().is_some_and(|(_, size)| *size != frame.size) {
            // Every clip has one size, and so does its session.
            return Ok(());
        }
        if self.encoder.is_none() {
            self.encoder = Some((Encoder::open(frame.size, self.style)?, frame.size));
        }
        let Some((encoder, _)) = &mut self.encoder else { return Ok(()) };
        let mut key = std::mem::take(&mut self.key_wanted);
        // Pictures from before the start can still come in, and would be too early for the file.
        if let Some(recording) = self.recording.as_mut().filter(|r| !r.asked && time >= r.from) {
            recording.asked = true;
            key = true;
        }
        let done = encoder.encode(&frame.data, time, key)?;
        self.last = time;
        for packet in done {
            if self.kind.is_none() && packet.key {
                self.kind = Some(encoder_type(&self.encoder, &packet)?);
            }
            self.write_picture(&packet)?;
            if self.keep.is_some() && (packet.key || !self.packets.is_empty()) {
                self.packets.push_back(Arc::new(packet));
            }
        }
        Ok(())
    }

    /// Adds a picture to the file that is being recorded, and begins the file if it has to.
    fn write_picture(&mut self, packet: &Packet) -> Result<()> {
        let (Some(recording), Some(kind)) = (&mut self.recording, &self.kind) else {
            return Ok(());
        };
        if recording.until.is_some_and(|until| packet.time > until) {
            return Ok(());
        }
        if recording.file.is_none() && packet.key && packet.time >= recording.from {
            match create(&recording.goal, &self.label, kind, packet.time) {
                Ok(file) => recording.file = Some(file),
                Err(problem) => {
                    self.recording = None;
                    self.report(Event::Ended(problem));
                    return Ok(());
                }
            }
        }
        match &mut recording.file {
            Some((_, file)) => file.picture(packet),
            None => Ok(()),
        }
    }

    /// Adds the sound that has come in since the last time, if that is at least `least` frames.
    fn write_sound(&mut self, least: i64, until: i64) -> Result<()> {
        let Some((_, file)) = self.recording.as_mut().and_then(|r| r.file.as_mut()) else {
            return Ok(());
        };
        let Some(first) = self.sound.frame_at(file.start()) else { return Ok(()) };
        let from = first + file.frames();
        // An end that is known is filled up with silence. Otherwise only real sound counts.
        let to = match until {
            i64::MAX => self.sound.end(),
            _ => self.sound.frame_at(until).unwrap_or(from),
        };
        if to - from >= least.max(1) { file.sound(&self.sound.read(from, to)) } else { Ok(()) }
    }

    fn end_recording(&mut self, until: i64) -> Result<()> {
        self.sound.silent_until(until);
        self.write_sound(1, until)?;
        let Some(recording) = self.recording.take() else { return Ok(()) };
        let Some((path, file)) = recording.file else {
            let problem = "Nothing was recorded, because there was no picture yet. If it is a \
                           window, it must not be minimised.";
            self.report(Event::NotSaved(problem.into()));
            return Ok(());
        };
        self.finish_later(move || {
            let done = file.finish(until);
            done.map(|()| path).map_err(|error| cannot_save(&error.message()))
        });
        Ok(())
    }

    /// Writes the last moments before `at` into a file.
    fn save_last(&mut self, goal: Goal, at: i64) {
        let wanted = at - self.keep.unwrap_or(0);
        let keys = || self.packets.iter().enumerate().filter(|(_, packet)| packet.key);
        let begin = keys().rfind(|(_, packet)| packet.time <= wanted).or_else(|| keys().next());
        let (Some((begin, _)), Some(kind)) = (begin, self.kind.clone()) else {
            self.report(Event::NotSaved(
                "There is nothing to save yet. Try again in a moment.".into(),
            ));
            return;
        };
        let packets: Vec<Arc<Packet>> =
            self.packets.iter().skip(begin).filter(|packet| packet.time <= at).cloned().collect();
        let Some(start) = packets.first().map(|packet| packet.time) else { return };
        self.sound.silent_until(at);
        let frame = |time| self.sound.frame_at(time).unwrap_or(0);
        let sound = self.sound.read(frame(start), frame(at));
        let (label, kind) = (self.label.clone(), Kind(kind));
        self.finish_later(move || {
            let kind = kind;
            let (path, mut file) = create(&goal, &label, &kind.0, start)?;
            let write = || {
                for (n, packet) in packets.iter().enumerate() {
                    file.picture(packet)?;
                    // A second of sound with every second of pictures, as players expect.
                    if n % 60 == 0 {
                        let from = file.frames() as usize * 2;
                        let to = (from + 96_000).min(sound.len());
                        file.sound(&sound[from.min(to)..to])?;
                    }
                }
                file.sound(&sound[(file.frames() as usize * 2).min(sound.len())..])?;
                file.finish(at)
            };
            write()
                .map(|()| path)
                .map_err(|error: windows::core::Error| cannot_save(&error.message()))
        });
    }

    /// Does slow work with files elsewhere, so that no picture is missed meanwhile.
    fn finish_later(
        &mut self,
        work: impl FnOnce() -> std::result::Result<PathBuf, String> + Send + 'static,
    ) {
        let (events, wake) = (self.events.clone(), self.wake.clone());
        self.jobs.retain(|job| !job.is_finished());
        self.jobs.push(thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let event = work().map_or_else(Event::NotSaved, Event::Saved);
            events.lock().unwrap().push(event);
            wake();
        }));
    }

    fn fail(&self, problem: &str) {
        self.report(Event::Failed(problem.into()));
    }

    fn report(&self, event: Event) {
        self.events.lock().unwrap().push(event);
        (self.wake)();
    }
}

/// Lets another thread use the description of the video.
struct Kind(IMFMediaType);
// SAFETY: see `ClipFile`. Nothing changes the description after it was made.
unsafe impl Send for Kind {}

fn encoder_type(encoder: &Option<(Encoder, (u32, u32))>, key: &Packet) -> Result<IMFMediaType> {
    match encoder {
        Some((encoder, _)) => encoder.output_type(key),
        None => Err(windows::Win32::Foundation::E_FAIL.into()),
    }
}

/// Begins a file with a name that is not taken yet.
fn create(
    goal: &Goal,
    label: &str,
    kind: &IMFMediaType,
    start: i64,
) -> std::result::Result<(PathBuf, ClipFile), String> {
    std::fs::create_dir_all(&goal.folder).map_err(|error| cannot_save(&error.to_string()))?;
    let path = clips::free_name(&goal.folder, label, goal.video_type);
    let file = ClipFile::create(&path, goal.video_type, kind, start);
    Ok((path, file.map_err(|error| cannot_save(&error.message()))?))
}

pub fn cannot_save(problem: &str) -> String {
    format!("The clip can't be saved: {}", problem.trim_end_matches(['.', '\r', '\n']))
}

/// Starts what captures the pictures and the sound. The viewer brings its own.
fn start_sources(subject: &Subject, feed: &Feed, quit: &Arc<AtomicBool>) -> Vec<JoinHandle<()>> {
    let sounds = match subject {
        Subject::Viewer => return Vec::new(),
        Subject::MainScreen | Subject::Screen(_) => Sounds::Everything,
        Subject::Window(window) => Sounds::Process(window.process()),
    };
    let (pictures, of, stop) = (feed.clone(), subject.clone(), quit.clone());
    let picture = thread::spawn(move || {
        let end = capture::run(&of, &pictures.pool, Shape::Kept, &stop, |frame| {
            pictures.picture(frame);
        });
        pictures.send(Input::Ended(end));
    });
    let (listener, stop) = (feed.listener(), quit.clone());
    let sound =
        thread::spawn(move || pc_sound::listen(sounds, listener, &stop, &AtomicBool::new(false)));
    vec![picture, sound]
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::core::{GUID, HSTRING};

    use super::*;
    use crate::audio::RATE;
    use crate::clips::Quality;
    use crate::encoder::tests::{picture, turn};
    use crate::filter;

    use std::path::Path;

    const SIZE: (u32, u32) = (640, 360);
    const MS: i64 = SECOND / 1000;

    /// A folder that is removed again after the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("arisurecord-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// What is in a file: when each picture is shown and how bright it is, and the sound.
    struct Content {
        pictures: Vec<(i64, u8)>,
        sound: Vec<i16>,
        length: i64,
    }

    impl Content {
        /// Reads a file with Windows' own player parts.
        fn of(path: &Path) -> Self {
            let _media = MediaFoundation::start().unwrap();
            unsafe {
                let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).unwrap();
                let read = |stream: i32, major: &GUID, format: &GUID| {
                    let kind = MFCreateMediaType().unwrap();
                    kind.SetGUID(&MF_MT_MAJOR_TYPE, major).unwrap();
                    kind.SetGUID(&MF_MT_SUBTYPE, format).unwrap();
                    let stream = stream as u32;
                    reader.SetCurrentMediaType(stream, None, &kind).unwrap();
                    let mut pieces = Vec::new();
                    loop {
                        let (mut flags, mut time, mut sample) = (0, 0, None);
                        reader
                            .ReadSample(
                                stream,
                                0,
                                None,
                                Some(&mut flags),
                                Some(&mut time),
                                Some(&mut sample),
                            )
                            .unwrap();
                        if let Some(sample) = sample {
                            let buffer = sample.ConvertToContiguousBuffer().unwrap();
                            let (mut start, mut length) = (std::ptr::null_mut(), 0);
                            buffer.Lock(&mut start, None, Some(&mut length)).unwrap();
                            let data = std::slice::from_raw_parts(start, length as usize);
                            pieces.push((time, data.to_vec()));
                            buffer.Unlock().unwrap();
                        }
                        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                            return pieces;
                        }
                    }
                };
                let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0;
                let pictures = read(video, &MFMediaType_Video, &MFVideoFormat_NV12);
                let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0;
                let sound = read(audio, &MFMediaType_Audio, &MFAudioFormat_PCM);
                let source = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
                let length = reader.GetPresentationAttribute(source, &MF_PD_DURATION).unwrap();
                Self {
                    pictures: pictures
                        .into_iter()
                        .map(|(time, data)| {
                            let row = data[..SIZE.0 as usize].iter().map(|&y| u32::from(y));
                            (time, (row.sum::<u32>() / SIZE.0) as u8)
                        })
                        .collect(),
                    sound: sound
                        .iter()
                        .flat_map(|(_, data)| data.as_chunks::<2>().0)
                        .map(|pair| i16::from_le_bytes(*pair))
                        .collect(),
                    length: i64::try_from(&length).unwrap(),
                }
            }
        }

        /// When the first loud sound is heard.
        fn first_sound(&self) -> i64 {
            let at = self.sound.iter().position(|s| s.unsigned_abs() > 8000).unwrap();
            at as i64 / 2 * SECOND / i64::from(RATE)
        }
    }

    /// Plays a made-up game: for a moment in every second, its picture is white and it beeps.
    fn play(feed: &Feed, from: i64, length: i64) {
        let mut listener = feed.listener();
        // Rounded, because a picture lasts an uneven number of units.
        let flash = |time: i64| (time - from + MS).rem_euclid(SECOND) / (100 * MS) == 5;
        let (mut next_picture, mut next_sound) = (from, from);
        let mut number = 0;
        while clock::now() < from + length {
            let now = clock::now();
            if now >= next_picture {
                if let Some(mut frame) = feed.pool.frame(SIZE, next_picture) {
                    frame.data = picture(SIZE.0, SIZE.1, number);
                    if flash(next_picture) {
                        frame.data[..(SIZE.0 * SIZE.1) as usize].fill(235);
                    }
                    feed.picture(frame);
                }
                number += 1;
                next_picture += SECOND / 60;
            }
            while now >= next_sound + 10 * MS {
                let sound: Vec<f32> = (0..480)
                    .flat_map(|i| {
                        let time = next_sound + i * SECOND / i64::from(RATE);
                        let wave = (i as f32 * std::f32::consts::TAU / 48.0).sin() * 0.8;
                        [if flash(time) { wave } else { 0.0 }; 2]
                    })
                    .collect();
                listener(next_sound, &sound);
                next_sound += 10 * MS;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Talks into a made-up microphone: one long tone, `from` until `to`.
    fn talk(feed: &Feed, from: i64, to: i64) {
        let mut voice = feed.voice_listener(1);
        for time in (from..to).step_by(10 * MS as usize) {
            while clock::now() < time + 10 * MS {
                thread::sleep(Duration::from_millis(1));
            }
            voice(time, &[0.1; 960]);
        }
    }

    fn wait_for(recorder: &mut Recorder) -> Event {
        let start = Instant::now();
        loop {
            if let Some(event) = recorder.events().pop() {
                return event;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "nothing was saved");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn saved(recorder: &mut Recorder) -> Content {
        match wait_for(recorder) {
            Event::Saved(path) => {
                assert!(path.file_name().unwrap().to_string_lossy().starts_with("Arisurecord 20"));
                Content::of(&path)
            }
            other => panic!("{other:?}"),
        }
    }

    /// The picture turns white at the same moment as the beep begins.
    fn check_sync(content: &Content) {
        assert!(sound_after_picture(content).abs() < 5 * MS);
    }

    fn sound_after_picture(content: &Content) -> i64 {
        let white = content.pictures.iter().find(|(_, bright)| *bright > 180).unwrap().0;
        let apart = content.first_sound() - white;
        println!("the sound comes {:.1} ms after the picture", apart as f32 / MS as f32);
        apart
    }

    #[test]
    fn records_from_start_to_stop() {
        let _turn = turn();
        let folder = Folder::new("record");
        let clips = Clips {
            subject: Subject::Viewer,
            folder: Some(folder.0.join("Not there yet")),
            ..Clips::default()
        };
        let mut recorder = Recorder::new(|| ());
        recorder.refresh(&clips);
        assert!(recorder.viewer().is_none(), "nothing runs until it is needed");

        recorder.start(&clips);
        let feed = recorder.viewer().unwrap();
        play(&feed, clock::now(), 2600 * MS);
        assert!(recorder.recording().unwrap() > Duration::from_secs(2));
        recorder.stop();
        assert!(recorder.recording().is_none());
        recorder.refresh(&clips);
        let content = saved(&mut recorder);
        // Nothing is lost while the encoder opens.
        assert!((150..=165).contains(&content.pictures.len()), "{}", content.pictures.len());
        assert!((2550 * MS..=2700 * MS).contains(&content.length), "{}", content.length / MS);
        assert_eq!(content.pictures[0].0, 0);
        check_sync(&content);
        let sound = content.sound.len() as i64 / 2 * SECOND / i64::from(RATE);
        assert!((sound - content.length).abs() < 60 * MS, "sound {} ms", sound / MS);
        // The session is over, so nothing uses the graphics card any more.
        thread::sleep(Duration::from_millis(100));
        recorder.refresh(&clips);
        assert!(recorder.viewer().is_none());
    }

    /// Every kind of file has the same in it, at the same time.
    #[test]
    fn records_other_kinds_of_files() {
        let _turn = turn();
        for (video_type, fps) in [(VideoType::Mkv, 60), (VideoType::Mov, 60), (VideoType::Mkv, 30)]
        {
            let folder = Folder::new(video_type.extension());
            let clips = Clips {
                subject: Subject::Viewer,
                folder: Some(folder.0.clone()),
                video_type,
                fps,
                ..Clips::default()
            };
            let mut recorder = Recorder::new(|| ());
            recorder.start(&clips);
            play(&recorder.viewer().unwrap(), clock::now(), 2600 * MS);
            recorder.stop();
            let Event::Saved(path) = wait_for(&mut recorder) else { panic!() };
            assert_eq!(path.extension().unwrap(), video_type.extension());
            let content = Content::of(&path);
            let expected = 2600 * fps as usize / 1000;
            let count = content.pictures.len();
            println!("{} at {fps}: {count} pictures", video_type.name());
            assert!((expected - expected / 25..=expected + 8).contains(&count), "{count}");
            assert!((2500 * MS..=2700 * MS).contains(&content.length), "{}", content.length / MS);
            // With fewer pictures, the first white one can come one picture later.
            let latest = if fps == 30 { SECOND / 60 + 5 * MS } else { 5 * MS };
            assert!((-latest..5 * MS).contains(&sound_after_picture(&content)));
            let start = std::fs::read(&path).unwrap();
            match video_type {
                VideoType::Mkv => assert_eq!(start[..4], [0x1A, 0x45, 0xDF, 0xA3]),
                _ => assert_eq!(&start[4..12], b"ftypqt  "),
            }
        }
    }

    #[test]
    fn voice_is_in_the_clip_when_it_was_spoken() {
        let _turn = turn();
        let folder = Folder::new("voice");
        let clips =
            Clips { subject: Subject::Viewer, folder: Some(folder.0.clone()), ..Clips::default() };
        let mut recorder = Recorder::new(|| ());
        recorder.start(&clips);
        let (game, voice) = (recorder.viewer().unwrap(), recorder.voices().unwrap());
        let start = clock::now();
        // The microphone is switched on halfway, and off again before the end.
        let speaker = thread::spawn(move || talk(&voice, start + 703 * MS, start + 1503 * MS));
        play(&game, start, 2200 * MS);
        speaker.join().unwrap();
        recorder.stop();
        let content = saved(&mut recorder);
        check_sync(&content);
        let at = |ms: i64| {
            let first = (ms * 48 * 2) as usize;
            let part = &content.sound[first..first + 960];
            part.iter().map(|&s| i32::from(s)).sum::<i32>() / part.len() as i32
        };
        // 0.1 of the loudest there is, and nothing before and after. The game's own beep is over.
        assert!((3000..3500).contains(&at(1000)), "{}", at(1000));
        assert!((3000..3500).contains(&at(1450)), "{}", at(1450));
        assert!(at(300).abs() < 100 && at(1800).abs() < 100, "{} {}", at(300), at(1800));
        let begin = content.sound.chunks(2).skip(650 * 48).position(|s| s[0] > 1600).unwrap();
        assert!((650 * 48 + begin as i64 - 703 * 48).abs() < 5 * 48, "{begin}");
    }

    /// The filter needs some time to think, and nothing of that may be seen or heard.
    #[test]
    fn a_filtered_voice_is_whole_too() {
        let _turn = turn();
        let folder = Folder::new("filtered");
        let clips =
            Clips { subject: Subject::Viewer, folder: Some(folder.0.clone()), ..Clips::default() };
        let mut recorder = Recorder::new(|| ());
        recorder.start(&clips);
        let (game, voice) = (recorder.viewer().unwrap(), recorder.voices().unwrap());
        let start = clock::now();
        let speaker = thread::spawn(move || {
            let settings = filter::Settings { noise: filter::Noise::Keep, quietest: -40.0 };
            let (mut filter, mut voice) = (filter::Filter::default(), voice.voice_listener(1));
            for i in 0..260 {
                let time = start + i * 10 * MS;
                while clock::now() < time + 10 * MS {
                    thread::sleep(Duration::from_millis(1));
                }
                // Loud enough from 0.7 seconds on, also when the recording ends.
                let sound = [if i < 70 { 0.001 } else { 0.1 }; 960];
                filter.push(&settings, 1.0, time, &sound, |time, sound| voice(time, sound));
            }
        });
        play(&game, start, 2200 * MS);
        recorder.stop();
        let content = saved(&mut recorder);
        speaker.join().unwrap();
        check_sync(&content);
        let at = |ms: i64| i32::from(content.sound[(ms * 48 * 2) as usize]);
        assert!(at(300).abs() < 20, "{}", at(300));
        let end = content.length / MS;
        for ms in [800, 1500, 2000, end - 30] {
            assert!((3000..3500).contains(&at(ms)), "{} at {ms} of {end}", at(ms));
        }
    }

    #[test]
    fn saves_what_has_just_happened() {
        let _turn = turn();
        let folder = Folder::new("last");
        let mut clips = Clips {
            subject: Subject::Viewer,
            folder: Some(folder.0.clone()),
            keep: true,
            seconds: 2,
            ..Clips::default()
        };
        let mut recorder = Recorder::new(|| ());
        recorder.refresh(&clips);
        let feed = recorder.viewer().unwrap();
        play(&feed, clock::now(), 5200 * MS);
        recorder.save_last(&clips);
        // The game goes on, and that must not end up in the clip.
        play(&feed, clock::now(), 300 * MS);
        let content = saved(&mut recorder);
        // It begins at the last picture that stands alone, which can be up to a second earlier.
        assert!((1950 * MS..=3100 * MS).contains(&content.length), "{}", content.length / MS);
        check_sync(&content);

        // A recording can run at the same time, and begins when it was asked for.
        recorder.start(&clips);
        play(&feed, clock::now(), 1200 * MS);
        recorder.stop();
        let content = saved(&mut recorder);
        assert!((1100 * MS..=1300 * MS).contains(&content.length), "{}", content.length / MS);
        check_sync(&content);

        // Replays can have a folder of their own.
        clips.replay_folder = Some(folder.0.join("Replays"));
        recorder.save_last(&clips);
        play(&feed, clock::now(), 300 * MS);
        let Event::Saved(path) = wait_for(&mut recorder) else { panic!() };
        assert_eq!(path.parent(), clips.replay_folder.as_deref());

        // Another quality needs another encoder, so what was kept is gone.
        let before = recorder.viewer().unwrap().id;
        clips.quality = Quality::High;
        recorder.refresh(&clips);
        assert_ne!(recorder.session.as_ref().unwrap().feed.id, before);

        clips.keep = false;
        recorder.refresh(&clips);
        recorder.save_last(&clips);
        assert!(recorder.events().is_empty());
    }

    #[test]
    fn closing_the_app_completes_the_file() {
        let _turn = turn();
        let folder = Folder::new("close");
        let clips =
            Clips { subject: Subject::Viewer, folder: Some(folder.0.clone()), ..Clips::default() };
        let mut recorder = Recorder::new(|| ());
        recorder.start(&clips);
        play(&recorder.viewer().unwrap(), clock::now(), 1500 * MS);
        drop(recorder);
        let file = std::fs::read_dir(&folder.0).unwrap().flatten().next().unwrap().path();
        assert!(Content::of(&file).length > 1000 * MS);
    }

    #[test]
    fn sleep_ends_a_recording_and_is_not_filled_in() {
        let _turn = turn();
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("sleep");
        let events = Events::default();
        let keep = Some(30 * SECOND);
        let mut worker =
            Worker::new(&Subject::Viewer, Style::default(), keep, events.clone(), Arc::new(|| ()));
        let pool = Arc::<Pool>::default();
        let began = clock::now();
        let from = began;
        worker.recording = Some(Recording {
            goal: Goal { folder: folder.0.clone(), video_type: VideoType::Mp4 },
            from,
            until: None,
            file: None,
            asked: false,
        });
        for i in 0..60 {
            let mut frame = pool.frame(SIZE, began + i * SECOND / 60).unwrap();
            frame.data.extend(picture(SIZE.0, SIZE.1, i as usize));
            worker.encode(&frame, frame.time).unwrap();
            worker.sound.push(frame.time, &[0.5; 1600]);
        }
        assert!(!worker.packets.is_empty());
        worker.awake = began + SECOND;
        worker.look_around(began + SECOND * 3600 * 8).unwrap();
        for job in worker.jobs.drain(..) {
            job.join().unwrap();
        }
        assert!(worker.packets.is_empty() && worker.sound.end() == 0);
        let events = std::mem::take(&mut *events.lock().unwrap());
        assert!(events.iter().any(|event| matches!(event, Event::Ended(_))));
        let saved = events.iter().find_map(|event| match event {
            Event::Saved(path) => Some(Content::of(path).length),
            _ => None,
        });
        assert!((900 * MS..1100 * MS).contains(&saved.unwrap()));
    }

    #[test]
    fn problems_are_told() {
        let _turn = turn();
        let folder = Folder::new("problems");
        std::fs::write(&folder.0, b"a file, not a folder").unwrap();
        let clips =
            Clips { subject: Subject::Viewer, folder: Some(folder.0.clone()), ..Clips::default() };
        let mut recorder = Recorder::new(|| ());
        recorder.start(&clips);
        play(&recorder.viewer().unwrap(), clock::now(), 700 * MS);
        let Event::Ended(problem) = wait_for(&mut recorder) else { panic!() };
        assert!(problem.starts_with("The clip can't be saved: "));
        assert!(recorder.recording().is_none());

        // Stopped before there was a picture.
        recorder.start(&clips);
        recorder.stop();
        let Event::NotSaved(problem) = wait_for(&mut recorder) else { panic!() };
        assert!(problem.starts_with("Nothing was recorded"));

        // Too early, which changes nothing.
        let keeping = Clips { keep: true, ..clips.clone() };
        recorder.refresh(&keeping);
        recorder.save_last(&keeping);
        let Event::NotSaved(problem) = wait_for(&mut recorder) else { panic!() };
        assert!(problem.starts_with("There is nothing to save yet"));
        play(&recorder.viewer().unwrap(), clock::now(), 700 * MS);
        // The folder is still a file.
        recorder.save_last(&keeping);
        let Event::NotSaved(problem) = wait_for(&mut recorder) else { panic!() };
        assert!(problem.starts_with("The clip can't be saved: "));
        assert!(recorder.session.as_ref().is_some_and(Session::is_running));

        let gone = capture::Window { handle: 1, title: "Gone".into() };
        let clips = Clips { subject: Subject::Window(gone), ..clips };
        recorder.start(&clips);
        assert_eq!(wait_for(&mut recorder), Event::Gone);
        let _ = std::fs::remove_file(&folder.0);
    }
}
