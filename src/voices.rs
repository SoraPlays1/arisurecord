//! The voices of a clip: sounds that are added to what it shows, such as microphones and Discord.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Button, Popup, PopupCloseBehavior, Rect, UiBuilder};
use serde::{Deserialize, Serialize};
use windows::core::Result;

use crate::capture::Subject;
use crate::devices::{Card, Sound, SoundChoice};
use crate::filter;
use crate::filter_menu::{self, SoundCheck};
use crate::layout_menu::note;
use crate::microphone::{self, Microphone, Problem};
use crate::mixer::{self, Level, Menu, Strip};
use crate::pc_sound::{self, Sounds};
use crate::programs;
use crate::recorder::Feed;
use crate::theme::{self, Icon};

/// How often to look which programs play sound while the person chooses one.
const LOOK_EVERY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    /// The program or the screen that the window shows in place of the card. It plays by itself, so
    /// only clips need it. There is always exactly one, and it comes first.
    Exhibit,
    Microphone(SoundChoice),
    /// Everything the PC plays, except for what the clip shows, which is in it already.
    Desktop,
    /// One program, by its file.
    Program(String),
}

/// One voice as it is remembered between runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    pub source: Source,
    /// Whether it goes into clips.
    pub on: bool,
    /// 1 leaves it as loud as it is.
    pub volume: f32,
    /// What to leave out of it, which only matters for a microphone.
    #[serde(default)]
    pub filter: filter::Settings,
}

impl Voice {
    /// Voices are often quiet next to a game, so they can be made louder than they are.
    const LOUDEST: f32 = 2.0;

    pub fn new(source: Source) -> Self {
        Self { source, on: true, volume: 1.0, filter: filter::Settings::default() }
    }

    /// What people have who never changed anything: themselves, and friends in a call.
    pub fn usual() -> Vec<Self> {
        vec![Self::new(Source::Microphone(SoundChoice::Auto)), Self::new(Source::Desktop)]
    }

    fn name(&self) -> String {
        match &self.source {
            Source::Exhibit => "Picture".into(),
            Source::Microphone(_) => "Microphone".into(),
            Source::Desktop => "Desktop".into(),
            Source::Program(file) => programs::name(file),
        }
    }
}

/// What the clip shows, as far as it matters for hearing nothing twice.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    /// It comes with everything the PC plays.
    Screen,
    /// It comes with the sound of this process, whose file this is.
    Program(u32, Option<String>),
}

impl Shown {
    /// `captured` is what the viewer shows in place of the card.
    fn of(subject: &Subject, captured: Option<&Subject>) -> Self {
        match subject {
            Subject::Viewer => match captured {
                Some(captured) => Self::of(captured, None),
                None => Self::Program(std::process::id(), None),
            },
            Subject::MainScreen | Subject::Screen(_) => Self::Screen,
            Subject::Window(window) => {
                let process = window.process();
                Self::Program(process, programs::file_of(process))
            }
        }
    }
}

/// What to listen to for a voice that is no microphone, or why that would be heard twice.
/// `desktop` is whether everything the PC plays is a voice already.
fn sounds(
    source: &Source,
    clip: &Clip,
    desktop: bool,
) -> std::result::Result<Sounds, &'static str> {
    if *source == Source::Exhibit {
        return match (&clip.subject, &clip.shown) {
            (Subject::Viewer, Shown::Screen) => Ok(Sounds::EverythingBut(std::process::id())),
            (Subject::Viewer, Shown::Program(process, _)) => Ok(Sounds::Process(*process)),
            _ => Err("Not in clips of something else"),
        };
    }
    let Shown::Program(process, shown) = &clip.shown else {
        return Err("The screen has it already");
    };
    match source {
        Source::Program(file) if shown.as_ref() == Some(file) => Err("The clip shows it already"),
        Source::Program(_) if desktop => Err("Part of Desktop already"),
        Source::Program(file) => Ok(Sounds::Program(file.clone())),
        _ => Ok(Sounds::EverythingBut(*process)),
    }
}

/// What is being recorded, or would be.
struct Clip {
    subject: Subject,
    captured: Option<Subject>,
    shown: Shown,
}

impl Clip {
    fn new(subject: Subject, captured: Option<Subject>) -> Self {
        let shown = Shown::of(&subject, captured.as_ref());
        Self { subject, captured, shown }
    }
}

enum Ear {
    Microphone(Microphone),
    Pc(pc_sound::Ear),
}

struct Line {
    /// No other voice ever has this number.
    id: u64,
    voice: Voice,
    ear: Ear,
    level: Level,
    /// Whether one of its menus is open. The person would then like to see that it works.
    trying: bool,
    check: SoundCheck,
    /// What the person was told during this recording.
    told: Option<Problem>,
}

impl Line {
    /// What the microphone should do. It listens all the time, so that its hearts always light up.
    /// `clip` is whether something is being recorded or kept ready.
    fn wanted(&self, choice: &SoundChoice, clip: bool, around: &Around) -> microphone::Wanted {
        microphone::Wanted {
            open: self.voice.on,
            needed: clip || self.trying,
            choice: choice.clone(),
            card: around.card.clone(),
            game: around.game.clone(),
        }
    }

    fn peak(&self) -> f32 {
        match &self.ear {
            Ear::Microphone(microphone) => microphone.peak(),
            Ear::Pc(ear) => ear.peak(),
        }
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Voices {
    lines: Vec<Line>,
    next: u64,
    /// The clip session that hears them.
    session: Option<u64>,
    clip: Clip,
    playing: Playing,
    wake: Wake,
}

/// The programs that play sound, looked up beside the window, because it takes a moment.
#[derive(Default)]
struct Playing {
    asked: Option<Instant>,
    files: Arc<Mutex<Vec<String>>>,
}

/// What the voices need to know about the rest of the app.
pub struct Around<'a> {
    /// The clip session that is running, if there is one.
    pub feed: Option<Feed>,
    /// Whether the person is recording. That is when they have to know about problems.
    pub recording: bool,
    pub subject: &'a Subject,
    /// What the viewer shows in place of the card.
    pub captured: Option<&'a Subject>,
    /// The card on screen and the sound input of the game, neither of which is a voice.
    pub card: Option<Card>,
    pub game: Option<Sound>,
    /// Whether the person can see how loud everything is.
    pub visible: bool,
}

impl Voices {
    /// `wake` is called whenever something changes.
    pub fn start(voices: Vec<Voice>, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let mut all = Self {
            lines: Vec::new(),
            next: 1,
            session: None,
            clip: Clip::new(Subject::Viewer, None),
            playing: Playing::default(),
            wake: Arc::new(wake),
        };
        let (mut first, others): (Vec<_>, Vec<_>) =
            voices.into_iter().partition(|voice| voice.source == Source::Exhibit);
        first.push(Voice::new(Source::Exhibit));
        for mut voice in first.into_iter().take(1).chain(others) {
            voice.volume = voice.volume.clamp(0.0, Voice::LOUDEST);
            voice.filter.quietest = voice.filter.quietest.clamp(filter::Settings::EVERYTHING, 0.0);
            all.add(voice)?;
        }
        Ok(all)
    }

    fn add(&mut self, voice: Voice) -> Result<()> {
        let ear = match voice.source {
            Source::Microphone(_) => {
                let wake = self.wake.clone();
                Ear::Microphone(Microphone::start(move || wake())?)
            }
            _ => Ear::Pc(pc_sound::Ear::default()),
        };
        let (id, level, check) = (self.next, Level::default(), SoundCheck::default());
        self.next += 1;
        self.lines.push(Line { id, voice, ear, level, trying: false, check, told: None });
        // The new one has to be told where to send what it hears.
        self.session = None;
        Ok(())
    }

    /// What to remember.
    pub fn saved(&self) -> Vec<Voice> {
        self.lines.iter().map(|line| line.voice.clone()).collect()
    }

    /// How many there are, with the one of the exhibit.
    pub fn count(&self) -> usize {
        self.lines.len()
    }

    /// Whether clips have the person's own voice in them.
    pub fn has_microphone(&self) -> bool {
        let is_microphone = |line: &Line| matches!(line.voice.source, Source::Microphone(_));
        self.lines.iter().any(|line| line.voice.on && is_microphone(line))
    }

    /// The microphone that the person speaks into, even if they leave it out of clips.
    pub fn microphone(&self) -> SoundChoice {
        let choice = |line: &Line| match &line.voice.source {
            Source::Microphone(choice) => Some(choice.clone()),
            _ => None,
        };
        let in_clips = self.lines.iter().filter(|line| line.voice.on).find_map(choice);
        in_clips.or_else(|| self.lines.iter().find_map(choice)).unwrap_or_default()
    }

    /// The names of all that are added to a clip now.
    pub fn names(&self) -> Vec<String> {
        let goes_in = |line: &&Line| match line.voice.source {
            _ if !line.voice.on => false,
            Source::Exhibit => false,
            Source::Microphone(_) => true,
            _ => self.sounds(&line.voice.source).is_ok(),
        };
        self.lines.iter().filter(goes_in).map(|line| line.voice.name()).collect()
    }

    fn sounds(&self, source: &Source) -> std::result::Result<Sounds, &'static str> {
        let desktop =
            self.lines.iter().any(|line| line.voice.on && line.voice.source == Source::Desktop);
        sounds(source, &self.clip, desktop)
    }

    /// Listens to what is needed now, and to nothing else. Returns a problem that the person has to
    /// know about for their recording, once.
    pub fn refresh(&mut self, around: Around) -> Option<&'static str> {
        if self.clip.subject != *around.subject || self.clip.captured.as_ref() != around.captured {
            self.clip = Clip::new(around.subject.clone(), around.captured.cloned());
        }
        let session = around.feed.as_ref().map(|feed| feed.id);
        let wanted: Vec<_> =
            self.lines.iter().map(|line| self.sounds(&line.voice.source)).collect();
        let is_new = session != self.session;
        self.session = session;
        let mut news = None;
        for (line, sounds) in self.lines.iter_mut().zip(wanted) {
            let listener = || around.feed.as_ref().map(|feed| feed.voice_listener(line.id));
            let wanted = match &line.voice.source {
                Source::Microphone(choice) => line.wanted(choice, session.is_some(), &around),
                _ => microphone::Wanted::default(),
            };
            match (&mut line.ear, &line.voice.source) {
                (Ear::Microphone(microphone), Source::Microphone(choice)) => {
                    if is_new {
                        microphone.listen(listener());
                    }
                    microphone.set_volume(line.voice.volume);
                    microphone.set_filter(line.voice.filter);
                    microphone.want(wanted);
                    let problem = microphone.status().problem.filter(|_| around.recording);
                    if problem != line.told {
                        line.told = problem;
                        // Not everyone has a microphone or speaks all the time, and they know.
                        news = news.or(problem.filter(|problem| match problem {
                            Problem::NotFound => *choice != SoundChoice::Auto,
                            Problem::Silent => false,
                            _ => true,
                        }));
                    }
                }
                (Ear::Pc(ear), _) => {
                    if is_new {
                        ear.listen(listener());
                    }
                    ear.set_volume(line.voice.volume);
                    let needed = line.voice.on && (session.is_some() || around.visible);
                    // While the card is shown, it has a sound of its own.
                    let needed = needed
                        && (line.voice.source != Source::Exhibit || around.captured.is_some());
                    ear.want(sounds.ok().filter(|_| needed));
                }
                _ => {}
            }
        }
        news.map(Problem::text)
    }

    /// Looks how loud they are now.
    pub fn measure(&mut self, now: Instant) {
        for line in &mut self.lines {
            line.level.update(line.peak(), now);
        }
    }

    /// Nobody can have a menu open while the controls are hidden. How loud it was in the meantime
    /// does not matter when they are back.
    pub fn hidden(&mut self) {
        for line in &mut self.lines {
            line.trying = false;
            line.check.stop();
            line.peak();
        }
    }

    /// Shows one of them. `inputs` are all sound inputs, and `game` is the one the game comes from.
    pub fn strip(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        inputs: &[Sound],
        game: Option<&Sound>,
    ) {
        let sounds = self.sounds(&self.lines[index].voice.source);
        let line = &mut self.lines[index];
        let microphone = match &line.ear {
            Ear::Microphone(microphone) => microphone.status(),
            Ear::Pc(_) => microphone::Status::default(),
        };
        let problem = microphone.problem;
        let about = match (&line.ear, &line.voice.source, sounds) {
            _ if !line.voice.on => "Not in your clips",
            (Ear::Microphone(_), ..) => match &microphone.input {
                Some(input) if microphone.is_open => &input.name,
                Some(_) => "Bluetooth: only listens while you make clips",
                None => "Starting…",
            },
            (_, _, Err(why)) => why,
            (_, Source::Desktop, _) => "Discord and everything else you hear",
            (_, Source::Exhibit, _) => "Plays by itself, this is for clips",
            (Ear::Pc(ear), ..) if ear.is_open() => "In your clips",
            _ => "Not running now",
        };
        let (name, on) = (line.voice.name(), line.voice.on);
        let strip = Strip {
            name: &name,
            icon: match line.ear {
                Ear::Microphone(_) => Icon::Microphone,
                Ear::Pc(_) => Icon::Speaker,
            },
            about,
            problem: problem.map(Problem::text),
            on,
            switch: if on { "Leave it out of clips" } else { "Add it to clips" },
            volume: line.voice.volume,
            loudest: Voice::LOUDEST,
            level: &line.level,
            gets_through: match &line.ear {
                Ear::Microphone(microphone) => microphone.gets_through(),
                Ear::Pc(_) => true,
            },
            filter: match line.ear {
                Ear::Microphone(_) => Some(!line.voice.filter.is_off()),
                Ear::Pc(_) => None,
            },
        };
        let (source, mut remove) = (&mut line.voice.source, false);
        let (filter, check) = (&mut line.voice.filter, &mut line.check);
        let (change, open) = mixer::strip(ui, &strip, |ui, menu| {
            ui.set_max_width(330.0);
            if let (Menu::Filter, Ear::Microphone(microphone)) = (menu, &line.ear) {
                filter_menu::show(ui, filter, check, microphone, &strip);
                return;
            }
            match source {
                Source::Exhibit => {
                    note(
                        ui,
                        "What Arisurecord shows now plays its own sound, so Arisurecord does not \
                         play it a second time. This volume is only for your clips. Friends who \
                         watch this window in Discord see it but do not hear it.",
                        false,
                    );
                    return;
                }
                Source::Microphone(choice) => {
                    // The game is in the clip already.
                    let voices =
                        inputs.iter().filter(|input| Some(&input.id) != game.map(|g| &g.id));
                    mixer::inputs(ui, choice, "Automatic (the one Windows uses)", voices);
                    ui.separator();
                    let help = match (on, problem) {
                        (true, Some(problem)) => problem.text(),
                        (true, None) => {
                            "Say something. The hearts light up when the right one is chosen."
                        }
                        (false, _) => "It is switched off, so it is not in your clips.",
                    };
                    note(ui, help, problem.is_some());
                }
                Source::Desktop => note(
                    ui,
                    "Your friends in Discord, music, and everything else this PC plays. The game \
                     is not in it, because it has a volume of its own.",
                    false,
                ),
                Source::Program(_) => note(
                    ui,
                    &format!("Only what {name} plays. It is heard again whenever it is running."),
                    false,
                ),
            }
            ui.separator();
            remove = ui.button("Remove").clicked();
        });
        line.trying = open.is_some();
        if open != Some(Menu::Filter) {
            line.check.stop();
        }
        match change {
            Some(mixer::Change::Switch) => line.voice.on = !on,
            Some(mixer::Change::Volume(volume)) => {
                line.voice.volume = volume;
                line.voice.on = true;
            }
            None => {}
        }
        if remove {
            Popup::close_all(ui.ctx());
            self.lines.remove(index);
        }
    }

    /// A button for one more, with everything there is to choose from.
    pub fn add_button(
        &mut self,
        ui: &mut egui::Ui,
        place: Rect,
        inputs: &[Sound],
        game: Option<&Sound>,
    ) {
        // In a part of its own, so that what comes next does not move.
        let button = ui
            .new_child(UiBuilder::new().max_rect(place))
            .put(place, Button::new("Add a sound…").min_size(place.size()))
            .on_hover_text("A microphone, Discord or any other program");
        let mut added = None;
        Popup::from_toggle_button_response(&button)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.reset_style();
                ui.set_max_width(330.0);
                let tallest = theme::menu_height(ui.ctx());
                egui::ScrollArea::vertical()
                    .max_height(tallest)
                    .show(ui, |ui| added = self.choices(ui, inputs, game));
            });
        if let Some(source) = added {
            Popup::close_all(ui.ctx());
            // Without a thread for it there is no voice, and nothing else is lost.
            let _ = self.add(Voice::new(source));
        }
    }

    fn choices(
        &mut self,
        ui: &mut egui::Ui,
        inputs: &[Sound],
        game: Option<&Sound>,
    ) -> Option<Source> {
        let mut chosen = None;
        let has = |source: &Source| self.lines.iter().any(|line| line.voice.source == *source);
        let mut offer = |ui: &mut egui::Ui, name: &str, source: Source| {
            if theme::option(ui, false, name).clicked() {
                chosen = Some(source);
            }
        };
        if !has(&Source::Desktop) {
            theme::heading(ui, "Everything you hear");
            offer(ui, "Desktop", Source::Desktop);
            ui.separator();
        }

        theme::heading(ui, "Microphones");
        let in_use: Vec<String> = self
            .lines
            .iter()
            .filter_map(|line| match (&line.ear, &line.voice.source) {
                (_, Source::Microphone(SoundChoice::Input { id, .. })) => Some(id.clone()),
                (Ear::Microphone(open), _) => open.status().input.map(|input| input.id),
                _ => None,
            })
            .chain(game.map(|game| game.id.clone()))
            .collect();
        let mut free = inputs.iter().filter(|input| !in_use.contains(&input.id)).peekable();
        if free.peek().is_none() {
            note(ui, "There are no others.", false);
        }
        for input in free {
            let choice = SoundChoice::Input { name: input.name.clone(), id: input.id.clone() };
            offer(ui, &input.name, Source::Microphone(choice));
        }

        ui.separator();
        theme::heading(ui, "Only one program");
        let files = self.playing.files(&self.wake);
        let files = files.into_iter().map(Source::Program).filter(|program| !has(program));
        let mut any = false;
        for source in files {
            any = true;
            offer(ui, &Voice::new(source.clone()).name(), source);
        }
        if !any {
            note(ui, "Programs appear here while they play sound.", false);
        } else if has(&Source::Desktop) {
            let help = "Desktop has all of them already. Switch it off to have only the programs \
                        you add, each with its own volume.";
            note(ui, help, false);
        }
        ui.ctx().request_repaint_after(LOOK_EVERY);
        chosen
    }
}

impl Playing {
    fn files(&mut self, wake: &Wake) -> Vec<String> {
        if self.asked.is_none_or(|asked| asked.elapsed() > LOOK_EVERY) {
            self.asked = Some(Instant::now());
            let (files, wake) = (self.files.clone(), wake.clone());
            std::thread::spawn(move || {
                *files.lock().unwrap() = programs::playing();
                wake();
            });
        }
        self.files.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Window;

    #[test]
    fn nothing_is_heard_twice() {
        let discord = Source::Program("Discord.exe".into());
        let viewer = Clip::new(Subject::Viewer, None);
        let own = std::process::id();
        assert_eq!(sounds(&Source::Desktop, &viewer, true), Ok(Sounds::EverythingBut(own)));
        assert_eq!(sounds(&discord, &viewer, false), Ok(Sounds::Program("Discord.exe".into())));
        assert!(sounds(&discord, &viewer, true).is_err(), "it is part of the desktop");
        // A window brings its own sound, so the desktop is everything but that.
        let any = Window { handle: 1, title: String::new() };
        let shown = Shown::Program(20, Some("Discord.exe".into()));
        let mut window = Clip { subject: Subject::Window(any), captured: None, shown };
        assert_eq!(sounds(&Source::Desktop, &window, true), Ok(Sounds::EverythingBut(20)));
        assert!(sounds(&discord, &window, false).is_err());
        assert!(sounds(&Source::Exhibit, &window, false).is_err());
        // The viewer can show that window too, and then the app has to add its sound itself.
        window.subject = Subject::Viewer;
        assert_eq!(sounds(&Source::Exhibit, &window, true), Ok(Sounds::Process(20)));
        assert_eq!(sounds(&Source::Desktop, &window, true), Ok(Sounds::EverythingBut(20)));
        // A screen has everything already.
        let mut screen = Clip::new(Subject::Screen("main".into()), None);
        for source in [&Source::Desktop, &discord, &Source::Exhibit] {
            assert!(sounds(source, &screen, false).is_err());
        }
        screen.subject = Subject::Viewer;
        assert_eq!(sounds(&Source::Exhibit, &screen, true), Ok(Sounds::EverythingBut(own)));
        assert!(sounds(&Source::Desktop, &screen, true).is_err());
    }

    #[test]
    fn the_microphone_always_listens() {
        let mut voices = Voices::start(Voice::usual(), || ()).unwrap();
        let around = Around {
            feed: None,
            recording: false,
            subject: &Subject::Viewer,
            captured: None,
            card: None,
            game: None,
            visible: false,
        };
        let line = &mut voices.lines[1];
        let wanted = |line: &Line, clip| {
            let wanted = line.wanted(&SoundChoice::Auto, clip, &around);
            (wanted.open, wanted.needed)
        };
        assert_eq!(wanted(line, false), (true, false), "also without a clip");
        assert_eq!(wanted(line, true), (true, true));
        line.trying = true;
        assert_eq!(wanted(line, false), (true, true));
        line.voice.on = false;
        assert!(!wanted(line, true).0, "it is switched off");
        voices.hidden();
        assert!(!voices.lines[1].trying);
    }

    #[test]
    fn voices_are_kept_and_named() {
        let mut voices = Voices::start(Voice::usual(), || ()).unwrap();
        let all = voices.saved();
        assert_eq!(all[0].source, Source::Exhibit);
        assert_eq!(all[1..], Voice::usual());
        assert_eq!(
            Voices::start(all.clone(), || ()).unwrap().saved(),
            all,
            "it stays the only one"
        );
        assert_eq!(voices.names(), ["Microphone", "Desktop"]);
        assert!(voices.has_microphone());
        voices.add(Voice::new(Source::Program("Discord.exe".into()))).unwrap();
        assert_eq!(voices.names(), ["Microphone", "Desktop"], "Discord is part of the desktop");
        voices.lines[2].voice.on = false;
        voices.lines[1].voice.on = false;
        assert_eq!(voices.names(), ["Discord"]);
        assert!(!voices.has_microphone());
        let loud = Voice { volume: 99.0, ..Voice::new(Source::Desktop) };
        assert_eq!(Voices::start(vec![loud], || ()).unwrap().saved()[1].volume, Voice::LOUDEST);
    }
}
