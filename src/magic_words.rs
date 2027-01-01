//! Takes a clip when the person says words that they have chosen themselves.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::{PCWSTR, Result};

use crate::devices::{Card, Sound, SoundChoice};
use crate::keys::Action;
use crate::microphone::{self, Microphone};
use crate::mixer::Level;
use crate::speech::{self, Care, Language, Speech, spoken};

/// Nobody says them twice in such a short time and means it.
const PAUSE: Duration = Duration::from_secs(2);
/// So long after the last key somebody has finished writing the words.
const WRITTEN: Duration = Duration::from_millis(600);
/// How long the settings show what was heard.
const TRIAL_STAYS: Duration = Duration::from_secs(5);
/// A recording begins after the chime, which would be in it otherwise.
const CHIME_LENGTH: Duration = Duration::from_millis(600);

/// What the magic words do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Deed {
    #[default]
    SaveReplay,
    /// Starts a recording, or ends the one that is running.
    Record,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub on: bool,
    /// As the person has written them.
    pub words: String,
    pub deed: Deed,
    pub care: Care,
    /// Which language they speak, or none for the one of Windows.
    pub language: Option<u16>,
    /// Whether a short sound says that they were heard.
    pub chime: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            on: false,
            words: "Alice, clip that".into(),
            deed: Deed::default(),
            care: Care::default(),
            language: None,
            chime: true,
        }
    }
}

/// What came of trying the words out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trial {
    Heard,
    Almost,
}

/// What the settings show about it.
pub struct Listening<'a> {
    pub status: speech::Status,
    pub languages: Vec<Language>,
    pub microphone: microphone::Status,
    pub level: &'a Level,
    pub trial: Option<Trial>,
}

/// What matters from the rest of the app.
pub struct Around {
    /// The microphone the person speaks into.
    pub microphone: SoundChoice,
    /// The card on screen and the sound input of the game, neither of which is a microphone.
    pub card: Option<Card>,
    pub game: Option<Sound>,
    pub recording: bool,
    /// Whether the person only tries them out now, so that nothing should come of it.
    pub trying: bool,
}

pub struct MagicWords {
    /// Not the one for clips, which also hears nothing while the person leaves it out of them.
    microphone: Microphone,
    speech: Speech,
    level: Level,
    /// What it waits for, or none before the first time.
    words: Option<String>,
    /// The words that are being written, with the time of the last change.
    written: Option<(String, Instant)>,
    heard: Option<Instant>,
    /// When to start a recording.
    begin: Option<Instant>,
    trial: Option<(Instant, Trial)>,
}

impl MagicWords {
    /// `wake` is called whenever the words were heard or something else has changed.
    pub fn start(wake: impl Fn() + Clone + Send + Sync + 'static) -> Result<Self> {
        let (microphone, speech) = (Microphone::start(wake.clone())?, Speech::start(wake)?);
        microphone.listen(Some(speech.listener()));
        Ok(Self {
            microphone,
            speech,
            level: Level::default(),
            words: None,
            written: None,
            heard: None,
            begin: None,
            trial: None,
        })
    }

    /// Listens as the person wants it. Returns what to do if they have just said the words.
    pub fn refresh(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        around: Around,
    ) -> Option<Action> {
        self.write(ctx, spoken(&settings.words));
        let words = self.words.clone().filter(|words| settings.on && !words.is_empty());
        let on = words.is_some();
        self.microphone.want(microphone::Wanted {
            open: on,
            needed: on,
            choice: around.microphone,
            card: around.card,
            game: around.game,
        });
        let language = settings.language;
        self.speech.want(words.map(|words| speech::Wanted { words, language }));

        let (now, peak) = (Instant::now(), self.microphone.peak());
        if around.trying {
            self.level.update(peak, now);
            if on {
                ctx.request_repaint_after(Duration::from_millis(33));
            }
        } else {
            self.trial = None;
        }

        let heard = self.speech.heard();
        if heard.iter().any(|heard| heard.is_it(settings.care)) {
            if self.heard.is_none_or(|last| now - last >= PAUSE) {
                self.heard = Some(now);
                if settings.chime {
                    chime();
                }
                if around.trying {
                    self.trial = Some((now, Trial::Heard));
                } else if settings.deed == Deed::SaveReplay {
                    return Some(Action::SaveReplay);
                } else {
                    let waits = settings.chime && !around.recording;
                    self.begin = Some(now + if waits { CHIME_LENGTH } else { Duration::ZERO });
                }
            }
        } else if around.trying && heard.iter().any(|heard| heard.is_close()) {
            self.trial = Some((now, Trial::Almost));
        }

        if let Some(begin) = self.begin {
            if now >= begin {
                self.begin = None;
                return Some(Action::Record);
            }
            ctx.request_repaint_after(begin - now);
        }
        None
    }

    /// Changes the words, but not before the person has finished writing them.
    fn write(&mut self, ctx: &egui::Context, words: String) {
        if self.words.as_ref().is_none_or(|now| *now == words) {
            (self.words, self.written) = (Some(words), None);
            return;
        }
        let same = self.written.take().filter(|(written, _)| *written == words);
        let (words, since) = same.unwrap_or_else(|| (words, Instant::now()));
        match WRITTEN.checked_sub(since.elapsed()) {
            Some(left) => {
                ctx.request_repaint_after(left);
                self.written = Some((words, since));
            }
            None => self.words = Some(words),
        }
    }

    /// Whether saying the words now would be heard.
    pub fn is_listening(&self) -> bool {
        self.speech.status() == speech::Status::Listening && self.microphone.status().is_open
    }

    pub fn listening(&self) -> Listening<'_> {
        let trial = self.trial.filter(|(since, _)| since.elapsed() < TRIAL_STAYS);
        Listening {
            status: self.speech.status(),
            languages: self.speech.languages(),
            microphone: self.microphone.status(),
            level: &self.level,
            trial: trial.map(|(_, trial)| trial),
        }
    }
}

/// Plays a short, quiet sound, like two notes of a music box. It does not wait for the end.
fn chime() {
    static FILE: OnceLock<Vec<u8>> = OnceLock::new();
    let file = FILE.get_or_init(chime_file);
    let flags = SND_MEMORY | SND_ASYNC | SND_NODEFAULT;
    unsafe {
        let _ = PlaySoundW(PCWSTR(file.as_ptr().cast()), None, flags);
    }
}

/// The chime as Windows wants it, a whole WAV file.
fn chime_file() -> Vec<u8> {
    use std::f32::consts::TAU;
    const RATE: u32 = 48_000;
    /// The pitch of each note, and when it begins.
    const NOTES: [(f32, f32); 2] = [(1318.5, 0.0), (1975.5, 0.09)];
    const SECONDS: f32 = 0.5;
    let sample = |i: usize| {
        let time = i as f32 / RATE as f32;
        let note = |(pitch, begins): (f32, f32)| {
            let since = time - begins;
            if since < 0.0 {
                return 0.0;
            }
            let loud = (since / 0.004).min(1.0) * (-since * 11.0).exp();
            loud * ((since * pitch * TAU).sin() + 0.2 * (since * pitch * 2.0 * TAU).sin())
        };
        // Without a click at the end.
        let fade = ((SECONDS - time) / 0.03).clamp(0.0, 1.0);
        (NOTES.into_iter().map(note).sum::<f32>() * fade * 0.1 * 32767.0) as i16
    };
    let sound: Vec<u8> =
        (0..(SECONDS * RATE as f32) as usize).map(sample).flat_map(i16::to_le_bytes).collect();
    let length = sound.len() as u32;
    let mut file = Vec::with_capacity(44 + sound.len());
    file.extend(b"RIFF");
    file.extend((36 + length).to_le_bytes());
    file.extend(b"WAVEfmt ");
    // The kind of sound, one side, samples and bytes in a second, bytes and bits in a sample.
    file.extend(16u32.to_le_bytes());
    file.extend([1u16, 1].into_iter().flat_map(u16::to_le_bytes));
    file.extend([RATE, RATE * 2].into_iter().flat_map(u32::to_le_bytes));
    file.extend([2u16, 16].into_iter().flat_map(u16::to_le_bytes));
    file.extend(b"data");
    file.extend(length.to_le_bytes());
    file.extend(sound);
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Listener;
    use crate::speech::tests::say;

    /// Hears what is said to it, but not with the microphone of this PC.
    fn start() -> (MagicWords, Listener) {
        let speech = Speech::start(|| ()).unwrap();
        let listener = speech.listener();
        let words = MagicWords {
            microphone: Microphone::start(|| ()).unwrap(),
            speech,
            level: Level::default(),
            words: None,
            written: None,
            heard: None,
            begin: None,
            trial: None,
        };
        (words, listener)
    }

    /// Says something, and returns everything that comes of it. The microphone stays closed.
    fn hear(
        magic: &mut MagicWords,
        listener: &mut Listener,
        settings: &Settings,
        said: &str,
        (recording, trying): (bool, bool),
    ) -> Vec<Action> {
        let ctx = egui::Context::default();
        for piece in [say(said), vec![0.0; 120_000]].concat().chunks(960) {
            listener(0, piece);
        }
        let since = Instant::now();
        let mut all = Vec::new();
        while since.elapsed() < Duration::from_millis(1600) {
            // Somebody may be speaking in front of it while this runs.
            let gone = SoundChoice::Input { name: "gone".into(), id: "gone".into() };
            let around = Around { microphone: gone, card: None, game: None, recording, trying };
            all.extend(magic.refresh(&ctx, settings, around));
            std::thread::sleep(Duration::from_millis(10));
        }
        all
    }

    #[test]
    fn a_clip_is_taken_when_they_are_said() {
        let (mut magic, mut listener) = start();
        let mut settings = Settings { on: true, chime: false, ..Settings::default() };
        let (playing, trying) = ((false, false), (false, true));
        let mut say = |settings: &Settings, said: &str, now| {
            let done = hear(&mut magic, &mut listener, settings, said, now);
            (done, magic.listening().trial)
        };
        say(&settings, "", playing);
        assert_eq!(say(&settings, "Oh, that was close.", playing), (vec![], None));
        let replay = vec![Action::SaveReplay];
        assert_eq!(say(&settings, "Alice, clip that!", playing), (replay, None));

        // While the person tries them out, they only see that it works.
        std::thread::sleep(PAUSE);
        assert_eq!(say(&settings, "Alice, clip that!", trying), (vec![], Some(Trial::Heard)));

        // A recording begins once, even if they are said again at once.
        std::thread::sleep(PAUSE);
        settings.deed = Deed::Record;
        let twice = "Alice, clip that! Alice, clip that!";
        assert_eq!(say(&settings, twice, playing).0, [Action::Record]);

        std::thread::sleep(PAUSE);
        settings.on = false;
        assert_eq!(say(&settings, "Alice, clip that!", playing), (vec![], None));
        assert_eq!(magic.listening().status, speech::Status::Off);
    }

    #[test]
    fn words_count_when_they_are_written() {
        let (mut magic, _) = start();
        let ctx = egui::Context::default();
        let mut write = |words: &str| {
            magic.write(&ctx, words.into());
            magic.words.clone().unwrap()
        };
        assert_eq!(write("clip that"), "clip that", "the saved ones count at once");
        assert_eq!(write("save"), "clip that");
        assert_eq!(write("save me"), "clip that");
        std::thread::sleep(WRITTEN);
        assert_eq!(write("save me now"), "clip that", "it goes on");
        std::thread::sleep(WRITTEN);
        assert_eq!(write("save me now"), "save me now");
        assert_eq!(write(""), "save me now");
        std::thread::sleep(WRITTEN);
        assert_eq!(write(""), "");
    }

    #[test]
    fn chime_is_short_and_quiet() {
        let file = chime_file();
        let sound: Vec<i16> =
            file[44..].as_chunks::<2>().0.iter().map(|&s| i16::from_le_bytes(s)).collect();
        let length = Duration::from_secs_f32(sound.len() as f32 / 48_000.0);
        assert!(length < CHIME_LENGTH, "{length:?}");
        let loudest = sound.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((2_000..8_000).contains(&loudest), "{loudest}");
        assert!(sound.last().unwrap().abs() < 20 && sound[0] == 0);
        // What Windows needs to know before it can play this. Playing it here would disturb the
        // test that looks for programs with sound.
        let number = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        assert_eq!([&file[..4], &file[8..16], &file[36..40]], [&b"RIFF"[..], b"WAVEfmt ", b"data"]);
        assert_eq!((number(4), number(40)), (file.len() as u32 - 8, file.len() as u32 - 44));
        assert_eq!(
            [number(16), number(20), number(24), number(28)],
            [16, 0x1_0001, 48_000, 96_000]
        );
        assert_eq!(number(32), 0x10_0002);
    }
}
