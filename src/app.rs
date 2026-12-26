//! The window: the picture, the controls that appear over it, and the messages.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, Rect, Sense, ViewportCommand, pos2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::audio::{self, Audio};
use crate::devices::{Card, SavedCard, SoundChoice};
use crate::gpu::Screen;
use crate::modes::{Mode, menu_modes};
use crate::update::{self, Failure, Updater};
use crate::video::{self, Phase, Problem, Video};

/// How long the controls stay after the mouse stops.
const CONTROLS_STAY: f32 = 2.5;
/// How long a new version is announced before it only shows together with the controls.
const OFFER_STAYS: Duration = Duration::from_secs(12);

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
}

impl Default for Settings {
    fn default() -> Self {
        Self { card: None, mode: None, sound: SoundChoice::Auto, volume: 1.0, muted: false }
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

        let wake = || {
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        };
        Ok(Self {
            video: Video::start(settings.card.clone(), settings.mode, wake()),
            audio: Audio::start(settings.sound.clone(), settings.volume, settings.muted, wake())?,
            screen: Screen::new(&gpu.device),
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
        let (toggle, leave, mute) = ctx.input(|i| {
            (i.key_pressed(Key::F11), i.key_pressed(Key::Escape), i.key_pressed(Key::M))
        });
        if toggle || (leave && full && !ctx.any_popup_open()) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        if mute {
            self.set_muted(!self.settings.muted);
        }
    }

    fn set_muted(&mut self, muted: bool) {
        self.settings.muted = muted;
        self.audio.set_muted(muted);
    }

    fn controls(&mut self, ui: &mut egui::Ui, status: &video::Status, sound: &audio::Status) {
        let mut menu_open = false;
        ui.horizontal(|ui| {
            menu_open |= self.card_menu(ui, status);
            menu_open |= self.mode_menu(ui, status);
            menu_open |= self.sound_menu(ui, status, sound);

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
        if let (Some(picture), Some(gpu)) = (self.video.take_picture(), frame.wgpu_render_state()) {
            self.screen.show(gpu, &picture);
            self.video.recycle(picture);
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
        if ui.interact(area, Id::unique("picture"), Sense::click()).double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!is_fullscreen(&ctx)));
        }
        if let (true, Some((image, size))) = (live, self.screen.image()) {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(image, fit(size, area), uv, Color32::WHITE);
        }

        let mut notices_end = 24.0;
        if let Some((title, hint)) = message(&status) {
            let middle = area.center();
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

/// The largest centred area with the picture's shape.
fn fit(picture: egui::Vec2, area: Rect) -> Rect {
    let scale = (area.width() / picture.x).min(area.height() / picture.y);
    Rect::from_center_size(area.center(), picture * scale)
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

    #[test]
    fn picture_keeps_its_shape() {
        let tall = Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 1200.0));
        assert_eq!(
            fit(vec2(1920.0, 1080.0), tall),
            Rect::from_min_size(pos2(0.0, 150.0), vec2(1600.0, 900.0))
        );
        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(2000.0, 900.0));
        assert_eq!(
            fit(vec2(1920.0, 1080.0), wide),
            Rect::from_min_size(pos2(200.0, 0.0), vec2(1600.0, 900.0))
        );
    }
}
