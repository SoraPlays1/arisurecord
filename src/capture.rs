//! Takes pictures of a whole screen or of one window.
//!
//! Windows sends a picture whenever something changes. The graphics card then fits it into the
//! video's size and turns it into NV12, which is what video encoders want.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{E_FAIL, HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, Result, factory};

use crate::audio::Event;
use crate::clock::{self, Pace};

/// Videos are never larger than this. It keeps files small enough to share.
const LARGEST: (u32, u32) = (2560, 1440);
/// Encoders refuse tiny pictures.
const SMALLEST: (u32, u32) = (320, 180);
/// How many pictures may wait for the encoder before new ones are left out. An encoder can take half
/// a second to open, and a clip should not lose its beginning to that.
const WAITING: usize = 40;
/// How much of that memory is kept once the encoder has caught up.
const KEPT: usize = 6;

/// What a clip shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Subject {
    /// Everything on the main screen, whichever that is in Windows.
    MainScreen,
    /// The game with everything around it, but without this app's menus.
    #[default]
    Viewer,
    /// A whole screen, by the name Windows gives it.
    Screen(String),
    Window(Window),
}

impl Subject {
    pub fn of_screen(device: &str) -> Self {
        let is_main = screens().first().is_some_and(|main| main.device == device);
        if is_main { Self::MainScreen } else { Self::Screen(device.into()) }
    }

    /// The same, but with the screen that is the main one now.
    pub fn now(&self) -> Self {
        match self {
            Self::MainScreen => {
                let main = screens().into_iter().next();
                main.map_or(Self::MainScreen, |main| Self::Screen(main.device))
            }
            other => other.clone(),
        }
    }

    /// The size of the video, if this is a screen.
    pub fn screen_size(&self) -> Option<(u32, u32)> {
        let Self::Screen(device) = self.now() else { return None };
        let area = screens().into_iter().find(|screen| screen.device == device)?.area;
        Some(video_size((area.width as u32, area.height as u32)))
    }
}

/// A window of another program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// Not saved, because Windows may give this number to another window next time.
    #[serde(skip)]
    pub handle: isize,
    pub title: String,
}

/// A screen that can be captured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    /// The name Windows gives it.
    pub device: String,
    /// The name people know it by.
    pub name: String,
    area: Area,
    handle: isize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    main: bool,
}

/// All screens, with the main one first.
pub fn screens() -> Vec<Screen> {
    unsafe extern "system" fn each(screen: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        unsafe {
            let found = &mut *(found.0 as *mut Vec<Screen>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of_val(&info) as u32;
            if GetMonitorInfoW(screen, (&raw mut info).cast::<MONITORINFO>()).as_bool() {
                let RECT { left, top, right, bottom } = info.monitorInfo.rcMonitor;
                const MAIN: u32 = 1;
                let main = info.monitorInfo.dwFlags & MAIN != 0;
                found.push(Screen {
                    device: text(&info.szDevice),
                    name: String::new(),
                    area: Area { left, top, width: right - left, height: bottom - top, main },
                    handle: screen.0 as isize,
                });
            }
        }
        true.into()
    }
    let mut screens: Vec<Screen> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut screens as isize));
    }
    screens.sort_by_key(|screen| (!screen.area.main, screen.area.left, screen.area.top));
    let areas: Vec<Area> = screens.iter().map(|screen| screen.area).collect();
    for (screen, name) in screens.iter_mut().zip(screen_names(&areas)) {
        screen.name = name;
    }
    screens
}

/// Names screens by where they stand, because the numbers in Windows mean little to most people.
fn screen_names(areas: &[Area]) -> Vec<String> {
    let Some(main) = areas.first() else { return Vec::new() };
    let side = |area: &Area| {
        let middle = |a: &Area| (a.left + a.width / 2, a.top + a.height / 2);
        let ((x, y), (main_x, main_y)) = (middle(area), middle(main));
        let (right, down) = (x - main_x, y - main_y);
        match right.abs() * main.height >= down.abs() * main.width {
            true if right < 0 => "Left screen",
            true => "Right screen",
            false if down < 0 => "Upper screen",
            false => "Lower screen",
        }
    };
    let sides: Vec<&str> = areas[1..].iter().map(side).collect();
    let mut names = vec![if areas.len() == 1 { "Whole screen" } else { "Main screen" }.to_owned()];
    for (i, side) in sides.iter().enumerate() {
        let before = sides[..i].iter().filter(|other| *other == side).count();
        names.push(if before == 0 { side.to_string() } else { format!("{side} {}", before + 1) });
    }
    names
}

/// The windows of other programs that are open now, with the one used last first.
pub fn windows() -> Vec<Window> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let found = unsafe { &mut *(found.0 as *mut Vec<Window>) };
        if is_worth_showing(window) {
            let title = title(window);
            if !title.is_empty() {
                found.push(Window { handle: window.0 as isize, title });
            }
        }
        true.into()
    }
    let mut found: Vec<Window> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut found as isize));
    }
    found
}

fn title(window: HWND) -> String {
    let mut title = [0; 512];
    let length = unsafe { GetWindowTextW(window, &mut title) };
    String::from_utf16_lossy(&title[..length.max(0) as usize]).trim().to_owned()
}

/// Whether people would call this a window. Many programs keep hidden ones for themselves.
fn is_worth_showing(window: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(window).as_bool()
            || GetWindow(window, GW_OWNER).is_ok_and(|owner| !owner.is_invalid())
            || GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
            || process(window) == std::process::id()
        {
            return false;
        }
        // Store apps that are asleep still count as visible.
        let mut cloaked = 0u32;
        let size = size_of_val(&cloaked) as u32;
        let known =
            DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size).is_ok();
        // The desktop itself is a window too.
        !(known && cloaked != 0) && class(window) != "Progman"
    }
}

fn class(window: HWND) -> String {
    let mut name = [0; 256];
    let length = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..length.max(0) as usize])
}

fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn process(window: HWND) -> u32 {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut id)) };
    id
}

/// The name Windows gives the screen that most of this app's own window is on.
pub fn screen_of(window: isize) -> Option<String> {
    let screen = unsafe { MonitorFromWindow(HWND(window as *mut _), MONITOR_DEFAULTTONEAREST) };
    screens().into_iter().find(|there| there.handle == screen.0 as isize).map(|there| there.device)
}

impl Window {
    fn hwnd(&self) -> HWND {
        HWND(self.handle as *mut _)
    }

    /// Windows does not draw minimised windows, so there is nothing to capture.
    pub fn is_minimised(&self) -> bool {
        unsafe { IsIconic(self.hwnd()).as_bool() }
    }

    /// The number of the process that the window belongs to.
    pub fn process(&self) -> u32 {
        // Windows puts a frame of its own around Store apps. The app is inside it.
        unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
            let found = unsafe { &mut *(found.0 as *mut u32) };
            let inner = process(window);
            if inner != 0 && inner != *found && class(window) == "Windows.UI.Core.CoreWindow" {
                *found = inner;
                return false.into();
            }
            true.into()
        }
        let mut id = process(self.hwnd());
        if class(self.hwnd()) == "ApplicationFrameWindow" {
            unsafe {
                let found = LPARAM(&raw mut id as isize);
                let _ = EnumChildWindows(Some(self.hwnd()), Some(each), found);
            }
        }
        id
    }
}

/// One picture as NV12: brightness for every pixel, then colour for every four.
pub struct Frame {
    pub size: (u32, u32),
    pub time: i64,
    pub data: Vec<u8>,
    home: Arc<Pool>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        let mut free = self.home.free.lock().unwrap();
        if free.iter().filter(|data| data.capacity() > 0).count() >= KEPT {
            self.data = Vec::new();
        }
        // The next picture takes the last one, which is therefore one with memory.
        free.push(std::mem::take(&mut self.data));
    }
}

/// Memory for pictures, used over and over. When all of it is taken, the encoder cannot keep up and
/// pictures have to be left out.
pub struct Pool {
    free: Mutex<Vec<Vec<u8>>>,
}

impl Default for Pool {
    fn default() -> Self {
        Self { free: Mutex::new(vec![Vec::new(); WAITING]) }
    }
}

impl Pool {
    pub fn frame(self: &Arc<Self>, size: (u32, u32), time: i64) -> Option<Frame> {
        let mut data = self.free.lock().unwrap().pop()?;
        data.clear();
        Some(Frame { size, time, data, home: self.clone() })
    }
}

/// What to do when a window changes its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A video keeps the shape it began with, so the picture gets black edges.
    Kept,
    /// The pictures get the new shape.
    Followed,
}

/// How a capture ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Asked,
    /// The window was closed, or the screen was unplugged.
    Gone,
}

/// Passes on pictures of a screen or a window until `quit` is set.
pub fn run(
    subject: &Subject,
    pool: &Arc<Pool>,
    shape: Shape,
    quit: &AtomicBool,
    mut deliver: impl FnMut(Frame),
) -> Result<End> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    // When the last thread that uses COM ends, Windows unloads the code that captures, even while
    // threads of its own still run in it. This keeps it loaded until the app closes.
    static KEEP_LOADED: Once = Once::new();
    KEEP_LOADED.call_once(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    let Some(item) = item(subject) else { return Ok(End::Gone) };
    let card = Card::open()?;
    let arrived = Arc::new(Event::new()?);

    let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let mut size = item.Size()?;
    let pictures =
        Direct3D11CaptureFramePool::CreateFreeThreaded(&card.for_capture, format, 3, size)?;
    let new = arrived.clone();
    pictures.FrameArrived(&TypedEventHandler::new(move |_, _| {
        new.set();
        Ok(())
    }))?;
    let session = pictures.CreateCaptureSession(&item)?;
    // Windows 10 always draws a yellow line around what is captured. Windows 11 can leave it out.
    let _ = session.SetIsBorderRequired(false);
    // Newer versions of Windows 11 leave 16 ms between pictures. That is one refresh too many for most
    // screens, so a quarter of the pictures of a game would be missing.
    let _ = session.SetMinUpdateInterval(TimeSpan { duration: clock::SECOND / 1000 });
    session.StartCapture()?;

    let mut pace = Pace::default();
    let mut next_check = clock::now();
    let mut fitter: Option<Fitter> = None;
    let mut newest: Option<Direct3D11CaptureFrame> = None;
    let end = loop {
        if quit.load(Ordering::Acquire) {
            break End::Asked;
        }
        // Windows tells only threads that have a message loop when something was closed.
        if clock::now() >= next_check {
            next_check = clock::now() + clock::SECOND / 4;
            if !exists(subject) {
                break End::Gone;
            }
        }
        let wait = match &newest {
            Some(_) => (pace.due() - clock::now()).clamp(0, clock::SECOND / 20),
            None => clock::SECOND / 20,
        };
        // Rounded up, or this would spin through the last millisecond.
        let wait = Duration::from_nanos(wait as u64 * 100).as_millis() as u32 + 1;
        unsafe { WaitForSingleObject(arrived.0, wait) };
        while let Ok(frame) = pictures.TryGetNextFrame() {
            newest = Some(frame);
        }
        let now = clock::now();
        let Some(frame) = newest.take_if(|_| pace.is_due(now)) else { continue };
        pace.take(now);

        let shown = frame.ContentSize()?;
        if shown.Width < 1 || shown.Height < 1 {
            continue;
        }
        let input = (shown.Width as u32, shown.Height as u32);
        let output = match &fitter {
            Some(fitter) if shape == Shape::Kept => fitter.output,
            _ => video_size(input),
        };
        if fitter.as_ref().is_none_or(|fitter| fitter.input != input) {
            fitter = Some(Fitter::new(&card, input, output)?);
        }
        let time = frame.SystemRelativeTime()?.duration;
        if let (Some(fitter), Some(mut picture)) = (&fitter, pool.frame(output, time)) {
            let texture: ID3D11Texture2D =
                unsafe { frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
            fitter.read(&card, &texture, &mut picture.data)?;
            deliver(picture);
        }
        drop(frame);
        if shown != size {
            size = shown;
            pictures.Recreate(&card.for_capture, format, 3, size)?;
        }
    };
    let _ = session.Close();
    let _ = pictures.Close();
    Ok(end)
}

fn exists(subject: &Subject) -> bool {
    match subject {
        Subject::Viewer | Subject::MainScreen => true,
        Subject::Screen(device) => screens().iter().any(|screen| screen.device == *device),
        Subject::Window(window) => unsafe { IsWindow(Some(window.hwnd())).as_bool() },
    }
}

/// What Windows calls the thing to capture, or nothing if it no longer exists.
fn item(subject: &Subject) -> Option<GraphicsCaptureItem> {
    unsafe {
        let make = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
        match subject {
            Subject::Viewer => None,
            Subject::MainScreen | Subject::Screen(_) => {
                let mut screens = screens().into_iter();
                let screen = match subject {
                    Subject::Screen(device) => screens.find(|screen| screen.device == *device)?,
                    _ => screens.next()?,
                };
                make.CreateForMonitor(HMONITOR(screen.handle as *mut _)).ok()
            }
            Subject::Window(window) => make.CreateForWindow(window.hwnd()).ok(),
        }
    }
}

/// The size of the video for a picture of this size. Encoders need even numbers.
pub fn video_size((width, height): (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let shrink = (f64::from(LARGEST.0) / w).min(f64::from(LARGEST.1) / h).min(1.0);
    let grow = (f64::from(SMALLEST.0) / w).max(f64::from(SMALLEST.1) / h).max(1.0);
    let scale = if shrink < 1.0 { shrink } else { grow };
    let even = |length: f64, smallest: u32, largest: u32| {
        ((length * scale / 2.0).round() as u32 * 2).clamp(smallest, largest)
    };
    // A long thin window is fitted into this with black edges.
    (even(w, SMALLEST.0, LARGEST.0), even(h, SMALLEST.1, LARGEST.1))
}

/// Direct3D on the graphics card, as this needs it.
struct Card {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video: ID3D11VideoContext1,
    for_capture: IDirect3DDevice,
}

impl Card {
    fn open() -> Result<Self> {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let (device, context) = (device.ok_or(E_FAIL)?, context.ok_or(E_FAIL)?);
            let for_capture =
                CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            Ok(Self {
                video_device: device.cast()?,
                video: context.cast()?,
                device,
                context,
                for_capture,
            })
        }
    }
}

/// Fits pictures of one size into the video's size, and turns them into NV12.
struct Fitter {
    input: (u32, u32),
    output: (u32, u32),
    shapes: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    target: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
    /// A copy that normal memory can read.
    copy: ID3D11Texture2D,
}

impl Fitter {
    fn new(card: &Card, input: (u32, u32), output: (u32, u32)) -> Result<Self> {
        let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        unsafe {
            let shapes = card.video_device.CreateVideoProcessorEnumerator(&content)?;
            let processor = card.video_device.CreateVideoProcessor(&shapes, 0)?;
            let video = &card.video;
            let (from, to) = (fill(input), fit(input, output));
            video.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            video.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&from));
            video.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&to));
            video.VideoProcessorSetOutputTargetRect(&processor, true, Some(&fill(output)));
            let full = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
            video.VideoProcessorSetStreamColorSpace1(&processor, 0, full);
            let hd = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
            video.VideoProcessorSetOutputColorSpace1(&processor, hd);
            // Black, as this kind of video has it. Without this the edges would be darker than black.
            let gray = 128.0 / 255.0;
            let mut edges = D3D11_VIDEO_COLOR::default();
            edges.Anonymous.YCbCr =
                D3D11_VIDEO_COLOR_YCbCrA { Y: 16.0 / 255.0, Cb: gray, Cr: gray, A: 1.0 };
            video.VideoProcessorSetOutputBackgroundColor(&processor, true, &edges);

            let mut texture = D3D11_TEXTURE2D_DESC {
                Width: output.0,
                Height: output.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut target = None;
            card.device.CreateTexture2D(&texture, None, Some(&mut target))?;
            let target = target.ok_or(E_FAIL)?;
            texture.Usage = D3D11_USAGE_STAGING;
            texture.BindFlags = 0;
            texture.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy = None;
            card.device.CreateTexture2D(&texture, None, Some(&mut copy))?;

            let whole = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut view = None;
            card.video_device.CreateVideoProcessorOutputView(
                &target,
                &shapes,
                &whole,
                Some(&mut view),
            )?;
            Ok(Self {
                input,
                output,
                shapes,
                processor,
                target,
                view: view.ok_or(E_FAIL)?,
                copy: copy.ok_or(E_FAIL)?,
            })
        }
    }

    /// Converts `picture` and puts the result in `out`.
    fn read(&self, card: &Card, picture: &ID3D11Texture2D, out: &mut Vec<u8>) -> Result<()> {
        unsafe {
            let whole = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut input = None;
            card.video_device.CreateVideoProcessorInputView(
                picture,
                &self.shapes,
                &whole,
                Some(&mut input),
            )?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(input),
                ..Default::default()
            };
            let result = card.video.VideoProcessorBlt(
                &self.processor,
                &self.view,
                0,
                std::slice::from_ref(&stream),
            );
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            result?;

            card.context.CopyResource(&self.copy, &self.target);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            card.context.Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let (width, rows) = (self.output.0 as usize, self.output.1 as usize * 3 / 2);
            for row in 0..rows {
                let start = map.pData.cast::<u8>().add(row * map.RowPitch as usize);
                out.extend_from_slice(std::slice::from_raw_parts(start, width));
            }
            card.context.Unmap(&self.copy, 0);
        }
        Ok(())
    }
}

fn fill((width, height): (u32, u32)) -> RECT {
    RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }
}

/// The largest centred area in `output` with the shape of `input`.
fn fit(input: (u32, u32), output: (u32, u32)) -> RECT {
    let (w, h) = (f64::from(input.0), f64::from(input.1));
    let scale = (f64::from(output.0) / w).min(f64::from(output.1) / h);
    // Even edges, because colour has half the detail.
    let even = |length: f64| (length * scale / 2.0).round() as i32 * 2;
    let (width, height) = (even(w).max(2), even(h).max(2));
    let left = (output.0 as i32 - width) / 4 * 2;
    let top = (output.1 as i32 - height) / 4 * 2;
    RECT { left, top, right: left + width, bottom: top + height }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window that nobody sees, because it is far away from every screen.
    fn open_window(close: std::sync::mpsc::Receiver<()>) -> Window {
        let (opened, window) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                None,
                WS_POPUP | WS_VISIBLE,
                -9000,
                0,
                640,
                360,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            opened.send(hwnd.0 as isize).unwrap();
            let mut message = MSG::default();
            while close.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            DestroyWindow(hwnd).unwrap();
        });
        Window { handle: window.recv().unwrap(), title: "Test".into() }
    }

    #[test]
    fn a_window_is_captured_until_it_closes() {
        let (close, closed) = std::sync::mpsc::channel();
        let began = clock::now();
        let subject = Subject::Window(open_window(closed));
        let (pool, quit) = (Arc::new(Pool::default()), AtomicBool::new(false));
        let mut pictures = 0;
        let end = run(&subject, &pool, Shape::Kept, &quit, |frame| {
            assert_eq!(frame.size, (640, 360));
            assert_eq!(frame.data.len(), crate::encoder::nv12_length(640, 360));
            // Windows may give the time at which the picture is about to be shown. On a busy PC the
            // first one takes a while to get here, but it still has the time at which it was taken.
            let taken = began..clock::now() + clock::SECOND / 10;
            assert!(taken.contains(&frame.time), "picture {pictures}: {} in {taken:?}", frame.time);
            pictures += 1;
            let _ = close.send(());
        });
        assert_eq!(end.unwrap(), End::Gone);
        assert!(pictures > 0);
        assert!(clock::now() - began < 3 * clock::SECOND);
    }

    #[test]
    fn colours_and_edges_are_right() {
        // Red as in the test for the card's own pictures, on the left. White on the right.
        let input = (200, 100);
        let pixels: Vec<u8> = (0..input.0 * input.1)
            .flat_map(|i| if i % input.0 < 100 { [18, 0, 230, 255] } else { [255; 4] })
            .collect();
        let card = Card::open().unwrap();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: input.0,
            Height: input.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            // What Windows gives its own pictures of windows.
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            ..Default::default()
        };
        let content = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: input.0 * 4,
            ..Default::default()
        };
        let mut texture = None;
        unsafe { card.device.CreateTexture2D(&desc, Some(&content), Some(&mut texture)) }.unwrap();
        let texture = texture.unwrap();
        // A window that became narrower than its video.
        let output = (640, 180);
        let fitter = Fitter::new(&card, input, output).unwrap();
        let mut data = Vec::new();
        fitter.read(&card, &texture, &mut data).unwrap();
        let at = |x: usize, y: usize| {
            let row = output.0 as usize;
            let color = row * output.1 as usize + y / 2 * row + x / 2 * 2;
            [data[y * row + x], data[color], data[color + 1]]
        };
        let near = |actual: [u8; 3], expected: [u8; 3]| {
            let close = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2);
            assert!(close, "got {actual:?}, expected {expected:?}");
        };
        near(at(100, 90), [16, 128, 128]);
        near(at(200, 90), [59, 113, 228]);
        near(at(420, 90), [235, 128, 128]);
        near(at(600, 90), [16, 128, 128]);
    }

    #[test]
    fn videos_have_sizes_that_encoders_accept() {
        assert_eq!(video_size((1920, 1080)), (1920, 1080));
        assert_eq!(video_size((3840, 2160)), (2560, 1440));
        assert_eq!(video_size((3440, 1440)), (2560, 1072));
        assert_eq!(video_size((1283, 721)), (1284, 722));
        assert_eq!(video_size((1080, 1920)), (810, 1440));
        assert_eq!(video_size((160, 90)), (320, 180));
        for size in [(1, 1), (40, 3000), (9000, 30), (333, 17)] {
            let (width, height) = video_size(size);
            assert!(width % 2 == 0 && height % 2 == 0, "{size:?}");
            assert!((320..=2560).contains(&width) && (180..=1440).contains(&height), "{size:?}");
        }
    }

    #[test]
    fn changed_windows_keep_their_shape() {
        let edges = |rect: RECT| (rect.left, rect.top, rect.right, rect.bottom);
        assert_eq!(edges(fit((1920, 1080), (1920, 1080))), (0, 0, 1920, 1080));
        assert_eq!(edges(fit((1000, 1000), (1920, 1080))), (420, 0, 1500, 1080));
        assert_eq!(edges(fit((1920, 540), (1920, 1080))), (0, 270, 1920, 810));
        assert_eq!(edges(fit((9000, 1), (320, 180))).3 - edges(fit((9000, 1), (320, 180))).1, 2);
    }

    #[test]
    fn screens_are_named_by_where_they_stand() {
        let area = |left, top, main| Area { left, top, width: 1920, height: 1080, main };
        let main = area(0, 0, true);
        assert_eq!(screen_names(&[main]), ["Whole screen"]);
        assert_eq!(screen_names(&[main, area(1920, 200, false)]), ["Main screen", "Right screen"]);
        let many = [
            main,
            area(-3840, 0, false),
            area(-1920, 0, false),
            area(0, -1080, false),
            area(100, 1080, false),
        ];
        let names = ["Main screen", "Left screen", "Left screen 2", "Upper screen", "Lower screen"];
        assert_eq!(screen_names(&many), names);
        assert!(screen_names(&[]).is_empty());
    }

    #[test]
    fn windows_here_can_be_listed() {
        let screens = screens();
        println!("{screens:?}");
        assert!(screens.iter().all(|screen| !screen.name.is_empty() && screen.handle != 0));
        for window in windows() {
            println!("{} ({})", window.title, window.process());
            assert!(window.process() != std::process::id());
        }
    }
}
