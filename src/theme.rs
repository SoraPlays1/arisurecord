//! How the app looks: playing cards on a checkered floor, in the colours of Alice, who gave the app
//! its name and its logo.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use eframe::egui::epaint::Mesh;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id,
    Painter, Pos2, Rect, RichText, Sense, Shadow, Shape, Stroke, StrokeKind, UiBuilder, Vec2,
    Visuals, pos2, vec2,
};
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute};

/// Behind the picture while the controls are shown.
pub const NIGHT: Color32 = Color32::from_rgb(28, 32, 60);
const FLOOR: [Color32; 2] = [Color32::from_rgb(40, 47, 86), Color32::from_rgb(54, 63, 110)];
/// Text on the floor.
pub const MOONLIGHT: Color32 = Color32::from_rgb(214, 222, 245);
pub const CARD: Color32 = Color32::from_rgb(252, 247, 236);
pub const GOLD: Color32 = Color32::from_rgb(209, 168, 88);
pub const INK: Color32 = Color32::from_rgb(56, 46, 82);
pub const FAINT: Color32 = Color32::from_rgb(118, 106, 134);
/// The buttons have the colours of Alice's dress.
pub const DRESS: Color32 = Color32::from_rgb(205, 221, 246);
const DRESS_HOVERED: Color32 = Color32::from_rgb(226, 236, 253);
pub const CHOSEN: Color32 = Color32::from_rgb(88, 119, 192);
pub const WARNING: Color32 = Color32::from_rgb(170, 78, 0);
/// The Queen's red, for recording and deleting.
pub const QUEEN: Color32 = Color32::from_rgb(196, 32, 66);
/// The same on dark ground.
pub const ROSE: Color32 = Color32::from_rgb(255, 112, 146);
/// How loud a sound is: comfortable, loud, and too loud. The last one is for silence.
pub const PETALS: [Color32; 3] =
    [Color32::from_rgb(238, 122, 160), Color32::from_rgb(230, 172, 48), QUEEN];
pub const EMPTY: Color32 = Color32::from_rgb(234, 224, 212);
pub const WILTED: Color32 = Color32::from_rgb(178, 168, 174);

const ROUND: CornerRadius = CornerRadius::same(6);
const CARD_ROUND: CornerRadius = CornerRadius::same(10);
const TITLE_HEIGHT: f32 = 26.0;
/// Room between a card's edge and what is on it.
const MARGIN: f32 = 10.0;

/// Gives the whole app its look. `window` is the window as Windows knows it.
pub fn apply(ctx: &egui::Context, window: isize) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_fonts(fonts(ctx));
    color_title_bar(window);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = Visuals::light();
        let visuals = &mut style.visuals;
        let gold = Stroke::new(1.0, GOLD);
        visuals.window_fill = CARD;
        visuals.panel_fill = CARD;
        visuals.window_stroke = Stroke::new(1.5, GOLD);
        visuals.window_corner_radius = CARD_ROUND;
        visuals.menu_corner_radius = CARD_ROUND;
        visuals.popup_shadow =
            Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(110) };
        visuals.extreme_bg_color = Color32::WHITE;
        visuals.selection.bg_fill = CHOSEN;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.slider_trailing_fill = true;
        visuals.handle_shape = egui::style::HandleShape::Circle;
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, GOLD.gamma_multiply(0.6));
        widgets.noninteractive.fg_stroke.color = INK;
        for (widget, fill, border, text) in [
            (&mut widgets.inactive, DRESS, Stroke::NONE, INK),
            (&mut widgets.hovered, DRESS_HOVERED, gold, INK),
            (&mut widgets.active, CHOSEN, gold, Color32::WHITE),
            (&mut widgets.open, DRESS_HOVERED, gold, INK),
        ] {
            widget.weak_bg_fill = fill;
            widget.bg_fill = fill;
            widget.bg_stroke = border;
            widget.fg_stroke = Stroke::new(1.0, text);
            widget.corner_radius = ROUND;
        }
        style.spacing.interact_size.y = 24.0;
        style.spacing.item_spacing = vec2(6.0, 4.0);
        style.spacing.button_padding = vec2(8.0, 3.0);
        style.spacing.menu_margin = 10.into();
        style.spacing.slider_rail_height = 5.0;
        // They show that there is more, so they must not hide until the mouse is there.
        style.spacing.scroll = egui::style::ScrollStyle::thin();
        style.spacing.scroll.foreground_color = true;
        style.spacing.scroll.dormant_handle_opacity = 0.45;
        for (kind, font) in &mut style.text_styles {
            if !matches!(kind, egui::TextStyle::Heading | egui::TextStyle::Small) {
                font.size = 13.0;
            }
        }
    });
}

/// Windows 11 can give the title bar a colour of its own. Windows 10 leaves it as it is.
fn color_title_bar(window: isize) {
    let set = |what, color: Color32| {
        let color = COLORREF(u32::from_le_bytes([color.r(), color.g(), color.b(), 0]));
        unsafe {
            let window = HWND(window as *mut _);
            let _ = DwmSetWindowAttribute(window, what, (&raw const color).cast(), 4);
        }
    };
    set(DWMWA_CAPTION_COLOR, FLOOR[0]);
    set(DWMWA_TEXT_COLOR, MOONLIGHT);
}

const STORY: &str = "story";
const ICONS: &str = "icons";

/// Fonts that come with Windows, in front of the ones that come with egui: one for reading, one
/// like in an old storybook for titles, and one with icons.
pub fn fonts(ctx: &egui::Context) -> FontDefinitions {
    let folder = std::env::var_os("WINDIR").unwrap_or_default();
    let folder = std::path::Path::new(&folder).join("Fonts");
    let read = |name: &str| std::fs::read(folder.join(name)).ok().map(FontData::from_owned);
    let mut fonts = FontDefinitions::default();
    if let Some(mut text) = read("pala.ttf") {
        // It leaves room below its letters, so they would sit too high in a button.
        text.tweak.y_offset_factor = 0.23;
        fonts.font_data.insert("text".into(), Arc::new(text));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "text".into());
    }
    for (name, file) in [(STORY, "Gabriola.ttf"), (ICONS, "segmdl2.ttf")] {
        let font = read(file);
        ctx.data_mut(|data| data.insert_temp(Id::unique(name), font.is_some()));
        if let Some(mut font) = font {
            if name == STORY {
                // Its letters sit far above the middle of their line.
                font.tweak.y_offset_factor = 0.4;
            }
            fonts.font_data.insert(name.into(), Arc::new(font));
            fonts.families.insert(FontFamily::Name(name.into()), vec![name.into()]);
        }
    }
    fonts
}

/// One of the fonts from [`fonts`], if this Windows has it.
fn family(ctx: &egui::Context, name: &str) -> Option<FontFamily> {
    let is_there = ctx.data(|data| data.get_temp(Id::unique(name))) == Some(true);
    is_there.then(|| FontFamily::Name(name.into()))
}

/// The font for titles.
pub fn story_font(ctx: &egui::Context, size: f32) -> FontId {
    match family(ctx, STORY) {
        Some(family) => FontId::new(size, family),
        // Other fonts are much larger at the same size.
        None => FontId::proportional(size * 0.7),
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Icon {
    Speaker,
    Microphone,
    Settings,
    Bin,
    Back,
    Undo,
    Redo,
    Play,
    Pause,
    Swap,
}

impl Icon {
    /// The icon as text, for a button or a label.
    pub fn text(self, ctx: &egui::Context) -> RichText {
        let (windows, emoji) = match self {
            Self::Speaker => ("\u{E767}", "🔊"),
            Self::Microphone => ("\u{E720}", "🎤"),
            Self::Settings => ("\u{E713}", "⚙"),
            Self::Bin => ("\u{E74D}", "🗑"),
            Self::Back => ("\u{E72B}", "⬅"),
            Self::Undo => ("\u{E7A7}", "↺"),
            Self::Redo => ("\u{E7A6}", "↻"),
            Self::Play => ("\u{E768}", "▶"),
            Self::Pause => ("\u{E769}", "⏸"),
            Self::Swap => ("\u{E8AB}", "🔁"),
        };
        match family(ctx, ICONS) {
            Some(family) => RichText::new(windows).family(family),
            None => RichText::new(emoji),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suit {
    Spade,
    Heart,
    Diamond,
}

impl Suit {
    fn color(self) -> Color32 {
        if self == Self::Spade { INK } else { QUEEN }
    }

    /// Draws the suit as the signs on playing cards, `size` wide and high.
    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        // Begins at the tip, from where all of the outline can be seen. egui fills it from there.
        let heart = |up: f32| {
            let point = |i: u8| {
                let t = PI + f32::from(i) / 20.0 * TAU;
                let y = 13.0 * t.cos()
                    - 5.0 * (2.0 * t).cos()
                    - 2.0 * (3.0 * t).cos()
                    - (4.0 * t).cos();
                center + vec2(16.0 * t.sin().powi(3), -(y + 2.5) * up) * (size / 32.0)
            };
            (0..20).map(point).collect::<Vec<_>>()
        };
        let fill = |points| painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        let half = size / 2.0;
        match self {
            Self::Heart => {
                fill(heart(1.0));
            }
            Self::Diamond => {
                let points = [vec2(0.0, -half), vec2(half * 0.75, 0.0), vec2(0.0, half)];
                let last = vec2(-half * 0.75, 0.0);
                fill(points.into_iter().chain([last]).map(|at| center + at).collect());
            }
            Self::Spade => {
                let mut leaf = heart(-1.0);
                // Upside down it runs the other way round.
                leaf[1..].reverse();
                fill(leaf.into_iter().map(|point| point - vec2(0.0, size * 0.06)).collect());
                let stem = [vec2(0.0, 0.0), vec2(half * 0.4, half), vec2(-half * 0.4, half)];
                fill(stem.map(|at| center + at).to_vec());
            }
        }
    }
}

/// How tall a menu can be that opens above one of the cards.
pub fn menu_height(ctx: &egui::Context) -> f32 {
    (ctx.viewport_rect().height() - 130.0).max(120.0)
}

/// The checkered floor that the cards lie on.
pub fn floor(painter: &Painter, area: Rect) {
    const TILE: f32 = 20.0;
    painter.rect_filled(area, 0.0, FLOOR[0]);
    let mut tiles = Mesh::default();
    for row in 0..(area.height() / TILE).ceil() as i32 {
        for column in (row % 2..(area.width() / TILE).ceil() as i32).step_by(2) {
            let corner = area.min + vec2(column as f32, row as f32) * TILE;
            let tile = Rect::from_min_size(corner, Vec2::splat(TILE));
            tiles.add_colored_rect(tile.intersect(area), FLOOR[1]);
        }
    }
    painter.add(tiles);
    painter.hline(area.x_range(), area.top(), Stroke::new(2.0, GOLD));
}

/// A card with a title, which fills `area`.
pub fn card(
    ui: &mut egui::Ui,
    area: Rect,
    (suit, title): (Suit, &str),
    contents: impl FnOnce(&mut egui::Ui),
) {
    let top = paint_card(ui, area, suit);
    let font = story_font(ui.ctx(), 24.0);
    ui.painter().text(top.center(), Align2::CENTER_CENTER, title, font, INK);
    inside(ui, area, contents);
}

/// Several cards in the place of one, for when there is no room for all of them. The person picks
/// one by its title.
pub fn stack(
    ui: &mut egui::Ui,
    area: Rect,
    cards: &[(Suit, &str)],
    chosen: &mut usize,
    contents: impl FnOnce(&mut egui::Ui, usize),
) {
    let top = paint_card(ui, area, cards[*chosen].0);
    let titles = top.shrink2(vec2(26.0, 3.0));
    let font = story_font(ui.ctx(), 21.0);
    let width = titles.width() / cards.len() as f32;
    for (i, (_, title)) in cards.iter().enumerate() {
        let left = titles.left() + width * i as f32;
        let tab = Rect::from_min_size(pos2(left, titles.top()), vec2(width, titles.height()));
        let clicked =
            ui.interact(tab.shrink2(vec2(2.0, 0.0)), ui.scope_id().with(title), Sense::click());
        if clicked.clicked() {
            *chosen = i;
        }
        let (fill, text) = match (i == *chosen, clicked.hovered()) {
            (true, _) => (CHOSEN, Color32::WHITE),
            (false, true) => (DRESS_HOVERED, INK),
            (false, false) => (Color32::TRANSPARENT, INK),
        };
        ui.painter().rect_filled(clicked.rect, ROUND, fill);
        ui.painter().text(tab.center(), Align2::CENTER_CENTER, title, font.clone(), text);
    }
    inside(ui, area, |ui| contents(ui, *chosen));
}

/// Draws a card with nothing on it.
pub fn plain_card(painter: &Painter, area: Rect) {
    painter.rect_filled(area, CARD_ROUND, CARD);
    painter.rect_stroke(area, CARD_ROUND, Stroke::new(1.5, GOLD), StrokeKind::Inside);
}

/// Draws an empty card and returns the part for its title.
fn paint_card(ui: &egui::Ui, area: Rect, suit: Suit) -> Rect {
    let painter = ui.painter();
    plain_card(painter, area);
    let line = Stroke::new(1.0, GOLD.gamma_multiply(0.45));
    painter.rect_stroke(area.shrink(4.0), CornerRadius::same(7), line, StrokeKind::Inside);
    let top = area.with_max_y(area.top() + TITLE_HEIGHT + 2.0).with_min_y(area.top() + 2.0);
    for x in [top.left() + 17.0, top.right() - 17.0] {
        suit.paint(painter, pos2(x, top.center().y + 1.0), 12.0, suit.color());
    }
    top
}

fn inside(ui: &mut egui::Ui, area: Rect, contents: impl FnOnce(&mut egui::Ui)) {
    let area = area.with_min_y(area.top() + TITLE_HEIGHT).shrink2(vec2(MARGIN, 0.0));
    ui.scope_builder(UiBuilder::new().max_rect(area), contents);
}

/// The place for a small button on the right of a card's title. `contents` is the card without it.
pub fn beside_title(contents: Rect, width: f32) -> Rect {
    let right = pos2(contents.right() - 22.0, contents.top() - 3.0);
    Rect::from_min_max(right - vec2(width, 21.0), right)
}

/// The title of a part of a menu.
pub fn heading(ui: &mut egui::Ui, text: &str) {
    // The storybook font asks for far more room above and below than its letters need.
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let font = story_font(ui.ctx(), 22.0);
    ui.painter().text(area.left_center(), Align2::LEFT_CENTER, text, font, QUEEN);
}
