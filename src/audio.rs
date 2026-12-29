//! Plays the card's sound through the Windows default output.
//!
//! The sound is played by this app itself, which is what lets Discord pick it up when the window
//! is shared. The input and the output are opened, and reopened, independently: a headset that
//! drops out must never silence the app for good.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    _AUDCLNT_BUFFERFLAGS, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, CreateEventW, SetEvent, WaitForMultipleObjects,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::clock;
use crate::devices::{self, Card, Sound, SoundChoice};
use crate::sync_buffer::SyncBuffer;

pub const RATE: u32 = 48_000;
const RETRY_EVERY: Duration = Duration::from_millis(500);
/// Asked of Windows in 100 ns units: 20 ms, about the least that shared devices allow.
const DEVICE_BUFFER: i64 = 200_000;
/// An input that is open sends something all the time, even if it is only silence. After this long
/// without anything, it has hung and is opened again. If that does not help, the next tries come
/// later and later, because opening them all the time is hard on some cards.
const PATIENCE: [Duration; 3] =
    [Duration::from_secs(2), Duration::from_secs(10), Duration::from_secs(60)];
/// A Windows volume below this, out of 1, cannot be heard.
const SILENT: f32 = 0.01;

/// What the window needs to know about the sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The input being played.
    pub input: Option<Sound>,
    /// The name of the output, if one is working.
    pub output: Option<String>,
    /// The input is muted, or turned all the way down, in the Windows sound settings.
    pub input_muted: bool,
    /// The input is open, but sends nothing at all, not even silence. Some cards get into this
    /// state while their picture goes on.
    pub input_hung: bool,
}

/// Numbers for checking that sound is healthy.
#[derive(Clone, Copy, Debug, Default)]
pub struct Health {
    /// Loudest sample since last asked, from 0 to 1, before volume and mute.
    pub peak: f32,
    pub delay_ms: u32,
    pub skips: u32,
    pub dropouts: u32,
}

struct Wanted {
    choice: Option<SoundChoice>,
    card: Option<Card>,
}

struct Shared {
    wanted: Mutex<Wanted>,
    wanted_changed: AtomicBool,
    status: Mutex<Status>,
    volume: AtomicU32,
    muted: AtomicBool,
    unmute_input: AtomicBool,
    quit: AtomicBool,
    peak: AtomicU32,
    delay_ms: AtomicU32,
    skips: AtomicU32,
    dropouts: AtomicU32,
    listener: Mutex<Option<Listener>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// Is given all sound, interleaved, with the time at which its first frame was heard.
pub type Listener = Box<dyn FnMut(i64, &[f32]) + Send>;

/// The running sound side of the app.
pub struct Audio {
    shared: Arc<Shared>,
    nudge: Arc<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Audio {
    /// `wake` is called whenever the status changes.
    pub fn start(
        choice: Option<SoundChoice>,
        volume: f32,
        muted: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            wanted: Mutex::new(Wanted { choice, card: None }),
            wanted_changed: AtomicBool::new(true),
            status: Mutex::new(Status::default()),
            volume: AtomicU32::new(volume.to_bits()),
            muted: AtomicBool::new(muted),
            unmute_input: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            peak: AtomicU32::new(0),
            delay_ms: AtomicU32::new(0),
            skips: AtomicU32::new(0),
            dropouts: AtomicU32::new(0),
            listener: Mutex::new(None),
            wake: Box::new(wake),
        });
        let nudge = Arc::new(Event::new()?);
        let engine = Engine {
            shared: shared.clone(),
            nudge: nudge.clone(),
            buffer: SyncBuffer::new(RATE),
            scratch: Vec::new(),
            gain: Gain::default(),
            arrived: Instant::now(),
            hung: 0,
        };
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || engine.run())
            .expect("Windows could not start a thread");
        Ok(Self { shared, nudge, thread: Some(thread) })
    }

    /// Chooses the input, or none. `card` is the card on screen, whose own sound is used for `Auto`.
    pub fn play(&self, choice: Option<SoundChoice>, card: Option<Card>) {
        *self.shared.wanted.lock().unwrap() = Wanted { choice, card };
        self.shared.wanted_changed.store(true, Ordering::Release);
        self.nudge.set();
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    /// Passes on the card's sound as it comes in, before volume and mute.
    pub fn listen(&self, listener: Option<Listener>) {
        *self.shared.listener.lock().unwrap() = listener;
    }

    /// Turns the input back on in the Windows sound settings.
    pub fn unmute_input(&self) {
        self.shared.unmute_input.store(true, Ordering::Release);
        self.nudge.set();
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    pub fn health(&self) -> Health {
        let get = |value: &AtomicU32| value.load(Ordering::Relaxed);
        Health {
            peak: f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed)),
            delay_ms: get(&self.shared.delay_ms),
            skips: get(&self.shared.skips),
            dropouts: get(&self.shared.dropouts),
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.nudge.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Engine {
    shared: Arc<Shared>,
    nudge: Arc<Event>,
    buffer: SyncBuffer,
    scratch: Vec<f32>,
    gain: Gain,
    /// When something last came from the input, or when it was opened.
    arrived: Instant,
    /// How often the input was opened again since something came from it.
    hung: usize,
}

/// Current loudness, which glides towards the wanted one to avoid clicks.
#[derive(Default)]
pub struct Gain(f32);

impl Gain {
    pub fn apply(&mut self, wanted: f32, sound: &mut [f32]) {
        const STEP: f32 = 1.0 / (RATE as f32 * 0.01);
        for frame in sound.as_chunks_mut::<2>().0 {
            self.0 += (wanted - self.0).clamp(-STEP, STEP);
            *frame = frame.map(|s| s * self.0);
        }
    }
}

impl Engine {
    fn run(mut self) {
        let devices: Result<IMMDeviceEnumerator> = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut task = 0;
            let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task);
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        };
        let Ok(devices) = devices else { return };

        let mut input: Option<Input> = None;
        let mut output: Option<Output> = None;
        let mut check_at = Instant::now();
        while !self.shared.quit.load(Ordering::Acquire) {
            if self.shared.wanted_changed.swap(false, Ordering::AcqRel) {
                input = None;
                self.hung = 0;
                check_at = Instant::now();
            }
            if self.shared.unmute_input.swap(false, Ordering::AcqRel) {
                if let Some(input) = &input {
                    let _ = input.unmute();
                }
                check_at = Instant::now();
            }
            if Instant::now() >= check_at {
                check_at = Instant::now() + RETRY_EVERY;
                self.check_input(&devices, &mut input);
                self.check_output(&devices, &mut output);
                self.publish(&input, &output);
            }

            let mut events = vec![self.nudge.0];
            events.extend(input.as_ref().map(|i| i.stream.ready.0));
            events.extend(output.as_ref().map(|o| o.stream.ready.0));
            unsafe { WaitForMultipleObjects(&events, false, 100) };

            if input.as_ref().is_some_and(|i| self.receive(i).is_err()) {
                input = None;
            }
            if output.as_ref().is_some_and(|o| self.send(o).is_err()) {
                output = None;
                // Try again at once: Windows has often picked another output already.
                check_at = Instant::now();
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    fn check_input(&mut self, devices: &IMMDeviceEnumerator, input: &mut Option<Input>) {
        if input.is_some() {
            // Listing devices is slow enough to interrupt sound, so only do it when there is none.
            if self.arrived.elapsed() < PATIENCE[self.hung.min(PATIENCE.len() - 1)] {
                return;
            }
            self.hung += 1;
            *input = None;
        }
        let sounds = devices::list_sounds().unwrap_or_default();
        let wanted = self.shared.wanted.lock().unwrap();
        let find = |choice| devices::find_sound(choice, wanted.card.as_ref(), &sounds).cloned();
        let sound = wanted.choice.as_ref().and_then(find);
        drop(wanted);
        *input = sound.and_then(|sound| Input::open(devices, sound).ok());
        self.arrived = Instant::now();
    }

    fn check_output(&mut self, devices: &IMMDeviceEnumerator, output: &mut Option<Output>) {
        let default = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) };
        let Ok(device) = default else {
            *output = None;
            return;
        };
        let id = devices::endpoint_id(&device).ok();
        if output.is_none() || output.as_ref().map(|o| &o.id) != id.as_ref() {
            *output = id.and_then(|id| Output::open(&device, id).ok());
            self.buffer.clear();
        }
    }

    fn publish(&self, input: &Option<Input>, output: &Option<Output>) {
        let changed = {
            let mut status = self.shared.status.lock().unwrap();
            let new = Status {
                input: input.as_ref().map(|i| i.sound.clone()),
                output: output.as_ref().map(|o| o.name.clone()),
                input_muted: input.as_ref().is_some_and(Input::is_muted),
                input_hung: input.is_some() && self.hung > 0,
            };
            let changed = *status != new;
            *status = new;
            changed
        };
        if changed {
            (self.shared.wake)();
        }
    }

    /// Takes waiting sound from the card.
    fn receive(&mut self, input: &Input) -> Result<()> {
        let mut peak = f32::from_bits(self.shared.peak.load(Ordering::Relaxed));
        let mut listener = self.shared.listener.lock().unwrap();
        let result = receive(&input.capture, &mut self.scratch, |time, sound| {
            self.arrived = Instant::now();
            self.hung = 0;
            peak = sound.iter().fold(peak, |peak, s| peak.max(s.abs()));
            self.buffer.push(sound);
            if let Some(listener) = listener.as_mut() {
                listener(time, sound);
            }
        });
        self.shared.peak.store(peak.to_bits(), Ordering::Relaxed);
        result
    }

    /// Tops up the speakers.
    fn send(&mut self, output: &Output) -> Result<()> {
        unsafe {
            let queued = output.stream.client.GetCurrentPadding()?;
            let room = output.size.saturating_sub(queued);
            if room > 0 {
                let data = output.render.GetBuffer(room)?;
                let sound = std::slice::from_raw_parts_mut(data.cast::<f32>(), room as usize * 2);
                self.buffer.pop(sound);
                self.apply_volume(sound);
                output.render.ReleaseBuffer(room, 0)?;
            }
            let held = self.buffer.len() as u32 + queued + room;
            self.shared.delay_ms.store(held * 1000 / RATE, Ordering::Relaxed);
        }
        self.shared.skips.store(self.buffer.skips, Ordering::Relaxed);
        self.shared.dropouts.store(self.buffer.dropouts, Ordering::Relaxed);
        Ok(())
    }

    fn apply_volume(&mut self, sound: &mut [f32]) {
        let volume = f32::from_bits(self.shared.volume.load(Ordering::Relaxed));
        // Squared, because ears hear loudness roughly that way: 50% should sound like half.
        let wanted = if self.shared.muted.load(Ordering::Relaxed) { 0.0 } else { volume * volume };
        self.gain.apply(wanted, sound);
    }
}

/// Hands over everything that is waiting, piece by piece, with the time at which each was heard.
/// `silence` is memory to reuse.
pub fn receive(
    capture: &IAudioCaptureClient,
    silence: &mut Vec<f32>,
    mut each: impl FnMut(i64, &[f32]),
) -> Result<()> {
    unsafe {
        while capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut time))?;
            let samples = frames as usize * 2;
            let has = |flag: _AUDCLNT_BUFFERFLAGS| flags & flag.0 as u32 != 0;
            let mut time = time as i64;
            let now = clock::now();
            if has(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR) || (now - time).abs() > clock::SECOND {
                time = now - i64::from(frames) * clock::SECOND / i64::from(RATE);
            }
            if has(AUDCLNT_BUFFERFLAGS_SILENT) || data.is_null() {
                silence.clear();
                silence.resize(samples, 0.0);
                each(time, silence);
            } else {
                each(time, std::slice::from_raw_parts(data.cast::<f32>(), samples));
            }
            capture.ReleaseBuffer(frames)?;
        }
    }
    Ok(())
}

/// An auto-reset Windows event.
pub struct Event(pub HANDLE);
// SAFETY: event handles may be used from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    pub fn new() -> Result<Self> {
        unsafe { Ok(Self(CreateEventW(None, false, false, PCWSTR::null())?)) }
    }

    pub fn set(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// An open sound device, input or output, converted by Windows to 48 kHz stereo.
pub struct Stream {
    pub client: IAudioClient,
    pub ready: Event,
}

impl Stream {
    unsafe fn open(device: &IMMDevice) -> Result<Self> {
        unsafe { Self::new(device.Activate(CLSCTX_ALL, None)?, 0) }
    }

    /// `flags` are added to the usual ones.
    pub fn new(client: IAudioClient, flags: u32) -> Result<Self> {
        Self::with_line(client, flags, DEVICE_BUFFER)
    }

    /// The same, with room for so much sound to wait in line.
    pub fn with_line(client: IAudioClient, flags: u32, line: i64) -> Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
                    | flags,
                line,
                0,
                &format,
                None,
            )?;
            let ready = Event::new()?;
            client.SetEventHandle(ready.0)?;
            Ok(Self { client, ready })
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// A sound input that is open.
pub struct Input {
    pub sound: Sound,
    pub stream: Stream,
    pub capture: IAudioCaptureClient,
    level: IAudioEndpointVolume,
}

impl Input {
    pub fn open(devices: &IMMDeviceEnumerator, sound: Sound) -> Result<Self> {
        unsafe {
            let id = HSTRING::from(&sound.id);
            let device = devices.GetDevice(&id)?;
            let stream = Stream::open(&device)?;
            let capture = stream.client.GetService()?;
            let level = device.Activate(CLSCTX_ALL, None)?;
            stream.client.Start()?;
            Ok(Self { sound, stream, capture, level })
        }
    }

    pub fn is_muted(&self) -> bool {
        unsafe {
            self.level.GetMute().is_ok_and(|muted| muted.as_bool())
                || self.level.GetMasterVolumeLevelScalar().is_ok_and(|level| level < SILENT)
        }
    }

    fn unmute(&self) -> Result<()> {
        unsafe {
            self.level.SetMute(false, std::ptr::null())?;
            if self.level.GetMasterVolumeLevelScalar()? < SILENT {
                self.level.SetMasterVolumeLevelScalar(1.0, std::ptr::null())?;
            }
            Ok(())
        }
    }
}

struct Output {
    id: String,
    name: String,
    stream: Stream,
    render: IAudioRenderClient,
    size: u32,
}

impl Output {
    fn open(device: &IMMDevice, id: String) -> Result<Self> {
        unsafe {
            let name = devices::endpoint_name(device)?;
            let stream = Stream::open(device)?;
            let render: IAudioRenderClient = stream.client.GetService()?;
            let size = stream.client.GetBufferSize()?;
            stream.client.Start()?;
            Ok(Self { id, name, stream, render, size })
        }
    }
}
