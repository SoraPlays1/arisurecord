//! Listens to the person's microphone, but only while a clip needs it.
//!
//! An open microphone is more than a privacy question: a Bluetooth headset plays everything in
//! telephone quality for as long as its microphone is in use.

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

const RETRY_EVERY: Duration = Duration::from_millis(500);
/// Many microphones send complete silence while nobody speaks. After this long without any sound at
/// all, one may also be switched off.
const SILENT_AFTER: Duration = Duration::from_secs(5);

/// What people can choose about their microphone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether clips have the person's voice in them.
    pub on: bool,
    pub choice: SoundChoice,
    /// 1 leaves the voice as loud as it comes in.
    pub volume: f32,
}

impl Settings {
    /// Many microphones are quiet next to a game, so they can be made louder than they are.
    pub const LOUDEST: f32 = 2.0;
}

impl Default for Settings {
    fn default() -> Self {
        Self { on: true, choice: SoundChoice::Auto, volume: 1.0 }
    }
}

/// What to listen to now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    /// Whether anyone needs it at this moment.
    pub open: bool,
    pub choice: SoundChoice,
    /// The card on screen and the sound input of the game, neither of which is a microphone.
    pub card: Option<Card>,
    pub game: Option<Sound>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The microphone being listened to.
    pub input: Option<Sound>,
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
    volume: AtomicU32,
    status: Mutex<Status>,
    peak: AtomicU32,
    listener: Mutex<Option<Listener>>,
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
            volume: AtomicU32::new(1f32.to_bits()),
            status: Mutex::default(),
            peak: AtomicU32::new(0),
            listener: Mutex::new(None),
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

    /// Opens, changes or closes the microphone. Nothing happens if this is what it does already.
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

    /// Passes on what the microphone hears, at the chosen volume.
    pub fn listen(&self, listener: Option<Listener>) {
        *self.shared.listener.lock().unwrap() = listener;
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    /// The loudest sample since last asked, from 0 to 1.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed))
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
    let (mut silence, mut voice, mut gain) = (Vec::new(), Vec::new(), Gain::default());
    while !shared.quit.load(Ordering::Acquire) {
        if shared.changed.swap(false, Ordering::AcqRel) {
            open = None;
            check_at = Instant::now();
        }
        let wanted = shared.wanted.lock().unwrap().clone();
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
            let mut problem = None;
            if open.is_none() {
                match find(&devices, &wanted, &preferred) {
                    Ok(input) => {
                        open = Some(Open { input, preferred, opened: Instant::now(), heard: false })
                    }
                    Err(error) => problem = Some(error),
                }
            }
            if let Some(open) = &open {
                if open.input.is_muted() {
                    problem = Some(Problem::Muted);
                } else if !open.heard && open.opened.elapsed() > SILENT_AFTER {
                    problem = Some(Problem::Silent);
                }
            }
            let input = open.as_ref().map(|open| open.input.sound.clone());
            publish(shared, Status { input, problem });
        }

        let mut events = vec![nudge.0];
        events.extend(open.as_ref().map(|open| open.input.stream.ready.0));
        unsafe { WaitForMultipleObjects(&events, false, 100) };
        let Some(Open { input, heard, .. }) = &mut open else { continue };
        let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed));
        let mut peak = f32::from_bits(shared.peak.load(Ordering::Relaxed));
        let mut listener = shared.listener.lock().unwrap();
        let result = receive(&input.capture, &mut silence, |time, sound| {
            *heard = *heard || sound.iter().any(|&s| s != 0.0);
            voice.clear();
            voice.extend_from_slice(sound);
            center(&mut voice);
            gain.apply(volume, &mut voice);
            peak = voice.iter().fold(peak, |peak, s| peak.max(s.abs()));
            if let Some(listener) = listener.as_mut() {
                listener(time, &voice);
            }
        });
        drop(listener);
        shared.peak.store(peak.to_bits(), Ordering::Relaxed);
        if result.is_err() {
            open = None;
        }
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

fn find(
    devices: &IMMDeviceEnumerator,
    wanted: &Wanted,
    preferred: &[String],
) -> std::result::Result<Input, Problem> {
    let sounds = devices::list_sounds().unwrap_or_default();
    let found = devices::find_microphone(
        &wanted.choice,
        preferred,
        wanted.card.as_ref(),
        wanted.game.as_ref(),
        &sounds,
    );
    let sound = found.cloned().ok_or(Problem::NotFound)?;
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
        std::thread::sleep(Duration::from_secs(2));
        let status = microphone.status();
        println!("{status:?}, peak {}", microphone.peak());
        let pieces = std::mem::take(&mut *heard.lock().unwrap());
        let first = (pieces[0].0 - asked) / 10_000;
        let frames: usize = pieces.iter().map(|(_, frames)| frames).sum();
        let span = pieces.last().unwrap().0 - pieces[0].0;
        println!("first sound after {first} ms, {frames} frames in {} ms", span / 10_000);
        microphone.want(wanted(false));
        std::thread::sleep(Duration::from_millis(200));
        heard.lock().unwrap().clear();
        std::thread::sleep(Duration::from_millis(300));
        assert!(heard.lock().unwrap().is_empty(), "it still listens");
        assert_eq!(microphone.status(), Status::default());
    }
}
