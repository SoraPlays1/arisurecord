//! Listens to what the PC itself plays: everything, or only one program.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{IUnknown, Interface, Ref, Result, implement, w};

use crate::audio::{Listener, Stream, receive};
use crate::devices;

/// How often to look whether Windows has switched to another output, and to try again.
const CHECK_EVERY: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sounds {
    Everything,
    /// One program, by its process number, together with the processes it has started.
    Program(u32),
}

/// Listens until `quit` is set. Nothing arrives while the PC is silent.
pub fn listen(sounds: Sounds, mut listener: Listener, quit: &AtomicBool) {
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
            let output = default_output();
            let stale = open.as_ref().is_some_and(|open| match sounds {
                Sounds::Everything => open.output != output,
                // This follows the program to any output by itself.
                Sounds::Program(_) => false,
            });
            if open.is_none() || stale {
                open = Loopback::open(sounds, output).ok();
            }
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

struct Loopback {
    stream: Stream,
    capture: IAudioCaptureClient,
    output: Option<String>,
}

impl Loopback {
    fn open(sounds: Sounds, output: Option<String>) -> Result<Self> {
        unsafe {
            let client = match sounds {
                Sounds::Everything => {
                    let devices: IMMDeviceEnumerator =
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                    devices
                        .GetDefaultAudioEndpoint(eRender, eConsole)?
                        .Activate(CLSCTX_ALL, None)?
                }
                Sounds::Program(id) => program_client(id)?,
            };
            let stream = Stream::new(client, AUDCLNT_STREAMFLAGS_LOOPBACK)?;
            let capture = stream.client.GetService()?;
            stream.client.Start()?;
            Ok(Self { stream, capture, output })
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

/// Asks for a sound source that has only this program in it. Needs Windows 10 version 2004.
unsafe fn program_client(id: u32) -> Result<IAudioClient> {
    let mut wanted = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        ..Default::default()
    };
    wanted.Anonymous.ProcessLoopbackParams = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
        TargetProcessId: id,
        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    };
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
