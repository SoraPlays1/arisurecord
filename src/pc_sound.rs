//! Listens to what the PC itself plays: everything, or only one program.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HSTRING, IUnknown, Interface, Ref, Result, implement, w};

use crate::audio::{Gain, Listener, Stream, receive};
use crate::{devices, programs};

/// How often to look whether Windows has switched to another output, and to try again.
const CHECK_EVERY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sounds {
    Everything,
    /// Everything but one process, together with those it has started.
    EverythingBut(u32),
    /// One process, together with those it has started.
    Process(u32),
    /// The program with this file, whenever it is running.
    Program(String),
}

/// Listens until `quit` is set. Nothing arrives while the PC is silent. `is_open` says whether there
/// is anything to listen to.
pub fn listen(sounds: Sounds, mut listener: Listener, quit: &AtomicBool, is_open: &AtomicBool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0);
    }
    let mut open: Option<Loopback> = None;
    let mut check_at = Instant::now();
    let mut silence = Vec::new();
    while !quit.load(Ordering::Acquire) {
        if Instant::now() >= check_at {
            check_at = Instant::now() + CHECK_EVERY;
            let target = Target::of(&sounds);
            open.take_if(|open| Some(&open.target) != target.as_ref());
            if open.is_none() {
                open = target.and_then(|target| Loopback::open(target).ok());
            }
            is_open.store(open.is_some(), Ordering::Relaxed);
        }
        let Some(loopback) = &open else {
            sleep(Duration::from_millis(20));
            continue;
        };
        unsafe { WaitForSingleObject(loopback.stream.ready.0, 50) };
        if receive(&loopback.capture, &mut silence, &mut listener).is_err() {
            open = None;
        }
    }
}

/// Listens to sounds of this PC while they are wanted, at a chosen volume.
#[derive(Default)]
pub struct Ear {
    shared: Arc<Shared>,
    /// What is being listened to now, and how to stop that.
    running: Option<(Sounds, Arc<AtomicBool>)>,
}

#[derive(Default)]
struct Shared {
    volume: AtomicU32,
    peak: AtomicU32,
    is_open: AtomicBool,
    listener: Mutex<Option<Listener>>,
}

impl Ear {
    /// Nothing happens if this is what it does already.
    pub fn want(&mut self, sounds: Option<Sounds>) {
        if self.running.as_ref().map(|(now, _)| now) == sounds.as_ref() {
            return;
        }
        self.stop();
        let Some(sounds) = sounds else { return };
        let quit = Arc::new(AtomicBool::new(false));
        self.running = Some((sounds.clone(), quit.clone()));
        let shared = self.shared.clone();
        let (mut loud, mut gain) = (Vec::new(), Gain::default());
        let quitting = quit.clone();
        let listener: Listener = {
            let shared = shared.clone();
            Box::new(move |time, sound| {
                if quitting.load(Ordering::Acquire) {
                    return;
                }
                loud.clear();
                loud.extend_from_slice(sound);
                gain.apply(f32::from_bits(shared.volume.load(Ordering::Relaxed)), &mut loud);
                let peak = f32::from_bits(shared.peak.load(Ordering::Relaxed));
                let peak = loud.iter().fold(peak, |peak, s| peak.max(s.abs()));
                shared.peak.store(peak.to_bits(), Ordering::Relaxed);
                if let Some(listener) = shared.listener.lock().unwrap().as_mut() {
                    listener(time, &loud);
                }
            })
        };
        std::thread::Builder::new()
            .name("pc sound".into())
            .spawn(move || {
                listen(sounds, listener, &quit, &shared.is_open);
            })
            .expect("Windows could not start a thread");
    }

    /// The thread ends by itself a moment later. Waiting for it could make the picture stutter.
    fn stop(&mut self) {
        if let Some((_, quit)) = self.running.take() {
            quit.store(true, Ordering::Release);
        }
        self.shared.is_open.store(false, Ordering::Relaxed);
    }

    /// 1 leaves the sound as loud as it is played.
    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    /// Passes on what is heard, at the chosen volume.
    pub fn listen(&self, listener: Option<Listener>) {
        *self.shared.listener.lock().unwrap() = listener;
    }

    /// Whether there is something to listen to. A program that is closed has no sound.
    pub fn is_open(&self) -> bool {
        self.shared.is_open.load(Ordering::Relaxed)
    }

    /// The loudest sample since last asked, from 0 to 1.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed))
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What has to be opened for some sounds at this moment.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    /// All that goes to one output.
    Output(String),
    /// Processes, which are followed to any output.
    Only(u32),
    AllBut(u32),
}

impl Target {
    fn of(sounds: &Sounds) -> Option<Self> {
        match sounds {
            Sounds::Everything => default_output().map(Self::Output),
            Sounds::EverythingBut(id) => Some(Self::AllBut(*id)),
            Sounds::Process(id) => Some(Self::Only(*id)),
            Sounds::Program(file) => programs::find(file).map(Self::Only),
        }
    }
}

struct Loopback {
    stream: Stream,
    capture: IAudioCaptureClient,
    target: Target,
}

impl Loopback {
    fn open(target: Target) -> Result<Self> {
        unsafe {
            let client = match &target {
                Target::Output(id) => {
                    let devices: IMMDeviceEnumerator =
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                    devices.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)?
                }
                Target::Only(id) => {
                    process_client(*id, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)?
                }
                Target::AllBut(id) => {
                    process_client(*id, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)?
                }
            };
            let stream = Stream::new(client, AUDCLNT_STREAMFLAGS_LOOPBACK)?;
            let capture = stream.client.GetService()?;
            stream.client.Start()?;
            Ok(Self { stream, capture, target })
        }
    }
}

/// The identity of the output that Windows plays through now.
fn default_output() -> Option<String> {
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        devices::endpoint_id(&devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?).ok()
    }
}

/// Asks for a sound source with or without some processes. Needs Windows 10 version 2004.
unsafe fn process_client(id: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient> {
    let mut wanted = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        ..Default::default()
    };
    wanted.Anonymous.ProcessLoopbackParams =
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: id, ProcessLoopbackMode: mode };
    // It only borrows `wanted`, so it must not be cleared, which would try to free it.
    let mut setup = std::mem::ManuallyDrop::new(PROPVARIANT::default());
    unsafe {
        let value = &mut setup.Anonymous.Anonymous;
        value.vt = VT_BLOB;
        value.Anonymous.blob =
            BLOB { cbSize: size_of_val(&wanted) as u32, pBlobData: (&raw mut wanted).cast() };
        let (done, finished) = channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Done(done).into();
        let request = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*setup),
            &handler,
        )?;
        let _ = finished.recv_timeout(Duration::from_secs(3));
        let (mut result, mut client) = (Default::default(), None::<IUnknown>);
        request.GetActivateResult(&mut result, &mut client)?;
        result.ok()?;
        client.ok_or(windows::Win32::Foundation::E_FAIL)?.cast()
    }
}

/// Reports that Windows has finished setting up a sound source.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}
