//! Waits for a few chosen words in what somebody says.
//!
//! Windows brings speech recognition along that works on the PC itself, without the internet. There
//! are two of them. The one from Windows 7 is always loaded through documented classes, but it takes
//! a lot of other talk for the words. The one since Windows 10 hears far better. Its official
//! interface only opens the microphone that Windows prefers, which may be another one than the person
//! has chosen here. Its own copies of the documented classes take any sound, so those are used, and
//! the older one stands in wherever that does not work.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{E_NOTIMPL, S_OK};
use windows::Win32::Globalization::{
    GetLocaleInfoEx, GetUserDefaultUILanguage, LCIDToLocaleName, LOCALE_SLOCALIZEDDISPLAYNAME,
};
use windows::Win32::Media::Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX};
use windows::Win32::Media::Speech::{
    ISpObjectToken, ISpObjectTokenCategory, ISpRecoContext, ISpRecoGrammar, ISpRecoResult,
    ISpRecognizer, ISpStream, SPEI_RECOGNITION, SPEI_RESERVED1, SPEI_RESERVED2, SPEVENT,
    SPRAF_Active, SPRAF_TopLevel, SPRS_ACTIVE, SPRST_ACTIVE, SPRST_INACTIVE_WITH_PURGE,
    SPSTATEHANDLE, SPWP_UNKNOWN_WORD_UNPRONOUNCEABLE, SPWT_LEXICAL, SpInprocRecognizer,
    SpObjectToken, SpObjectTokenCategory, SpStream,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STREAM_SEEK,
    STREAM_SEEK_CUR,
};
use windows::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
use windows::core::{GUID, HRESULT, HSTRING, Interface, PWSTR, Ref, Result, implement, w};

use crate::audio::{self, Event, Listener};

/// Samples in a second, all from one side, as speech recognition wants them.
const RATE: u32 = 16_000;
/// Sound waits for as long as this if the PC is too busy to listen.
const PATIENCE: usize = 10 * RATE as usize * 2;
/// After this long without sound there is silence. Microphones send something far more often.
const GAP: Duration = Duration::from_millis(100);
const WAVE_FORMAT: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);
/// Stands for any other talk before or after the words.
const ANYTHING: SPSTATEHANDLE = SPSTATEHANDLE(-2isize as *mut c_void);

/// How easily something counts as the words.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Care {
    Little,
    #[default]
    Normal,
    Much,
}

/// One of the two speech recognitions of Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    New,
    Old,
}

impl Kind {
    const ALL: [Self; 2] = [Self::New, Self::Old];

    /// Its classes for listening, for naming a language, and for handing over sound.
    fn classes(self) -> [GUID; 3] {
        match self {
            Self::New => [
                GUID::from_u128(0x8a44ffb7_8140_432f_bec5_1b5ff725bac8),
                GUID::from_u128(0x9ff65b15_f7b4_4858_bfe6_db2083dedf68),
                GUID::from_u128(0x0dd1b55e_2eb8_42e2_b8d0_f11594a29477),
            ],
            Self::Old => [SpInprocRecognizer, SpObjectToken, SpStream],
        }
    }

    fn installed(self) -> HSTRING {
        let name = match self {
            Self::New => "Speech_OneCore",
            Self::Old => "Speech",
        };
        format!(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\{name}\Recognizers").into()
    }

    /// How sure it has to be of all it heard, and of the word it is the least sure of. That word
    /// tells “click that” from “clip that”. Found out with many spoken sentences.
    fn limits(self, care: Care) -> (f32, f32) {
        match (self, care) {
            (Self::New, Care::Little) => (0.25, 0.02),
            (Self::New, Care::Normal) => (0.4, 0.05),
            (Self::New, Care::Much) => (0.6, 0.3),
            (Self::Old, Care::Little) => (0.7, 0.6),
            (Self::Old, Care::Normal) => (0.9, 0.8),
            (Self::Old, Care::Much) => (0.95, 0.9),
        }
    }
}

/// A language that can be listened to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub id: u16,
    pub name: String,
}

/// What to listen for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub words: String,
    /// The chosen language, or none for the one of Windows.
    pub language: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Off,
    Listening,
    /// There is nothing in Windows that understands any language.
    NoLanguage,
    /// The words cannot be spoken in this language.
    OddWords,
    Broken,
}

/// Something that may have been the words.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heard {
    kind: Kind,
    /// How sure it is of everything, and of the word it is the least sure of, from 0 to 1.
    whole: f32,
    weakest: f32,
}

impl Heard {
    pub fn is_it(&self, care: Care) -> bool {
        let (whole, weakest) = self.kind.limits(care);
        self.whole >= whole && self.weakest >= weakest
    }

    /// Whether it was close enough to tell a person who is trying the words out.
    pub fn is_close(&self) -> bool {
        self.whole >= self.kind.limits(Care::Little).0 * 0.6
    }
}

/// The words without signs, which are never spoken: “Alice, clip that!” is “Alice clip that”.
pub fn spoken(words: &str) -> String {
    let sign = |c: char| !(c.is_alphanumeric() || c == '\'' || c == '’' || is_mark(c));
    let words = words.split(sign).filter(|word| word.chars().any(char::is_alphanumeric));
    words.collect::<Vec<_>>().join(" ").replace('’', "'")
}

/// Marks belong to the letter before them in many languages.
fn is_mark(c: char) -> bool {
    matches!(u32::from(c), 0x300..=0x36f | 0x610..=0x61a | 0x64b..=0x65f | 0x900..=0xdff
        | 0xe31..=0xe4e | 0x3099..=0x309a)
}

struct Shared {
    wanted: Mutex<Option<Wanted>>,
    changed: AtomicBool,
    quit: AtomicBool,
    status: Mutex<Status>,
    languages: Mutex<Vec<Language>>,
    heard: Mutex<Vec<Heard>>,
    /// Where sound goes while somebody listens to it.
    line: Mutex<Option<Arc<Line>>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// Listens for the words on its own thread.
pub struct Speech {
    shared: Arc<Shared>,
    nudge: Arc<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Speech {
    /// `wake` is called whenever the words were heard or something else has changed.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let shared = Arc::new(Shared {
            wanted: Mutex::new(None),
            changed: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            status: Mutex::default(),
            languages: Mutex::default(),
            heard: Mutex::default(),
            line: Mutex::new(None),
            wake: Box::new(wake),
        });
        let nudge = Arc::new(Event::new()?);
        let (for_thread, wait) = (shared.clone(), nudge.clone());
        let thread = std::thread::Builder::new()
            .name("speech".into())
            .spawn(move || run(&for_thread, &wait))
            .expect("Windows could not start a thread");
        Ok(Self { shared, nudge, thread: Some(thread) })
    }

    /// Nothing happens if this is what it listens for already.
    pub fn want(&self, wanted: Option<Wanted>) {
        let mut now = self.shared.wanted.lock().unwrap();
        if *now != wanted {
            *now = wanted;
            self.shared.changed.store(true, Ordering::Release);
            self.nudge.set();
        }
    }

    /// Takes what a microphone hears.
    pub fn listener(&self) -> Listener {
        let (shared, mut thinner) = (self.shared.clone(), Thinner::default());
        Box::new(move |_, sound| {
            let line = shared.line.lock().unwrap().clone();
            if let Some(line) = line {
                line.put(thinner.thin(sound));
            }
        })
    }

    pub fn status(&self) -> Status {
        *self.shared.status.lock().unwrap()
    }

    /// Everything that can be chosen. Empty until the words were wanted for the first time.
    pub fn languages(&self) -> Vec<Language> {
        self.shared.languages.lock().unwrap().clone()
    }

    /// What came since last asked.
    pub fn heard(&self) -> Vec<Heard> {
        std::mem::take(&mut self.shared.heard.lock().unwrap())
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.nudge.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Shared, nudge: &Event) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut ear: Option<Ear> = None;
    while !shared.quit.load(Ordering::Acquire) {
        if shared.changed.swap(false, Ordering::AcqRel) {
            *shared.line.lock().unwrap() = None;
            drop(ear.take());
            shared.heard.lock().unwrap().clear();
            let wanted = shared.wanted.lock().unwrap().clone();
            let status = match wanted.as_ref().map(|wanted| open(shared, wanted)) {
                None => Status::Off,
                Some(Ok(new)) => {
                    *shared.line.lock().unwrap() = Some(new.line.clone());
                    ear = Some(new);
                    Status::Listening
                }
                Some(Err(status)) => status,
            };
            *shared.status.lock().unwrap() = status;
            (shared.wake)();
        }
        let mut events = vec![nudge.0];
        events.extend(ear.as_ref().map(|ear| unsafe { ear.context.GetNotifyEventHandle() }));
        unsafe { WaitForMultipleObjects(&events, false, INFINITE) };
        let heard = ear.as_ref().map(Ear::heard).unwrap_or_default();
        if !heard.is_empty() {
            shared.heard.lock().unwrap().extend(heard);
            (shared.wake)();
        }
    }
}

/// Opens the best ear for these words.
fn open(shared: &Shared, wanted: &Wanted) -> std::result::Result<Ear, Status> {
    let installed = installed();
    let mut languages: Vec<u16> = installed.iter().map(|one| one.language).collect();
    languages.sort_unstable();
    languages.dedup();
    let usual = unsafe { GetUserDefaultUILanguage() };
    let language = choose(&languages, wanted.language, usual).ok_or(Status::NoLanguage)?;
    *shared.languages.lock().unwrap() =
        languages.into_iter().map(|id| Language { id, name: language_name(id) }).collect();

    let mut status = Status::NoLanguage;
    for one in installed.iter().filter(|one| one.language == language) {
        match Ear::open(one, &wanted.words) {
            Ok(Some(ear)) => return Ok(ear),
            Ok(None) => status = Status::OddWords,
            // The other one may still do.
            Err(_) if status == Status::NoLanguage => status = Status::Broken,
            Err(_) => {}
        }
    }
    Err(status)
}

/// The language to listen to: the chosen one, the one of Windows or a close one, or else English,
/// which many people can speak a few words of.
fn choose(installed: &[u16], chosen: Option<u16>, usual: u16) -> Option<u16> {
    const ENGLISH: u16 = 9;
    let exact = |wanted: u16| installed.iter().copied().find(|&id| id == wanted);
    // The lowest ten bits are the same for all kinds of English.
    let close = |wanted: u16| installed.iter().copied().find(|id| id & 0x3ff == wanted & 0x3ff);
    chosen
        .and_then(exact)
        .or_else(|| exact(usual))
        .or_else(|| close(usual))
        .or_else(|| close(ENGLISH))
        .or_else(|| installed.first().copied())
}

fn language_name(id: u16) -> String {
    let mut name = [0; 85];
    let mut text = [0; 128];
    let length = unsafe {
        LCIDToLocaleName(id.into(), Some(&mut name), 0);
        let name = windows::core::PCWSTR(name.as_ptr());
        GetLocaleInfoEx(name, LOCALE_SLOCALIZEDDISPLAYNAME, Some(&mut text))
    };
    String::from_utf16_lossy(&text[..(length.max(1) - 1) as usize])
}

/// A language that one of the two understands.
struct Installed {
    kind: Kind,
    language: u16,
    id: HSTRING,
}

/// All of them, the better ones first.
fn installed() -> Vec<Installed> {
    let of_kind = |kind: Kind| -> Result<Vec<Installed>> {
        unsafe {
            let all: ISpObjectTokenCategory =
                CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
            all.SetId(&kind.installed(), false)?;
            let all = all.EnumTokens(None, None)?;
            let mut count = 0;
            all.GetCount(&mut count)?;
            let found = (0..count).filter_map(|i| {
                let token = all.Item(i).ok()?;
                let languages = taken(
                    token.OpenKey(w!("Attributes")).ok()?.GetStringValue(w!("Language")).ok()?,
                );
                // Such as “409;9”, for American English and English.
                let language = u16::from_str_radix(languages.split(';').next()?, 16).ok()?;
                Some(Installed { kind, language, id: taken(token.GetId().ok()?).into() })
            });
            Ok(found.collect())
        }
    };
    Kind::ALL.into_iter().flat_map(|kind| of_kind(kind).unwrap_or_default()).collect()
}

/// A text that Windows has made for us.
fn taken(text: PWSTR) -> String {
    unsafe {
        let copy = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

/// One speech recognition that waits for the words.
struct Ear {
    kind: Kind,
    recognizer: ISpRecognizer,
    context: ISpRecoContext,
    /// Only kept so that it goes on.
    _grammar: ISpRecoGrammar,
    line: Arc<Line>,
}

impl Ear {
    /// None if nobody can say these words in that language.
    fn open(installed: &Installed, words: &str) -> Result<Option<Self>> {
        let kind = installed.kind;
        let [recognizer, token, stream] = kind.classes();
        unsafe {
            let recognizer: ISpRecognizer = CoCreateInstance(&recognizer, None, CLSCTX_ALL)?;
            let language: ISpObjectToken = CoCreateInstance(&token, None, CLSCTX_ALL)?;
            language.SetId(None, &installed.id, false)?;
            recognizer.SetRecognizer(&language)?;
            // What is said here must not change how Windows understands the person elsewhere.
            let _ = recognizer.SetPropertyNum(w!("AdaptationOn"), 0);

            let context = recognizer.CreateRecoContext()?;
            context.SetNotifyWin32Event()?;
            let events = [SPEI_RECOGNITION, SPEI_RESERVED1, SPEI_RESERVED2];
            let events = events.iter().fold(0, |all, event| all | 1 << event.0);
            context.SetInterest(events, events)?;
            let grammar = context.CreateGrammar(0)?;
            grammar.ResetGrammar(installed.language)?;
            for word in words.split(' ') {
                let mut answer = Default::default();
                grammar.IsPronounceable(&HSTRING::from(word), &mut answer)?;
                if answer == SPWP_UNKNOWN_WORD_UNPRONOUNCEABLE {
                    return Ok(None);
                }
            }
            wait_for(&grammar, words)?;

            let line = Arc::new(Line::default());
            let sound: ISpStream = CoCreateInstance(&stream, None, CLSCTX_ALL)?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let end: IStream = LineEnd(line.clone()).into();
            sound.SetBaseStream(&end, &WAVE_FORMAT, &format)?;
            recognizer.SetInput(&sound, false)?;
            recognizer.SetRecoState(SPRST_ACTIVE)?;
            Ok(Some(Self { kind, recognizer, context, _grammar: grammar, line }))
        }
    }

    /// Everything that came since last asked.
    fn heard(&self) -> Vec<Heard> {
        const OBJECT: i32 = 2;
        let mut all = Vec::new();
        loop {
            let (mut event, mut count) = (SPEVENT::default(), 0);
            unsafe {
                let _ = self.context.GetEvents(1, &mut event, &mut count);
                if count == 0 {
                    return all;
                }
                let (id, holds) = (event._bitfield & 0xffff, event._bitfield >> 16);
                if holds != OBJECT || event.lParam.0 == 0 {
                    continue;
                }
                let result = ISpRecoResult::from_raw(event.lParam.0 as *mut c_void);
                if id == SPEI_RECOGNITION.0 {
                    all.extend(how_sure(&result).map(|(whole, weakest)| {
                        let kind = self.kind;
                        Heard { kind, whole, weakest }
                    }));
                }
            }
        }
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        // It may be waiting for more sound, and would do so for ever.
        self.line.close();
        unsafe {
            let _ = self.recognizer.SetRecoState(SPRST_INACTIVE_WITH_PURGE);
            let _ = self.recognizer.SetInput(None, false);
        }
    }
}

/// Lets it wait for the words, alone or in the middle of other talk.
unsafe fn wait_for(grammar: &ISpRecoGrammar, words: &str) -> Result<()> {
    const RULE: u32 = 1;
    let nothing = std::ptr::null();
    let (mut start, mut before, mut after) = Default::default();
    let end = SPSTATEHANDLE::default();
    unsafe {
        let flags = (SPRAF_TopLevel.0 | SPRAF_Active.0) as u32;
        grammar.GetRule(w!("words"), RULE, flags, true, &mut start)?;
        grammar.CreateNewState(start, &mut before)?;
        grammar.CreateNewState(start, &mut after)?;
        for (from, to) in [(start, before), (after, end)] {
            grammar.AddWordTransition(from, to, None, None, SPWT_LEXICAL, 1.0, nothing)?;
            grammar.AddRuleTransition(from, to, ANYTHING, 1.0, nothing)?;
        }
        let words = HSTRING::from(words);
        grammar.AddWordTransition(before, after, &words, w!(" "), SPWT_LEXICAL, 1.0, nothing)?;
        grammar.Commit(0)?;
        grammar.SetRuleIdState(RULE, SPRS_ACTIVE)
    }
}

/// How sure it is of everything, and of the word it is the least sure of.
unsafe fn how_sure(result: &ISpRecoResult) -> Option<(f32, f32)> {
    unsafe {
        let phrase = result.GetPhrase().ok().filter(|phrase| !phrase.is_null())?;
        let heard = &(*phrase).Base;
        let count = heard.Rule.ulCountOfElements as usize;
        let parts = match heard.pElements.is_null() {
            false => std::slice::from_raw_parts(heard.pElements, count),
            true => &[],
        };
        // Other talk comes back as three dots, of which it is always sure.
        let is_word = |text: String| text.contains(char::is_alphanumeric);
        let weakest = parts
            .iter()
            .filter(|part| part.pszDisplayText.to_string().is_ok_and(is_word))
            .map(|part| part.SREngineConfidence)
            .reduce(f32::min);
        let whole = heard.Rule.SREngineConfidence;
        CoTaskMemFree(Some(phrase.cast()));
        Some((whole, weakest?))
    }
}

/// Carries sound from the thread of the microphone to the one that listens.
#[derive(Default)]
struct Line {
    waiting: Mutex<Waiting>,
    arrived: Condvar,
}

#[derive(Default)]
struct Waiting {
    sound: VecDeque<u8>,
    /// How much was taken out so far.
    taken: u64,
    closed: bool,
}

impl Line {
    fn put(&self, sound: impl IntoIterator<Item = i16>) {
        let mut waiting = self.waiting.lock().unwrap();
        waiting.sound.extend(sound.into_iter().flat_map(i16::to_le_bytes));
        let too_much = waiting.sound.len().saturating_sub(PATIENCE);
        waiting.sound.drain(..too_much);
        self.arrived.notify_one();
    }

    /// Waits until there is enough to fill all of it. Less would mean that nothing more comes, and
    /// that only happens when the line is closed. Without a microphone there is silence, because the
    /// old one lets nobody do anything with it while it waits.
    fn take(&self, out: &mut [u8]) -> usize {
        let waiting = self.waiting.lock().unwrap();
        let too_little = |waiting: &mut Waiting| !waiting.closed && waiting.sound.len() < out.len();
        let (mut waiting, _) = self.arrived.wait_timeout_while(waiting, GAP, too_little).unwrap();
        if waiting.closed {
            return 0;
        }
        let there = waiting.sound.len().min(out.len());
        for (out, byte) in out.iter_mut().zip(waiting.sound.drain(..there)) {
            *out = byte;
        }
        out[there..].fill(0);
        waiting.taken += out.len() as u64;
        out.len()
    }

    fn close(&self) {
        self.waiting.lock().unwrap().closed = true;
        self.arrived.notify_all();
    }
}

/// The end of a line that Windows reads from. Only reading makes sense.
#[implement(IStream)]
struct LineEnd(Arc<Line>);

impl ISequentialStream_Impl for LineEnd_Impl {
    fn Read(&self, out: *mut c_void, size: u32, read: *mut u32) -> HRESULT {
        let out = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), size as usize) };
        let count = self.0.take(out);
        if !read.is_null() {
            unsafe { *read = count as u32 };
        }
        S_OK
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
}

impl IStream_Impl for LineEnd_Impl {
    fn Seek(&self, by: i64, from: STREAM_SEEK, now: *mut u64) -> Result<()> {
        // Nothing but asking where it is.
        if from != STREAM_SEEK_CUR || by != 0 {
            return Err(E_NOTIMPL.into());
        }
        if !now.is_null() {
            unsafe { *now = self.0.waiting.lock().unwrap().taken };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, _: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

/// Turns what the rest of the app works with, 48 kHz in stereo, into what speech recognition wants.
struct Thinner {
    /// How much each sample counts for the one that comes out. Without this, high sounds would come
    /// back as low ones that nobody made.
    shares: [f32; Self::LENGTH],
    waiting: Vec<f32>,
}

impl Thinner {
    const LENGTH: usize = 63;
    const STEP: usize = (audio::RATE / RATE) as usize;

    fn thin(&mut self, sound: &[f32]) -> Vec<i16> {
        self.waiting
            .extend(sound.as_chunks::<2>().0.iter().map(|[left, right]| (left + right) / 2.0));
        let windows = self.waiting.windows(Self::LENGTH).step_by(Self::STEP);
        let thinned: Vec<i16> = windows
            .map(|window| {
                let sum: f32 = window.iter().zip(&self.shares).map(|(s, share)| s * share).sum();
                (sum * 32767.0) as i16
            })
            .collect();
        self.waiting.drain(..thinned.len() * Self::STEP);
        thinned
    }
}

impl Default for Thinner {
    fn default() -> Self {
        use std::f32::consts::{PI, TAU};
        // Everything above this cannot be in the result, with some room for the slope.
        const HIGHEST: f32 = 7000.0 / audio::RATE as f32;
        let middle = (Self::LENGTH - 1) as f32 / 2.0;
        let mut shares = std::array::from_fn(|i| {
            let from_middle = i as f32 - middle;
            let wave = match from_middle {
                0.0 => 2.0 * HIGHEST,
                _ => (TAU * HIGHEST * from_middle).sin() / (PI * from_middle),
            };
            wave * (0.5 + 0.5 * (PI * from_middle / (middle + 1.0)).cos())
        });
        let sum: f32 = shares.iter().sum();
        shares = shares.map(|share: f32| share / sum);
        Self { shares, waiting: Vec::new() }
    }
}

#[cfg(test)]
pub mod tests {
    use std::time::Instant;

    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::Media::Speech::{ISpVoice, SpVoice};
    use windows::Win32::System::Com::STREAM_SEEK_SET;
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;

    use super::*;

    /// Lets Windows say something, as loud as a voice in a microphone usually is. Nobody hears it.
    /// Returns it as a microphone would send it.
    pub fn say(text: &str) -> Vec<f32> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: audio::RATE,
            nAvgBytesPerSec: audio::RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let memory = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
            let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL).unwrap();
            stream.SetBaseStream(&memory, &WAVE_FORMAT, &format).unwrap();
            let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).unwrap();
            voice.SetOutput(&stream, false).unwrap();
            voice.Speak(&HSTRING::from(text), 0, None).unwrap();
            memory.Seek(0, STREAM_SEEK_SET, None).unwrap();
            let mut all = Vec::new();
            let mut piece = [0u8; 4096];
            loop {
                let mut count = 0;
                let _ = memory.Read(piece.as_mut_ptr().cast(), 4096, Some(&mut count));
                if count == 0 {
                    return all;
                }
                let samples = piece[..count as usize].as_chunks::<2>().0;
                all.extend(
                    samples.iter().map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0 * 0.4),
                );
            }
        }
    }

    fn quiet(seconds: f32) -> Vec<f32> {
        vec![0.0; (seconds * audio::RATE as f32) as usize * 2]
    }

    /// Says something to it. It comes faster than anybody speaks, which does not matter.
    fn hear(speech: &Speech, listener: &mut Listener, text: &str) -> Vec<Heard> {
        for piece in [say(text), quiet(1.5)].concat().chunks(960) {
            listener(0, piece);
        }
        let (mut all, mut since) = (Vec::new(), Instant::now());
        while since.elapsed() < Duration::from_millis(600) {
            let new = speech.heard();
            if !new.is_empty() {
                since = Instant::now();
            }
            all.extend(new);
            std::thread::sleep(Duration::from_millis(10));
        }
        all
    }

    fn start(words: &str) -> Speech {
        let speech = Speech::start(|| ()).unwrap();
        speech.want(Some(Wanted { words: words.into(), language: None }));
        let since = Instant::now();
        while speech.status() == Status::Off && since.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("{:?} after {:?}", speech.status(), since.elapsed());
        speech
    }

    #[test]
    fn hears_the_words_and_nothing_else() {
        let speech = start(&spoken("Alice, clip that!"));
        if speech.status() == Status::NoLanguage {
            return println!("no speech recognition on this PC");
        }
        assert_eq!(speech.status(), Status::Listening);
        let mut listener = speech.listener();
        for (said, are_words) in [
            ("Alice, clip that.", true),
            ("The queen is angry again, and it is not even my fault.", false),
            ("No way, did you see how he did that? Alice, clip that!", true),
            ("I will go shopping tomorrow and buy some bread, milk and apples.", false),
            ("Alice is my favorite, because she is so curious.", false),
        ] {
            let heard = hear(&speech, &mut listener, said);
            println!("{said} {heard:?}");
            assert_eq!(heard.iter().any(|heard| heard.is_it(Care::Normal)), are_words, "{said}");
        }

        // Other words from now on, and the old ones mean nothing any more.
        speech.want(Some(Wanted { words: "save the rabbit".into(), language: None }));
        std::thread::sleep(Duration::from_millis(500));
        let heard = hear(&speech, &mut listener, "Alice, clip that.");
        assert!(!heard.iter().any(|heard| heard.is_it(Care::Little)), "{heard:?}");
        let heard = hear(&speech, &mut listener, "Quick, save the rabbit!");
        assert!(heard.iter().any(|heard| heard.is_it(Care::Normal)), "{heard:?}");

        // While it is off, sound goes nowhere.
        speech.want(None);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(speech.status(), Status::Off);
        assert_eq!(hear(&speech, &mut listener, "Quick, save the rabbit!"), []);
    }

    /// The one from Windows 7 has to do where the other one is missing.
    #[test]
    fn the_old_one_works_too() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let installed = installed();
        for one in &installed {
            println!("{:?} {} {:?}", one.kind, language_name(one.language), one.id);
        }
        let Some(old) = installed.iter().find(|one| one.kind == Kind::Old) else { return };
        let ear = Ear::open(old, "Alice clip that").unwrap().unwrap();
        let mut thinner = Thinner::default();
        ear.line.put(thinner.thin(&[say("Alice, clip that!"), quiet(1.5)].concat()));
        std::thread::sleep(Duration::from_millis(800));
        let heard = ear.heard();
        assert!(heard.iter().any(|heard| heard.is_it(Care::Normal)), "{heard:?}");
    }

    #[test]
    fn can_be_changed_quickly() {
        let speech = Speech::start(|| ()).unwrap();
        let mut listener = speech.listener();
        let since = Instant::now();
        for i in 0..20 {
            speech.want(Some(Wanted { words: format!("clip that {i}"), language: None }));
            listener(0, &quiet(0.05));
            std::thread::sleep(Duration::from_millis(i * 5));
            speech.want(None);
        }
        drop(speech);
        // The sound of a microphone may still arrive after that.
        listener(0, &quiet(0.05));
        assert!(since.elapsed() < Duration::from_secs(20), "{:?}", since.elapsed());
    }

    #[test]
    fn words_that_nobody_can_say_are_refused() {
        let speech = start("アリス");
        println!("{:?}", speech.languages());
        if speech.languages().iter().all(|language| language.id & 0x3ff == 9) {
            assert!(matches!(speech.status(), Status::OddWords | Status::NoLanguage));
        }
    }

    #[test]
    fn signs_are_not_spoken() {
        assert_eq!(spoken("Alice, clip that!"), "Alice clip that");
        assert_eq!(spoken("  don’t -- stop?  "), "don't stop");
        assert_eq!(spoken("+…' "), "");
        assert_eq!(spoken("أَلِيس، احفظ"), "أَلِيس احفظ");
        assert_eq!(spoken("アリス 撮って"), "アリス 撮って");
    }

    #[test]
    fn language_is_the_one_of_windows() {
        let (american, british, german, japanese) = (0x409, 0x809, 0x407, 0x411);
        assert_eq!(choose(&[german, american], None, american), Some(american));
        assert_eq!(choose(&[german, american], None, british), Some(american));
        assert_eq!(choose(&[german, american], Some(german), american), Some(german));
        assert_eq!(choose(&[german, american], None, japanese), Some(american));
        assert_eq!(choose(&[german], None, japanese), Some(german));
        assert_eq!(choose(&[american], Some(german), american), Some(american), "it is gone");
        assert_eq!(choose(&[], None, american), None);
        assert!(language_name(american).starts_with("English"), "{}", language_name(american));
    }

    #[test]
    fn sound_is_made_thinner_without_changing_it() {
        let tone = |pitch: f32, rate: u32| {
            move |i: usize| (i as f32 / rate as f32 * pitch * std::f32::consts::TAU).sin() * 0.5
        };
        let thinned = |pitch: f32| {
            let sound: Vec<f32> =
                (0..audio::RATE as usize).flat_map(|i| [tone(pitch, audio::RATE)(i); 2]).collect();
            // In pieces of an odd size, as they come from a microphone.
            let mut thinner = Thinner::default();
            sound.chunks(2 * 441).flat_map(|piece| thinner.thin(piece)).collect::<Vec<_>>()
        };
        let low = thinned(440.0);
        assert!((15_950..=16_000).contains(&low.len()), "{}", low.len());
        // The first one that comes out lies where the middle of the first window was.
        for (i, &sample) in low.iter().enumerate() {
            let expected = (((i * 3 + 31) as f32 / 48_000.0) * 440.0 * std::f32::consts::TAU).sin();
            let difference = (f32::from(sample) / 32767.0 - expected * 0.5).abs();
            assert!(difference < 0.01, "{i}: {difference}");
        }
        // Otherwise this would come back as a tone of 4000.
        let loudest = thinned(12_000.0).into_iter().map(i16::unsigned_abs).max().unwrap();
        assert!(loudest < 200, "{loudest}");
    }

    #[test]
    fn only_so_much_sound_waits() {
        let line = Line::default();
        line.put(std::iter::repeat_n(1, RATE as usize * 15));
        line.put([2, 3]);
        assert_eq!(line.waiting.lock().unwrap().sound.len(), PATIENCE);
        let mut out = [0; 4];
        assert_eq!((line.take(&mut out), out), (4, [1, 0, 1, 0]));
        // Nothing but silence comes after the last sound.
        let line = Line::default();
        line.put([5]);
        assert_eq!((line.take(&mut out), out), (4, [5, 0, 0, 0]));
        line.close();
        assert_eq!(line.take(&mut out), 0);
    }
}
