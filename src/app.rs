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
use crate::clock;
use crate::devices::{Card, SavedCard, Sound, SoundChoice};
use crate::effects::{Amounts, Effects, LOOKS};
use crate::gpu::{Screen, Sheet};
use crate::hotkeys::{Hotkeys, Pressed};
use crate::layout::{Layout, Picture, Scene, Shape, Spot, arrange, fit, part};
use crate::layout_menu::{self, Choices, Request};
use crate::library::{Event, Library};
use crate::microphone::{self, Microphone};
use crate::mixer::{self, Level};
use crate::modes::{Mode, menu_modes};
use crate::mouse::{self, CORNERS, Hold};
use crate::recorder::{self, Feed, Recorder};
use crate::spout;
use crate::stickers::Album;
use crate::theme::{self, Icon, Suit};
use crate::update::{self, Failure, Updater};
use crate::video::{self, Phase, Problem, Video};

/// How long the controls stay after the mouse stops.
const CONTROLS_STAY: f32 = 2.5;
/// How tall the controls are.
const CONTROLS_HEIGHT: f32 = 182.0;
/// A window that is less wide than this shows one card with controls at a time.
const ROOM_FOR_ALL: f32 = 780.0;
/// If less than this would be left of the picture, the controls lie on top of it instead.
const LEAST_PICTURE: f32 = 180.0;
/// How long a new version is announced before it only shows together with the controls.
const OFFER_STAYS: Duration = Duration::from_secs(12);
/// How long a new camera picture waits for the game's next one, so that one drawing shows both.
const CAMERA_WAITS: Duration = Duration::from_millis(20);

/// How long the window says that a clip was saved, or why not.
const CLIP_NEWS_STAYS: Duration = Duration::from_secs(8);
/// How often the Clips menu looks for windows that were opened or closed.
const LIST_WINDOWS_EVERY: Duration = Duration::from_secs(1);

/// Everything remembered between runs. Windows position and size are remembered by eframe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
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
    microphone: microphone::Settings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            card: None,
            mode: None,
            sound: SoundChoice::Auto,
            volume: 1.0,
            muted: false,
            effects: Effects::default(),
            layout: Layout::default(),
            clips: Clips::default(),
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
    audio: Audio,
    microphone: Microphone,
    /// The clip session that gets what the microphone hears.
    voice_goes_to: Option<u64>,
    /// Whether the person is choosing a microphone, and would like to see that it works.
    trying_microphone: bool,
    microphone_problem: Option<microphone::Problem>,
    /// How loud the game and the voice are.
    levels: [Level; 2],
    screen: Screen,
    camera: Option<Camera>,
    /// What the mouse is moving.
    held: Option<Hold>,
    library: Library<Picture>,
    frame: LayoutPicture,
    album: Album,
    recorder: Recorder,
    /// Draws the viewer for clips while it is being recorded.
    clip_view: Option<ClipView>,
    /// Whether every picture counts even if the window is minimised.
    in_clips: Arc<AtomicBool>,
    /// What the Clips menu offers, and when that was looked up.
    clip_choices: Option<(Instant, clip_menu::Choices)>,
    /// The last thing that happened to a clip, and when.
    clip_news: Option<(Instant, ClipNews)>,
    chosen_folder: Arc<Mutex<Option<PathBuf>>>,
    hotkeys: Hotkeys,
    /// The card whose sound was last asked for.
    sound_card: Option<Card>,
    menu_open: bool,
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
        theme::apply(&cc.egui_ctx, handle(cc));
        let gpu = cc.wgpu_render_state.as_ref().ok_or("This PC has no DirectX 12 graphics")?;

        let mut settings: Settings =
            cc.storage.and_then(|s| eframe::get_value(s, SETTINGS)).unwrap_or_default();
        settings.volume = settings.volume.clamp(0.0, 1.0);
        settings.clips = settings.clips.loaded();
        let loudest = microphone::Settings::LOUDEST;
        settings.microphone.volume = settings.microphone.volume.clamp(0.0, loudest);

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
        let in_clips = Arc::new(AtomicBool::new(false));
        let new_picture = {
            let (wake, in_clips) = (wake(), in_clips.clone());
            move || {
                wake();
                if in_clips.load(Ordering::Relaxed) {
                    draw_if_minimised(handle);
                }
            }
        };
        Ok(Self {
            handle,
            video: Video::start(settings.card.clone(), settings.mode, new_picture),
            audio: Audio::start(settings.sound.clone(), settings.volume, settings.muted, wake())?,
            microphone: Microphone::start(wake())?,
            voice_goes_to: None,
            trying_microphone: false,
            microphone_problem: None,
            levels: Default::default(),
            screen: Screen::new(&gpu.device),
            camera: None,
            held: None,
            library: Library::new(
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
            chosen_folder: Arc::default(),
            hotkeys: Hotkeys::start(wake()),
            settings,
            sound_card: None,
            menu_open: false,
            tab: 0,
            window,
            updater: Updater::start(exe, wake()),
            offered: None,
            restart,
        })
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let full = is_fullscreen(ctx);
        let keys = [Key::F11, Key::Escape, Key::M, Key::E, Key::R, Key::C];
        let [toggle, leave, mute, effects, record, save_last] =
            // With Ctrl or Alt they mean something else.
            ctx.input(|i| keys.map(|key| i.key_pressed(key) && !i.modifiers.any()));
        if toggle || (leave && full && !ctx.any_popup_open()) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        if mute {
            self.set_muted(!self.settings.muted);
        }
        if effects {
            self.settings.effects.on = !self.settings.effects.on;
        }
        let mut pressed = self.hotkeys.pressed();
        pressed.extend(record.then_some(Pressed::Record));
        pressed.extend(save_last.then_some(Pressed::SaveLast));
        for key in pressed {
            match key {
                Pressed::Record => self.toggle_recording(),
                Pressed::SaveLast => self.save_last_moments(),
            }
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.settings.muted = muted;
        self.audio.set_muted(muted);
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
            1 => self.sound_controls(ui, status, sound),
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
        row(ui, "Capture card", &mut |ui, width| self.card_menu(ui, width, status));
        row(ui, "Picture mode", &mut |ui, width| self.mode_menu(ui, width, status));
        ui.vertical_centered_justified(|ui| {
            self.layout_menu(ui, status);
            self.effects_menu(ui);
        });
    }

    /// The sound of the game and of the person.
    fn sound_controls(&mut self, ui: &mut egui::Ui, status: &video::Status, sound: &audio::Status) {
        let muted = self.settings.muted;
        let strip = mixer::Strip {
            name: "Game",
            icon: Icon::Speaker,
            about: sound.input.as_ref().map_or("No sound input", |input| &input.name),
            problem: sound.input_muted.then_some("Muted in Windows"),
            on: !muted,
            switch: if muted { "Unmute (M)" } else { "Mute (M)" },
            volume: self.settings.volume,
            loudest: 1.0,
            level: &self.levels[0],
        };
        let mut choice = self.settings.sound.clone();
        let (change, _) = mixer::strip(ui, &strip, |ui| {
            inputs(ui, &mut choice, "Automatic (the card's own sound)", status.sounds.iter());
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
        if choice != self.settings.sound {
            self.settings.sound = choice.clone();
            self.audio.play(choice, self.sound_card.clone());
        }

        ui.add_space(1.0);
        let voice = self.microphone.status();
        let mut settings = self.settings.microphone.clone();
        let strip = mixer::Strip {
            name: "Microphone",
            icon: Icon::Microphone,
            about: match &voice.input {
                _ if !settings.on => "Not in your clips",
                Some(input) => &input.name,
                None => "Only listens while you make clips",
            },
            problem: voice.problem.map(microphone::Problem::text),
            on: settings.on,
            switch: if settings.on { "Leave it out of clips" } else { "Add it to clips" },
            volume: settings.volume,
            loudest: microphone::Settings::LOUDEST,
            level: &self.levels[1],
        };
        let (change, open) = mixer::strip(ui, &strip, |ui| {
            ui.set_max_width(330.0);
            let automatic = "Automatic (the one Windows uses)";
            // The game is in the clip already.
            let game = sound.input.as_ref().map(|input| &input.id);
            let voices = status.sounds.iter().filter(|input| Some(&input.id) != game);
            inputs(ui, &mut settings.choice, automatic, voices);
            ui.separator();
            let help = match (settings.on, voice.problem) {
                (true, Some(problem)) => problem.text(),
                (true, None) => "Say something. The hearts light up when the right one is chosen.",
                (false, _) => "Your microphone is switched off, so clips have no voice in them.",
            };
            layout_menu::note(ui, help, voice.problem.is_some());
        });
        self.trying_microphone = open;
        match change {
            Some(mixer::Change::Switch) => settings.on = !settings.on,
            Some(mixer::Change::Volume(volume)) => {
                settings.volume = volume;
                settings.on = true;
            }
            None => {}
        }
        self.settings.microphone = settings;
    }

    /// The buttons that do something at once.
    fn other_controls(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered_justified(|ui| {
            let recording = self.recorder.recording().is_some();
            let text = if recording { "Stop Recording" } else { "Start Recording" };
            let button = if recording {
                let text = egui::RichText::new(text).color(Color32::WHITE);
                egui::Button::new(text).fill(theme::QUEEN)
            } else {
                egui::Button::new(text)
            };
            if ui.add(button).on_hover_text("R").clicked() {
                self.toggle_recording();
            }
            let length = clip_menu::length_text(self.settings.clips.seconds);
            if ui.button(format!("Save the last {length}")).on_hover_text("C").clicked() {
                self.save_last_moments();
            }
            self.clip_menu(ui);
            let full = is_fullscreen(ui.ctx());
            let text = if full { "Leave full screen" } else { "Full screen" };
            if ui.button(text).on_hover_text("F11 or double-click").clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(!full));
            }
        });
    }

    fn status_line(&self, ui: &egui::Ui, area: Rect, status: &video::Status) {
        let painter = ui.painter();
        let write = |at, align, text: String, color| {
            painter.text(at, align, text, FontId::proportional(11.0), color)
        };
        let version = format!("Arisuviewer {}", env!("CARGO_PKG_VERSION"));
        write(area.left_center(), Align2::LEFT_CENTER, version, theme::MOONLIGHT);
        let mode = status.mode.map_or("No picture".into(), |mode| mode.label());
        let end = write(area.right_center(), Align2::RIGHT_CENTER, mode, theme::MOONLIGHT).left();
        let (time, color) = match self.recorder.recording() {
            Some(length) => (length, theme::ROSE),
            None => (Duration::ZERO, theme::MOONLIGHT),
        };
        let at = pos2(end - 20.0, area.center().y);
        let text = format!("REC  {}", clock_text(time));
        let text = write(at, Align2::RIGHT_CENTER, text, color);
        Suit::Heart.paint(painter, text.left_center() - vec2(10.0, 0.0), 10.0, color);
    }

    /// Opens the microphone when it is needed, and tells about its problems.
    fn refresh_microphone(&mut self) {
        let voice = self.recorder.voice();
        let session = voice.as_ref().map(|feed| feed.id);
        if session != self.voice_goes_to {
            self.microphone.listen(voice.as_ref().map(Feed::voice_listener));
            self.voice_goes_to = session;
        }
        let settings = &self.settings.microphone;
        self.microphone.set_volume(settings.volume);
        self.microphone.want(microphone::Wanted {
            open: settings.on && (session.is_some() || self.trying_microphone),
            choice: settings.choice.clone(),
            card: self.sound_card.clone(),
            game: self.audio.status().input,
        });

        let problem = self.microphone.status().problem;
        if problem != self.microphone_problem {
            self.microphone_problem = problem;
            // Not everyone has a microphone or speaks all the time, and those people know.
            let certain = match problem {
                Some(microphone::Problem::NotFound) => settings.choice != SoundChoice::Auto,
                Some(microphone::Problem::Silent) => false,
                _ => true,
            };
            let recording = self.recorder.recording().is_some();
            if let Some(problem) = problem.filter(|_| certain && recording) {
                self.tell(ClipNews::Problem(problem.text().into()));
            }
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
                (format!("Arisuviewer {version} is available."), Some("Update and restart"))
            }
            update::Status::Downloading { percent } => {
                (format!("Downloading the update… {percent}%"), None)
            }
            update::Status::Failed(Failure::Download) => (
                "The update didn't download. Check your internet connection.".into(),
                Some("Try again"),
            ),
            update::Status::Failed(Failure::Folder) => (
                "Arisuviewer can't update itself in this folder. Move it to your Desktop.".into(),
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

    fn card_menu(&mut self, ui: &mut egui::Ui, width: f32, status: &video::Status) {
        let current = status.card.as_ref().map(|c| &c.link);
        let name = status.card.as_ref().map_or("Choose a card", |c| &c.name);
        menu(ui, "card", width, name, |ui| {
            if status.cards.is_empty() {
                ui.label("No capture cards or cameras found");
            }
            for card in &status.cards {
                let chosen = Some(&card.link) == current;
                if ui.selectable_label(chosen, &card.name).clicked() && !chosen {
                    // One device cannot be the game and the camera at once.
                    let camera = &mut self.settings.layout.camera;
                    camera.take_if(|camera| camera.is(card));
                    self.settings.card = Some(card.into());
                    self.settings.mode = None;
                    self.video.use_card(self.settings.card.clone(), None);
                }
            }
        });
    }

    fn mode_menu(&mut self, ui: &mut egui::Ui, width: f32, status: &video::Status) {
        let name = status.mode.map_or("No picture".into(), |m| m.label());
        menu(ui, "mode", width, &name, |ui| {
            let automatic = self.settings.mode.is_none();
            if ui.selectable_label(automatic, "Automatic (best at 60 fps)").clicked() {
                self.choose_mode(None);
            }
            for mode in menu_modes(&status.modes) {
                let chosen = !automatic && status.mode == Some(mode);
                if ui.selectable_label(chosen, mode.label()).clicked() {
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
                let webcams =
                    status.cards.iter().filter(|card| status.card.as_ref() != Some(*card));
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
                    layouts: self.library.names(),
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
                self.library.add();
            }
            Some(Request::ShowLayouts) => self.library.show_folder(),
            Some(Request::DeleteLayout(name)) => {
                self.frame.problem = None;
                self.library.delete(name);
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

    fn clip_menu(&mut self, ui: &mut egui::Ui) {
        let button =
            ui.button("Clip settings").on_hover_text("Record the game, a screen or a window");
        let recording = self.recorder.recording();
        let mut request = None;
        egui::Popup::from_toggle_button_response(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let fresh = |(at, _): &(Instant, _)| at.elapsed() < LIST_WINDOWS_EVERY;
                let (_, choices) = match self.clip_choices.take().filter(fresh) {
                    Some(choices) => self.clip_choices.insert(choices),
                    None => self.clip_choices.insert((
                        Instant::now(),
                        clip_menu::Choices {
                            screens: capture::screens(),
                            windows: capture::windows(),
                            ..clip_menu::Choices::default()
                        },
                    )),
                };
                choices.recording = recording;
                choices.voice = self.settings.microphone.on;
                request = clip_menu::panel(ui, &mut self.settings.clips, choices);
            });
        match request {
            Some(clip_menu::Request::Start | clip_menu::Request::Stop) => self.toggle_recording(),
            Some(clip_menu::Request::SaveLast) => self.save_last_moments(),
            Some(clip_menu::Request::ChooseFolder) => {
                let (chosen, ctx) = (self.chosen_folder.clone(), ui.ctx().clone());
                let start = self.settings.clips.folder();
                clips::choose_folder(self.handle, start, move |folder| {
                    *chosen.lock().unwrap() = Some(folder);
                    ctx.request_repaint();
                });
            }
            Some(clip_menu::Request::ShowFolder) => {
                let folder = self.settings.clips.folder();
                let _ = std::fs::create_dir_all(&folder);
                let _ = std::process::Command::new("explorer.exe").arg(folder).spawn();
            }
            None => {}
        }
    }

    fn toggle_recording(&mut self) {
        if self.recorder.recording().is_some() {
            self.recorder.stop();
        } else {
            self.clip_news = None;
            self.recorder.start(&self.settings.clips);
        }
    }

    fn save_last_moments(&mut self) {
        if self.settings.clips.keep {
            self.recorder.save_last(&self.settings.clips);
        } else {
            let help = "To save what just happened, first turn on “Keep the last moments ready” \
                        in the clip settings.";
            self.tell(ClipNews::Problem(help.into()));
        }
    }

    fn tell(&mut self, news: ClipNews) {
        self.clip_news = Some((Instant::now(), news));
    }

    /// Keeps recording going, and draws the viewer for it. `shown` is when the card sent the picture
    /// that is new in this drawing.
    fn refresh_clips(&mut self, gpu: &RenderState, shown: Option<Instant>) {
        if let Some(folder) = self.chosen_folder.lock().unwrap().take() {
            self.settings.clips.folder = Some(folder);
        }
        for event in self.recorder.events() {
            match event {
                recorder::Event::Saved(path) => self.tell(ClipNews::Saved(path)),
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
                    let text = "What you were recording was closed. Clips show Arisuviewer again.";
                    self.tell(ClipNews::Problem(text.into()));
                }
            }
        }
        self.recorder.refresh(&self.settings.clips);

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
        // While the game runs, only its own pictures count, or moving the mouse would add more.
        if shown.is_some() || !live {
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
                clips::show(path);
                done = true;
            }
        });
        if done {
            self.clip_news = None;
        }
        area.bottom() + 8.0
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

    /// Loads the chosen layout picture.
    fn refresh_layout(&mut self, gpu: &RenderState) {
        for event in self.library.events() {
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
                self.library.open(name.clone());
            }
        }
    }

    /// Works out where the layout, the game and the camera are in `window`.
    fn arrange(&self, window: Rect, camera: Option<Shape>) -> Scene {
        let game = self.screen.image().map_or(vec2(1920.0, 1080.0), |(_, size)| size);
        arrange(window, game, camera, &self.settings.layout, self.frame.picture())
    }

    /// Draws the layout, the game, the camera and the stickers.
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
        if let Some((image, spot)) = camera.filter(|_| !scene.camera_behind) {
            show(image, spot);
        }
        let pixels = painter.pixels_per_point();
        let stickers = &self.settings.layout.stickers;
        for (sticker, art) in stickers.iter().zip(self.album.arts(stickers)) {
            let rect = art.and_then(|art| mouse::sticker_rect(sticker, art, scene));
            let Some(rect) = rect else { continue };
            if let Some(image) = self.album.image(&sticker.name, rect.width() * pixels) {
                show(image, Spot { rect, clip: scene.canvas });
            }
        }
    }

    /// Marks the sticker that the mouse is on, with a handle in each corner.
    fn draw_handles(&self, painter: &egui::Painter, scene: &Scene, hold: Hold) {
        let stickers = &self.settings.layout.stickers;
        let arts = self.album.arts(stickers);
        let marked = hold.sticker().and_then(|i| Some((stickers.get(i)?, (*arts.get(i)?)?)));
        let Some((sticker, art)) = marked else { return };
        let Some(rect) = mouse::sticker_rect(sticker, art, scene) else { return };
        let seen = part(rect, art.shape.visible);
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
            self.video.use_card(self.settings.card.clone(), mode);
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
            self.refresh_camera(ctx, gpu);
            self.refresh_layout(gpu);
            if self.album.refresh(gpu, &mut self.settings.layout.stickers) {
                // The menu could cover the new picture, which now wants to be moved.
                egui::Popup::close_all(ctx);
            }
            self.refresh_clips(gpu, shown);
        }
        self.refresh_microphone();
        self.shortcuts(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let status = self.video.status();
        let sound = self.audio.status();
        // The card's sound input changes with the card, and with the port it is plugged into.
        if status.card != self.sound_card {
            self.sound_card = status.card.clone();
            self.audio.play(self.settings.sound.clone(), status.card.clone());
        }
        let live = status.phase == Phase::Live;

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
                ["controls", "update", "clip"].map(Id::unique).contains(&layer.id)
            });
        // While something is being moved, the picture it is on must not change its size.
        let busy = self.menu_open || on_controls || self.held.is_some();
        let wanted = !live || busy || idle < CONTROLS_STAY;
        let shown = Id::unique("controls shown");
        let shown = ctx.animate_bool_with_time_and_easing(shown, wanted, 0.15, cubic_out);
        let controls = Rect::from_min_size(
            pos2(area.left(), area.bottom() - CONTROLS_HEIGHT * shown),
            vec2(area.width(), CONTROLS_HEIGHT),
        );
        // The whole picture gets smaller, so everything on it stays in sight and can be moved.
        let stage = if area.height() - CONTROLS_HEIGHT < LEAST_PICTURE {
            area
        } else {
            fit(area.size(), area.with_max_y(controls.top()))
        };
        ui.painter().rect_filled(area, 0.0, theme::NIGHT);
        ui.painter().rect_filled(stage, 0.0, Color32::BLACK);
        let mouse = ui.interact(area, Id::unique("picture"), Sense::click_and_drag());
        if mouse.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!is_fullscreen(&ctx)));
        }
        let (image, shape) = self.camera.as_ref().and_then(Camera::view).unzip();
        let mut scene = self.arrange(stage, shape);
        let layout = &mut self.settings.layout;
        let arts = self.album.arts(&layout.stickers);
        let hold = mouse::drag(&mouse, &mut self.held, &scene, shape, &arts, layout);
        if self.held.is_some() {
            scene = self.arrange(stage, shape);
        }
        let painter = ui.painter().with_clip_rect(stage);
        self.draw(&painter, &scene, image, live);
        if let Some(hold) = hold.filter(|_| self.held.is_some() || idle < CONTROLS_STAY) {
            self.draw_handles(&painter, &scene, hold);
        }

        let mut notices_end = 24.0;
        if let Some((title, hint)) = message(&status) {
            let middle = scene.game.clip.center();
            let font = FontId::proportional;
            let painter = ui.painter();
            painter.text(middle, Align2::CENTER_BOTTOM, title, font(26.0), Color32::WHITE);
            let below = middle + vec2(0.0, 10.0);
            painter.text(below, Align2::CENTER_TOP, hint, font(16.0), Color32::GRAY);
        } else if let Some(text) = sound_notice(&sound) {
            let area = notice(&ctx, Id::unique("sound"), notices_end, text, |ui| {
                if sound.input_muted && ui.button("Unmute").clicked() {
                    self.audio.unmute_input();
                }
            });
            notices_end = area.bottom() + 8.0;
        }

        notices_end = self.show_clip_news(&ctx, notices_end);
        if let Some(length) = self.recorder.recording() {
            egui::Area::new(Id::unique("recording"))
                .anchor(Align2::RIGHT_TOP, vec2(-12.0, 12.0))
                .order(egui::Order::Foreground)
                .interactable(false)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let size = Vec2::splat(13.0);
                            let (heart, _) = ui.allocate_exact_size(size, Sense::hover());
                            Suit::Heart.paint(ui.painter(), heart.center(), 13.0, theme::QUEEN);
                            let time = egui::RichText::new(clock_text(length)).size(15.0);
                            ui.label(time.color(theme::QUEEN));
                            if self.settings.microphone.on {
                                ui.label(Icon::Microphone.text(&ctx));
                            }
                        });
                    });
                });
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        self.update_notice(&ctx, notices_end, !wanted);
        if shown > 0.0 {
            let now = Instant::now();
            let heard = if self.settings.muted { 0.0 } else { self.settings.volume.powi(2) };
            self.levels[0].update(self.audio.health().peak * heard, now);
            self.levels[1].update(self.microphone.peak(), now);
            egui::Area::new(Id::unique("controls"))
                .fixed_pos(controls.min)
                .constrain(false)
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| self.controls(ui, controls, &status, &sound));
            // The hearts also light up while the game stands still.
            ctx.request_repaint_after(Duration::from_millis(33));
        } else {
            self.menu_open = false;
            self.trying_microphone = false;
            if is_fullscreen(&ctx) {
                ctx.set_cursor_icon(CursorIcon::None);
            }
        }
        if live && idle < CONTROLS_STAY {
            ctx.request_repaint_after(Duration::from_secs_f32(CONTROLS_STAY - idle + 0.05));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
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
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(text).size(14.0));
                    buttons(ui);
                });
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

/// A list of sound inputs to choose from.
fn inputs<'a>(
    ui: &mut egui::Ui,
    choice: &mut SoundChoice,
    automatic: &str,
    sounds: impl Iterator<Item = &'a Sound>,
) {
    ui.selectable_value(choice, SoundChoice::Auto, automatic);
    for input in sounds {
        let value = SoundChoice::Input { name: input.name.clone(), id: input.id.clone() };
        ui.selectable_value(choice, value, &input.name);
    }
}

/// The ready-made looks, and a slider for each effect.
fn effects_panel(ui: &mut egui::Ui, effects: &mut Effects) {
    ui.horizontal(|ui| {
        if ui.selectable_label(!effects.on, "Off").clicked() {
            effects.on = false;
        }
        for (name, amounts) in LOOKS {
            let chosen = effects.on && effects.amounts == amounts;
            if ui.selectable_label(chosen, name).clicked() {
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
fn message(status: &video::Status) -> Option<(String, String)> {
    let name = status.card.as_ref().map_or("your capture card", |c| c.name.as_str());
    let (title, hint) = match status.phase {
        Phase::Live => return None,
        Phase::Opening => (format!("Opening {name}…"), String::new()),
        Phase::Trouble(problem) => match problem {
            Problem::NoCardChosen => (
                "Which one is your capture card?".into(),
                "Pick it under Capture card below, or plug it in now.".into(),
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
