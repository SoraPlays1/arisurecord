//! The window: the picture, the controls that appear over it, and the messages.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::emath::easing::cubic_out;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, Rect, Sense, Stroke, StrokeKind, TextureId,
    Vec2, ViewportCommand, pos2, vec2,
};
use eframe::egui_wgpu::RenderState;
use serde::{Deserialize, Serialize};

use crate::audio::{self, Audio};
use crate::camera::{Camera, CameraChoice};
use crate::capture::{self, Subject};
use crate::clip_menu::{self, clock_text};
use crate::clip_view::ClipView;
use crate::clips::{self, Clips};
use crate::clock::{self, Pace};
use crate::colors::Theme;
use crate::devices::{Card, SavedCard, SoundChoice};
use crate::edit::Edit;
use crate::effects::{Amounts, Effects, LOOKS};
use crate::exhibit::Exhibit;
use crate::files;
use crate::gpu::{Screen, Sheet};
use crate::hotkeys::Hotkeys;
use crate::inset::{self, Inset};
use crate::keys::{Action, Keys};
use crate::layout::{Layout, Picture, Scene, Shape, Spot, arrange, fit, part};
use crate::layout_menu::{self, Choices, Request};
use crate::library_page::{self, LibraryPage};
use crate::magic_words::{self, MagicWords};
use crate::microphone;
use crate::mixer::{self, Level};
use crate::modes::{Mode, menu_modes};
use crate::mouse::{self, CORNERS, Hold, Pictures};
use crate::picture_folder::{Event, PictureFolder};
use crate::recorder::{self, Feed, Recorder};
use crate::settings_page::{self, SettingsPage, red};
use crate::spout;
use crate::stickers::Album;
use crate::theme::{self, Icon, Suit};
use crate::update::{self, Failure, Updater};
use crate::video::{self, Phase, Problem, Video};
use crate::voices::{self, Source, Voice, Voices};

/// How long the controls stay after the mouse stops, where they lie on top of the picture.
const CONTROLS_STAY: f32 = 2.5;
/// How long full screen says how to leave it again.
const FULL_SCREEN_HINT_STAYS: Duration = Duration::from_secs(4);
/// How tall the controls are.
const CONTROLS_HEIGHT: f32 = 204.0;
/// A window that is less wide than this shows one card with controls at a time.
const ROOM_FOR_ALL: f32 = 780.0;
/// If less than this would be left of the picture, the controls have no place of their own.
const LEAST_PICTURE: f32 = 180.0;
/// How long a new version is announced before it only shows while the mouse is in use.
const OFFER_STAYS: Duration = Duration::from_secs(12);
/// How long a new camera picture waits for the game's next one, so that one drawing shows both.
const CAMERA_WAITS: Duration = Duration::from_millis(20);

/// How long the window says that a clip was saved, or why not.
const CLIP_NEWS_STAYS: Duration = Duration::from_secs(8);
/// How long full screen says that a clip is being made of the same screen. After that, nothing but
/// the game is in the clip.
const HEART_STAYS: Duration = Duration::from_secs(3);
/// How often the Clips menu looks for windows that were opened or closed.
const LIST_WINDOWS_EVERY: Duration = Duration::from_secs(1);

/// Everything remembered between runs. Windows position and size are remembered by eframe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    exhibit: Exhibit,
    /// The chosen card, or none to pick one automatically.
    card: Option<SavedCard>,
    /// The chosen mode, or none for the best one.
    mode: Option<Mode>,
    sound: SoundChoice,
    volume: f32,
    muted: bool,
    effects: Effects,
    layout: Layout,
    clips: Clips,
    magic_words: magic_words::Settings,
    keys: Keys,
    theme: Theme,
    voices: Vec<Voice>,
    /// Edited clips that were never saved.
    unfinished: Vec<Edit>,
    /// Only read, from version 0.9.0.
    #[serde(skip_serializing)]
    microphone: microphone::Settings,
}

impl Settings {
    /// Puts right what an older version or a person may have written.
    fn loaded(mut self) -> Self {
        self.volume = self.volume.clamp(0.0, 1.0);
        self.clips = self.clips.loaded();
        // The card can only be open once, and the rest would be of no use twice.
        let exhibit = &self.exhibit;
        self.layout.inset.exhibit.take_if(|inset| inset == exhibit || *inset == Exhibit::Nothing);
        let old = std::mem::take(&mut self.microphone);
        if old != microphone::Settings::default() {
            let source = Source::Microphone(old.choice);
            self.voices = vec![
                Voice { on: old.on, volume: old.volume, ..Voice::new(source) },
                Voice::new(Source::Desktop),
            ];
        }
        self
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            exhibit: Exhibit::Card,
            card: None,
            mode: None,
            sound: SoundChoice::Auto,
            volume: 1.0,
            muted: false,
            effects: Effects::default(),
            layout: Layout::default(),
            clips: Clips::default(),
            magic_words: magic_words::Settings::default(),
            keys: Keys::default(),
            theme: Theme::default(),
            voices: Voice::usual(),
            unfinished: Vec::new(),
            microphone: microphone::Settings::default(),
        }
    }
}

const SETTINGS: &str = "settings";
/// Where eframe keeps the window's position and size.
const WINDOW: &str = "window";
pub const WINDOW_SIZE: egui::Vec2 = vec2(1280.0, 720.0);
pub const SMALLEST_WINDOW: egui::Vec2 = vec2(480.0, 270.0);

/// The part of what eframe saves about the window that can be wrong.
#[derive(Deserialize)]
struct SavedWindow {
    normal_geometry: SavedGeometry,
}

#[derive(Deserialize)]
struct SavedGeometry {
    inner_size_points: egui::Vec2,
}

pub struct App {
    /// The window as Windows knows it.
    handle: isize,
    settings: Settings,
    video: Video,
    /// Whether the pictures of `video` are drawn as they come, which they always are.
    at_once: Arc<AtomicBool>,
    /// The second picture.
    inset: Option<Inset>,
    /// What was shown before the card was turned on.
    before_card: Option<Exhibit>,
    audio: Audio,
    voices: Voices,
    magic_words: MagicWords,
    /// How loud the game is.
    level: Level,
    screen: Screen,
    camera: Option<Camera>,
    /// What the mouse is moving.
    held: Option<Hold>,
    layouts: PictureFolder<Picture>,
    frame: LayoutPicture,
    album: Album,
    recorder: Recorder,
    /// Draws the viewer for clips while it is being recorded.
    clip_view: Option<ClipView>,
    /// How often it is drawn while there is no card to say when.
    clip_pace: Pace,
    /// Whether every picture counts even if the window is minimised.
    in_clips: Arc<AtomicBool>,
    /// What the Clips menu offers, and when that was looked up.
    clip_choices: Option<(Instant, clip_menu::Choices)>,
    /// The last thing that happened to a clip, and when.
    clip_news: Option<(Instant, ClipNews)>,
    /// Folders the person has chosen: for clips, and for replays.
    chosen_folders: [Arc<Mutex<Option<PathBuf>>>; 2],
    hotkeys: Hotkeys,
    settings_page: SettingsPage,
    library_page: LibraryPage,
    /// Whether the game cannot be heard, because the person wants that or because a clip plays.
    silent: bool,
    /// The card on screen, or the last one that was.
    sound_card: Option<Card>,
    /// What was last asked to be played.
    played: Option<(Option<SoundChoice>, Option<Card>)>,
    menu_open: bool,
    controls_shown: bool,
    /// Since when the window fills the screen.
    full_since: Option<Instant>,
    /// The card that is shown when there is only room for one.
    tab: usize,
    /// The last saved position and size that can be used again.
    window: Option<String>,
    updater: Updater,
    /// When the window first showed that there is a new version.
    offered: Option<Instant>,
    /// Set when the app should open again after closing, to run the version just installed.
    restart: Arc<AtomicBool>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        exe: PathBuf,
        restart: Arc<AtomicBool>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        theme::apply(&cc.egui_ctx);
        let gpu = cc.wgpu_render_state.as_ref().ok_or("This PC has no DirectX 12 graphics")?;

        let settings: Settings =
            cc.storage.and_then(|s| eframe::get_value(s, SETTINGS)).unwrap_or_default();
        let settings = settings.loaded();
        theme::paint(&cc.egui_ctx, handle(cc), &settings.theme.palette());

        let window = cc.storage.and_then(usable_window);
        if window.is_none() {
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::InnerSize(WINDOW_SIZE));
        }

        let folder =
            |name| eframe::storage_dir(crate::NAME).unwrap_or_default().with_file_name(name);

        let wake = || {
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        };
        let handle = handle(cc);
        let mut settings = settings;
        // In 0.13 that is what turning the card off led to, and nobody wants to see it.
        let own = capture::screen_of(handle).map(Exhibit::Screen);
        if !settings.clips.told && Some(&settings.exhibit) == own.as_ref() {
            settings.exhibit = Exhibit::Nothing;
        }
        let in_clips = Arc::new(AtomicBool::new(false));
        let at_once = Arc::new(AtomicBool::new(true));
        Ok(Self {
            handle,
            video: Video::start(
                settings.exhibit.clone(),
                settings.card.clone(),
                settings.mode,
                new_picture(&cc.egui_ctx, handle, &in_clips, &at_once),
            ),
            at_once,
            inset: None,
            before_card: None,
            audio: Audio::start(None, settings.volume, settings.muted, wake())?,
            voices: Voices::start(settings.voices.clone(), wake())?,
            magic_words: MagicWords::start(wake())?,
            level: Level::default(),
            screen: Screen::new(&gpu.device),
            camera: None,
            held: None,
            layouts: PictureFolder::new(
                folder("layouts"),
                "Choose a layout picture",
                Picture::load,
                wake(),
            ),
            frame: LayoutPicture::default(),
            album: Album::new(folder("pictures"), wake()),
            recorder: Recorder::new(wake()),
            clip_view: None,
            in_clips,
            clip_choices: None,
            clip_news: None,
            chosen_folders: Default::default(),
            hotkeys: Hotkeys::start(wake()),
            settings_page: SettingsPage::default(),
            library_page: LibraryPage::new(settings.unfinished.clone(), wake()),
            silent: settings.muted,
            settings,
            sound_card: None,
            played: None,
            clip_pace: Pace::default(),
            menu_open: false,
            controls_shown: false,
            full_since: None,
            tab: 0,
            window,
            updater: Updater::start(exe, wake()),
            offered: None,
            restart,
        })
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // The next key is the new one for something, so for now no key does anything.
        let asking = self.settings_page.is_asking();
        let anywhere = if asking { Vec::new() } else { self.settings.keys.anywhere() };
        self.hotkeys.use_keys(anywhere);
        let mut pressed = self.hotkeys.pressed();
        if !asking {
            let editing = self.library_page.is_editing() && !self.settings_page.is_open;
            pressed.extend(self.settings.keys.pressed(ctx, editing));
            let leave = ctx.input(|i| i.key_pressed(Key::Escape) && !i.modifiers.any());
            let free = !ctx.any_popup_open() && !self.settings_page.is_open;
            if leave && free && !ctx.egui_wants_keyboard_input() {
                if self.library_page.is_open() {
                    self.library_page.back();
                } else if is_fullscreen(ctx) {
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                }
            }
        }
        for action in pressed {
            self.act(ctx, action);
        }
    }

    fn act(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Record => self.toggle_recording(),
            Action::SaveReplay => self.save_replay(),
            Action::ReplayBuffer => self.toggle_replay_buffer(),
            Action::Mute => self.set_muted(!self.settings.muted),
            Action::Effects => self.settings.effects.on = !self.settings.effects.on,
            Action::FullScreen => {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!is_fullscreen(ctx)));
            }
            Action::Card => self.toggle_card(),
            Action::Swap => self.swap_pictures(),
            Action::Library => self.library_page.toggle(),
            Action::Settings => self.settings_page.toggle(),
            Action::Play | Action::Split | Action::Remove | Action::Undo | Action::Redo => {
                self.library_page.act(action);
            }
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.settings.muted = muted;
    }

    /// Keeps the library going, whether it is open or not.
    fn refresh_library(&mut self, ctx: &egui::Context, gpu: &RenderState) {
        let recording = self.recorder.recording();
        let volume = if self.settings.muted { 0.0 } else { self.settings.volume };
        let clips = &self.settings.clips;
        for news in self.library_page.refresh(ctx, gpu, clips, recording, volume) {
            self.tell(match news {
                library_page::News::Saved(path) => ClipNews::Saved(path),
                library_page::News::Problem(problem) => ClipNews::Problem(problem),
            });
        }
    }

    /// The game is silent while a clip can be heard, but not in what is being recorded.
    fn refresh_silence(&mut self) {
        let silent = self.settings.muted || self.library_page.is_playing();
        if self.silent != silent {
            self.silent = silent;
            self.audio.set_muted(silent);
        }
    }

    fn show_library(&mut self, ui: &mut egui::Ui) {
        let Settings { clips, keys, volume, muted, .. } = &mut self.settings;
        let before = *volume;
        let mut around = library_page::Around { clips, keys, volume, muted, window: self.handle };
        self.library_page.show(ui, &mut around);
        if self.settings.volume != before {
            self.audio.set_volume(self.settings.volume);
        }
    }

    /// The cards at the bottom of the window.
    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        status: &video::Status,
        sound: &audio::Status,
    ) {
        theme::floor(ui.painter(), area);
        // Nothing behind the controls gets the clicks between them.
        ui.allocate_rect(area, Sense::click_and_drag());
        const GAP: f32 = 8.0;
        const CARDS: [(Suit, &str); 3] =
            [(Suit::Spade, "Picture"), (Suit::Heart, "Sound"), (Suit::Diamond, "Controls")];
        let cards = area.shrink(GAP).with_max_y(area.bottom() - 20.0);
        let mut tab = self.tab;
        let mut contents = |ui: &mut egui::Ui, i| match i {
            0 => self.picture_controls(ui, status),
            1 => self.sound_controls(ui, area.width() >= ROOM_FOR_ALL, status, sound),
            _ => self.other_controls(ui),
        };
        if area.width() < ROOM_FOR_ALL {
            theme::stack(ui, cards, &CARDS, &mut tab, contents);
            self.tab = tab;
        } else {
            let left = cards.left() + (cards.width() * 0.26).clamp(270.0, 380.0);
            let right = cards.right() - (cards.width() * 0.2).clamp(210.0, 300.0);
            let columns = [
                cards.with_max_x(left),
                cards.with_min_x(left + GAP).with_max_x(right - GAP),
                cards.with_min_x(right),
            ];
            for (i, column) in columns.into_iter().enumerate() {
                theme::card(ui, column, CARDS[i], |ui| contents(ui, i));
            }
        }
        self.status_line(ui, area.with_min_y(cards.bottom()).shrink2(vec2(10.0, 0.0)), status);

        let menu_open = egui::Popup::is_any_open(ui.ctx());
        if menu_open && !self.menu_open {
            self.video.refresh_devices();
        }
        self.menu_open = menu_open;
    }

    /// What is on the screen.
    fn picture_controls(&mut self, ui: &mut egui::Ui, status: &video::Status) {
        let labels = 84.0;
        let row = |ui: &mut egui::Ui, label: &str, add: &mut dyn FnMut(&mut egui::Ui, f32)| {
            ui.horizontal(|ui| {
                let size = vec2(labels, ui.spacing().interact_size.y);
                let left = egui::Layout::left_to_right(egui::Align::Center);
                ui.allocate_ui_with_layout(size, left, |ui| {
                    ui.set_min_size(size);
                    ui.label(label);
                });
                let width = ui.available_width();
                add(ui, width);
            });
        };
        row(ui, "Show", &mut |ui, width| self.show_menu(ui, width, status));
        row(ui, "Also show", &mut |ui, width| {
            if self.settings.layout.inset.exhibit.is_none() {
                self.inset_menu(ui, width, status);
                return;
            }
            let button = vec2(28.0, ui.spacing().interact_size.y);
            self.inset_menu(ui, width - button.x - ui.spacing().item_spacing.x, status);
            let icon = egui::Button::new(Icon::Swap.text(ui.ctx()));
            let help = self.settings.keys.with_hint("Swap the two pictures", Action::Swap);
            if ui.add_sized(button, icon).on_hover_text(help).clicked() {
                self.swap_pictures();
            }
        });
        let of_card = self.card_status(status);
        row(ui, "Picture mode", &mut |ui, width| {
            // Screens and windows have only the size they have.
            ui.add_enabled_ui(self.shows_card(), |ui| self.mode_menu(ui, width, &of_card));
        });
        ui.vertical_centered_justified(|ui| {
            self.layout_menu(ui, &of_card);
            self.effects_menu(ui);
        });
    }

    /// The sound of the game, the voices of clips, and a button for more of them.
    fn sound_controls(
        &mut self,
        ui: &mut egui::Ui,
        has_title: bool,
        status: &video::Status,
        sound: &audio::Status,
    ) {
        let voices = self.voices.count();
        let game = sound.input.as_ref();
        if has_title {
            // Next to the title it stays in sight, however many sounds there are.
            let place = theme::beside_title(ui.max_rect(), 112.0);
            self.voices.add_button(ui, place, &status.sounds, game);
        }
        mixer::grid(ui, voices + usize::from(!has_title), |ui, i| match i {
            0 if self.shows_card() => self.game_sound(ui, status, sound),
            _ if i == voices => {
                let place =
                    Align2::CENTER_CENTER.align_size_within_rect(vec2(130.0, 24.0), ui.max_rect());
                self.voices.add_button(ui, place, &status.sounds, game);
            }
            // One less than before, if the person has just removed one.
            _ if i < self.voices.count() => self.voices.strip(ui, i, &status.sounds, game),
            _ => {}
        });
    }

    fn game_sound(&mut self, ui: &mut egui::Ui, status: &video::Status, sound: &audio::Status) {
        let muted = self.settings.muted;
        let problem = match sound {
            audio::Status { input_hung: true, .. } => Some("Sends no sound. Plug it in again."),
            audio::Status { input_muted: true, .. } => Some("Muted in Windows"),
            _ => None,
        };
        let strip = mixer::Strip {
            name: "Game",
            icon: Icon::Speaker,
            about: sound.input.as_ref().map_or("No sound input", |input| &input.name),
            problem,
            on: !muted,
            switch: &self
                .settings
                .keys
                .with_hint(if muted { "Unmute" } else { "Mute" }, Action::Mute),
            volume: self.settings.volume,
            loudest: 1.0,
            level: &self.level,
            gets_through: true,
            filter: None,
        };
        let mut choice = self.settings.sound.clone();
        let (change, _) = mixer::strip(ui, &strip, |ui, _| {
            let automatic = "Automatic (the card's own sound)";
            mixer::inputs(ui, &mut choice, automatic, status.sounds.iter());
        });
        match change {
            Some(mixer::Change::Switch) => self.set_muted(!muted),
            Some(mixer::Change::Volume(volume)) => {
                self.settings.volume = volume;
                self.audio.set_volume(volume);
                self.set_muted(false);
            }
            None => {}
        }
        self.settings.sound = choice;
    }

    /// The buttons that do something at once.
    fn other_controls(&mut self, ui: &mut egui::Ui) {
        let mut asked = None;
        let keys = self.settings.keys.clone();
        // Two buttons next to each other, or as many as there are.
        let mut row = |ui: &mut egui::Ui, buttons: &[(Action, &str, bool, &str)]| {
            let gaps = ui.spacing().item_spacing.x * (buttons.len() - 1) as f32;
            let size = vec2((ui.available_width() - gaps) / buttons.len() as f32, 24.0);
            ui.horizontal(|ui| {
                // Otherwise the narrowest of these cards has no room for all of the words.
                ui.spacing_mut().button_padding.x = 2.0;
                for (action, text, is_on, help) in buttons {
                    let button = match action {
                        // It is on most of the time, which is nothing to warn about.
                        Action::Card => egui::Button::new(*text).selected(*is_on),
                        _ if *is_on => red(text),
                        _ => egui::Button::new(*text),
                    };
                    let button = ui.add_sized(size, button.truncate());
                    if button.on_hover_text(keys.with_hint(help, *action)).clicked() {
                        asked = Some(*action);
                    }
                }
            });
        };
        let clips = &self.settings.clips;
        let length = clip_menu::length_text(clips.seconds);
        let recording = self.recorder.recording().is_some();
        let text = match &clips.subject {
            _ if recording => "Stop Recording".into(),
            Subject::MainScreen => "Record my whole screen".into(),
            Subject::Viewer => "Record the picture".into(),
            other => format!("Record {}", subject_name(other)),
        };
        row(ui, &[(Action::Record, &text, recording, "Record until you stop it")]);
        self.subject_controls(ui);
        let clips = &self.settings.clips;
        let help = format!("Keeps the last {length} ready, so you can save them");
        let save = format!("Saves the last {length}");
        let state = if clips.keep { "Replay: on" } else { "Replay: off" };
        let buffer = (Action::ReplayBuffer, state, clips.keep, help.as_str());
        row(ui, &[buffer, (Action::SaveReplay, "Save replay", false, &save)]);
        let shows_card = self.shows_card();
        let (state, help) = match shows_card {
            true => ("Capture card: on", "Stops showing the card and playing its sound"),
            false => ("Capture card: off", "Shows the card here and plays its sound"),
        };
        row(ui, &[(Action::Card, state, shows_card, help)]);
        let settings = (Action::Settings, "Settings", false, "Clips, your voice, keys and colors");
        let library = (Action::Library, "Library", false, "Watch and edit your clips");
        let full = (Action::FullScreen, "Full screen", false, "The same as a double-click");
        row(ui, &[library, settings, full]);
        if let Some(action) = asked {
            self.act(&ui.ctx().clone(), action);
        }
    }

    fn status_line(&self, ui: &egui::Ui, area: Rect, status: &video::Status) {
        let painter = ui.painter();
        let write = |at, align, text: String, color| {
            painter.text(at, align, text, FontId::proportional(11.0), color)
        };
        let inks = theme::colors(ui.ctx()).on_floor;
        let version = format!("Arisurecord {}", env!("CARGO_PKG_VERSION"));
        let version = write(area.left_center(), Align2::LEFT_CENTER, version, inks.text);
        let mode = status.mode.map_or("No picture".into(), |mode| mode.label());
        let end = write(area.right_center(), Align2::RIGHT_CENTER, mode, inks.text).left();
        let (time, color) = match self.recorder.recording() {
            Some(length) => (length, inks.red),
            None => (Duration::ZERO, inks.text),
        };
        let at = pos2(end - 20.0, area.center().y);
        let text = format!("REC  {}", clock_text(time));
        let text = write(at, Align2::RIGHT_CENTER, text, color);
        Suit::Heart.paint(painter, text.left_center() - vec2(10.0, 0.0), 10.0, color);
        if self.magic_words.is_listening() {
            let words = self.settings.magic_words.words.trim();
            let text = format!("Listening for “{words}”");
            let text = painter.layout_no_wrap(text, FontId::proportional(11.0), inks.text);
            let at = pos2(version.right() + 20.0, area.center().y - text.size().y / 2.0);
            // Long ones have no room in a small window.
            if at.x + text.size().x < end - 110.0 {
                painter.galley(at, text, inks.text);
            }
        }
    }

    /// Listens to the voices, and tells about problems during a recording.
    fn refresh_voices(&mut self) {
        let shows_card = self.shows_card();
        let subject = self.settings.clips.subject.now();
        let problem = self.voices.refresh(voices::Around {
            feed: self.recorder.voices(),
            recording: self.recorder.recording().is_some(),
            subject: &subject,
            // Next to the card, whose sound clips have anyway, the other picture is like every other
            // program on this PC.
            captured: self.video.status().captured.as_ref().filter(|_| !shows_card),
            card: self.sound_card.clone(),
            game: self.audio.status().input,
            visible: self.controls_shown,
        });
        if let Some(problem) = problem {
            self.tell(ClipNews::Problem(problem.into()));
        }
    }

    /// Listens for the magic words, and takes a clip when they are said.
    fn refresh_magic_words(&mut self, ctx: &egui::Context) {
        let around = magic_words::Around {
            microphone: self.voices.microphone(),
            card: self.sound_card.clone(),
            game: self.audio.status().input,
            recording: self.recorder.recording().is_some(),
            // Somebody who plays in another window has only forgotten to close the settings.
            trying: self.settings_page.is_trying_words() && ctx.input(|input| input.focused),
        };
        if let Some(action) = self.magic_words.refresh(ctx, &self.settings.magic_words, around) {
            self.act(ctx, action);
        }
    }

    /// Offers a new version. `quiet` hides the offer while someone is playing.
    fn update_notice(&mut self, ctx: &egui::Context, top: f32, quiet: bool) {
        let status = self.updater.status();
        let (text, button) = match &status {
            update::Status::Nothing => return,
            update::Status::Available { version } => {
                let since = self.offered.get_or_insert_with(Instant::now);
                if quiet && since.elapsed() > OFFER_STAYS {
                    return;
                }
                (format!("Arisurecord {version} is available."), Some("Update and restart"))
            }
            update::Status::Downloading { percent } => {
                (format!("Downloading the update… {percent}%"), None)
            }
            update::Status::Failed(Failure::Download) => (
                "The update didn't download. Check your internet connection.".into(),
                Some("Try again"),
            ),
            update::Status::Failed(Failure::Folder) => (
                "Arisurecord can't update itself in this folder. Move it to your Desktop.".into(),
                Some("Try again"),
            ),
            update::Status::Installed => {
                self.restart.store(true, Ordering::Release);
                ctx.send_viewport_cmd(ViewportCommand::Close);
                ("Restarting…".into(), None)
            }
        };
        notice(ctx, Id::unique("update"), top, &text, |ui| {
            if let Some(button) = button {
                if ui.button(button).clicked() {
                    self.updater.install();
                }
                if ui.button("Later").clicked() {
                    self.updater.dismiss();
                }
            }
        });
    }

    /// Everything that can be shown: cards, screens and the windows of other programs.
    fn show_menu(&mut self, ui: &mut egui::Ui, width: f32, status: &video::Status) {
        let exhibit = self.settings.exhibit.clone();
        let name = match (&exhibit, &status.card) {
            (Exhibit::Card, Some(card)) => card.name.clone(),
            (Exhibit::Card, None) => "Choose what to show".into(),
            _ => exhibit.name(),
        };
        let mut chosen = None;
        menu(ui, "show", width, &name, |ui| {
            ui.set_max_width(330.0);
            let is_nothing = exhibit == Exhibit::Nothing;
            if theme::option(ui, is_nothing, "Nothing").clicked() && !is_nothing {
                chosen = Some(Exhibit::Nothing);
            }
            theme::heading(ui, "Capture card");
            if status.cards.is_empty() {
                ui.label("No capture cards or cameras found");
            }
            let of_card = exhibit == Exhibit::Card;
            for card in &status.cards {
                let is_shown = of_card && status.card.as_ref().is_some_and(|c| c.link == card.link);
                if theme::option(ui, is_shown, &card.name).clicked() && !is_shown {
                    // One device cannot be the game and the camera at once.
                    let camera = &mut self.settings.layout.camera;
                    camera.take_if(|camera| camera.is(card));
                    let card = Some(SavedCard::from(card));
                    if self.settings.card != card {
                        self.settings.card = card;
                        self.settings.mode = None;
                        self.use_card();
                    }
                    chosen = Some(Exhibit::Card);
                }
            }
            let there = open_now(&mut self.clip_choices);
            let captured = status.captured.as_ref();
            if let Some(other) = other_exhibits(ui, there, &[], Some((&exhibit, captured))) {
                chosen = Some(other);
            }
        });
        if let Some(chosen) = chosen {
            self.show(chosen);
        }
    }

    /// Everything that can be shown in a box on top of the first picture.
    fn inset_menu(&mut self, ui: &mut egui::Ui, width: f32, status: &video::Status) {
        let shown = self.settings.layout.inset.exhibit.clone();
        let card = self.sound_card.as_ref().map_or("Capture card", |card| &card.name).to_owned();
        let mut name = match &shown {
            None => "Nothing".into(),
            Some(Exhibit::Card) => card.clone(),
            Some(exhibit) => exhibit.name(),
        };
        if let Some(problem) = self.inset.as_ref().and_then(Inset::problem) {
            name = format!("{name} ({problem})");
        }
        let captured = self.inset.as_ref().and_then(|inset| inset.status().captured);
        let mut chosen = None;
        menu(ui, "also show", width, &name, |ui| {
            ui.set_max_width(330.0);
            if theme::option(ui, shown.is_none(), "Nothing").clicked() {
                chosen = Some(None);
            }
            // What the first picture shows already is not offered.
            let first = (&self.settings.exhibit, status.captured.as_ref());
            if *first.0 != Exhibit::Card {
                theme::heading(ui, "Capture card");
                if theme::option(ui, shown == Some(Exhibit::Card), card).clicked() {
                    chosen = Some(Some(Exhibit::Card));
                }
            }
            let there = open_now(&mut self.clip_choices);
            let shown = shown.as_ref().map(|shown| (shown, captured.as_ref()));
            if let Some(other) = other_exhibits(ui, there, &[first], shown) {
                chosen = Some(Some(other));
            }
        });
        let Some(chosen) = chosen else { return };
        let inset = &mut self.settings.layout.inset;
        if chosen.is_some() && inset.placed.is_none() {
            let help = "Drag the new picture to where you want it, and drag its corners to change \
                        its size.";
            self.clip_news = Some((Instant::now(), ClipNews::Problem(help.into())));
        }
        inset.exhibit = chosen;
    }

    /// Shows something else as the first picture. If that is the second one, they change places.
    fn show(&mut self, chosen: Exhibit) {
        if chosen == Exhibit::Card && self.settings.exhibit != Exhibit::Card {
            self.before_card = Some(self.settings.exhibit.clone());
        }
        let captured = self.inset.as_ref().and_then(|inset| inset.status().captured);
        let inset = self.settings.layout.inset.exhibit.as_ref();
        if inset.is_some_and(|inset| inset.is(&chosen, captured.as_ref())) {
            self.swap_pictures();
        } else if self.settings.exhibit != chosen {
            self.settings.exhibit = chosen.clone();
            self.video.show(chosen);
        }
    }

    /// Starts showing the card, or goes back to what was shown before it.
    fn toggle_card(&mut self) {
        if !self.shows_card() {
            self.show(Exhibit::Card);
            return;
        }
        if self.settings.exhibit == Exhibit::Card {
            let beside = self.settings.layout.inset.exhibit.clone();
            let main = capture::screens().into_iter().next().map(|main| main.device);
            let own = capture::screen_of(self.handle).map(Exhibit::Screen);
            let others = [self.before_card.take(), beside, main.map(Exhibit::Screen)];
            // On its own screen the window would show itself again and again.
            let other = others.into_iter().flatten().find(|other| Some(other) != own.as_ref());
            self.show(other.unwrap_or(Exhibit::Nothing));
        }
        self.settings.layout.inset.exhibit.take_if(|inset| *inset == Exhibit::Card);
    }

    /// Lets clips show the screen that the window is on, with the card in the window. That is what
    /// people want who let the window show its own screen.
    fn record_own_screen(&mut self) {
        let Some(device) = capture::screen_of(self.handle) else { return };
        let own = Exhibit::Screen(device.clone());
        if self.settings.exhibit == own {
            self.show(Exhibit::Card);
        }
        self.settings.layout.inset.exhibit.take_if(|inset| *inset == own);
        let text = format!("Clips now show everything on your {}, with your game.", own.name());
        self.settings.clips.subject = Subject::of_screen(&device);
        self.tell(ClipNews::Problem(text));
    }

    /// Whether the window is on the screen that clips show.
    fn is_in_clips(&self) -> bool {
        matches!(self.settings.clips.subject.now(), Subject::Screen(device)
            if capture::screen_of(self.handle).as_ref() == Some(&device))
    }

    /// Stops showing the screen that the window is on.
    fn stop_showing_itself(&mut self) {
        let own = capture::screen_of(self.handle).map(Exhibit::Screen);
        if Some(&self.settings.exhibit) == own.as_ref() {
            self.show(Exhibit::Nothing);
        }
        self.settings.layout.inset.exhibit.take_if(|inset| Some(&*inset) == own.as_ref());
    }

    /// Says once that clips show the whole screen, because private things can be on it.
    fn tell_about_clips(&mut self, ctx: &egui::Context, top: f32) -> f32 {
        let clips = &mut self.settings.clips;
        // Whoever has chosen something else knows about it.
        clips.told |= clips.subject != Subject::MainScreen;
        if clips.told {
            return top;
        }
        let text =
            "Clips show your whole main screen, so messages that pop up there are in them too.";
        let area = notice(ctx, Id::unique("about clips"), top, text, |ui| {
            clips.told |= ui.button("OK").clicked();
            if ui.button("Only the picture").clicked() {
                clips.subject = Subject::Viewer;
            }
        });
        area.bottom() + 8.0
    }

    fn swap_pictures(&mut self) {
        let second = &mut self.settings.layout.inset.exhibit;
        let (Some(inset), Some(second)) = (&mut self.inset, second) else {
            let help = "There is only one picture. Choose another one next to Also show.";
            self.tell(ClipNews::Problem(help.into()));
            return;
        };
        // What the box shows now, even if something else was chosen a moment ago.
        inset.show(second);
        std::mem::swap(second, &mut self.settings.exhibit);
        let mut first = second.clone();
        inset.swap(&mut first, &mut self.video, &mut self.screen, &mut self.at_once);
        self.settings.layout.inset.exhibit.take_if(|inset| *inset == Exhibit::Nothing);
    }

    /// Whether one of the pictures is of the screen that the window is on.
    fn shows_itself(&self) -> bool {
        let mut shown = [Some(&self.settings.exhibit), self.settings.layout.inset.exhibit.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|exhibit| match exhibit {
                Exhibit::Screen(device) => Some(device),
                _ => None,
            })
            .peekable();
        shown.peek().is_some() && {
            let own = capture::screen_of(self.handle);
            shown.any(|device| own.as_ref() == Some(device))
        }
    }

    /// Whether one of the pictures is that of the card.
    fn shows_card(&self) -> bool {
        self.settings.exhibit == Exhibit::Card || self.inset_shows_card()
    }

    fn inset_shows_card(&self) -> bool {
        self.settings.layout.inset.exhibit == Some(Exhibit::Card)
    }

    /// What there is to know about the card. `first` is what is known about the first picture.
    fn card_status(&self, first: &video::Status) -> video::Status {
        let inset = self.inset.as_ref().filter(|_| self.inset_shows_card());
        inset.map_or_else(|| first.clone(), Inset::status)
    }

    /// Tells both pictures which card to use, whichever of them shows it.
    fn use_card(&self) {
        let (card, mode) = (&self.settings.card, self.settings.mode);
        self.video.use_card(card.clone(), mode);
        if let Some(inset) = &self.inset {
            inset.use_card(card.clone(), mode);
        }
    }

    fn mode_menu(&mut self, ui: &mut egui::Ui, width: f32, status: &video::Status) {
        let name = status.mode.map_or("No picture".into(), |m| m.label());
        menu(ui, "mode", width, &name, |ui| {
            let automatic = self.settings.mode.is_none();
            if theme::option(ui, automatic, "Automatic (best at 60 fps)").clicked() {
                self.choose_mode(None);
            }
            for mode in menu_modes(&status.modes) {
                let chosen = !automatic && status.mode == Some(mode);
                if theme::option(ui, chosen, mode.label()).clicked() {
                    self.choose_mode(Some(mode));
                }
            }
        });
    }

    fn effects_menu(&mut self, ui: &mut egui::Ui) {
        let effects = &self.settings.effects;
        let look = LOOKS.iter().find(|(_, amounts)| *amounts == effects.amounts);
        let name = if effects.on { look.map_or("Your own", |(name, _)| name) } else { "Off" };
        let button = ui.button(format!("Effects: {name}")).on_hover_text("On or off (E)");
        egui::Popup::from_toggle_button_response(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| effects_panel(ui, &mut self.settings.effects));
    }

    fn layout_menu(&mut self, ui: &mut egui::Ui, status: &video::Status) {
        let button = ui.button("Camera, layout and pictures");
        let mut request = None;
        let open = egui::Popup::from_toggle_button_response(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                // The card is free while something else is shown.
                let game = status.card.as_ref().filter(|_| self.shows_card());
                let webcams = status.cards.iter().filter(|card| game != Some(*card));
                let mut cameras: Vec<CameraChoice> =
                    webcams.map(|card| CameraChoice::Webcam(card.into())).collect();
                cameras.push(CameraChoice::vtube_studio());
                for sender in spout::senders().into_iter().map(CameraChoice::Spout) {
                    if !cameras.contains(&sender) {
                        cameras.push(sender);
                    }
                }
                let choices = Choices {
                    cameras,
                    layouts: self.layouts.names(),
                    picture: self.frame.picture(),
                    camera_problem: self.camera.as_ref().and_then(Camera::problem),
                    layout_problem: self.frame.problem.as_deref(),
                    stickers: self.album.names(),
                    sticker_problem: self.album.problem(),
                };
                request = layout_menu::panel(ui, &mut self.settings.layout, &choices);
            })
            .is_some();
        match request {
            Some(Request::AddLayout) => {
                self.frame.problem = None;
                self.layouts.add();
            }
            Some(Request::ShowLayouts) => self.layouts.show_folder(),
            Some(Request::DeleteLayout(name)) => {
                self.frame.problem = None;
                self.layouts.delete(name);
            }
            Some(Request::AddSticker) => self.album.add(),
            Some(Request::ShowStickers) => self.album.show_folder(),
            Some(Request::DeleteSticker(name)) => self.album.delete(name),
            None => {}
        }
        if !open {
            layout_menu::closed(ui.ctx());
        }
    }

    /// What clips show: a button each for what most people want, and a menu with everything.
    fn subject_controls(&mut self, ui: &mut egui::Ui) {
        let recording = self.recorder.recording().is_some();
        let screens = capture::screens();
        let subject = self.settings.clips.subject.clone();
        let mut offered =
            vec![(Subject::Viewer, "Picture", "Clips show only what Arisurecord shows")];
        if let Some(main) = screens.first() {
            let help =
                "Clips show everything on this screen, with the game when Arisurecord is on it";
            offered.push((Subject::MainScreen, &main.name, help));
        }
        let room = ui.available_width() - ui.spacing().item_spacing.x * offered.len() as f32;
        // The names of screens are longer than the first word.
        let first = vec2(room * 0.26, 24.0);
        let size = vec2((room - first.x) / offered.len() as f32, 24.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding.x = 2.0;
            let is_other = offered.iter().all(|(offered, ..)| *offered != subject);
            for (offered, name, help) in offered {
                let size = if offered == Subject::Viewer { first } else { size };
                let button = egui::Button::new(name).selected(offered == subject).truncate();
                // Changing it halfway would put two different things into one clip.
                let button = ui.add_enabled_ui(!recording, |ui| ui.add_sized(size, button)).inner;
                if button.on_hover_text(help).clicked() {
                    self.settings.clips.subject = offered;
                }
            }
            let name = if is_other { subject_name(&subject) } else { "Other…".into() };
            let button = egui::Button::new(name).selected(is_other).truncate();
            let help = "Clips show another screen or a single program";
            self.clip_menu(&ui.add_sized(size, button).on_hover_text(help), recording);
        });
    }

    fn clip_menu(&mut self, button: &egui::Response, recording: bool) {
        egui::Popup::from_toggle_button_response(button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let choices = open_now(&mut self.clip_choices);
                choices.recording = recording;
                choices.voices = self.voices.names();
                clip_menu::panel(ui, &mut self.settings.clips.subject, choices);
            });
    }

    fn show_settings(&mut self, ctx: &egui::Context) {
        use settings_page::Request;
        if !self.settings_page.is_open {
            return;
        }
        let game = self.screen.image().map_or(vec2(1920.0, 1080.0), |(_, size)| size);
        let screen = self.settings.clips.subject.screen_size();
        let choices = open_now(&mut self.clip_choices);
        choices.recording = self.recorder.recording().is_some();
        choices.voices = self.voices.names();
        let around = settings_page::Around {
            hotkeys: &self.hotkeys,
            size: screen.unwrap_or_else(|| ClipView::size_for(game)),
            choices,
            listening: self.magic_words.listening(),
        };
        let Settings { clips, magic_words, keys, theme, .. } = &mut self.settings;
        let before = *theme;
        let changeable = settings_page::Settings { clips, magic_words, keys, theme };
        let request = self.settings_page.show(ctx, changeable, &around);
        let Settings { clips, theme, .. } = &self.settings;
        if *theme != before {
            theme::paint(ctx, self.handle, &theme.palette());
            ctx.request_repaint();
        }
        let choose = |start, title, place: usize| {
            let (chosen, ctx) = (self.chosen_folders[place].clone(), ctx.clone());
            files::choose_folder(self.handle, start, title, move |folder| {
                *chosen.lock().unwrap() = Some(folder);
                ctx.request_repaint();
            });
        };
        match request {
            Some(Request::ShowFolder) => files::show_folder(&clips.folder()),
            Some(Request::ShowReplayFolder) => files::show_folder(&clips.replay_folder()),
            Some(Request::ChooseFolder) => {
                choose(clips.folder(), "Choose where your clips are saved", 0);
            }
            Some(Request::ChooseReplayFolder) => {
                choose(clips.replay_folder(), "Choose where your replays are saved", 1);
            }
            None => {}
        }
    }

    fn toggle_recording(&mut self) {
        if self.recorder.recording().is_some() {
            self.recorder.stop();
        } else {
            self.clip_news = None;
            let clips = self.settings.clips.now();
            self.recorder.start(&clips);
            if let Subject::Screen(recorded) = &clips.subject
                && self.shows_card()
                && !self.is_in_clips()
            {
                let recorded = Exhibit::Screen(recorded.clone()).name();
                let text = format!(
                    "The game is not in this clip, because Arisurecord is on another screen. Drag \
                     its window to your {recorded}."
                );
                self.tell(ClipNews::Problem(text));
            }
        }
    }

    fn save_replay(&mut self) {
        if self.settings.clips.keep {
            self.recorder.save_last(&self.settings.clips);
        } else {
            let help = "The replay buffer is off. Turn it on, and the last moments can be saved.";
            self.tell(ClipNews::Problem(help.into()));
        }
    }

    fn toggle_replay_buffer(&mut self) {
        let clips = &mut self.settings.clips;
        clips.keep = !clips.keep;
        // The key also works in other windows and in full screen, where nothing else would show it.
        let length = clip_menu::length_text(clips.seconds);
        let text = match clips.keep {
            true => format!("The replay buffer is on and keeps the last {length}."),
            false => "The replay buffer is off.".into(),
        };
        self.tell(ClipNews::Problem(text));
    }

    fn tell(&mut self, news: ClipNews) {
        self.clip_news = Some((Instant::now(), news));
    }

    /// Keeps recording going, and draws the viewer for it. `shown` is when the card sent the picture
    /// that is new in this drawing.
    fn refresh_clips(&mut self, ctx: &egui::Context, gpu: &RenderState, shown: Option<Instant>) {
        let clips = &mut self.settings.clips;
        for (chosen, folder) in
            self.chosen_folders.iter().zip([&mut clips.folder, &mut clips.replay_folder])
        {
            if let Some(chosen) = chosen.lock().unwrap().take() {
                *folder = Some(chosen);
            }
        }
        for event in self.recorder.events() {
            match event {
                recorder::Event::Saved(path) => {
                    self.library_page.saved(path.clone());
                    self.tell(ClipNews::Saved(path));
                }
                recorder::Event::NotSaved(problem) | recorder::Event::Ended(problem) => {
                    self.tell(ClipNews::Problem(problem));
                }
                recorder::Event::Failed(problem) => {
                    // Otherwise it would fail again and again.
                    self.settings.clips.keep = false;
                    self.tell(ClipNews::Problem(problem));
                }
                recorder::Event::Gone => {
                    self.settings.clips.subject = Subject::Viewer;
                    let text = "What you were recording was closed. Clips show Arisurecord again.";
                    self.tell(ClipNews::Problem(text.into()));
                }
            }
        }
        self.recorder.refresh(&self.settings.clips.now());

        let feed = self.recorder.viewer();
        self.in_clips.store(feed.is_some(), Ordering::Relaxed);
        if feed.as_ref().map(|feed| feed.id) != self.clip_view.as_ref().map(|view| view.session) {
            self.audio.listen(feed.as_ref().map(Feed::listener));
            let game = self.screen.image().map_or(vec2(1920.0, 1080.0), |(_, size)| size);
            self.clip_view = feed.map(|feed| ClipView::new(gpu, ClipView::size_for(game), feed));
        }
        // Taken out for a moment, because drawing needs the rest of the app.
        let Some(mut view) = self.clip_view.take() else { return };
        let live = self.video.status().phase == Phase::Live;
        // While the game runs, only its own pictures count, or moving the mouse would add more. A
        // program may stand still for minutes, but the camera on top of it does not.
        let due = if self.card_sets_the_pace() {
            shown.is_some()
        } else {
            let (now, pace) = (clock::now(), &mut self.clip_pace);
            let due = pace.is_due(now);
            if due {
                pace.take(now);
            } else if shown.is_some() {
                // This picture could be the last one for a while, so it must not be lost.
                ctx.request_repaint_after(Duration::from_millis(17));
            }
            due
        };
        if due {
            let ago = shown.map_or(Duration::ZERO, |shown| shown.elapsed());
            let time = clock::now() - ago.as_nanos() as i64 / 100;
            let (image, shape) = self.camera.as_ref().and_then(Camera::view).unzip();
            view.take(gpu, time, |painter| {
                let scene = self.arrange(painter.clip_rect(), shape);
                self.draw(painter, &scene, image, live);
            });
        }
        self.clip_view = Some(view);
    }

    /// Says for a while what became of a clip. Returns where the message ends.
    fn show_clip_news(&mut self, ctx: &egui::Context, top: f32) -> f32 {
        let Some((since, news)) = &self.clip_news else { return top };
        let Some(left) = CLIP_NEWS_STAYS.checked_sub(since.elapsed()) else {
            self.clip_news = None;
            return top;
        };
        ctx.request_repaint_after(left);
        let text = match news {
            ClipNews::Saved(path) => {
                format!("Saved: {}", path.file_name().unwrap_or_default().to_string_lossy())
            }
            ClipNews::Problem(problem) => problem.clone(),
        };
        let mut done = false;
        let area = notice(ctx, Id::unique("clip"), top, &text, |ui| {
            if let ClipNews::Saved(path) = news
                && ui.button("Show in folder").clicked()
            {
                files::show(path);
                done = true;
            }
        });
        if done {
            self.clip_news = None;
        }
        area.bottom() + 8.0
    }

    /// Shows in the corner how long the recording is.
    fn show_recording(&self, ctx: &egui::Context) {
        let Some(length) = self.recorder.recording() else { return };
        let only_picture = is_fullscreen(ctx) && !self.library_page.is_open();
        if only_picture && length > HEART_STAYS && self.is_in_clips() {
            return;
        }
        // In the library the corner at the top has buttons.
        let (corner, away) = if self.library_page.is_open() {
            (Align2::RIGHT_BOTTOM, vec2(-12.0, -12.0))
        } else {
            (Align2::RIGHT_TOP, vec2(-12.0, 12.0))
        };
        egui::Area::new(Id::unique("recording"))
            .anchor(corner, away)
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let red = theme::colors(ctx).on_card.red;
                        let (heart, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                        Suit::Heart.paint(ui.painter(), heart.center(), 13.0, red);
                        let time = egui::RichText::new(clock_text(length)).size(15.0);
                        ui.label(time.color(red));
                        if self.voices.has_microphone() {
                            ui.label(Icon::Microphone.text(ctx));
                        }
                    });
                });
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// Starts and stops the camera as chosen, and fetches its newest picture.
    fn refresh_camera(&mut self, ctx: &egui::Context, gpu: &RenderState) {
        let chosen = self.settings.layout.camera.as_ref();
        if self.camera.as_ref().map(Camera::choice) != chosen {
            if let Some(camera) = self.camera.take() {
                camera.stop(gpu);
            }
            self.camera = chosen.map(|choice| {
                let ctx = ctx.clone();
                let wake = move || ctx.request_repaint_after(CAMERA_WAITS);
                Camera::start(choice.clone(), &gpu.device, wake)
            });
        }
        if let Some(camera) = &mut self.camera {
            camera.refresh(gpu);
        }
    }

    /// Whether the card sends the first picture. It never stops, so all else can wait for it.
    fn card_sets_the_pace(&self) -> bool {
        self.settings.exhibit == Exhibit::Card && self.video.status().phase == Phase::Live
    }

    /// Starts and stops the second picture as chosen, and fetches what is new in it. Returns when that
    /// arrived.
    fn refresh_inset(&mut self, ctx: &egui::Context, gpu: &RenderState) -> Option<Instant> {
        self.at_once.store(true, Ordering::Relaxed);
        let Some(chosen) = &self.settings.layout.inset.exhibit else {
            if let Some(inset) = self.inset.take() {
                inset.stop(gpu);
            }
            return None;
        };
        let at_once = !self.card_sets_the_pace();
        let inset = self.inset.get_or_insert_with(|| {
            let flag = Arc::new(AtomicBool::new(at_once));
            let wake = new_picture(ctx, self.handle, &self.in_clips, &flag);
            let Settings { card, mode, .. } = &self.settings;
            Inset::start(chosen.clone(), card.clone(), *mode, &gpu.device, flag, wake)
        });
        inset.show(chosen);
        inset.refresh(gpu, at_once)
    }

    /// Loads the chosen layout picture.
    fn refresh_layout(&mut self, gpu: &RenderState) {
        for event in self.layouts.events() {
            match event {
                Event::Added(name) => {
                    layout_menu::choose(&mut self.settings.layout, Some(&name));
                    // The same name can now be another picture.
                    self.frame.clear(gpu);
                }
                Event::Deleted(name) => {
                    if self.settings.layout.picture.as_ref() == Some(&name) {
                        layout_menu::choose(&mut self.settings.layout, None);
                    }
                }
                Event::Failed(problem) => self.frame.problem = Some(problem),
                Event::Opened(name, picture) => self.frame.opened(gpu, &name, picture),
            }
        }
        if self.frame.name != self.settings.layout.picture {
            self.frame.clear(gpu);
            self.frame.name = self.settings.layout.picture.clone();
            if let Some(name) = &self.frame.name {
                self.layouts.open(name.clone());
            }
        }
    }

    /// Works out where the layout, the game and the camera are in `window`.
    fn arrange(&self, window: Rect, camera: Option<Shape>) -> Scene {
        let game = self.screen.image().map_or(vec2(1920.0, 1080.0), |(_, size)| size);
        arrange(window, game, camera, &self.settings.layout, self.frame.picture())
    }

    /// Draws the layout, the game, the second picture, the camera and the stickers.
    fn draw(&self, painter: &egui::Painter, scene: &Scene, camera: Option<TextureId>, live: bool) {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let show = |image, spot: Spot| {
            painter.with_clip_rect(spot.clip).image(image, spot.rect, whole, Color32::WHITE);
        };
        let layout = self.frame.sheet.as_ref().map(|sheet| sheet.image().0);
        let canvas = Spot { rect: scene.canvas, clip: scene.canvas };
        let has_openings = self.frame.picture().is_some_and(|p| !p.openings.is_empty());
        if let Some(layout) = layout.filter(|_| !has_openings) {
            show(layout, canvas);
        }
        if let Some((game, _)) = self.screen.image().filter(|_| live) {
            show(game, scene.game);
        } else {
            painter.rect_filled(scene.game.rect.intersect(scene.game.clip), 0.0, Color32::BLACK);
        }
        let camera = camera.zip(scene.camera);
        if let Some((image, spot)) = camera.filter(|_| scene.camera_behind) {
            show(image, spot);
        }
        if let Some(layout) = layout.filter(|_| has_openings) {
            show(layout, canvas);
        }
        let pixels = painter.pixels_per_point();
        let inset = self.inset.as_ref().and_then(Inset::view);
        if let Some((inset, placed)) = inset.zip(self.settings.layout.inset.placed) {
            let rect = placed.rect(inset.shape, scene);
            show(inset.image(rect.width() * pixels), Spot { rect, clip: scene.canvas });
        }
        if let Some((image, spot)) = camera.filter(|_| !scene.camera_behind) {
            show(image, spot);
        }
        let stickers = &self.settings.layout.stickers;
        for (sticker, art) in stickers.iter().zip(self.album.arts(stickers)) {
            let rect = art.and_then(|art| mouse::sticker_rect(sticker, art, scene));
            let Some(rect) = rect else { continue };
            if let Some(image) = self.album.image(&sticker.name, rect.width() * pixels) {
                show(image, Spot { rect, clip: scene.canvas });
            }
        }
    }

    /// Marks what the mouse is on, with a handle in each corner.
    fn draw_handles(&self, painter: &egui::Painter, scene: &Scene, hold: Hold) {
        let layout = &self.settings.layout;
        let arts = self.album.arts(&layout.stickers);
        let inset = self.inset.as_ref().and_then(Inset::view).map(|view| view.shape);
        let pictures = Pictures { camera: None, inset, arts: &arts };
        let place = hold.thing().and_then(|thing| pictures.place(thing, scene, layout));
        let Some((rect, visible)) = place else { return };
        let seen = part(rect, visible);
        // A dark line outside the bright one, so that it can be seen on any game.
        let dark = Stroke::new(1.0, Color32::from_black_alpha(160));
        painter.rect_stroke(seen.expand(1.0), 0.0, dark, StrokeKind::Outside);
        painter.rect_stroke(seen, 0.0, Stroke::new(1.0, theme::ROSE), StrokeKind::Outside);
        for corner in CORNERS {
            let handle = seen.min + seen.size() * corner;
            Suit::Heart.paint(painter, handle, 17.0, Color32::from_black_alpha(200));
            Suit::Heart.paint(painter, handle, 14.0, theme::ROSE);
        }
    }

    fn choose_mode(&mut self, mode: Option<Mode>) {
        if self.settings.mode != mode {
            self.settings.mode = mode;
            self.use_card();
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(gpu) = frame.wgpu_render_state() {
            let mut shown = None;
            if let Some(picture) = self.video.take_picture() {
                shown = Some(picture.arrived);
                self.screen.show(gpu, &picture, &self.settings.effects);
                self.video.recycle(picture);
            }
            self.screen.refresh(gpu, &self.settings.effects);
            let beside = self.refresh_inset(ctx, gpu);
            if !self.card_sets_the_pace() {
                shown = shown.or(beside);
            }
            self.refresh_camera(ctx, gpu);
            self.refresh_layout(gpu);
            if self.album.refresh(gpu, &mut self.settings.layout.stickers) {
                // The menu could cover the new picture, which now wants to be moved.
                egui::Popup::close_all(ctx);
            }
            self.refresh_clips(ctx, gpu, shown);
            self.refresh_library(ctx, gpu);
        }
        self.refresh_voices();
        self.refresh_magic_words(ctx);
        self.shortcuts(ctx);
        self.refresh_silence();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let status = self.video.status();
        let sound = self.audio.status();
        // The card's sound input changes with the card, and with the port it is plugged into.
        self.sound_card = self.card_status(&status).card.or(self.sound_card.take());
        let shows_card = self.shows_card();
        let wanted = (shows_card.then(|| self.settings.sound.clone()), self.sound_card.clone());
        if self.played.as_ref() != Some(&wanted) {
            self.played = Some(wanted.clone());
            self.audio.play(wanted.0, wanted.1);
        }
        let live = status.phase == Phase::Live;
        if self.library_page.is_open() {
            self.show_library(ui);
            (self.controls_shown, self.menu_open, self.held) = (false, false, None);
            self.voices.hidden();
            let top = self.show_clip_news(&ctx, 12.0);
            self.show_recording(&ctx);
            self.update_notice(&ctx, top, true);
            self.show_settings(&ctx);
            return;
        }

        let area = ctx.viewport_rect();
        let idle = ctx.input(|i| {
            if i.pointer.hover_pos().is_some() {
                i.pointer.time_since_last_movement()
            } else {
                f32::INFINITY
            }
        });
        let on_controls =
            ctx.layer_id_at(ctx.pointer_latest_pos().unwrap_or_default()).is_some_and(|layer| {
                ["controls", "update", "clip", "settings"].map(Id::unique).contains(&layer.id)
            });
        let busy = self.menu_open || on_controls || self.held.is_some();
        // Whether the person is doing something here, and not just playing.
        let active = !live || busy || idle < CONTROLS_STAY;
        let full = is_fullscreen(&ctx);
        let (stage, place) = share(area, full);
        self.controls_shown = place == Place::Below || (place == Place::OnTop && active);
        let shown = match place {
            Place::Below => 1.0,
            Place::OnTop => {
                let id = Id::unique("controls shown");
                ctx.animate_bool_with_time_and_easing(id, active, 0.15, cubic_out)
            }
            Place::Nowhere => 0.0,
        };
        let controls = Rect::from_min_size(
            pos2(area.left(), area.bottom() - CONTROLS_HEIGHT * shown),
            vec2(area.width(), CONTROLS_HEIGHT),
        );
        ui.painter().rect_filled(area, 0.0, theme::colors(&ctx).night);
        ui.painter().rect_filled(stage, 0.0, Color32::BLACK);
        let mouse = ui.interact(area, Id::unique("picture"), Sense::click_and_drag());
        if mouse.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        let (image, shape) = self.camera.as_ref().and_then(Camera::view).unzip();
        let mut scene = self.arrange(stage, shape);
        let layout = &mut self.settings.layout;
        let inset = self.inset.as_ref().and_then(Inset::view).map(|view| view.shape);
        if let Some(inset) = inset.filter(|_| layout.inset.placed.is_none()) {
            let camera = scene.camera.zip(shape).map(|(spot, shape)| spot.seen(shape.visible));
            layout.inset.placed = Some(inset::first_place(inset, &scene, camera));
        }
        let arts = self.album.arts(&layout.stickers);
        let pictures = Pictures { camera: shape, inset, arts: &arts };
        let hold = mouse::drag(&mouse, &mut self.held, &scene, pictures, layout);
        if self.held.is_some() {
            scene = self.arrange(stage, shape);
        }
        let painter = ui.painter().with_clip_rect(stage);
        self.draw(&painter, &scene, image, live);
        if let Some(hold) = hold.filter(|_| self.held.is_some() || idle < CONTROLS_STAY) {
            self.draw_handles(&painter, &scene, hold);
        }

        let mut notices_end = 24.0;
        let mut message = message(&status, &self.settings.exhibit);
        let is_off = self.settings.exhibit == Exhibit::Nothing;
        let has_problem = message.is_some() && !is_off;
        if is_off && self.is_in_clips() {
            let hint = "Click Capture card to start it. Your clips show this whole screen anyway.";
            message = Some(("The capture card is off".into(), hint.into()));
        }
        if let Some((title, hint)) = message {
            let middle = scene.game.clip.center();
            let font = FontId::proportional;
            let painter = ui.painter();
            painter.text(middle, Align2::CENTER_BOTTOM, title, font(26.0), Color32::WHITE);
            let below = middle + vec2(0.0, 10.0);
            painter.text(below, Align2::CENTER_TOP, hint, font(16.0), Color32::GRAY);
        }
        if has_problem {
            // One thing at a time.
        } else if active && self.shows_itself() {
            // Unlike the others this is no problem for some people, so it goes away by itself.
            let in_clips = self.is_in_clips();
            let text = match in_clips {
                true => {
                    "Arisurecord shows the screen it is on, so it shows itself again and again. \
                     Your clips have the whole screen anyway."
                }
                false => {
                    "Arisurecord shows the screen it is on, so it shows itself again and again. \
                     To get this screen into your clips, just record it."
                }
            };
            let area = notice(&ctx, Id::unique("sound"), notices_end, text, |ui| {
                if in_clips {
                    if ui.button("Stop showing it").clicked() {
                        self.stop_showing_itself();
                    }
                } else if self.recorder.recording().is_none()
                    && ui.button("Record this screen").clicked()
                {
                    self.record_own_screen();
                }
            });
            notices_end = area.bottom() + 8.0;
        } else if let Some(text) = sound_notice(&sound).filter(|_| shows_card) {
            let area = notice(&ctx, Id::unique("sound"), notices_end, text, |ui| {
                if sound.input_muted && ui.button("Unmute").clicked() {
                    self.audio.unmute_input();
                }
            });
            notices_end = area.bottom() + 8.0;
        }

        self.full_since = full.then(|| self.full_since.unwrap_or_else(Instant::now));
        if let Some(since) = self.full_since {
            let left = FULL_SCREEN_HINT_STAYS.saturating_sub(since.elapsed());
            // Without a picture the person will want the controls, and nothing else would tell how.
            if !live || !left.is_zero() {
                let text = "Press Esc to leave full screen.";
                let area = notice(&ctx, Id::unique("full"), notices_end, text, |_| ());
                notices_end = area.bottom() + 8.0;
                ctx.request_repaint_after(left.max(Duration::from_millis(100)));
            }
        }
        if !full {
            notices_end = self.tell_about_clips(&ctx, notices_end);
        }
        notices_end = self.show_clip_news(&ctx, notices_end);
        self.show_recording(&ctx);
        self.update_notice(&ctx, notices_end, !active);
        self.show_settings(&ctx);
        if shown > 0.0 {
            let now = Instant::now();
            let heard = if self.settings.muted { 0.0 } else { self.settings.volume.powi(2) };
            self.level.update(self.audio.health().peak * heard, now);
            self.voices.measure(now);
            egui::Area::new(Id::unique("controls"))
                .fixed_pos(controls.min)
                .constrain(false)
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| self.controls(ui, controls, &status, &sound));
            // The hearts also light up while the game stands still.
            ctx.request_repaint_after(Duration::from_millis(33));
        } else {
            self.menu_open = false;
            self.voices.hidden();
        }
        if full && !active {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        if live && idle < CONTROLS_STAY {
            ctx.request_repaint_after(Duration::from_secs_f32(CONTROLS_STAY - idle + 0.05));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.voices = self.voices.saved();
        self.settings.unfinished = self.library_page.unfinished();
        eframe::set_value(storage, SETTINGS, &self.settings);
        keep_usable_window(storage, &mut self.window);
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }
}

/// The window as Windows knows it.
fn handle(cc: &eframe::CreationContext<'_>) -> isize {
    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

/// What to do about a new picture. If `at_once` is off, it waits a moment for the next picture of the
/// game, so that one drawing shows both.
fn new_picture(
    ctx: &egui::Context,
    window: isize,
    in_clips: &Arc<AtomicBool>,
    at_once: &Arc<AtomicBool>,
) -> impl Fn() + Send + Sync + 'static {
    let (ctx, in_clips, at_once) = (ctx.clone(), in_clips.clone(), at_once.clone());
    move || {
        if !at_once.load(Ordering::Relaxed) {
            ctx.request_repaint_after(CAMERA_WAITS);
            return;
        }
        ctx.request_repaint();
        if in_clips.load(Ordering::Relaxed) {
            draw_if_minimised(window);
        }
    }
}

/// Windows never asks a minimised window to draw, and eframe then looks only ten times a second
/// whether there is something to do. Clips would be choppy.
fn draw_if_minimised(window: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, PostMessageW, WM_PAINT};
    let window = HWND(window as *mut _);
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = PostMessageW(Some(window), WM_PAINT, WPARAM(0), LPARAM(0));
        }
    }
}

/// What became of a clip.
enum ClipNews {
    Saved(PathBuf),
    Problem(String),
}

/// The layout picture on the graphics card.
#[derive(Default)]
struct LayoutPicture {
    /// The layout that was last asked for, which may still be loading.
    name: Option<PathBuf>,
    /// Its pixels are gone, because the graphics card has them.
    picture: Option<Picture>,
    sheet: Option<Sheet>,
    problem: Option<String>,
}

impl LayoutPicture {
    fn picture(&self) -> Option<&Picture> {
        self.picture.as_ref()
    }

    fn opened(&mut self, gpu: &RenderState, name: &Path, picture: Result<Picture, String>) {
        // Another layout may have been chosen while this one was loading.
        if self.name.as_deref() != Some(name) {
            return;
        }
        match picture {
            Ok(mut picture) => {
                let pixels = std::mem::take(&mut picture.pixels);
                let size = (picture.size.x as u32, picture.size.y as u32);
                Sheet::show(&mut self.sheet, gpu, size, false, &pixels);
                self.picture = Some(picture);
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    fn clear(&mut self, gpu: &RenderState) {
        if let Some(sheet) = std::mem::take(self).sheet {
            sheet.free(gpu);
        }
    }
}

/// eframe saves a minimised window as having no size, which would open as a speck next time.
fn usable_window(storage: &dyn eframe::Storage) -> Option<String> {
    let window: SavedWindow = eframe::get_value(storage, WINDOW)?;
    let size = window.normal_geometry.inner_size_points;
    if size.min_elem() < SMALLEST_WINDOW.min_elem() / 2.0 {
        return None;
    }
    storage.get_string(WINDOW)
}

/// Puts back the last usable window when the one just saved is not.
fn keep_usable_window(storage: &mut dyn eframe::Storage, last: &mut Option<String>) {
    if let Some(window) = usable_window(storage) {
        *last = Some(window);
    } else if let Some(window) = last {
        storage.set_string(WINDOW, window.clone());
    }
}

/// Where the controls are.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// They always show, below the picture.
    Below,
    /// They lie on top of the picture while the mouse is in use, as a very small window has no room.
    OnTop,
    /// Full screen shows nothing but the picture.
    Nowhere,
}

/// Where the picture goes in the window, and the controls. Whatever the mouse does, the picture
/// keeps its size.
fn share(window: Rect, fullscreen: bool) -> (Rect, Place) {
    let rest = window.with_max_y(window.bottom() - CONTROLS_HEIGHT);
    match fullscreen {
        true => (window, Place::Nowhere),
        false if rest.height() < LEAST_PICTURE => (window, Place::OnTop),
        false => (fit(window.size(), rest), Place::Below),
    }
}

fn is_fullscreen(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
}

/// A line of text with buttons, `top` points below the window's top edge. Returns its area.
fn notice(
    ctx: &egui::Context,
    id: Id,
    top: f32,
    text: &str,
    buttons: impl FnOnce(&mut egui::Ui),
) -> Rect {
    egui::Area::new(id)
        .anchor(Align2::CENTER_TOP, vec2(0.0, top))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(10.0).show(ui, |ui| {
                let font = FontId::proportional(14.0);
                let line = ui.painter().layout_no_wrap(text.into(), font, Color32::WHITE);
                let text = egui::Label::new(egui::RichText::new(text).size(14.0));
                // The corners belong to the time of a recording.
                let (room, buttons_at_most) = (ctx.viewport_rect().width() - 200.0, 220.0);
                if line.size().x + buttons_at_most < room {
                    ui.horizontal(|ui| {
                        ui.add(text);
                        buttons(ui);
                    });
                } else {
                    ui.set_width(room.min(line.size().x));
                    ui.add(text.wrap());
                    ui.horizontal(buttons);
                }
            });
        })
        .response
        .rect
}

/// A drop-down menu.
fn menu(ui: &mut egui::Ui, id: &str, width: f32, name: &str, rows: impl FnOnce(&mut egui::Ui)) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(name)
        .width(width)
        .truncate()
        .height(320.0)
        .show_ui(ui, rows);
}

/// The screens and windows there are now. Looking them up for every picture would be slow.
fn open_now(known: &mut Option<(Instant, clip_menu::Choices)>) -> &mut clip_menu::Choices {
    let known = known.get_or_insert_with(|| (Instant::now(), look_around()));
    if known.0.elapsed() > LIST_WINDOWS_EVERY {
        *known = (Instant::now(), look_around());
    }
    &mut known.1
}

/// Something to show, and the window that was found for it.
type Shown<'a> = (&'a Exhibit, Option<&'a Subject>);

/// The screens and the windows of other programs, to choose one from. `shown` is what is chosen now.
fn other_exhibits(
    ui: &mut egui::Ui,
    there: &clip_menu::Choices,
    without: &[Shown],
    shown: Option<Shown>,
) -> Option<Exhibit> {
    let is = |(exhibit, captured): &Shown, other: &Exhibit| exhibit.is(other, *captured);
    let mut chosen = None;
    let mut offer = |ui: &mut egui::Ui, name: &str, this: Exhibit| {
        if without.iter().any(|without| is(without, &this)) {
            return false;
        }
        let is_shown = shown.as_ref().is_some_and(|shown| is(shown, &this));
        if theme::option(ui, is_shown, name).clicked() && !is_shown {
            chosen = Some(this);
        }
        true
    };
    theme::heading(ui, "Whole screen");
    let mut any = false;
    for screen in &there.screens {
        any |= offer(ui, &screen.name, Exhibit::Screen(screen.device.clone()));
    }
    if !any {
        ui.label("There is no other screen.");
    }
    theme::heading(ui, "Open programs");
    // Long titles of web pages are cut short.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let mut any = false;
    for window in &there.windows {
        // The file of its program is only looked up for the one that is chosen.
        let this = Exhibit::Window { file: String::new(), window: window.clone() };
        any |= offer(ui, &window.title, this);
    }
    if !any {
        ui.label("No other programs are open.");
    }
    match chosen? {
        Exhibit::Window { window, .. } => Exhibit::window(window),
        chosen => Some(chosen),
    }
}

/// What a button calls it.
fn subject_name(subject: &Subject) -> String {
    match subject {
        Subject::Screen(device) => Exhibit::Screen(device.clone()).name(),
        other => clips::label(other),
    }
}

fn look_around() -> clip_menu::Choices {
    clip_menu::Choices {
        screens: capture::screens(),
        windows: capture::windows(),
        ..clip_menu::Choices::default()
    }
}

/// The ready-made looks, and a slider for each effect.
fn effects_panel(ui: &mut egui::Ui, effects: &mut Effects) {
    ui.horizontal(|ui| {
        if theme::option(ui, !effects.on, "Off").clicked() {
            effects.on = false;
        }
        for (name, amounts) in LOOKS {
            let chosen = effects.on && effects.amounts == amounts;
            if theme::option(ui, chosen, name).clicked() {
                *effects = Effects { on: true, amounts };
            }
        }
    });
    ui.separator();

    let before = effects.amounts;
    let amounts = &mut effects.amounts;
    egui::Grid::new("amounts").show(ui, |ui| {
        let mut row = |name, amount: &mut f32, lowest| {
            ui.label(name);
            let mut percent = (*amount * 100.0).round();
            if ui.add(egui::Slider::new(&mut percent, lowest..=100.0).integer()).changed() {
                *amount = percent / 100.0;
            }
            ui.end_row();
        };
        row("Sharpness", &mut amounts.sharpness, 0.0);
        row("Glow", &mut amounts.glow, 0.0);
        row("Brightness", &mut amounts.brightness, -100.0);
        row("Contrast", &mut amounts.contrast, -100.0);
        row("Color", &mut amounts.color, -100.0);
        row("Warmth", &mut amounts.warmth, -100.0);
        row("Dark corners", &mut amounts.vignette, 0.0);
        row("TV lines", &mut amounts.scanlines, 0.0);
    });
    if ui.button("Set all to zero").clicked() {
        effects.amounts = Amounts::default();
    }
    // Moving a slider is a clear sign that the effects should show.
    if effects.amounts != before {
        effects.on = true;
    }
}

/// What to say in place of the picture, as a title and a hint.
fn message(status: &video::Status, exhibit: &Exhibit) -> Option<(String, String)> {
    if *exhibit == Exhibit::Nothing {
        return Some(("The capture card is off".into(), "Click Capture card to start it.".into()));
    }
    if status.phase == Phase::Live {
        return None;
    }
    let name = match exhibit {
        Exhibit::Card => {
            status.card.as_ref().map_or("your capture card".into(), |c| c.name.clone())
        }
        _ => exhibit.name(),
    };
    let (title, hint) = match status.phase {
        Phase::Live => return None,
        Phase::Opening => (format!("Opening {name}…"), String::new()),
        Phase::Trouble(problem) => match problem {
            Problem::NoCardChosen => (
                "Which one is your capture card?".into(),
                "Pick it next to Show below, or plug it in now.".into(),
            ),
            Problem::Unplugged => (
                format!("Can't find {name}"),
                "Check its USB cable. It will come back by itself.".into(),
            ),
            Problem::InUse => (
                format!("Another program is using {name}"),
                "Close OBS or any other app showing it.".into(),
            ),
            Problem::NotAllowed => (
                "Windows is blocking camera access".into(),
                "Turn on Settings > Privacy & security > Camera > Let desktop apps access your camera."
                    .into(),
            ),
            Problem::NoPicture => (
                format!("No picture from {name}"),
                "Check that the console is on and the HDMI cable is in the card's input.".into(),
            ),
            Problem::Gone => (
                format!("{name} is not open"),
                "It comes back by itself when it is. Or pick something else next to Show below."
                    .into(),
            ),
            Problem::Minimised => (
                format!("{name} is minimised"),
                "Open its window again. It may be behind other windows.".into(),
            ),
            Problem::Other(code) => (
                format!("{name} isn't working"),
                format!("{} ({:#010X}). Still trying.", code.message(), code.0),
            ),
        },
    };
    Some((title, hint))
}

/// A short note when there is a picture but sound cannot play.
fn sound_notice(sound: &audio::Status) -> Option<&'static str> {
    if sound.output.is_none() {
        Some("No headphones or speakers found. Sound will return when they do.")
    } else if sound.input.is_none() {
        Some("No sound from the card. Choose a sound input with the wheel under Sound below.")
    } else if sound.input_hung {
        Some("Your capture card has stopped sending sound. Unplug it and plug it back in.")
    } else if sound.input_muted {
        Some("The card's sound is muted in Windows.")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::layout::Dragged;
    use crate::stickers::{Placed, Sticker};

    #[derive(Default)]
    struct Saved(HashMap<String, String>);

    impl eframe::Storage for Saved {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    /// Both values are what eframe 0.38 really saved, before and after closing while minimised.
    #[test]
    fn controls_have_a_place_where_there_is_room() {
        let window = |width, height| Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height));
        for size in [window(1280.0, 720.0), window(1920.0, 1009.0), window(640.0, 400.0)] {
            let (stage, place) = share(size, false);
            assert!(place == Place::Below && size.contains_rect(stage));
            assert!(stage.bottom() <= size.bottom() - CONTROLS_HEIGHT, "nothing is covered");
            // It is the whole window, only smaller.
            assert!((stage.aspect_ratio() - size.aspect_ratio()).abs() < 0.01);
        }
        let screen = window(1920.0, 1080.0);
        assert_eq!(share(screen, true), (screen, Place::Nowhere));
        let smallest = Rect::from_min_size(pos2(0.0, 0.0), SMALLEST_WINDOW);
        assert_eq!(share(smallest, false), (smallest, Place::OnTop));
        assert_eq!(share(smallest, true), (smallest, Place::Nowhere));
    }

    #[test]
    fn closing_while_minimised_keeps_the_window_size() {
        let good = "(normal_geometry:(outer_position_pixels:Some((x:234.0,y:234.0)),scale_factor:1.0,inner_size_points:(x:1280.0,y:720.0)),fullscreen:false,maximized:true)";
        let bad = "(normal_geometry:(outer_position_pixels:Some((x:0.0,y:0.0)),scale_factor:1.0,inner_size_points:(x:64.0,y:64.0)),fullscreen:false,maximized:false)";
        let (mut storage, mut last) = (Saved::default(), None);
        storage.0.insert(WINDOW.into(), good.into());
        keep_usable_window(&mut storage, &mut last);
        storage.0.insert(WINDOW.into(), bad.into());
        assert_eq!(usable_window(&storage), None);
        keep_usable_window(&mut storage, &mut last);
        assert_eq!(storage.0[WINDOW], good);
    }

    /// What 0.9.0 saved, which had one microphone and no other sounds for clips.
    #[test]
    fn older_settings_keep_everything() {
        let old = "(card:None,mode:None,sound:Auto,volume:0.55,muted:true,effects:(on:true,amounts:(sharpness:0.4,glow:0.0,vignette:0.0,scanlines:0.0,brightness:0.0,contrast:0.25,color:0.45,warmth:0.0)),layout:(camera:Some(Spout(\"VTubeStudioSpout\")),opening:Automatic,place:BottomRight,dragged:None,size:0.52,make_room:false,picture:None,stickers:[(name:\"a.jpg\",shown:false,placed:Some((size:0.4,at:(point:(x:0.9,y:0.5),at:(x:0.9,y:0.5)))))]),clips:(subject:Viewer,keep:false,seconds:30,folder:None),microphone:(on:true,choice:Input(name:\"Mic In\",id:\"{0}.{1}\"),volume:0.7))";
        let mut storage = Saved::default();
        storage.0.insert("settings".into(), old.into());
        let settings: Settings = eframe::get_value(&storage, "settings").unwrap();
        let settings = settings.loaded();
        assert_eq!((settings.volume, settings.muted), (0.55, true));
        assert_eq!(settings.exhibit, Exhibit::Card);
        assert_eq!(settings.effects.amounts.color, 0.45);
        assert_eq!(settings.layout.stickers.len(), 1);
        assert!(settings.layout.camera.is_some());
        let choice = SoundChoice::Input { name: "Mic In".into(), id: "{0}.{1}".into() };
        let microphone = Voice { volume: 0.7, ..Voice::new(Source::Microphone(choice)) };
        let desktop = Voice::new(Source::Desktop);
        assert_eq!(settings.voices, [microphone, desktop]);

        // Voices from before there were filters get the usual one.
        let old = "(voices:[(source:Microphone(Auto),on:false,volume:0.5)])";
        storage.0.insert("settings".into(), old.into());
        let old: Settings = eframe::get_value(&storage, "settings").unwrap();
        let usual = Voice::new(Source::Microphone(SoundChoice::Auto));
        assert_eq!(old.loaded().voices, [Voice { on: false, volume: 0.5, ..usual }]);

        // Afterwards the voices count, also those that were removed.
        let mut storage = Saved::default();
        let shown = Exhibit::Window {
            file: "game.exe".into(),
            window: capture::Window { handle: 7, title: "A (game)".into() },
        };
        let new = Settings { voices: Vec::new(), exhibit: shown, ..settings };
        eframe::set_value(&mut storage, "settings", &new);
        let read: Settings = eframe::get_value(&storage, "settings").unwrap();
        let read = read.loaded();
        assert!(read.voices.is_empty());
        let Exhibit::Window { file, window } = read.exhibit else { panic!("not kept") };
        assert_eq!((file.as_str(), window.title.as_str()), ("game.exe", "A (game)"));
        assert_eq!(window.handle, 0, "another window may have this number next time");
    }

    #[test]
    fn a_second_picture_is_remembered_but_never_the_same_one() {
        let screen = || Some(Exhibit::Screen("one".into()));
        let mut settings = Settings::default();
        assert_eq!(settings.layout.inset.exhibit, None, "nobody has one from the start");
        let at = Dragged { point: pos2(1.0, 1.0), at: pos2(0.9, 0.9) };
        settings.layout.inset.exhibit = screen();
        settings.layout.inset.placed = Some(Placed { size: 0.4, at });
        let mut storage = Saved::default();
        eframe::set_value(&mut storage, "settings", &settings);
        let read: Settings = eframe::get_value(&storage, "settings").unwrap();
        assert_eq!(read.clone().loaded(), settings);

        // The card cannot be open twice.
        for twice in [Some(Exhibit::Card), screen()] {
            let mut wrong = read.clone();
            wrong.exhibit = twice.clone().unwrap();
            wrong.layout.inset.exhibit = twice;
            let right = wrong.loaded();
            assert_eq!(right.layout.inset.exhibit, None);
            assert_eq!(right.layout.inset.placed, settings.layout.inset.placed);
        }
    }

    /// The settings must survive being written and read again, or everything would be lost.
    #[test]
    fn pictures_are_remembered() {
        let at = Dragged { point: pos2(1.0, 0.25), at: pos2(1.0, -0.1) };
        let placed = Some(Placed { size: 0.3, at });
        let mut settings = Settings::default();
        settings.layout.stickers = vec![
            Sticker { name: "My ü logo.png".into(), shown: true, placed },
            Sticker { name: "b.webp".into(), shown: false, placed: None },
        ];
        let mut storage = Saved::default();
        eframe::set_value(&mut storage, SETTINGS, &settings);
        assert_eq!(eframe::get_value::<Settings>(&storage, SETTINGS), Some(settings));
    }

    /// Settings saved by version 0.3.0, which had no effects.
    #[test]
    fn older_settings_still_load() {
        let old = "(card:None,mode:None,sound:Auto,volume:0.5,muted:true)";
        let mut storage = Saved::default();
        storage.0.insert(SETTINGS.into(), old.into());
        let settings: Settings = eframe::get_value(&storage, SETTINGS).unwrap();
        let expected = Settings { volume: 0.5, muted: true, ..Settings::default() };
        assert_eq!(settings, expected);
        assert!(!settings.effects.on);
        assert_eq!(settings.layout, Layout::default());
    }

    /// Drags across every row of the effects panel, as a mouse would.
    #[test]
    fn every_slider_changes_its_own_effect() {
        let values = |a: &Amounts| {
            [
                a.sharpness,
                a.glow,
                a.brightness,
                a.contrast,
                a.color,
                a.warmth,
                a.vignette,
                a.scanlines,
            ]
        };
        let mut changed = Vec::new();
        for y in (0..300).step_by(6) {
            let ctx = egui::Context::default();
            let mut effects = Effects { on: false, amounts: Amounts::default() };
            let mut frame = |events| {
                let screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0)));
                let input = egui::RawInput { screen_rect, events, ..Default::default() };
                // Nothing is drawn here, so what would go to the graphics card is dropped.
                ctx.run_ui(input, |ui| effects_panel(ui, &mut effects)).textures_delta.clear();
            };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let (from, to) = (pos2(110.0, y as f32), pos2(150.0, y as f32));
            frame(vec![]);
            frame(vec![egui::Event::PointerMoved(from)]);
            frame(vec![button(from, true)]);
            frame(vec![egui::Event::PointerMoved(to)]);
            frame(vec![button(to, false)]);

            let moved: Vec<_> = (0..8).filter(|&i| values(&effects.amounts)[i] != 0.0).collect();
            assert!(moved.len() <= 1, "one slider moved {moved:?}");
            // The first row holds the looks, not sliders.
            if let (Some(&slider), true) = (moved.first(), y > 30) {
                assert!(effects.on, "moving a slider switches the effects on");
                changed.push(slider);
            }
        }
        changed.dedup();
        assert_eq!(changed, [0, 1, 2, 3, 4, 5, 6, 7]);
    }
}
