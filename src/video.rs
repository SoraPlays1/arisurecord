//! Reads the picture from the card and keeps trying when it goes away. In place of the card it can
//! also show a screen or a window of another program.
//!
//! One control thread opens, watches and reopens the card. Windows delivers each picture to a
//! callback on its own thread, which copies it and wakes the window. A screen or a window has a
//! thread that captures it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::core::{GUID, HRESULT, HSTRING, Interface, Ref, Result, implement};

use crate::capture::{self, End, Frame, Pool, Shape, Subject};
use crate::devices::{self, Card, SavedCard, Sound};
use crate::exhibit::Exhibit;
use crate::modes::{Mode, PixelFormat, best_mode};

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const RETRY_EVERY: Duration = Duration::from_secs(1);
/// A card that sends nothing for this long is treated as having no picture.
const STALL_AFTER: Duration = Duration::from_secs(2);
/// How long a stalled card may stay silent before it is closed and opened again.
const REOPEN_STALLED_AFTER: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Yuy2,
    Nv12,
}

/// How the card encodes colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub bt709: bool,
    pub full_range: bool,
}

impl Color {
    /// Works out the encoding from what Windows reports, which is not always true.
    ///
    /// Cards often leave the USB default of BT.601 in place while passing on HD video, which is
    /// BT.709, and then reds look wrong. Full range means the picture came from JPEG, where BT.601
    /// really is the standard.
    fn read(matrix: Option<u32>, range: Option<u32>, height: usize) -> Self {
        let full_range = range == Some(MFNominalRange_0_255.0 as u32);
        let says_601 = matrix == Some(MFVideoTransferMatrix_BT601.0 as u32);
        let says_709 = matrix == Some(MFVideoTransferMatrix_BT709.0 as u32);
        let bt709 = says_709 || (height >= 720 && !(says_601 && full_range));
        Self { bt709, full_range }
    }
}

/// One picture, with no gaps between its rows.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub color: Color,
    pub data: Vec<u8>,
    pub arrived: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// First run, and it is not clear which device is the card.
    NoCardChosen,
    Unplugged,
    InUse,
    NotAllowed,
    /// The card is open but sends nothing.
    NoPicture,
    /// The window or the screen to show is not there.
    Gone,
    /// The window to show is minimised.
    Minimised,
    Other(HRESULT),
}

impl Problem {
    fn from_error(code: HRESULT) -> Self {
        const ACCESS_DENIED: u32 = 0x8007_0005;
        const BUSY: u32 = 0x8007_00AA;
        const SHARING_VIOLATION: u32 = 0x8007_0020;
        const NOT_CONNECTED: u32 = 0x8007_048F;
        const NO_SUCH_DEVICE: u32 = 0x8007_01B1;
        const FILE_NOT_FOUND: u32 = 0x8007_0002;
        match code {
            MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => Self::Unplugged,
            MF_E_HW_MFT_FAILED_START_STREAMING | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED => {
                Self::InUse
            }
            _ => match code.0 as u32 {
                ACCESS_DENIED => Self::NotAllowed,
                BUSY | SHARING_VIOLATION => Self::InUse,
                NOT_CONNECTED | NO_SUCH_DEVICE | FILE_NOT_FOUND => Self::Unplugged,
                _ => Self::Other(code),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Opening,
    Live,
    Trouble(Problem),
}

/// What the window needs to know about the card.
#[derive(Clone, Debug)]
pub struct Status {
    pub phase: Phase,
    /// The screen or the window that is captured in place of the card, as it was found.
    pub captured: Option<Subject>,
    /// The card in use, or the last one that was.
    pub card: Option<Card>,
    pub cards: Vec<Card>,
    pub sounds: Vec<Sound>,
    pub mode: Option<Mode>,
    pub modes: Vec<Mode>,
}

enum Message {
    Use {
        card: Option<SavedCard>,
        mode: Option<Mode>,
    },
    Show(Exhibit),
    RefreshDevices,
    Failed {
        session: u64,
        code: HRESULT,
    },
    /// The window or the screen that was captured is gone.
    Gone {
        session: u64,
    },
    Quit,
}

struct Shared {
    status: Mutex<Status>,
    latest: Mutex<Option<Picture>>,
    /// Used picture memory, kept so each picture does not need a fresh 4 MB.
    spare: Mutex<Vec<Vec<u8>>>,
    pictures: AtomicU64,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// The running picture side of the app.
pub struct Video {
    shared: Arc<Shared>,
    messages: Sender<Message>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Video {
    /// Starts showing `card`, or whichever device is clearly a capture card if none is given.
    /// `wake` is called whenever there is a new picture or a status change.
    pub fn start(
        exhibit: Exhibit,
        card: Option<SavedCard>,
        mode: Option<Mode>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            status: Mutex::new(Status {
                phase: Phase::Opening,
                captured: None,
                card: None,
                cards: Vec::new(),
                sounds: Vec::new(),
                mode: None,
                modes: Vec::new(),
            }),
            latest: Mutex::new(None),
            spare: Mutex::new(Vec::new()),
            pictures: AtomicU64::new(0),
            wake: Box::new(wake),
        });
        let (messages, inbox) = channel();
        let (for_thread, to_self) = (shared.clone(), messages.clone());
        let thread = std::thread::Builder::new()
            .name("video control".into())
            .spawn(move || {
                let control = Control {
                    shared: for_thread,
                    messages: to_self,
                    exhibit,
                    want_card: card,
                    want_mode: mode,
                    session: None,
                    capture: None,
                    sessions: 0,
                    retry_at: Instant::now(),
                };
                control.run(&inbox);
            })
            .expect("Windows could not start a thread");
        Self { shared, messages, thread: Some(thread) }
    }

    pub fn use_card(&self, card: Option<SavedCard>, mode: Option<Mode>) {
        let _ = self.messages.send(Message::Use { card, mode });
    }

    /// Shows something else. The card is left alone for as long as it is not shown.
    pub fn show(&self, exhibit: Exhibit) {
        let _ = self.messages.send(Message::Show(exhibit));
    }

    /// Looks for devices that were plugged in or removed.
    pub fn refresh_devices(&self) {
        let _ = self.messages.send(Message::RefreshDevices);
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    /// The newest picture, if there is one that has not been taken yet.
    pub fn take_picture(&self) -> Option<Picture> {
        self.shared.latest.lock().unwrap().take()
    }

    /// Hands back a picture's memory for reuse.
    pub fn recycle(&self, picture: Picture) {
        self.shared.recycle(picture.data);
    }

    /// How many pictures have arrived since the start.
    pub fn pictures(&self) -> u64 {
        self.shared.pictures.load(Ordering::Relaxed)
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Shared {
    fn recycle(&self, data: Vec<u8>) {
        let mut spare = self.spare.lock().unwrap();
        if spare.len() < 3 {
            spare.push(data);
        }
    }

    /// Hands a picture to the window, in place of one that it has not taken yet.
    fn deliver(&self, picture: Picture) {
        let missed = self.latest.lock().unwrap().replace(picture);
        if let Some(missed) = missed {
            self.recycle(missed.data);
        }
        self.pictures.fetch_add(1, Ordering::Relaxed);
        (self.wake)();
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.status.lock().unwrap());
        (self.wake)();
    }
}

struct Control {
    shared: Arc<Shared>,
    messages: Sender<Message>,
    exhibit: Exhibit,
    want_card: Option<SavedCard>,
    want_mode: Option<Mode>,
    session: Option<Session>,
    capture: Option<Capture>,
    sessions: u64,
    retry_at: Instant,
}

impl Control {
    fn run(mut self, inbox: &Receiver<Message>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                // Happens on "N" editions of Windows without the Media Feature Pack.
                self.set_phase(Phase::Trouble(Problem::Other(error.code())));
                return;
            }
        }
        loop {
            match inbox.recv_timeout(Duration::from_millis(200)) {
                Ok(Message::Use { card, mode }) => {
                    self.want_card = card;
                    self.want_mode = mode;
                    if self.exhibit == Exhibit::Card {
                        self.start_afresh();
                    }
                }
                Ok(Message::Show(exhibit)) => {
                    self.exhibit = exhibit;
                    self.start_afresh();
                }
                Ok(Message::Gone { session }) => {
                    if self.capture.as_ref().is_some_and(|capture| capture.id == session) {
                        self.fail(Problem::Gone);
                    }
                }
                Ok(Message::RefreshDevices) => self.refresh_devices(),
                Ok(Message::Failed { session, code }) => {
                    let of_card = self.session.as_ref().map(|s| s.id);
                    let of_capture = self.capture.as_ref().map(|capture| capture.id);
                    if of_card == Some(session) {
                        self.fail(Problem::from_error(code));
                    } else if of_capture == Some(session) {
                        self.fail(Problem::Other(code));
                    }
                }
                Ok(Message::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.session.is_some() {
                self.watch();
            } else if self.capture.is_some() {
                self.watch_capture();
            } else if Instant::now() >= self.retry_at {
                self.try_open();
            }
        }
        self.close();
        unsafe {
            let _ = MFShutdown();
        }
    }

    fn start_afresh(&mut self) {
        self.close();
        self.retry_at = Instant::now();
        self.shared.update(|status| (status.mode, status.captured) = (None, None));
        self.set_phase(Phase::Opening);
    }

    fn set_phase(&self, phase: Phase) {
        if self.shared.status.lock().unwrap().phase != phase {
            self.shared.update(|status| status.phase = phase);
            keep_screen_on(phase == Phase::Live);
        }
    }

    fn refresh_devices(&self) {
        let cards = devices::list_cards().unwrap_or_default();
        let sounds = devices::list_sounds().unwrap_or_default();
        let status = self.shared.status.lock().unwrap();
        let changed = status.cards != cards || status.sounds != sounds;
        drop(status);
        if changed {
            self.shared.update(|status| {
                status.cards = cards;
                status.sounds = sounds;
            });
        }
    }

    fn try_open(&mut self) {
        self.retry_at = Instant::now() + RETRY_EVERY;
        self.refresh_devices();
        if self.exhibit != Exhibit::Card {
            self.try_capture();
            return;
        }
        let status = self.shared.status.lock().unwrap();
        let card = match &self.want_card {
            Some(saved) => devices::find_saved(saved, &status.cards),
            None => devices::guess_card(&status.cards, &status.sounds),
        }
        .cloned();
        drop(status);
        let Some(card) = card else {
            let problem =
                if self.want_card.is_some() { Problem::Unplugged } else { Problem::NoCardChosen };
            self.set_phase(Phase::Trouble(problem));
            return;
        };

        self.sessions += 1;
        let events = Events {
            id: self.sessions,
            shared: self.shared.clone(),
            messages: self.messages.clone(),
        };
        match Session::open(&card, self.want_mode, events) {
            Ok(session) => {
                let (mode, modes) = (session.mode, session.modes.clone());
                self.session = Some(session);
                self.shared.update(|status| {
                    status.card = Some(card);
                    status.mode = Some(mode);
                    status.modes = modes;
                });
            }
            Err(error) => {
                self.shared.update(|status| status.card = Some(card));
                self.set_phase(Phase::Trouble(Problem::from_error(error.code())));
            }
        }
    }

    /// Captures the window or the screen to show, if it is there.
    fn try_capture(&mut self) {
        let Some(subject) = self.exhibit.find() else {
            self.shared.update(|status| (status.mode, status.captured) = (None, None));
            self.set_phase(Phase::Trouble(Problem::Gone));
            return;
        };
        self.sessions += 1;
        let events = Events {
            id: self.sessions,
            shared: self.shared.clone(),
            messages: self.messages.clone(),
        };
        self.shared.update(|status| status.captured = Some(subject.clone()));
        self.capture = Some(Capture::start(subject, events));
    }

    /// A screen on which nothing moves sends no pictures, and that is fine.
    fn watch_capture(&mut self) {
        let Some(capture) = &self.capture else { return };
        let minimised =
            matches!(&capture.subject, Subject::Window(window) if window.is_minimised());
        if minimised {
            self.set_phase(Phase::Trouble(Problem::Minimised));
        } else if self.shared.pictures.load(Ordering::Relaxed) != capture.seen {
            self.set_phase(Phase::Live);
        }
    }

    /// Notices when pictures start, and when they stop without an error.
    fn watch(&mut self) {
        let Some(session) = &mut self.session else { return };
        let seen = self.shared.pictures.load(Ordering::Relaxed);
        if seen != session.seen {
            session.seen = seen;
            session.last_picture = Instant::now();
            self.set_phase(Phase::Live);
        } else if session.last_picture.elapsed() > REOPEN_STALLED_AFTER {
            self.fail(Problem::NoPicture);
        } else if session.last_picture.elapsed() > STALL_AFTER {
            self.set_phase(Phase::Trouble(Problem::NoPicture));
        }
    }

    fn fail(&mut self, problem: Problem) {
        self.close();
        self.retry_at = Instant::now() + RETRY_EVERY;
        self.set_phase(Phase::Trouble(problem));
    }

    fn close(&mut self) {
        if let Some(session) = self.session.take() {
            session.close();
        }
        if let Some(capture) = self.capture.take() {
            capture.close();
        }
        self.shared.latest.lock().unwrap().take();
    }
}

/// Stops Windows blanking the screen while playing: a controller does not count as activity.
fn keep_screen_on(on: bool) {
    let state =
        if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    unsafe {
        SetThreadExecutionState(state);
    }
}

/// A screen or a window that is being captured.
struct Capture {
    id: u64,
    subject: Subject,
    /// How many pictures there were before.
    seen: u64,
    quit: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Capture {
    fn start(subject: Subject, events: Events) -> Self {
        let (id, quit) = (events.id, Arc::new(AtomicBool::new(false)));
        let seen = events.shared.pictures.load(Ordering::Relaxed);
        let (of, stop) = (subject.clone(), quit.clone());
        let thread = std::thread::Builder::new()
            .name("capture".into())
            .spawn(move || {
                let (pool, mut size) = (Arc::new(Pool::default()), None);
                let deliver = |frame: Frame| {
                    if size != Some(frame.size) {
                        size = Some(frame.size);
                        events
                            .shared
                            .update(|status| status.mode = Some(captured_mode(frame.size)));
                    }
                    events.shared.deliver(captured_picture(frame, &events.shared));
                };
                match capture::run(&of, &pool, Shape::Followed, &stop, deliver) {
                    Ok(End::Asked) => {}
                    Ok(End::Gone) => {
                        let _ = events.messages.send(Message::Gone { session: id });
                    }
                    Err(error) => events.fail(error.code()),
                }
            })
            .expect("Windows could not start a thread");
        Self { id, subject, seen, quit, thread }
    }

    fn close(self) {
        self.quit.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

/// How captured pictures are described to the person.
fn captured_mode((width, height): (u32, u32)) -> Mode {
    Mode { width, height, fps_num: 60, fps_den: 1, format: PixelFormat::Nv12 }
}

fn captured_picture(mut frame: Frame, shared: &Shared) -> Picture {
    // The frame takes used memory home in exchange for its own.
    let mut data = shared.spare.lock().unwrap().pop().unwrap_or_default();
    std::mem::swap(&mut data, &mut frame.data);
    Picture {
        width: frame.size.0,
        height: frame.size.1,
        layout: Layout::Nv12,
        color: Color { bt709: true, full_range: false },
        data,
        arrived: Instant::now(),
    }
}

/// One opened card.
struct Session {
    id: u64,
    source: IMFMediaSource,
    reader: SharedReader,
    mode: Mode,
    modes: Vec<Mode>,
    seen: u64,
    last_picture: Instant,
}

impl Session {
    fn open(card: &Card, want: Option<Mode>, events: Events) -> Result<Self> {
        unsafe {
            let attributes = new_attributes()?;
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            attributes.SetString(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                &HSTRING::from(&card.link),
            )?;
            let source = MFCreateDeviceSource(&attributes)?;

            let session = Self::start_reading(&source, want, events);
            if session.is_err() {
                let _ = source.Shutdown();
            }
            session
        }
    }

    unsafe fn start_reading(
        source: &IMFMediaSource,
        want: Option<Mode>,
        events: Events,
    ) -> Result<Self> {
        unsafe {
            let id = events.id;
            let seen = events.shared.pictures.load(Ordering::Relaxed);
            let slot = SharedReader::default();
            let format = Arc::new(Mutex::new(None));
            let callback: IMFSourceReaderCallback =
                Callback { events, reader: slot.clone(), format: format.clone() }.into();

            let attributes = new_attributes()?;
            attributes.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)?;
            attributes.SetUINT32(&MF_LOW_LATENCY, 1)?;
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let reader: IMFSourceReaderEx =
                MFCreateSourceReaderFromMediaSource(source, &attributes)?.cast()?;

            let offered = offered_modes(&reader);
            let modes: Vec<Mode> = offered.iter().map(|(mode, _)| *mode).collect();
            let mode = want
                .filter(|mode| modes.contains(mode))
                .or_else(|| best_mode(&modes))
                .ok_or(MF_E_INVALIDMEDIATYPE)?;
            let native = &offered.iter().find(|(m, _)| *m == mode).unwrap().1;

            reader.SetNativeMediaType(STREAM, native)?;
            match mode.format {
                PixelFormat::Yuy2 | PixelFormat::Nv12 => {
                    reader.SetCurrentMediaType(STREAM, None, native)?;
                }
                PixelFormat::Mjpeg | PixelFormat::Other => {
                    decode_to(&reader, &MFVideoFormat_NV12)
                        .or_else(|_| decode_to(&reader, &MFVideoFormat_YUY2))?;
                }
            }
            *format.lock().unwrap() = Some(Format::read(&reader.GetCurrentMediaType(STREAM)?)?);
            reader.SetStreamSelection(STREAM, true)?;

            slot.set(reader.cast()?);
            reader.ReadSample(STREAM, 0, None, None, None, None)?;
            Ok(Self {
                id,
                source: source.clone(),
                reader: slot,
                mode,
                modes,
                seen,
                last_picture: Instant::now(),
            })
        }
    }

    fn close(self) {
        // Dropping the reader first stops the callback from asking for more pictures.
        self.reader.clear();
        unsafe {
            let _ = self.source.Shutdown();
        }
    }
}

fn new_attributes() -> Result<IMFAttributes> {
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 4)? };
    Ok(attributes.unwrap())
}

fn offered_modes(reader: &IMFSourceReaderEx) -> Vec<(Mode, IMFMediaType)> {
    (0..)
        .map_while(|i| unsafe { reader.GetNativeMediaType(STREAM, i).ok() })
        .filter_map(|kind| unsafe {
            let size = kind.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
            let rate = kind.GetUINT64(&MF_MT_FRAME_RATE).ok()?;
            let format = match kind.GetGUID(&MF_MT_SUBTYPE).ok()? {
                f if f == MFVideoFormat_YUY2 => PixelFormat::Yuy2,
                f if f == MFVideoFormat_NV12 => PixelFormat::Nv12,
                f if f == MFVideoFormat_MJPG => PixelFormat::Mjpeg,
                _ => PixelFormat::Other,
            };
            let mode = Mode {
                width: (size >> 32) as u32,
                height: size as u32,
                fps_num: (rate >> 32) as u32,
                fps_den: rate as u32,
                format,
            };
            Some((mode, kind))
        })
        .collect()
}

unsafe fn decode_to(reader: &IMFSourceReaderEx, format: &GUID) -> Result<()> {
    unsafe {
        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, format)?;
        reader.SetCurrentMediaType(STREAM, None, &output)
    }
}

/// The shape of the picture data Windows hands over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    width: usize,
    height: usize,
    /// Bytes from one row to the next, which can include padding.
    stride: usize,
    layout: Layout,
    color: Color,
}

impl Format {
    unsafe fn read(kind: &IMFMediaType) -> Result<Self> {
        unsafe {
            let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (width, height) = ((size >> 32) as usize, size as u32 as usize);
            let layout = match kind.GetGUID(&MF_MT_SUBTYPE)? {
                f if f == MFVideoFormat_YUY2 => Layout::Yuy2,
                f if f == MFVideoFormat_NV12 => Layout::Nv12,
                _ => return Err(MF_E_INVALIDMEDIATYPE.into()),
            };
            let row = row_bytes(layout, width);
            let stride = kind
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(row, |stride| (stride as i32).unsigned_abs() as usize)
                .max(row);
            let color = Color::read(
                kind.GetUINT32(&MF_MT_YUV_MATRIX).ok(),
                kind.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).ok(),
                height,
            );
            Ok(Self { width, height, stride, layout, color })
        }
    }

    /// Copies a picture into `out` without row padding. Returns false if data is missing.
    fn copy(&self, data: &[u8], out: &mut Vec<u8>) -> bool {
        out.clear();
        let row = row_bytes(self.layout, self.width);
        let rows = match self.layout {
            Layout::Yuy2 => self.height,
            Layout::Nv12 => self.height * 3 / 2,
        };
        // Windows may pack rows tighter than the stride it announced.
        let stride = if data.len() >= self.stride * rows { self.stride } else { row };
        if data.len() < stride * rows {
            return false;
        }
        // Some decoders add rows below the picture, which moves where NV12 colour starts.
        let stored_height = match self.layout {
            Layout::Yuy2 => self.height,
            Layout::Nv12 => (data.len() * 2 / (stride * 3)).max(self.height),
        };
        let mut take = |first_row: usize, count: usize| {
            for r in first_row..first_row + count {
                out.extend_from_slice(&data[r * stride..r * stride + row]);
            }
        };
        take(0, self.height);
        if self.layout == Layout::Nv12 {
            take(stored_height, self.height / 2);
        }
        true
    }
}

fn row_bytes(layout: Layout, width: usize) -> usize {
    match layout {
        Layout::Yuy2 => width * 2,
        Layout::Nv12 => width,
    }
}

/// The reader, shared between the control thread and the callback.
///
/// The reader keeps the callback alive and the callback needs the reader, so clearing this is
/// also what lets both be freed.
#[derive(Clone, Default)]
struct SharedReader(Arc<Mutex<Option<ReaderHandle>>>);

struct ReaderHandle(IMFSourceReader);
// SAFETY: Media Foundation documents the source reader as safe to call from any thread.
unsafe impl Send for ReaderHandle {}

impl SharedReader {
    fn set(&self, reader: IMFSourceReader) {
        *self.0.lock().unwrap() = Some(ReaderHandle(reader));
    }

    fn clear(&self) {
        let reader = self.0.lock().unwrap().take();
        // Freed after unlocking, because freeing it can wait for a callback that wants the lock.
        drop(reader);
    }

    fn read_next(&self) -> Result<()> {
        let reader = self.0.lock().unwrap().as_ref().map(|r| r.0.clone());
        match reader {
            Some(reader) => unsafe { reader.ReadSample(STREAM, 0, None, None, None, None) },
            None => Ok(()),
        }
    }
}

struct Events {
    id: u64,
    shared: Arc<Shared>,
    messages: Sender<Message>,
}

impl Events {
    fn fail(&self, code: HRESULT) {
        let _ = self.messages.send(Message::Failed { session: self.id, code });
    }
}

#[implement(IMFSourceReaderCallback)]
struct Callback {
    events: Events,
    reader: SharedReader,
    format: Arc<Mutex<Option<Format>>>,
}

impl Callback {
    fn deliver(&self, sample: &IMFSample) -> Result<()> {
        let arrived = Instant::now();
        let Some(format) = *self.format.lock().unwrap() else { return Ok(()) };
        let shared = &self.events.shared;
        let mut data = shared.spare.lock().unwrap().pop().unwrap_or_default();
        let complete = unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut start = std::ptr::null_mut();
            let mut length = 0;
            buffer.Lock(&mut start, None, Some(&mut length))?;
            let complete =
                format.copy(std::slice::from_raw_parts(start, length as usize), &mut data);
            buffer.Unlock()?;
            complete
        };
        if !complete {
            // A damaged picture, which happens when a cable is knocked. Skip it.
            shared.recycle(data);
            return Ok(());
        }
        let picture = Picture {
            width: format.width as u32,
            height: format.height as u32,
            layout: format.layout,
            color: format.color,
            data,
            arrived,
        };
        shared.deliver(picture);
        Ok(())
    }
}

impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _stream: u32,
        flags: u32,
        _time: i64,
        sample: Ref<IMFSample>,
    ) -> Result<()> {
        let stopped = (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32;
        let changed = MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32;
        if status.is_err() {
            self.events.fail(status);
            return Ok(());
        }
        if flags & (stopped | changed) != 0 {
            // Reopening also picks up a new picture size.
            self.events.fail(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED);
            return Ok(());
        }
        let result = match sample.as_ref() {
            Some(sample) => self.deliver(sample),
            None => Ok(()),
        };
        if let Err(error) = result.and_then(|()| self.reader.read_next()) {
            self.events.fail(error.code());
        }
        Ok(())
    }

    fn OnFlush(&self, _stream: u32) -> Result<()> {
        Ok(())
    }

    fn OnEvent(&self, _stream: u32, _event: Ref<IMFMediaEvent>) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(layout: Layout, width: usize, height: usize, stride: usize) -> Format {
        let color = Color { bt709: true, full_range: false };
        Format { width, height, stride, layout, color }
    }

    #[test]
    fn a_screen_can_be_shown_in_place_of_the_card() {
        let main = capture::screens().remove(0);
        let video = Video::start(Exhibit::Screen(main.device.clone()), None, None, || ());
        let wait_for = |phase: Phase| {
            let since = Instant::now();
            while video.status().phase != phase {
                let status = video.status();
                assert!(since.elapsed() < Duration::from_secs(5), "{status:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait_for(Phase::Live);
        let status = video.status();
        assert_eq!(status.captured, Some(Subject::Screen(main.device)));
        let (picture, mode) = (video.take_picture().unwrap(), status.mode.unwrap());
        assert_eq!((picture.width, picture.height), (mode.width, mode.height));
        assert_eq!(picture.data.len() as u32, picture.width * picture.height * 3 / 2);
        video.show(Exhibit::Screen("gone".into()));
        wait_for(Phase::Trouble(Problem::Gone));
        assert!(video.take_picture().is_none(), "nothing of the last one stays");
    }

    #[test]
    fn row_padding_is_removed() {
        let mut out = Vec::new();
        let data = [1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0];
        assert!(format(Layout::Yuy2, 2, 2, 6).copy(&data, &mut out));
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn tightly_packed_data_is_accepted_despite_a_wider_stride() {
        let mut out = Vec::new();
        let data = [1, 2, 3, 4, 5, 6, 7, 8];
        assert!(format(Layout::Yuy2, 2, 2, 6).copy(&data, &mut out));
        assert_eq!(out, data);
    }

    #[test]
    fn nv12_colour_is_found_below_extra_rows() {
        let mut out = Vec::new();
        // 2x2 picture stored as 2x4: two real rows, two spare, then colour rows.
        let data = [1, 2, 3, 4, 0, 0, 0, 0, 8, 9, 0, 0];
        assert!(format(Layout::Nv12, 2, 2, 2).copy(&data, &mut out));
        assert_eq!(out, [1, 2, 3, 4, 8, 9]);
    }

    #[test]
    fn incomplete_pictures_are_refused() {
        let mut out = Vec::new();
        assert!(!format(Layout::Yuy2, 2, 2, 4).copy(&[1, 2, 3, 4, 5], &mut out));
        assert!(!format(Layout::Nv12, 2, 2, 2).copy(&[], &mut out));
    }

    #[test]
    fn wrong_colour_labels_are_corrected() {
        let (bt709, bt601) = (Some(1), Some(2));
        let (full, limited) = (Some(1), Some(2));
        let hd = Color { bt709: true, full_range: false };
        let jpeg = Color { bt709: false, full_range: true };
        let sd = Color { bt709: false, full_range: false };
        // What a MacroSilicon USB 3 card reports, checked against known colours on a Switch 2.
        assert_eq!(Color::read(bt601, limited, 1080), hd);
        assert_eq!(Color::read(bt601, full, 1080), jpeg);
        assert_eq!(Color::read(bt709, limited, 1080), hd);
        assert_eq!(Color::read(None, None, 1080), hd);
        assert_eq!(Color::read(None, None, 480), sd);
    }

    #[test]
    fn errors_are_explained() {
        let explain = |code: u32| Problem::from_error(HRESULT(code as i32));
        assert_eq!(explain(0xC00D_3EA2), Problem::Unplugged);
        assert_eq!(explain(0xC00D_3704), Problem::InUse);
        assert_eq!(explain(0x8007_0005), Problem::NotAllowed);
        assert_eq!(explain(0x8000_4005), Problem::Other(HRESULT(0x8000_4005_u32 as i32)));
    }
}
