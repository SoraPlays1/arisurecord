//! Receives pictures that other programs share through Spout2, such as VTube Studio's model.
//!
//! A sender keeps its picture in a texture on the graphics card and describes it in a small block of
//! shared memory that carries the sender's name. Another block lists the names of all senders. The
//! layout of both comes from the Spout2 source, `SpoutSenderNames.h`.
//!
//! Pictures are copied through normal memory. That costs a little time, but it works whichever
//! graphics card the sender uses.

use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE, HMODULE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIKeyedMutex};
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::{
    MUTEX_MODIFY_STATE, OpenMutexW, OpenSemaphoreW, ReleaseMutex, ReleaseSemaphore,
    SEMAPHORE_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
};
use windows::core::{HSTRING, Interface, PCSTR, Result};

/// The name VTube Studio uses. A second window of it adds a number.
pub const VTUBE_STUDIO: &str = "VTubeStudioSpout";

const NAME_LENGTH: usize = 256;
const DETAILS_LENGTH: usize = 280;
/// How often to look for a new picture, when the sender counts them.
const LOOK_EVERY: Duration = Duration::from_millis(5);
/// How often to copy the picture when the sender does not count them, as with VTube Studio.
const COPY_EVERY: Duration = Duration::from_millis(16);
/// How often to check that the sender is still there and has not changed its size.
const CHECK_EVERY: Duration = Duration::from_millis(500);
/// The longest wait for a sender that is drawing. Spout2 itself uses this value.
const WAIT_MS: u32 = 67;

/// One picture. Its colours are already multiplied by how solid each pixel is.
#[derive(Default)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Four bytes for each pixel, with no gaps between rows.
    pub data: Vec<u8>,
    /// Whether the bytes are blue, green, red, alpha instead of red first.
    pub blue_first: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The sender is not running, or Spout2 is off in it.
    Waiting,
    Live,
    /// The sender is there, but its picture cannot be read.
    Unreadable,
}

struct Shared {
    phase: Mutex<Phase>,
    latest: Mutex<Option<Frame>>,
    spare: Mutex<Option<Frame>>,
    quit: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// Keeps receiving from one sender, and finds it again when it restarts.
pub struct Receiver {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Receiver {
    pub fn start(sender: String, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            phase: Mutex::new(Phase::Waiting),
            latest: Mutex::default(),
            spare: Mutex::default(),
            quit: AtomicBool::new(false),
            wake: Box::new(wake),
        });
        let for_thread = shared.clone();
        let thread = thread::Builder::new()
            .name("spout".into())
            .spawn(move || receive(&sender, &for_thread))
            .expect("Windows could not start a thread");
        Self { shared, thread: Some(thread) }
    }

    pub fn phase(&self) -> Phase {
        *self.shared.phase.lock().unwrap()
    }

    /// The newest picture, if there is one that has not been taken yet.
    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.latest.lock().unwrap().take()
    }

    /// Hands back a picture's memory for reuse.
    pub fn recycle(&self, frame: Frame) {
        *self.shared.spare.lock().unwrap() = Some(frame);
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The names of the programs that are sharing a picture now.
pub fn senders() -> Vec<String> {
    let Some(list) = read_shared("SpoutSenderNames", None) else { return Vec::new() };
    names(&list).into_iter().filter(|name| Details::of(name).is_some()).collect()
}

fn names(list: &[u8]) -> Vec<String> {
    list.as_chunks::<NAME_LENGTH>()
        .0
        .iter()
        .map(|name| name.split(|&byte| byte == 0).next().unwrap_or_default())
        .take_while(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// Where a sender keeps its picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Details {
    texture: u32,
    width: u32,
    height: u32,
}

impl Details {
    fn of(sender: &str) -> Option<Self> {
        Self::parse(&read_shared(sender, Some(DETAILS_LENGTH))?)
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let number = |i: usize| {
            bytes.get(i * 4..i * 4 + 4).map(|b| u32::from_ne_bytes(b.try_into().unwrap()))
        };
        let details = Self { texture: number(0)?, width: number(1)?, height: number(2)? };
        (details.texture != 0 && details.width > 0 && details.height > 0).then_some(details)
    }
}

/// Copies a block of shared memory. It is not kept open, because that would keep it alive after its
/// owner has gone.
fn read_shared(name: &str, length: Option<usize>) -> Option<Vec<u8>> {
    let name = CString::new(name).ok()?;
    unsafe {
        let block = OpenFileMappingA(FILE_MAP_READ.0, false, PCSTR(name.as_ptr().cast())).ok()?;
        let view = MapViewOfFile(block, FILE_MAP_READ, 0, 0, 0);
        let bytes = (!view.Value.is_null()).then(|| {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            VirtualQuery(Some(view.Value), &mut info, size_of_val(&info));
            let length = length.unwrap_or(info.RegionSize).min(info.RegionSize);
            std::slice::from_raw_parts(view.Value.cast::<u8>(), length).to_vec()
        });
        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(block);
        bytes
    }
}

fn receive(sender: &str, shared: &Shared) {
    let set_phase = |phase| {
        let changed = std::mem::replace(&mut *shared.phase.lock().unwrap(), phase) != phase;
        if changed {
            (shared.wake)();
        }
    };
    let mut link: Option<Link> = None;
    let mut check_at = Instant::now();
    while !shared.quit.load(Ordering::Acquire) {
        let started = Instant::now();
        if started >= check_at {
            check_at = Instant::now() + CHECK_EVERY;
            let details = Details::of(sender);
            if link.as_ref().map(|link| link.details) != details {
                link = None;
                match details.map(|details| Link::open(sender, details)) {
                    None => set_phase(Phase::Waiting),
                    Some(Ok(new)) => link = Some(new),
                    Some(Err(_)) => set_phase(Phase::Unreadable),
                }
            }
        }
        if let Some(open) = &mut link {
            let mut frame = shared.spare.lock().unwrap().take().unwrap_or_default();
            match open.read(&mut frame) {
                Ok(true) => {
                    let missed = shared.latest.lock().unwrap().replace(frame);
                    if missed.is_some() {
                        *shared.spare.lock().unwrap() = missed;
                    }
                    set_phase(Phase::Live);
                    (shared.wake)();
                }
                Ok(false) => *shared.spare.lock().unwrap() = Some(frame),
                Err(_) => {
                    link = None;
                    set_phase(Phase::Unreadable);
                }
            }
        }
        thread::sleep(match &link {
            Some(link) if link.counter.is_some() => LOOK_EVERY,
            // Copying takes time too, but a slow PC should still get a rest.
            Some(_) => COPY_EVERY.saturating_sub(started.elapsed()).max(LOOK_EVERY),
            None => Duration::from_millis(50),
        });
    }
}

/// An open connection to a sender's picture.
struct Link {
    details: Details,
    context: ID3D11DeviceContext,
    shared: ID3D11Texture2D,
    /// A copy that normal memory can read.
    copy: ID3D11Texture2D,
    keyed: Option<IDXGIKeyedMutex>,
    mutex: Option<Named>,
    /// Counts the sender's pictures. Older senders have none, and then every look is a new picture.
    counter: Option<Named>,
    seen: Option<i32>,
    blue_first: bool,
    solid: bool,
}

/// A mutex or semaphore that the sender made.
struct Named(HANDLE);

impl Drop for Named {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Link {
    fn open(sender: &str, details: Details) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            // The picture can only be opened on the graphics card it lives on.
            (0..)
                .map_while(|i| factory.EnumAdapters1(i).ok())
                .find_map(|adapter| {
                    let (mut device, mut context) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                    .ok()?;
                    Self::open_on(&device?, context?, sender, details).ok()
                })
                .ok_or(E_FAIL.into())
        }
    }

    unsafe fn open_on(
        device: &ID3D11Device,
        context: ID3D11DeviceContext,
        sender: &str,
        details: Details,
    ) -> Result<Self> {
        unsafe {
            // Windows keeps these handles in 32 bits and extends them with their sign.
            let handle = HANDLE(details.texture as i32 as isize as *mut _);
            let mut shared: Option<ID3D11Texture2D> = None;
            device.OpenSharedResource(handle, &mut shared)?;
            let shared = shared.ok_or(E_FAIL)?;

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            shared.GetDesc(&mut desc);
            let (blue_first, solid) = match desc.Format {
                DXGI_FORMAT_B8G8R8A8_UNORM
                | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                | DXGI_FORMAT_B8G8R8A8_TYPELESS => (true, false),
                DXGI_FORMAT_B8G8R8X8_UNORM => (true, true),
                DXGI_FORMAT_R8G8B8A8_UNORM
                | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                | DXGI_FORMAT_R8G8B8A8_TYPELESS => (false, false),
                _ => return Err(E_FAIL.into()),
            };
            let is_keyed = desc.MiscFlags & D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32 != 0;
            desc.MipLevels = 1;
            desc.ArraySize = 1;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut copy = None;
            device.CreateTexture2D(&desc, None, Some(&mut copy))?;

            let named = |ending: &str| HSTRING::from(format!("{sender}{ending}"));
            let rights = SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE;
            let mutex = OpenMutexW(rights, false, &named("_SpoutAccessMutex")).ok();
            let rights = SYNCHRONIZATION_SYNCHRONIZE | SEMAPHORE_MODIFY_STATE;
            let counter = OpenSemaphoreW(rights, false, &named("_Count_Semaphore")).ok();
            Ok(Self {
                details,
                context,
                keyed: if is_keyed { shared.cast().ok() } else { None },
                shared,
                copy: copy.ok_or(E_FAIL)?,
                mutex: mutex.map(Named),
                counter: counter.map(Named),
                seen: None,
                blue_first,
                solid,
            })
        }
    }

    /// Copies the sender's picture into `frame`. Returns false if there is no new one.
    fn read(&mut self, frame: &mut Frame) -> Result<bool> {
        let count = self.count();
        if count.is_some() && count == self.seen {
            return Ok(false);
        }
        unsafe {
            if !self.lock() {
                return Ok(false);
            }
            self.context.CopySubresourceRegion(&self.copy, 0, 0, 0, 0, &self.shared, 0, None);
            self.context.Flush();
            self.unlock();
            self.seen = count;

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            self.copy.GetDesc(&mut desc);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            frame.width = desc.Width;
            frame.height = desc.Height;
            frame.blue_first = self.blue_first;
            frame.data.clear();
            for y in 0..desc.Height as usize {
                let row = map.pData.cast::<u8>().add(y * map.RowPitch as usize);
                frame
                    .data
                    .extend_from_slice(std::slice::from_raw_parts(row, desc.Width as usize * 4));
            }
            self.context.Unmap(&self.copy, 0);
        }
        if self.solid {
            frame.data.iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
        } else {
            remove_background(&mut frame.data);
        }
        Ok(true)
    }

    /// How many pictures the sender has made. Reading a semaphore means taking one and putting it back.
    fn count(&self) -> Option<i32> {
        let counter = self.counter.as_ref()?;
        let mut before = 0;
        unsafe {
            if WaitForSingleObject(counter.0, 0) != WAIT_OBJECT_0 {
                return None;
            }
            ReleaseSemaphore(counter.0, 1, Some(&mut before)).ok()?;
        }
        Some(before)
    }

    unsafe fn lock(&self) -> bool {
        unsafe {
            if let Some(keyed) = &self.keyed {
                // A timeout is not an error in Windows' eyes, so the exact code has to be checked.
                let acquire = Interface::vtable(keyed).AcquireSync;
                return acquire(Interface::as_raw(keyed), 0, WAIT_MS).0 == 0;
            }
            let Some(mutex) = &self.mutex else { return true };
            WaitForSingleObject(mutex.0, WAIT_MS) == WAIT_OBJECT_0
        }
    }

    unsafe fn unlock(&self) {
        unsafe {
            if let Some(keyed) = &self.keyed {
                let _ = keyed.ReleaseSync(0);
            } else if let Some(mutex) = &self.mutex {
                let _ = ReleaseMutex(mutex.0);
            }
        }
    }
}

/// Takes out the colour that a sender leaves behind its model.
///
/// VTube Studio marks its background as see-through, but still sends the background's colour, and
/// mixes it into the model's soft edges. Drawn as it is, that colour would shine over the game. Each
/// pixel holds as much of it as the pixel is see-through, so exactly that share comes off.
fn remove_background(pixels: &mut [u8]) {
    let Some(background) = background(pixels) else { return };
    // Worked out once for every alpha, because there are millions of pixels. The background's own
    // alpha is 0, so nothing comes off the alpha of a pixel.
    let shares: [[u8; 4]; 256] = std::array::from_fn(|alpha| {
        background.map(|byte| ((usize::from(byte) * (255 - alpha) + 127) / 255) as u8)
    });
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let share = shares[usize::from(pixel[3])];
        *pixel = std::array::from_fn(|i| pixel[i].saturating_sub(share[i]));
    }
}

/// What most of the see-through pixels look like, unless that is black or they differ too much.
fn background(pixels: &[u8]) -> Option<[u8; 4]> {
    /// A small share of the pixels is enough. An odd step does not follow a single column.
    const STEP: usize = 61;
    let see_through = || pixels.as_chunks::<4>().0.iter().step_by(STEP).filter(|p| p[3] == 0);
    // The only colour that can outnumber all others together is the one left over when every pixel
    // is crossed out against a pixel of another colour.
    let (mut left, mut lead) = ([0; 4], 0);
    for &pixel in see_through() {
        if lead == 0 {
            left = pixel;
        }
        if pixel == left { lead += 1 } else { lead -= 1 }
    }
    let same = see_through().filter(|&&pixel| pixel == left).count();
    (left != [0; 4] && same * 2 > see_through().count()).then_some(left)
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Dxgi::IDXGIResource;
    use windows::Win32::System::Threading::{CreateMutexA, CreateSemaphoreA};

    use super::*;

    /// Shares a picture the way Spout2 does. It is left out of the public list of senders.
    struct Sender {
        _device: ID3D11Device,
        context: ID3D11DeviceContext,
        texture: ID3D11Texture2D,
        block: HANDLE,
        _mutex: Named,
        counter: Named,
        size: u32,
    }

    impl Sender {
        fn new(name: &str, size: u32, format: DXGI_FORMAT) -> Self {
            unsafe {
                let (mut device, mut context) = (None, None);
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .unwrap();
                let device: ID3D11Device = device.unwrap();
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: size,
                    Height: size,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
                };
                let mut texture = None;
                device.CreateTexture2D(&desc, None, Some(&mut texture)).unwrap();
                let texture: ID3D11Texture2D = texture.unwrap();
                let handle = texture.cast::<IDXGIResource>().unwrap().GetSharedHandle().unwrap();

                let c_name = |ending: &str| CString::new(format!("{name}{ending}")).unwrap();
                let text = |name: &CString| PCSTR(name.as_ptr().cast());
                let block = CreateFileMappingA(
                    INVALID_HANDLE_VALUE,
                    None,
                    PAGE_READWRITE,
                    0,
                    DETAILS_LENGTH as u32,
                    text(&c_name("")),
                )
                .unwrap();
                let view = MapViewOfFile(block, FILE_MAP_ALL_ACCESS, 0, 0, 0);
                let numbers = [handle.0 as usize as u32, size, size, format.0 as u32];
                view.Value.cast::<[u32; 4]>().write(numbers);
                UnmapViewOfFile(view).unwrap();

                let mutex = CreateMutexA(None, false, text(&c_name("_SpoutAccessMutex"))).unwrap();
                let counter =
                    CreateSemaphoreA(None, 1, i32::MAX, text(&c_name("_Count_Semaphore"))).unwrap();
                Self {
                    _device: device,
                    context: context.unwrap(),
                    texture,
                    block,
                    _mutex: Named(mutex),
                    counter: Named(counter),
                    size,
                }
            }
        }

        fn send(&self, pixel: [u8; 4]) {
            let data = pixel.repeat((self.size * self.size) as usize);
            unsafe {
                self.context.UpdateSubresource(
                    &self.texture,
                    0,
                    None,
                    data.as_ptr().cast(),
                    self.size * 4,
                    0,
                );
                self.context.Flush();
                ReleaseSemaphore(self.counter.0, 1, None).unwrap();
            }
        }
    }

    impl Drop for Sender {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.block);
            }
        }
    }

    fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(found) = look() {
                return found;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "never saw {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn receives_see_through_pictures_and_survives_a_restart() {
        let name = format!("ArisurecordTest{}", std::process::id());
        let receiver = Receiver::start(name.clone(), || ());
        assert_eq!(receiver.phase(), Phase::Waiting);
        // A real program never stops sending. When the graphics card is busy, a single picture may
        // be announced before it is there, and then the one before it is received again.
        let picture = |sender: &Sender, sent: [u8; 4], pixel: [u8; 4]| {
            wait_for("the picture", || {
                sender.send(sent);
                let frame = receiver.take_frame()?;
                (frame.width == sender.size && frame.data[..4] == pixel).then_some(frame)
            })
        };

        // Half see-through red, as blue, green, red, alpha.
        let sender = Sender::new(&name, 64, DXGI_FORMAT_B8G8R8A8_UNORM);
        let frame = picture(&sender, [0, 0, 128, 128], [0, 0, 128, 128]);
        assert!(frame.blue_first);
        assert_eq!(frame.data.len(), 64 * 64 * 4);
        assert_eq!(receiver.phase(), Phase::Live);
        picture(&sender, [9, 8, 7, 255], [9, 8, 7, 255]);
        // A see-through background, with the purple that it still carries.
        picture(&sender, [211, 139, 186, 0], [0, 0, 0, 0]);

        drop(sender);
        wait_for("the sender leaving", || (receiver.phase() == Phase::Waiting).then_some(()));

        // It comes back with another size and byte order.
        let sender = Sender::new(&name, 32, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert!(!picture(&sender, [200, 100, 50, 255], [200, 100, 50, 255]).blue_first);
    }

    /// The background and the soft edge are pixels that VTube Studio really sent.
    #[test]
    fn a_coloured_background_leaves_only_the_model() {
        let purple = [186, 139, 211, 0];
        let model = [[126, 98, 145, 103], [185, 138, 210, 1], [255, 254, 253, 255]];
        let mut pixels = [purple.repeat(2000), model.concat()].concat();
        remove_background(&mut pixels);
        let (background, model) = pixels.split_at(2000 * 4);
        assert!(background.iter().all(|&byte| byte == 0));
        assert_eq!(model, [15, 15, 19, 103, 0, 0, 0, 1, 255, 254, 253, 255]);
    }

    #[test]
    fn pictures_without_a_background_colour_stay_the_same() {
        // Light around a model on black, a solid picture, and see-through pixels of every colour.
        let glow = [[0, 0, 0, 0].repeat(2000), [90, 60, 30, 0].repeat(1000)].concat();
        let solid = [186, 139, 211, 255].repeat(2000);
        let many =
            (0..2000 * 4).map(|i| if i % 4 == 3 { 0 } else { (i / 4 % 251) as u8 }).collect();
        for pixels in [glow, solid, many] {
            let mut after = pixels.clone();
            remove_background(&mut after);
            assert!(after == pixels);
        }
    }

    #[test]
    fn nothing_new_means_no_new_picture() {
        let name = format!("ArisurecordStill{}", std::process::id());
        let sender = Sender::new(&name, 16, DXGI_FORMAT_B8G8R8A8_UNORM);
        sender.send([1, 2, 3, 4]);
        let receiver = Receiver::start(name, || ());
        wait_for("the picture", || receiver.take_frame());
        thread::sleep(Duration::from_millis(100));
        assert!(receiver.take_frame().is_none());
    }

    #[test]
    fn reads_the_list_of_senders() {
        let mut list = vec![0; NAME_LENGTH * 4];
        list[..3].copy_from_slice(b"OBS");
        list[NAME_LENGTH..NAME_LENGTH + VTUBE_STUDIO.len()]
            .copy_from_slice(VTUBE_STUDIO.as_bytes());
        assert_eq!(names(&list), ["OBS", VTUBE_STUDIO]);
    }

    #[test]
    fn broken_details_are_ignored() {
        let details = |numbers: [u32; 3]| {
            Details::parse(&numbers.iter().flat_map(|n| n.to_ne_bytes()).collect::<Vec<_>>())
        };
        assert!(details([5, 1920, 1080]).is_some());
        assert!(details([0, 1920, 1080]).is_none());
        assert!(details([5, 0, 1080]).is_none());
        assert!(Details::parse(&[1, 2, 3]).is_none());
    }
}
