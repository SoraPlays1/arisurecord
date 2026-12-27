//! The window: the picture, the controls that appear over it, and the messages.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, PointerButton, Pos2, Rect, Response, Sense,
    TextureId, ViewportCommand, pos2, vec2,
};
use eframe::egui_wgpu::RenderState;
use serde::{Deserialize, Serialize};

use crate::audio::{self, Audio};
use crate::camera::{Camera, CameraChoice};
use crate::devices::{Card, SavedCard, SoundChoice};
use crate::effects::{Amounts, Effects, LOOKS};
use crate::gpu::{Screen, Sheet};
use crate::layout::{Layout, Picture, Scene, Shape, Spot, arrange};
use crate::layout_menu::{self, Choices, Request};
use crate::library::{Event, Library};
use crate::modes::{Mode, menu_modes};
use crate::spout;
use crate::update::{self, Failure, Updater};
use crate::video::{self, Phase, Problem, Video};

/// How long the controls stay after the mouse stops.
const CONTROLS_STAY: f32 = 2.5;
/// Room for all the controls on one line, with a long card name.
const CONTROLS_WIDTH: f32 = 1030.0;
/// How long a new version is announced before it only shows together with the controls.
const OFFER_STAYS: Duration = Duration::from_secs(12);
/// How long a new camera picture waits for the game's next one, so that one drawing shows both.
const CAMERA_WAITS: Duration = Duration::from_millis(20);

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
    settings: Settings,
    video: Video,
    audio: Audio,
    screen: Screen,
    camera: Option<Camera>,
    /// The point of the camera's picture that the mouse is holding.
    grabbed: Option<Pos2>,
    library: Library,
    frame: LayoutPicture,
    /// The card whose sound was last asked for.
    sound_card: Option<Card>,
    menu_open: bool,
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
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let gpu = cc.wgpu_render_state.as_ref().ok_or("This PC has no DirectX 12 graphics")?;

        let mut settings: Settings =
            cc.storage.and_then(|s| eframe::get_value(s, SETTINGS)).unwrap_or_default();
        settings.volume = settings.volume.clamp(0.0, 1.0);

        let window = cc.storage.and_then(usable_window);
        if window.is_none() {
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::InnerSize(WINDOW_SIZE));
        }

        let folder = eframe::storage_dir(crate::NAME).unwrap_or_default().with_file_name("layouts");

        let wake = || {
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        };
        Ok(Self {
            video: Video::start(settings.card.clone(), settings.mode, wake()),
            audio: Audio::start(settings.sound.clone(), settings.volume, settings.muted, wake())?,
            screen: Screen::new(&gpu.device),
            camera: None,
            grabbed: None,
            library: Library::new(folder, wake()),
            frame: LayoutPicture::default(),
            settings,
            sound_card: None,
            menu_open: false,
            window,
            updater: Updater::start(exe, wake()),
            offered: None,
            restart,
        })
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let full = is_fullscreen(ctx);
        let [toggle, leave, mute, effects] =
            ctx.input(|i| [Key::F11, Key::Escape, Key::M, Key::E].map(|key| i.key_pressed(key)));
        if toggle || (leave && full && !ctx.any_popup_open()) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        if mute {
            self.set_muted(!self.settings.muted);
        }
        if effects {
            self.settings.effects.on = !self.settings.effects.on;
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.settings.muted = muted;
        self.audio.set_muted(muted);
    }

    fn controls(&mut self, ui: &mut egui::Ui, status: &video::Status, sound: &audio::Status) {
        let mut menu_open = false;
        let room = ui.ctx().viewport_rect().width() - 60.0;
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        // In a small window the controls continue on a second line.
        let narrow = room < CONTROLS_WIDTH;
        let size = vec2(room.min(CONTROLS_WIDTH), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, layout.with_main_wrap(narrow), |ui| {
            menu_open |= self.card_menu(ui, status);
            menu_open |= self.mode_menu(ui, status);
            menu_open |= self.sound_menu(ui, status, sound);
            menu_open |= self.effects_menu(ui);
            menu_open |= self.layout_menu(ui, status);

            let icon = if self.settings.muted { "🔇" } else { "🔊" };
            if ui.button(icon).on_hover_text("Mute (M)").clicked() {
                self.set_muted(!self.settings.muted);
            }
            let mut percent = (self.settings.volume * 100.0).round();
            let slider = egui::Slider::new(&mut percent, 0.0..=100.0)
                .custom_formatter(|value, _| format!("{value:.0}%"));
            if ui.add(slider).on_hover_text("Volume").changed() {
                self.settings.volume = percent / 100.0;
                self.audio.set_volume(self.settings.volume);
                self.set_muted(false);
            }

            if ui.button("Full screen").on_hover_text("F11 or double-click").clicked() {
                let full = is_fullscreen(ui.ctx());
                ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(!full));
            }
        });
        if menu_open && !self.menu_open {
            self.video.refresh_devices();
        }
        self.menu_open = menu_open;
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

    fn card_menu(&mut self, ui: &mut egui::Ui, status: &video::Status) -> bool {
        let current = status.card.as_ref().map(|c| &c.link);
        let name = status.card.as_ref().map_or("Choose a card", |c| &c.name);
        menu(ui, "card", name, |ui| {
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
        })
    }

    fn mode_menu(&mut self, ui: &mut egui::Ui, status: &video::Status) -> bool {
        let name = status.mode.map_or("No picture".into(), |m| m.label());
        menu(ui, "mode", &name, |ui| {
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
        })
    }

    fn effects_menu(&mut self, ui: &mut egui::Ui) -> bool {
        let button = ui.button("Effects").on_hover_text("On or off (E)");
        egui::Popup::from_toggle_button_response(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| effects_panel(ui, &mut self.settings.effects))
            .is_some()
    }

    fn layout_menu(&mut self, ui: &mut egui::Ui, status: &video::Status) -> bool {
        let button = ui.button("Layout").on_hover_text("Camera, VTube Studio and stream layouts");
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
                };
                request = layout_menu::panel(ui, &mut self.settings.layout, &choices);
            })
            .is_some();
        match request {
            Some(Request::AddLayout) => {
                self.frame.problem = None;
                self.library.add();
            }
            Some(Request::ShowFolder) => self.library.show_folder(),
            None => {}
        }
        open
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
                Event::NotAdded(problem) => self.frame.problem = Some(problem),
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

    /// Draws the layout, the game and the camera.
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
    }

    fn choose_mode(&mut self, mode: Option<Mode>) {
        if self.settings.mode != mode {
            self.settings.mode = mode;
            self.video.use_card(self.settings.card.clone(), mode);
        }
    }

    fn sound_menu(
        &mut self,
        ui: &mut egui::Ui,
        status: &video::Status,
        sound: &audio::Status,
    ) -> bool {
        let name = sound.input.as_ref().map_or("No sound", |s| &s.name);
        let mut choice = self.settings.sound.clone();
        let open = menu(ui, "sound", name, |ui| {
            ui.selectable_value(&mut choice, SoundChoice::Auto, "Automatic (the card's own sound)");
            for input in &status.sounds {
                let value = SoundChoice::Input { name: input.name.clone(), id: input.id.clone() };
                ui.selectable_value(&mut choice, value, &input.name);
            }
        });
        if choice != self.settings.sound {
            self.settings.sound = choice.clone();
            self.audio.play(choice, self.sound_card.clone());
        }
        open
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(gpu) = frame.wgpu_render_state() {
            if let Some(picture) = self.video.take_picture() {
                self.screen.show(gpu, &picture, &self.settings.effects);
                self.video.recycle(picture);
            }
            self.refresh_camera(ctx, gpu);
            self.refresh_layout(gpu);
        }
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
        ui.painter().rect_filled(area, 0.0, Color32::BLACK);
        let mouse = ui.interact(area, Id::unique("picture"), Sense::click_and_drag());
        if mouse.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!is_fullscreen(&ctx)));
        }
        let (image, shape) = self.camera.as_ref().and_then(Camera::view).unzip();
        let mut scene = self.arrange(area, shape);
        if drag_camera(&mouse, &mut self.grabbed, &scene, shape, &mut self.settings.layout) {
            scene = self.arrange(area, shape);
        }
        self.draw(&ui.painter().with_clip_rect(area), &scene, image, live);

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

        let idle = ctx.input(|i| {
            if i.pointer.hover_pos().is_some() {
                i.pointer.time_since_last_movement()
            } else {
                f32::INFINITY
            }
        });
        let bar_id = Id::unique("controls");
        let on_bar = ctx
            .layer_id_at(ctx.pointer_latest_pos().unwrap_or_default())
            .is_some_and(|layer| layer.id == bar_id || layer.id == Id::unique("update"));
        let wanted = !live || self.menu_open || on_bar || idle < CONTROLS_STAY;
        self.update_notice(&ctx, notices_end, !wanted);
        let opacity = ctx.animate_bool(Id::unique("controls shown"), wanted);
        if opacity > 0.0 {
            egui::Area::new(bar_id)
                .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -16.0))
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    egui::Frame::new()
                        .fill(Color32::from_black_alpha(200))
                        .corner_radius(8.0)
                        .inner_margin(10.0)
                        .show(ui, |ui| self.controls(ui, &status, &sound));
                });
        } else {
            self.menu_open = false;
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

/// Lets the mouse pick up the camera and move it. Returns whether it moved.
fn drag_camera(
    mouse: &Response,
    grabbed: &mut Option<Pos2>,
    scene: &Scene,
    camera: Option<Shape>,
    layout: &mut Layout,
) -> bool {
    let Some((spot, shape)) = scene.camera.zip(camera) else {
        *grabbed = None;
        return false;
    };
    let seen = spot.seen(shape.visible);
    let button = PointerButton::Primary;
    if mouse.drag_started_by(button) {
        // A drag only counts after a few pixels, so where the mouse is now can be off the camera.
        let from = mouse.ctx.input(|i| i.pointer.press_origin()).filter(|&at| seen.contains(at));
        *grabbed = from.map(|at| ((at - spot.rect.min) / spot.rect.size()).to_pos2());
    } else if !mouse.dragged_by(button) && !mouse.drag_stopped_by(button) {
        *grabbed = None;
    }
    if let Some((point, at)) = grabbed.zip(mouse.interact_pointer_pos()) {
        mouse.ctx.set_cursor_icon(CursorIcon::Grabbing);
        scene.drag(layout, shape.visible, point, at);
        return true;
    }
    if mouse.hover_pos().is_some_and(|at| seen.contains(at)) && !mouse.dragged() {
        mouse.ctx.set_cursor_icon(CursorIcon::Grab);
    }
    false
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
            egui::Frame::new()
                .fill(Color32::from_black_alpha(200))
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(text).size(16.0).color(Color32::WHITE));
                        buttons(ui);
                    });
                });
        })
        .response
        .rect
}

/// A drop-down menu. Returns whether it is open.
fn menu(ui: &mut egui::Ui, id: &str, name: &str, rows: impl FnOnce(&mut egui::Ui)) -> bool {
    egui::ComboBox::from_id_salt(id)
        .selected_text(name)
        .height(320.0)
        .show_ui(ui, rows)
        .inner
        .is_some()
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
                "Pick it from the first menu below, or plug it in now.".into(),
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
        Some("No sound from the card. Choose a sound input in the menu below.")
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

    /// Moves the mouse as a person would, over a webcam in the bottom right corner.
    #[test]
    fn mouse_moves_the_camera() {
        let window = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0));
        let whole = Rect::from_min_size(Pos2::ZERO, vec2(1.0, 1.0));
        let camera = Some(Shape { size: vec2(1280.0, 720.0), visible: whole });
        let drag = |button, from: Pos2, to: Pos2| {
            let ctx = egui::Context::default();
            let (mut layout, mut grabbed) = (Layout::default(), None);
            let mut frame = |events| {
                let input =
                    egui::RawInput { screen_rect: Some(window), events, ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    let mouse = ui.interact(window, Id::unique("test"), Sense::click_and_drag());
                    let scene = arrange(window, vec2(1920.0, 1080.0), camera, &layout, None);
                    drag_camera(&mouse, &mut grabbed, &scene, camera, &mut layout);
                });
                output.textures_delta.clear();
                output.platform_output.cursor_icon
            };
            let press = |pos, pressed| {
                let modifiers = egui::Modifiers::NONE;
                egui::Event::PointerButton { pos, button, pressed, modifiers }
            };
            frame(vec![]);
            frame(vec![egui::Event::PointerMoved(from)]);
            let over = frame(vec![]);
            frame(vec![press(from, true)]);
            frame(vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
            let during = frame(vec![]);
            // The last movement often comes together with the release.
            frame(vec![egui::Event::PointerMoved(to), press(to, false)]);
            // Without the button the mouse must have let go.
            frame(vec![egui::Event::PointerMoved(from)]);
            let scene = arrange(window, vec2(1920.0, 1080.0), camera, &layout, None);
            (scene.camera.unwrap().rect.min, [over, during])
        };

        // The camera is 400 by 225, so it starts at 1200, 675.
        let (primary, camera) = (PointerButton::Primary, pos2(1300.0, 700.0));
        let (corner, cursors) = drag(primary, camera, pos2(600.0, 300.0));
        assert!((corner - pos2(500.0, 275.0)).length() < 1.0, "{corner:?}");
        assert_eq!(cursors, [CursorIcon::Grab, CursorIcon::Grabbing]);
        // Beside the camera there is nothing to hold, and the other button does not hold it.
        let start = pos2(1200.0, 675.0);
        let beside = drag(primary, pos2(300.0, 300.0), camera);
        assert_eq!(beside, (start, [CursorIcon::Default; 2]));
        assert_eq!(drag(PointerButton::Secondary, camera, pos2(600.0, 300.0)).0, start);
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
