//! The colours of the app: light, dark, or the person's own. A person chooses a few of them, and all
//! others follow from those, so that everything can be read whatever they choose.

use eframe::egui::{Color32, Rgba};
use serde::{Deserialize, Serialize};

/// The Queen's red, for recording and deleting. White can be read on it.
pub const QUEEN: Color32 = Color32::from_rgb(196, 32, 66);
/// The same on dark ground, such as the picture.
pub const ROSE: Color32 = Color32::from_rgb(255, 112, 146);
/// Text on dark ground.
pub const MOONLIGHT: Color32 = Color32::from_rgb(214, 222, 245);
pub const PINK: Color32 = Color32::from_rgb(238, 122, 160);
pub const GOLD: Color32 = Color32::from_rgb(209, 168, 88);
pub const BLUE: Color32 = Color32::from_rgb(88, 119, 192);
const AMBER: Color32 = Color32::from_rgb(230, 172, 48);
/// For trouble, on light ground and on dark ground.
const WARNINGS: [Color32; 2] = [Color32::from_rgb(170, 78, 0), Color32::from_rgb(255, 170, 84)];

/// How much lighter or darker than its ground something has to be, as web pages measure it: text,
/// small signs, and large letters.
const TEXT: f32 = 4.5;
const SIGN: f32 = 3.5;
const TITLE: f32 = 3.0;

/// The colours that a person can choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Palette {
    pub background: [u8; 3],
    pub cards: [u8; 3],
    pub borders: [u8; 3],
    pub titles: [u8; 3],
    pub text: [u8; 3],
    pub buttons: [u8; 3],
    pub chosen: [u8; 3],
}

impl Palette {
    /// Playing cards on a blue floor, with buttons like Alice's dress.
    pub const LIGHT: Self = Self {
        background: [40, 47, 86],
        cards: [252, 247, 236],
        borders: [209, 168, 88],
        titles: [196, 32, 66],
        text: [56, 46, 82],
        buttons: [205, 221, 246],
        chosen: [88, 119, 192],
    };
    /// The same at night.
    pub const DARK: Self = Self {
        background: [20, 22, 40],
        cards: [37, 35, 57],
        borders: [150, 121, 68],
        titles: [255, 132, 160],
        text: [230, 224, 240],
        buttons: [63, 67, 106],
        chosen: [86, 114, 194],
    };

    /// Each of the colours, with what the settings say about it.
    pub fn parts(&mut self) -> [(&'static str, &'static str, &mut [u8; 3]); 7] {
        [
            ("Background", "The floor, the library and the title bar", &mut self.background),
            ("Cards", "Everything that lies on the floor, and menus", &mut self.cards),
            ("Borders", "The lines around cards", &mut self.borders),
            ("Titles", "Headings, hearts and diamonds", &mut self.titles),
            ("Text", "On cards, buttons and menus", &mut self.text),
            ("Buttons", "Also sliders and boxes to tick", &mut self.buttons),
            ("Chosen", "What is switched on or picked", &mut self.chosen),
        ]
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::LIGHT
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Light,
    Dark,
    Own,
}

/// Which colours the app has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub kind: Kind,
    /// The person's own colours. They stay when another theme is chosen.
    pub own: Option<Palette>,
}

impl Theme {
    pub fn choose(&mut self, kind: Kind) {
        if kind == Kind::Own {
            // Starting from what is there now is easier than starting from nothing.
            self.own = Some(self.own.unwrap_or(self.palette()));
        }
        self.kind = kind;
    }

    pub fn palette(&self) -> Palette {
        match self.kind {
            Kind::Light => Palette::LIGHT,
            Kind::Dark => Palette::DARK,
            Kind::Own => self.own.unwrap_or_default(),
        }
    }
}

/// What is written and drawn on some ground. All of it can be seen there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inks {
    pub text: Color32,
    /// For things that matter less.
    pub faint: Color32,
    pub title: Color32,
    pub warning: Color32,
    pub red: Color32,
}

impl Inks {
    /// For grounds that are much like each other.
    fn on(grounds: &[Color32], text: Color32, title: Color32) -> Self {
        let is_dark = is_dark(grounds[0]);
        let text = readable(text, grounds, TEXT);
        Self {
            text,
            faint: readable(text.lerp_to_gamma(grounds[0], 0.32), grounds, SIGN),
            title: readable(title, grounds, TITLE),
            warning: readable(WARNINGS[usize::from(is_dark)], grounds, SIGN),
            red: readable(if is_dark { ROSE } else { QUEEN }, grounds, SIGN),
        }
    }
}

/// Every colour of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub floor: [Color32; 2],
    /// Around the picture, and under the timeline.
    pub night: Color32,
    /// Over everything that has to wait.
    pub shade: Color32,
    pub on_floor: Inks,
    pub card: Color32,
    pub on_card: Inks,
    pub border: Color32,
    pub button: Color32,
    /// A button under the mouse.
    pub hovered: Color32,
    pub on_button: Inks,
    pub chosen: Color32,
    pub on_chosen: Color32,
    /// Where something can be typed. The text there has the colour of the text on buttons.
    pub paper: Color32,
    /// How loud a sound is: comfortable, loud, and too loud.
    pub petals: [Color32; 3],
    /// The same for silence, and for a sound that is switched off.
    pub empty: Color32,
    pub wilted: Color32,
}

impl Colors {
    pub fn of(palette: &Palette) -> Self {
        let color = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
        let (floor, card) = (color(palette.background), color(palette.cards));
        let (button, chosen) = (color(palette.buttons), color(palette.chosen));
        let (text, title) = (color(palette.text), color(palette.titles));

        let (tile, night) = match is_dark(floor) {
            true => (brighter(floor), floor.lerp_to_gamma(Color32::BLACK, 0.3)),
            false => {
                let darker = |share| floor.lerp_to_gamma(Color32::BLACK, share);
                (darker(0.07), darker(0.14))
            }
        };
        let hovered = if is_dark(button) { 0.13 } else { 0.42 };
        let hovered = button.lerp_to_gamma(Color32::WHITE, hovered);
        let on_button = Inks::on(&[button, hovered], text, title);
        let paper = match is_dark(card) {
            true => card.lerp_to_gamma(Color32::BLACK, 0.45),
            false => Color32::WHITE,
        };
        let on_card = Inks::on(&[card], text, title);
        Self {
            floor: [floor, tile],
            night,
            shade: if is_dark(floor) { night } else { Color32::BLACK }.gamma_multiply(0.75),
            on_floor: Inks::on(&[floor, tile, night], MOONLIGHT, title),
            card,
            on_card,
            border: color(palette.borders),
            button,
            hovered,
            on_button,
            chosen,
            on_chosen: readable(Color32::WHITE, &[chosen], 4.0),
            paper: if contrast(on_button.text, paper) < TEXT { button } else { paper },
            petals: [PINK, AMBER, on_card.red].map(|petal| readable(petal, &[card], 1.5)),
            empty: card.lerp_to_gamma(on_card.text, if is_dark(card) { 0.14 } else { 0.1 }),
            wilted: card.lerp_to_gamma(on_card.text, 0.38),
        }
    }
}

impl Default for Colors {
    fn default() -> Self {
        Self::of(&Palette::LIGHT)
    }
}

/// Whether white can be seen on it better than black.
pub fn is_dark(color: Color32) -> bool {
    contrast(color, Color32::WHITE) > contrast(color, Color32::BLACK)
}

/// The other tiles of a dark floor. Adding something lets even black have tiles.
fn brighter(color: Color32) -> Color32 {
    let [r, g, b, _] = color.to_array().map(|part| (f32::from(part) * 1.25 + 4.0) as u8);
    Color32::from_rgb(r, g, b)
}

/// How different two colours are in brightness, from 1 to 21, as web pages measure it.
fn contrast(one: Color32, other: Color32) -> f32 {
    let brightness = |color| {
        let color = Rgba::from(color);
        0.2126 * color.r() + 0.7152 * color.g() + 0.0722 * color.b() + 0.05
    };
    let (one, other) = (brightness(one), brightness(other));
    one.max(other) / one.min(other)
}

/// The colour itself if it can be seen on all of these grounds, and otherwise a lighter or darker one.
fn readable(color: Color32, grounds: &[Color32], least: f32) -> Color32 {
    let worst = |color| {
        let contrasts = grounds.iter().map(|ground| contrast(color, *ground));
        contrasts.fold(f32::INFINITY, f32::min)
    };
    let end = match worst(Color32::WHITE) >= worst(Color32::BLACK) {
        true => Color32::WHITE,
        false => Color32::BLACK,
    };
    let steps = (0..20u8).map(|step| color.lerp_to_gamma(end, f32::from(step) / 20.0));
    steps.into_iter().find(|color| worst(*color) >= least).unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nobody can choose colours that hide the way back.
    #[test]
    fn everything_can_be_read_whatever_someone_chooses() {
        let all = [[0; 3], [255; 3], [128; 3], [200, 30, 40], [255, 240, 90], [30, 60, 200]];
        let mut palettes = vec![Palette::LIGHT, Palette::DARK];
        for number in 0..all.len().pow(5) {
            let pick = |place| all[number / all.len().pow(place) % all.len()];
            palettes.push(Palette {
                background: pick(0),
                cards: pick(1),
                borders: pick(1),
                titles: pick(2),
                text: pick(2),
                buttons: pick(3),
                chosen: pick(4),
            });
        }
        for palette in palettes {
            let colors = Colors::of(&palette);
            let check = |color, grounds: &[Color32], least| {
                for ground in grounds {
                    let contrast = contrast(color, *ground);
                    assert!(contrast >= least, "{contrast}: {color:?} on {ground:?}, {palette:?}");
                }
            };
            let grounds = [colors.floor[0], colors.floor[1], colors.night];
            for (inks, grounds) in [
                (colors.on_floor, &grounds[..]),
                (colors.on_card, &[colors.card]),
                (colors.on_button, &[colors.button, colors.hovered]),
            ] {
                check(inks.text, grounds, 3.5);
                for ink in [inks.faint, inks.title, inks.warning, inks.red] {
                    check(ink, grounds, 3.0);
                }
            }
            check(colors.on_chosen, &[colors.chosen], 4.0);
            check(colors.on_button.text, &[colors.paper], 3.5);
        }
    }

    #[test]
    fn the_usual_colors_stay_as_they_were_chosen() {
        let color = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
        for palette in [Palette::LIGHT, Palette::DARK] {
            let colors = Colors::of(&palette);
            assert_eq!(colors.on_card.text, color(palette.text));
            assert_eq!(colors.on_card.title, color(palette.titles));
            assert_eq!(colors.on_button.text, color(palette.text));
            assert_eq!((colors.on_floor.text, colors.on_floor.red), (MOONLIGHT, ROSE));
            assert_eq!(colors.on_chosen, Color32::WHITE);
            assert_ne!(colors.paper, colors.button);
        }
        assert_eq!(Colors::of(&Palette::LIGHT).on_button.red, QUEEN);
    }

    #[test]
    fn own_colors_start_with_the_ones_before_and_stay() {
        let mut theme = Theme::default();
        theme.choose(Kind::Dark);
        theme.choose(Kind::Own);
        assert_eq!(theme.palette(), Palette::DARK);
        theme.own.as_mut().unwrap().cards = [1, 2, 3];
        theme.choose(Kind::Light);
        assert_eq!(theme.palette(), Palette::LIGHT);
        theme.choose(Kind::Own);
        assert_eq!(theme.palette().cards, [1, 2, 3]);
    }
}
