//! A sound people can see and change: its name, a row of hearts that shows how loud it is now, a
//! button that switches it off, a volume slider, and a menu.

use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, Layout, Popup, PopupCloseBehavior, Rect, RichText, Sense, Slider, Stroke,
    TextWrapMode, UiBuilder, pos2, vec2,
};

use crate::devices::{Sound, SoundChoice};
use crate::theme::{self, Icon, Suit};

/// Where the hearts begin, in decibels below the loudest possible sound. People cannot hear much less.
const QUIETEST: f32 = -60.0;
/// How fast the hearts go out after a loud moment, in decibels a second.
const FALLS: f32 = 24.0;
/// How long the heart of the loudest moment stays lit.
const MARK_STAYS: Duration = Duration::from_millis(1500);
/// Where it gets loud, and where it is about to distort.
const LOUD: [f32; 2] = [-20.0, -9.0];

/// How loud something is, moving calmly enough to be read.
pub struct Level {
    now: f32,
    mark: f32,
    marked: Instant,
    updated: Instant,
}

impl Default for Level {
    fn default() -> Self {
        let now = Instant::now();
        Self { now: QUIETEST, mark: QUIETEST, marked: now, updated: now }
    }
}

impl Level {
    /// `peak` is the loudest sample since the last time, from 0 to 1.
    pub fn update(&mut self, peak: f32, time: Instant) {
        let passed = time.saturating_duration_since(self.updated).as_secs_f32();
        self.updated = time;
        let peak = (20.0 * peak.log10()).clamp(QUIETEST, 0.0);
        self.now = peak.max(self.now - FALLS * passed).max(QUIETEST);
        if self.now >= self.mark || time.saturating_duration_since(self.marked) > MARK_STAYS {
            (self.mark, self.marked) = (self.now, time);
        }
    }
}

pub struct Strip<'a> {
    pub name: &'a str,
    pub icon: Icon,
    /// What it is or does, in a few words.
    pub about: &'a str,
    /// Shown in place of `about` when something is wrong.
    pub problem: Option<&'a str>,
    pub on: bool,
    /// What the button does now.
    pub switch: &'a str,
    pub volume: f32,
    pub loudest: f32,
    pub level: &'a Level,
    /// Whether what it hears now is let through. The hearts are grey otherwise.
    pub gets_through: bool,
    /// Whether its filter is on, if it has one.
    pub filter: Option<bool>,
}

/// The menus it can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Filter,
    Settings,
}

/// What the person did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Switch,
    Volume(f32),
}

/// Shows one sound. Also returns which of its menus is open.
pub fn strip(
    ui: &mut egui::Ui,
    strip: &Strip,
    mut menu: impl FnMut(&mut egui::Ui, Menu),
) -> (Option<Change>, Option<Menu>) {
    const FILTER_WIDTH: f32 = 46.0;
    let (mut change, mut open) = (None, None);
    let colors = theme::colors(ui.ctx());
    let spacing = ui.spacing_mut();
    spacing.interact_size.y = 16.0;
    spacing.button_padding = vec2(4.0, 1.0);
    ui.horizontal(|ui| {
        ui.label(strip.name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let small = |text: &str| RichText::new(text).size(12.0);
            ui.label(small(&format!("{:.0}%", strip.volume * 100.0)));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                match strip.problem {
                    Some(problem) => ui.label(small(problem).color(colors.on_card.warning)),
                    None => ui.label(small(strip.about).color(colors.on_card.faint)),
                }
            });
        });
    });
    meter(ui, strip.level, strip.on && strip.gets_through);
    ui.spacing_mut().interact_size.y = 20.0;
    ui.horizontal(|ui| {
        let size = vec2(28.0, 20.0);
        let inks = colors.on_button;
        let color = if strip.on { inks.text } else { inks.faint };
        let button = Button::new(strip.icon.text(ui.ctx()).color(color)).min_size(size);
        let button = ui.add(button).on_hover_text(strip.switch);
        if !strip.on {
            let cross = Rect::from_center_size(button.rect.center(), vec2(16.0, 13.0));
            let line = Stroke::new(2.0, inks.red);
            ui.painter().line_segment([cross.left_bottom(), cross.right_top()], line);
        }
        if button.clicked() {
            change = Some(Change::Switch);
        }

        let gap = ui.spacing().item_spacing.x;
        let buttons = size.x + gap + strip.filter.map_or(0.0, |_| FILTER_WIDTH + gap);
        let width = (ui.available_width() - buttons).max(40.0);
        let mut percent = (strip.volume * 100.0).round();
        let volume = slider(ui, &mut percent, 0.0..=strip.loudest * 100.0, width);
        if volume.on_hover_text("Volume").changed() {
            change = Some(Change::Volume(percent / 100.0));
        }

        let mut with_menu = |ui: &mut egui::Ui, button: Button, hint: &str, this: Menu| {
            let button = ui.add(button).on_hover_text(hint);
            let shown = Popup::from_toggle_button_response(&button)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.reset_style();
                    menu(ui, this);
                });
            if shown.is_some() {
                open = Some(this);
            }
        };
        if let Some(on) = strip.filter {
            let button = Button::new(RichText::new("Filter").size(12.0))
                .selected(on)
                .min_size(vec2(FILTER_WIDTH, size.y));
            with_menu(ui, button, "Leave out the noise around you", Menu::Filter);
        }
        let button = Button::new(Icon::Settings.text(ui.ctx())).min_size(size);
        with_menu(ui, button, "Settings", Menu::Settings);
    });
    (change, open)
}

/// A slider with a heart on its handle.
pub fn slider(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    width: f32,
) -> egui::Response {
    ui.spacing_mut().slider_width = width;
    let slider = ui.add(Slider::new(value, range.clone()).show_value(false));
    // On the slider's own round handle.
    let ends = slider.rect.x_range().shrink(slider.rect.height() / 2.5);
    let share = (*value - range.start()) / (range.end() - range.start());
    let at = pos2(egui::lerp(ends, share), slider.rect.center().y + 0.5);
    Suit::Heart.paint(ui.painter(), at, 9.0, theme::colors(ui.ctx()).on_button.title);
    slider
}

/// Puts `count` sounds side by side and below each other, as many as there is room for. The rest can
/// be reached by scrolling.
pub fn grid(ui: &mut egui::Ui, count: usize, mut show: impl FnMut(&mut egui::Ui, usize)) {
    const GAP: f32 = 16.0;
    const HEIGHT: f32 = 62.0;
    const LEAST_WIDTH: f32 = 250.0;
    const SCROLL_BAR: f32 = 10.0;
    let room = ui.available_size();
    let columns = (((room.x + GAP) / (LEAST_WIDTH + GAP)) as usize).clamp(1, count.max(1));
    let height = count.div_ceil(columns) as f32 * HEIGHT;
    let width = if height > room.y { room.x - SCROLL_BAR } else { room.x };
    let size = vec2((width + GAP) / columns as f32 - GAP, HEIGHT);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        for i in 0..count {
            let (column, row) = ((i % columns) as f32, (i / columns) as f32);
            let at = area.min + vec2(column * (size.x + GAP), row * HEIGHT);
            let place = UiBuilder::new().max_rect(Rect::from_min_size(at, size)).id_salt(i);
            ui.scope_builder(place, |ui| show(ui, i));
        }
    });
}

/// A list of sound inputs to choose from.
pub fn inputs<'a>(
    ui: &mut egui::Ui,
    choice: &mut SoundChoice,
    automatic: &str,
    sounds: impl Iterator<Item = &'a Sound>,
) {
    theme::choose(ui, choice, SoundChoice::Auto, automatic);
    for input in sounds {
        let value = SoundChoice::Input { name: input.name.clone(), id: input.id.clone() };
        theme::choose(ui, choice, value, &input.name);
    }
}

/// A row of hearts that light up as it gets louder. They are grey if none of it is heard.
pub fn meter(ui: &mut egui::Ui, level: &Level, on: bool) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 11.0), Sense::hover());
    let painter = ui.painter();
    let colors = theme::colors(ui.ctx());
    let count = (area.width() / 13.0).floor().max(1.0);
    let marked = (1.0 - level.mark / QUIETEST) * count;
    for i in 0..count as i32 {
        let share = i as f32 / count;
        let decibels = QUIETEST * (1.0 - share);
        let lit = level.now > decibels || (marked > 0.0 && i == (marked.ceil() as i32 - 1));
        let color = match (lit, on) {
            (false, _) => colors.empty,
            (true, false) => colors.wilted,
            (true, true) => colors.petals[LOUD.iter().filter(|&&loud| decibels >= loud).count()],
        };
        // Between two pixels, small hearts would look different from each other.
        let x = painter.round_to_pixel_center(area.left() + (share + 0.5 / count) * area.width());
        let center = pos2(x, painter.round_to_pixel_center(area.center().y));
        Suit::Heart.paint(painter, center, 11.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_jumps_up_and_falls_slowly() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut level = Level { updated: start, marked: start, ..Level::default() };
        level.update(0.0, after(10));
        assert_eq!((level.now, level.mark), (QUIETEST, QUIETEST));
        level.update(0.5, after(20));
        assert!((level.now + 6.02).abs() < 0.01);
        level.update(0.0, after(520));
        assert!((level.now + 18.02).abs() < 0.01, "{}", level.now);
        assert!((level.mark + 6.02).abs() < 0.01, "the mark stays");
        level.update(0.0, after(1600));
        assert_eq!(level.mark, level.now, "the mark comes down in the end");
        level.update(0.0, after(9000));
        assert_eq!(level.now, QUIETEST);
        level.update(3.0, after(9010));
        assert_eq!(level.now, 0.0);
    }
}
