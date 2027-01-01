//! Listens to the person's microphone, so that they can always see how loud they are. What it hears
//! goes nowhere until a clip needs it.
//!
//! A Bluetooth headset plays everything in telephone quality for as long as its microphone is in
//! use, so that one is only opened when it is needed.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::Audio::{
    IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications, eConsole,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, INFINITE, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::{Result, w};

use crate::audio::{Event, Gain, Input, Listener, receive};
use crate::devices::{self, Card, Sound, SoundChoice};
use crate::filter::{self, Filter};

const RETRY_EVERY: Duration = Duration::from_millis(500);
/// Many microphones send complete silence while nobody speaks. After this long without any sound at
/// all, one may also be switched off.
const SILENT_AFTER: Duration = Duration::from_secs(5);

/// What people could choose about their only microphone up to version 0.9.0. It is still read, so
/// that nobody has to choose again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether clips have the person's voice in them.
    pub on: bool,
    pub choice: SoundChoice,
    /// 1 leaves the voice as loud as it comes in.
    pub volume: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { on: true, choice: SoundChoice::Auto, volume: 1.0 }
    }
}

/// What to listen to now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    /// Whether to listen at all.
    pub open: bool,
    /// Whether more depends on it now than seeing how loud it is.
    pub needed: bool,
    pub choice: SoundChoice,
    /// The card on screen and the sound input of the game, neither of which is a microphone.
    pub card: Option<Card>,
    pub game: Option<Sound>,
}

impl Wanted {
    fn is_same_microphone(&self, other: &Self) -> bool {
        *self == Self { needed: self.needed, ..other.clone() }
    }

    /// Whether listening to it is worth what it does to everything else.
    fn allows(&self, sound: &Sound) -> bool {
        self.needed || !sound.bluetooth
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The microphone that was found.
    pub input: Option<Sound>,
    /// Whether it is being listened to.
    pub is_open: bool,
    pub problem: Option<Problem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Nothing that is clearly a microphone was found, or the chosen one is gone.
    NotFound,
    /// The Windows privacy settings do not allow it.
    NotAllowed,
    /// It is muted, or turned all the way down, in Windows.
    Muted,
    /// It has not heard anything yet. The button on many microphones does this, but so does a
    /// person who is quiet.
    Silent,
    Other,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Self::NotFound => "No microphone was found. Plug it in, or choose it here.",
            Self::NotAllowed => {
                "Windows is blocking your microphone. Turn on Settings > Privacy & security > \
                 Microphone > Let desktop apps access your microphone."
            }
            Self::Muted => "Your microphone is muted in Windows.",
            Self::Silent => "Nothing heard yet. If you are speaking, check its mute button.",
            Self::Other => "Your microphone isn't working. Another program may be using it.",
        }
    }
}

struct Shared {
    wanted: Mutex<Wanted>,
    changed: AtomicBool,
    filter: Mutex<filter::Settings>,
    volume: AtomicU32,
    status: Mutex<Status>,
    peak: AtomicU32,
    /// Whether the filter lets through what is heard now.
    gets_through: AtomicBool,
    listener: Mutex<Option<Listener>>,
    /// Is given everything as it is, before the filter and the volume.
    raw_listener: Mutex<Option<Listener>>,
    quit: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

pub struct Microphone {
    shared: Arc<Shared>,
    nudge: Arc<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Microphone {
    /// `wake` is called whenever the status changes.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let shared = Arc::new(Shared {
            wanted: Mutex::default(),
            changed: AtomicBool::new(false),
            filter: Mutex::new(filter::Settings::OFF),
            volume: AtomicU32::new(1f32.to_bits()),
            status: Mutex::default(),
            peak: AtomicU32::new(0),
            gets_through: AtomicBool::new(true),
            listener: Mutex::new(None),
            raw_listener: Mutex::new(None),
            quit: AtomicBool::new(false),
            wake: Box::new(wake),
        });
        let nudge = Arc::new(Event::new()?);
        let (for_thread, wait) = (shared.clone(), nudge.clone());
        let thread = std::thread::Builder::new()
            .name("microphone".into())
            .spawn(move || run(&for_thread, &wait))
            .expect("Windows could not start a thread");
        Ok(Self { shared, nudge, thread: Some(thread) })
    }

    /// Opens, changes or closes the microphone. Nothing happens if this is what it does already. One
    /// that is open stays open when it becomes needed, so the first words are not missed.
    pub fn want(&self, wanted: Wanted) {
        let mut now = self.shared.wanted.lock().unwrap();
        if *now != wanted {
            *now = wanted;
            self.shared.changed.store(true, Ordering::Release);
            self.nudge.set();
        }
    }

    /// 1 leaves the voice as loud as it comes in.
    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    /// What to leave out of it. Nothing is, before this is called.
    pub fn set_filter(&self, filter: filter::Settings) {
        *self.shared.filter.lock().unwrap() = filter;
    }

    /// Passes on what the microphone hears, filtered and at the chosen volume.
    pub fn listen(&self, listener: Option<Listener>) {
        *self.shared.listener.lock().unwrap() = listener;
    }

    /// Passes on everything the microphone hears, before the filter and the volume.
    pub fn listen_raw(&self, listener: Option<Listener>) {
        *self.shared.raw_listener.lock().unwrap() = listener;
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    /// The loudest sample since last asked, from 0 to 1. Noise is not in it any more, but all that
    /// the filter leaves out because it is no voice, or too quiet.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed))
    }

    /// Whether the filter lets through what is heard now.
    pub fn gets_through(&self) -> bool {
        self.shared.gets_through.load(Ordering::Relaxed)
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.nudge.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A microphone that is open.
struct Open {
    input: Input,
    /// What Windows preferred when it was opened.
    preferred: Vec<String>,
    opened: Instant,
    /// Whether it has heard anything at all.
    heard: bool,
}

fn run(shared: &Shared, nudge: &Event) {
    let devices: Result<IMMDeviceEnumerator> = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    };
    let Ok(devices) = devices else { return };
    let mut open: Option<Open> = None;
    let mut check_at = Instant::now();
    let (mut silence, mut way) = (Vec::new(), Way::default());
    let mut wanted = Wanted::default();
    while !shared.quit.load(Ordering::Acquire) {
        if shared.changed.swap(false, Ordering::AcqRel) {
            let new = shared.wanted.lock().unwrap().clone();
            if !new.is_same_microphone(&wanted) {
                open = None;
            }
            wanted = new;
            check_at = Instant::now();
        }
        if !wanted.open {
            publish(shared, Status::default());
            unsafe { WaitForSingleObject(nudge.0, INFINITE) };
            continue;
        }
        if Instant::now() >= check_at {
            check_at = Instant::now() + RETRY_EVERY;
            let preferred = preferred(&devices);
            let follows = wanted.choice == SoundChoice::Auto;
            open.take_if(|open| follows && open.preferred != preferred);
            open.take_if(|open| !wanted.allows(&open.input.sound));
            let (mut found, mut problem) = (None, None);
            if open.is_none() {
                match find(&wanted, &preferred) {
                    Some(sound) if !wanted.allows(&sound) => found = Some(sound),
                    Some(sound) => match listen_to(&devices, sound) {
                        Ok(input) => {
                            way.filter.clear();
                            let opened = Instant::now();
                            open = Some(Open { input, preferred, opened, heard: false });
                        }
                        Err(error) => problem = Some(error),
                    },
                    None => problem = Some(Problem::NotFound),
                }
            }
            if let Some(open) = &open {
                if open.input.is_muted() {
                    problem = Some(Problem::Muted);
                } else if !open.heard && open.opened.elapsed() > SILENT_AFTER {
                    problem = Some(Problem::Silent);
                }
            }
            let is_open = open.is_some();
            let input = open.as_ref().map(|open| open.input.sound.clone()).or(found);
            publish(shared, Status { input, is_open, problem });
        }

        let mut events = vec![nudge.0];
        events.extend(open.as_ref().map(|open| open.input.stream.ready.0));
        unsafe { WaitForMultipleObjects(&events, false, 100) };
        let Some(Open { input, heard, .. }) = &mut open else { continue };
        let result = receive(&input.capture, &mut silence, |time, sound| {
            *heard = *heard || sound.iter().any(|&s| s != 0.0);
            way.pass(shared, time, sound);
        });
        if result.is_err() {
            open = None;
        }
    }
}

/// What happens to sound on its way from the microphone to a clip.
#[derive(Default)]
struct Way {
    voice: Vec<f32>,
    filter: Filter,
    gain: Gain,
}

impl Way {
    fn pass(&mut self, shared: &Shared, time: i64, sound: &[f32]) {
        let Self { voice, filter, gain } = self;
        voice.clear();
        voice.extend_from_slice(sound);
        center(voice);
        if let Some(listener) = shared.raw_listener.lock().unwrap().as_mut() {
            listener(time, voice);
        }
        let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed));
        let settings = *shared.filter.lock().unwrap();
        let mut listener = shared.listener.lock().unwrap();
        let loudest = filter.push(&settings, volume, time, voice, |time, voice| {
            gain.apply(volume, voice);
            if let Some(listener) = listener.as_mut() {
                listener(time, voice);
            }
        });
        let peak = f32::from_bits(shared.peak.load(Ordering::Relaxed)).max(loudest * volume);
        shared.peak.store(peak.to_bits(), Ordering::Relaxed);
        shared.gets_through.store(filter.is_open(), Ordering::Relaxed);
    }
}

fn publish(shared: &Shared, new: Status) {
    let mut status = shared.status.lock().unwrap();
    if *status != new {
        *status = new;
        drop(status);
        (shared.wake)();
    }
}

/// The microphones that Windows uses for recording and for calls.
fn preferred(devices: &IMMDeviceEnumerator) -> Vec<String> {
    [eConsole, eCommunications]
        .into_iter()
        .filter_map(|role| unsafe {
            devices::endpoint_id(&devices.GetDefaultAudioEndpoint(eCapture, role).ok()?).ok()
        })
        .collect()
}

fn find(wanted: &Wanted, preferred: &[String]) -> Option<Sound> {
    let sounds = devices::list_sounds().unwrap_or_default();
    let found = devices::find_microphone(
        &wanted.choice,
        preferred,
        wanted.card.as_ref(),
        wanted.game.as_ref(),
        &sounds,
    );
    found.cloned()
}

fn listen_to(devices: &IMMDeviceEnumerator, sound: Sound) -> std::result::Result<Input, Problem> {
    Input::open(devices, sound).map_err(|error| match error.code() {
        E_ACCESSDENIED => Problem::NotAllowed,
        _ => Problem::Other,
    })
}

/// Puts the voice in the middle. Many microphones are only on the left side of a stereo input.
fn center(sound: &mut [f32]) {
    let frames = sound.as_chunks_mut::<2>().0;
    let silent = |side: usize| frames.iter().all(|frame| frame[side] == 0.0);
    // A side without a voice must not make the other one half as loud.
    let share = if silent(0) || silent(1) { 1.0 } else { 0.5 };
    for frame in frames {
        *frame = [(frame[0] + frame[1]) * share; 2];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_is_in_the_middle() {
        let centered = |mut sound: [f32; 6]| {
            center(&mut sound);
            sound
        };
        // From both sides, only from the left, and only from the right.
        assert_eq!(centered([0.5, 0.5, 0.25, 0.75, 0.5, 0.0]), [0.5, 0.5, 0.5, 0.5, 0.25, 0.25]);
        assert_eq!(centered([0.5, 0.0, 0.0, 0.0, -0.5, 0.0]), [0.5, 0.5, 0.0, 0.0, -0.5, -0.5]);
        assert_eq!(centered([0.0, 0.5, 0.0, 0.0, 0.0, 0.25]), [0.5, 0.5, 0.0, 0.0, 0.25, 0.25]);
    }

    #[test]
    fn stays_open_when_a_clip_begins() {
        let quiet = Wanted { open: true, ..Wanted::default() };
        let clip = Wanted { needed: true, ..quiet.clone() };
        assert!(clip.is_same_microphone(&quiet) && quiet.is_same_microphone(&clip));
        assert!(!clip.is_same_microphone(&Wanted::default()), "it is switched off");
        let other = SoundChoice::Input { name: "Mic".into(), id: "mic".into() };
        assert!(!Wanted { choice: other, ..clip.clone() }.is_same_microphone(&quiet));

        let usual =
            Sound { name: "Mic".into(), id: "mic".into(), container: None, bluetooth: false };
        let headset = Sound { bluetooth: true, ..usual.clone() };
        assert!(quiet.allows(&usual) && clip.allows(&usual));
        assert!(!quiet.allows(&headset), "everything would sound like a telephone");
        assert!(clip.allows(&headset));
    }

    /// Listens to the real microphone for a moment. Only its loudness is looked at.
    #[test]
    #[ignore = "needs a microphone"]
    fn real_microphone_is_heard() {
        let microphone = Microphone::start(|| ()).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let pieces = heard.clone();
        let listener: Listener =
            Box::new(move |time, sound| pieces.lock().unwrap().push((time, sound.len() / 2)));
        microphone.listen(Some(listener));
        std::thread::sleep(Duration::from_millis(300));
        assert!(heard.lock().unwrap().is_empty(), "it listens although nobody asked");
        let wanted = |open| Wanted { open, ..Wanted::default() };
        let asked = crate::clock::now();
        microphone.want(wanted(true));
        std::thread::sleep(Duration::from_secs(1));
        // A clip begins, and nothing may be missing from then on.
        microphone.want(Wanted { needed: true, ..wanted(true) });
        std::thread::sleep(Duration::from_secs(1));
        let status = microphone.status();
        println!("{status:?}, peak {}", microphone.peak());
        let pieces = std::mem::take(&mut *heard.lock().unwrap());
        let first = (pieces[0].0 - asked) / 10_000;
        let frames: usize = pieces.iter().map(|(_, frames)| frames).sum();
        let span = pieces.last().unwrap().0 - pieces[0].0;
        println!("first sound after {first} ms, {frames} frames in {} ms", span / 10_000);
        let gap = pieces.windows(2).map(|two| two[1].0 - two[0].0).max().unwrap() / 10_000;
        println!("at most {gap} ms from one piece to the next");
        assert!(status.is_open && gap < 60, "{gap}");
        microphone.want(wanted(false));
        std::thread::sleep(Duration::from_millis(200));
        heard.lock().unwrap().clear();
        std::thread::sleep(Duration::from_millis(300));
        assert!(heard.lock().unwrap().is_empty(), "it still listens");
        assert_eq!(microphone.status(), Status::default());
    }
}
