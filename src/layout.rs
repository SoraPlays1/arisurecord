//! Where the game and the camera go, and the pictures people make to frame them.

use std::path::{Path, PathBuf};

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use serde::{Deserialize, Serialize};

use crate::camera::CameraChoice;

/// A spot for the camera.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    TopLeft,
    Top,
    TopRight,
    Left,
    Middle,
    Right,
    BottomLeft,
    Bottom,
    #[default]
    BottomRight,
}

impl Place {
    /// Every place, as it lies on the screen.
    pub const ROWS: [[Self; 3]; 3] = [
        [Self::TopLeft, Self::Top, Self::TopRight],
        [Self::Left, Self::Middle, Self::Right],
        [Self::BottomLeft, Self::Bottom, Self::BottomRight],
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::TopLeft => "Top left",
            Self::Top => "Top",
            Self::TopRight => "Top right",
            Self::Left => "Left",
            Self::Middle => "Middle",
            Self::Right => "Right",
            Self::BottomLeft => "Bottom left",
            Self::Bottom => "Bottom",
            Self::BottomRight => "Bottom right",
        }
    }

    /// From (0, 0) for the top left to (1, 1) for the bottom right.
    fn position(self) -> Vec2 {
        let place = self as u8;
        vec2(f32::from(place % 3), f32::from(place / 3)) / 2.0
    }
}

/// Which see-through window of the layout picture the camera goes in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Opening {
    /// The one that looks made for a camera, if there is one.
    #[default]
    Automatic,
    /// Counted from the largest, without the game's.
    Number(usize),
    /// None of them. The camera goes to its place instead.
    Unused,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub camera: Option<CameraChoice>,
    pub opening: Opening,
    pub place: Place,
    /// The camera's width as a share of the whole width.
    pub size: f32,
    /// Shrinks the game so the camera does not cover it.
    pub make_room: bool,
    /// The layout picture's file name.
    pub picture: Option<PathBuf>,
}

impl Layout {
    /// The opening the camera is in, counted without the game's.
    pub fn camera_opening(&self, picture: Option<&Picture>) -> Option<usize> {
        match self.opening {
            Opening::Automatic => picture?.camera_opening(),
            Opening::Number(i) => (i + 1 < picture?.openings.len()).then_some(i),
            Opening::Unused => None,
        }
    }
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            camera: None,
            opening: Opening::default(),
            place: Place::default(),
            size: 0.25,
            make_room: false,
            picture: None,
        }
    }
}

/// The size of the camera's picture, and which part of it is not see-through.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub size: Vec2,
    /// From (0, 0) to (1, 1).
    pub visible: Rect,
}

/// Where something is drawn, and the area it must stay inside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub rect: Rect,
    pub clip: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scene {
    /// Where the layout picture goes.
    pub canvas: Rect,
    pub game: Spot,
    pub camera: Option<Spot>,
    /// Whether the camera shows through the layout picture instead of lying on top of it.
    pub camera_behind: bool,
}

/// Works out where everything goes. `openings` is none without a layout picture.
pub fn arrange(
    window: Rect,
    game: Vec2,
    camera: Option<Shape>,
    layout: &Layout,
    picture: Option<&Picture>,
) -> Scene {
    let canvas = picture.map_or(window, |picture| fit(picture.size, window));
    let on_canvas = |part: Rect| {
        let at = |p: Pos2| canvas.min + p.to_vec2() * canvas.size();
        Rect::from_min_max(at(part.min), at(part.max))
    };
    let openings = picture.map_or(&[][..], |picture| &picture.openings);
    let area = match (openings.first(), picture) {
        (Some(&opening), _) => on_canvas(opening),
        // A picture without openings is a background, so some of it should stay in sight.
        (None, Some(_)) => canvas.shrink2(canvas.size() * 0.04),
        (None, None) => canvas,
    };
    let mut scene = Scene { canvas, game: settle(game, area), camera: None, camera_behind: false };
    let Some(camera) = camera else { return scene };

    if let Some(i) = layout.camera_opening(picture) {
        let clip = on_canvas(openings[i + 1]);
        scene.camera = Some(Spot { rect: fill_opening(camera, clip), clip });
        scene.camera_behind = true;
        return scene;
    }

    // Over a layout the camera belongs to the whole picture, and otherwise to the game.
    let whole = if openings.is_empty() { scene.game.rect } else { canvas };
    let room = layout.make_room && openings.is_empty() && layout.place != Place::Middle;
    let base = if room { area } else { whole };
    let shape = camera.size * (base.width() * layout.size / camera.size.x);
    // Never taller than the space it stands in.
    let shape = shape * (base.height() / (shape.y * camera.visible.height())).min(1.0);
    let seen = shape * camera.visible.size();

    let place = layout.place.position();
    let mut within = base;
    if room {
        let mut rest = area;
        if place.x == 0.5 {
            let taken = seen.y.min(area.height() * 0.6);
            if place.y == 0.0 { rest.min.y += taken } else { rest.max.y -= taken }
        } else {
            let taken = seen.x.min(area.width() * 0.6);
            if place.x == 0.0 { rest.min.x += taken } else { rest.max.x -= taken }
        }
        scene.game = settle(game, rest);
        // Lines the camera up with the game's edge, not with the empty space around it.
        if place.x != 0.5 && seen.y <= scene.game.rect.height() {
            within.min.y = scene.game.rect.min.y;
            within.max.y = scene.game.rect.max.y;
        }
    }
    let corner = within.min + (within.size() - seen) * place;
    let rect = Rect::from_min_size(corner - shape * camera.visible.min.to_vec2(), shape);
    scene.camera = Some(Spot { rect, clip: canvas });
    scene
}

/// A webcam fills its window. A model stands in it, as large as fits.
fn fill_opening(camera: Shape, area: Rect) -> Rect {
    let part = camera.visible.size();
    if part.min_elem() > 0.98 {
        return cover(camera.size, area);
    }
    let seen = fit(camera.size * part, area);
    let size = seen.size() / part;
    let corner = pos2(seen.min.x, area.max.y - seen.height());
    Rect::from_min_size(corner - size * camera.visible.min.to_vec2(), size)
}

/// Shows the whole game in `area`. When the shapes nearly match, it fills the area instead, which
/// cuts off a sliver but leaves no thin black lines.
fn settle(game: Vec2, area: Rect) -> Spot {
    let ratio = (game.x / game.y) / (area.width() / area.height());
    let near = ratio.max(1.0 / ratio) < 1.03;
    Spot { rect: if near { cover(game, area) } else { fit(game, area) }, clip: area }
}

/// The largest centred area with the picture's shape.
pub fn fit(picture: Vec2, area: Rect) -> Rect {
    let scale = (area.width() / picture.x).min(area.height() / picture.y);
    Rect::from_center_size(area.center(), picture * scale)
}

/// The smallest centred area with the picture's shape that leaves no gaps.
fn cover(picture: Vec2, area: Rect) -> Rect {
    let scale = (area.width() / picture.x).max(area.height() / picture.y);
    Rect::from_center_size(area.center(), picture * scale)
}

/// A layout picture, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub size: Vec2,
    /// See-through areas, from (0, 0) to (1, 1). The largest comes first and is for the game.
    pub openings: Vec<Rect>,
    /// Red, green, blue, alpha, with colours multiplied by alpha.
    pub pixels: Vec<u8>,
}

/// Pictures larger than this in either direction do not fit in every graphics card.
const LARGEST: u32 = 8192;
/// Smaller see-through areas are decoration. A share of the whole picture.
const SMALLEST_OPENING: f32 = 0.004;
/// Pixels more solid than this are part of the frame.
const SEE_THROUGH: u8 = 64;

impl Picture {
    pub fn load(path: &Path) -> Result<Self, image::ImageError> {
        let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(LARGEST);
        limits.max_image_height = Some(LARGEST);
        reader.limits(limits);
        let picture = reader.decode()?.into_rgba8();
        let (width, height) = (picture.width() as usize, picture.height() as usize);
        Ok(Self::new(width, height, picture.into_raw()))
    }

    fn new(width: usize, height: usize, mut pixels: Vec<u8>) -> Self {
        let clear: Vec<bool> =
            pixels.as_chunks::<4>().0.iter().map(|p| p[3] < SEE_THROUGH).collect();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            for color in &mut pixel[..3] {
                *color = ((u16::from(*color) * alpha + 127) / 255) as u8;
            }
        }
        let size = vec2(width as f32, height as f32);
        Self { size, openings: openings(&clear, width, height), pixels }
    }

    /// The opening that looks most like a camera's, counted without the game's. Long, thin ones are
    /// for text or chat.
    fn camera_opening(&self) -> Option<usize> {
        let strangeness = |opening: &Rect| {
            let size = opening.size() * self.size;
            (size.x / size.y / 1.5).ln().abs()
        };
        let openings = self.openings.iter().skip(1).map(strangeness).enumerate();
        openings
            .filter(|(_, strange)| *strange < 0.8)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(i, _)| i)
    }
}

/// Finds separate see-through areas, largest first.
fn openings(clear: &[bool], width: usize, height: usize) -> Vec<Rect> {
    let mut seen = vec![false; clear.len()];
    let mut found: Vec<(usize, Rect)> = Vec::new();
    let mut area = Vec::new();
    for start in 0..clear.len() {
        if !clear[start] || seen[start] {
            continue;
        }
        area.clear();
        area.push(start);
        seen[start] = true;
        let mut next = 0;
        while let Some(&at) = area.get(next) {
            next += 1;
            let (x, y) = (at % width, at / width);
            let neighbours = [
                (x > 0).then(|| at - 1),
                (x + 1 < width).then(|| at + 1),
                (y > 0).then(|| at - width),
                (y + 1 < height).then(|| at + width),
            ];
            for near in neighbours.into_iter().flatten() {
                if clear[near] && !seen[near] {
                    seen[near] = true;
                    area.push(near);
                }
            }
        }
        if area.len() as f32 >= clear.len() as f32 * SMALLEST_OPENING {
            found.push((area.len(), usable_part(&area, width, height)));
        }
    }
    found.sort_by_key(|(pixels, _)| std::cmp::Reverse(*pixels));
    found.into_iter().map(|(_, opening)| opening).take(8).collect()
}

/// The box around an opening. For odd shapes, such as an L, it is the largest box inside instead.
fn usable_part(area: &[usize], width: usize, height: usize) -> Rect {
    let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
    for &at in area {
        let (x, y) = (at % width, at / width);
        (left, right) = (left.min(x), right.max(x + 1));
        (top, bottom) = (top.min(y), bottom.max(y + 1));
    }
    // A circle fills 79% of the box around it, and should count as a whole box.
    if area.len() * 10 < (right - left) * (bottom - top) * 7 {
        (left, right, top, bottom) = largest_box(area, width, height);
    }
    // A little larger, so that the soft edge of the frame has something behind it.
    let size = vec2(width as f32, height as f32);
    let corner = |x: usize, y: usize| (vec2(x as f32, y as f32) / size).to_pos2();
    Rect::from_min_max(
        corner(left.saturating_sub(2), top.saturating_sub(2)),
        corner((right + 2).min(width), (bottom + 2).min(height)),
    )
}

/// The largest box that lies completely inside `area`, as left, right, top and bottom.
fn largest_box(area: &[usize], width: usize, height: usize) -> (usize, usize, usize, usize) {
    let mut inside = vec![false; width * height];
    for &at in area {
        inside[at] = true;
    }
    let mut best = (0, 0, 0, 0);
    let mut best_size = 0;
    // How far the opening reaches up from the current row, in each column.
    let mut reach = vec![0; width + 1];
    let mut waiting: Vec<usize> = Vec::new();
    for y in 0..height {
        for x in 0..width {
            reach[x] = if inside[y * width + x] { reach[x] + 1 } else { 0 };
        }
        waiting.clear();
        for x in 0..=width {
            while let Some(&top) = waiting.last().filter(|&&column| reach[column] >= reach[x]) {
                waiting.pop();
                let left = waiting.last().map_or(0, |column| column + 1);
                let size = reach[top] * (x - left);
                if size > best_size {
                    best_size = size;
                    best = (left, x, y + 1 - reach[top], y + 1);
                }
            }
            waiting.push(x);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1600.0, 900.0));
    const GAME: Vec2 = vec2(1920.0, 1080.0);
    const WEBCAM: Shape = Shape { size: vec2(1280.0, 720.0), visible: UNIT };
    const UNIT: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));

    /// A solid picture, 160 by 90, with see-through areas given as left, top, right, bottom.
    fn frame(holes: &[[usize; 4]]) -> Picture {
        let mut pixels = [200, 100, 50, 255].repeat(160 * 90);
        for [left, top, right, bottom] in holes {
            for y in *top..*bottom {
                for x in *left..*right {
                    pixels[(y * 160 + x) * 4 + 3] = 0;
                }
            }
        }
        Picture::new(160, 90, pixels)
    }

    fn near(actual: Rect, expected: [f32; 4]) {
        let actual = [actual.min.x, actual.min.y, actual.max.x, actual.max.y];
        let close = actual.iter().zip(expected).all(|(a, e)| (a - e).abs() < 1.0);
        assert!(close, "got {actual:?}, expected {expected:?}");
    }

    #[test]
    fn without_a_layout_the_game_fills_the_window() {
        let scene = arrange(WINDOW, GAME, None, &Layout::default(), None);
        near(scene.game.rect, [0.0, 0.0, 1600.0, 900.0]);
        assert_eq!(scene.camera, None);
        // In a window of another shape the whole game stays in sight.
        let tall = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1200.0));
        let scene = arrange(tall, GAME, None, &Layout::default(), None);
        near(scene.game.rect, [0.0, 150.0, 1600.0, 1050.0]);
    }

    #[test]
    fn camera_goes_to_every_place() {
        for (row, places) in Place::ROWS.iter().enumerate() {
            for (column, &place) in places.iter().enumerate() {
                let layout = Layout { place, size: 0.25, ..Layout::default() };
                let scene = arrange(WINDOW, GAME, Some(WEBCAM), &layout, None);
                let (x, y) = (600.0 * column as f32, 337.5 * row as f32);
                near(scene.camera.unwrap().rect, [x, y, x + 400.0, y + 225.0]);
                near(scene.game.rect, [0.0, 0.0, 1600.0, 900.0]);
            }
        }
    }

    #[test]
    fn a_model_stands_in_the_corner_without_its_empty_surroundings() {
        // A model in the middle third of its picture, cut off at the bottom.
        let visible = Rect::from_min_max(pos2(0.4, 0.2), pos2(0.6, 1.0));
        let model = Shape { size: vec2(1920.0, 1080.0), visible };
        let layout = Layout { size: 0.5, ..Layout::default() };
        let rect = arrange(WINDOW, GAME, Some(model), &layout, None).camera.unwrap().rect;
        // Its picture is 800 by 450, and the model's own right edge touches the window's.
        near(rect, [1120.0, 450.0, 1920.0, 900.0]);
    }

    #[test]
    fn game_makes_room_for_the_camera() {
        for places in Place::ROWS {
            for place in places {
                let layout = Layout { place, make_room: true, size: 0.25, ..Layout::default() };
                let scene = arrange(WINDOW, GAME, Some(WEBCAM), &layout, None);
                let (game, camera) = (scene.game.rect, scene.camera.unwrap().rect);
                let overlap = game.intersect(camera);
                let covered = overlap.width() > 1.0 && overlap.height() > 1.0;
                assert_eq!(covered, place == Place::Middle, "{place:?}");
                assert!(WINDOW.expand(1.0).contains_rect(game), "{place:?}");
                assert!(WINDOW.expand(1.0).contains_rect(camera), "{place:?}");
                assert!((game.width() / game.height() - 16.0 / 9.0).abs() < 0.01, "{place:?}");
            }
        }
    }

    #[test]
    fn openings_are_found_largest_first() {
        let picture = frame(&[[4, 60, 34, 86], [40, 4, 156, 69], [100, 80, 103, 83]]);
        assert_eq!(picture.openings.len(), 2, "tiny gaps are not openings");
        near_part(picture.openings[0], [38, 2, 158, 71]);
        near_part(picture.openings[1], [2, 58, 36, 88]);
        assert_eq!(picture.camera_opening(), Some(0));
        assert_eq!(frame(&[]).openings, []);
        // A long, thin opening is for text, not for a camera.
        assert_eq!(frame(&[[4, 4, 156, 69], [4, 80, 156, 86]]).camera_opening(), None);
        // A tall chat window is larger, but the camera still goes in its own.
        let chat = frame(&[[50, 4, 156, 69], [4, 4, 30, 60], [4, 66, 34, 86]]);
        assert_eq!(chat.camera_opening(), Some(1));
    }

    fn near_part(part: Rect, [left, top, right, bottom]: [usize; 4]) {
        let size = vec2(160.0, 90.0);
        let part = Rect::from_min_max(
            (part.min.to_vec2() * size).to_pos2(),
            (part.max.to_vec2() * size).to_pos2(),
        );
        near(part, [left as f32, top as f32, right as f32, bottom as f32]);
    }

    #[test]
    fn odd_openings_use_the_largest_box_inside() {
        // An L: a wide bar along the top and a narrow one down the left.
        let picture = frame(&[[0, 0, 160, 40], [0, 40, 30, 90]]);
        assert_eq!(picture.openings.len(), 1);
        near_part(picture.openings[0], [0, 0, 160, 42]);
    }

    #[test]
    fn game_and_camera_fit_the_layout_picture() {
        let picture = frame(&[[40, 4, 156, 69], [4, 60, 34, 86]]);
        let layout = Layout::default();
        let scene = arrange(WINDOW, GAME, Some(WEBCAM), &layout, Some(&picture));
        // The window is ten times the size of the picture.
        near(scene.game.clip, [380.0, 20.0, 1580.0, 710.0]);
        assert!(
            scene.game.clip.expand(1.0).contains_rect(scene.game.rect) || {
                // Nearly the same shape, so it fills the opening.
                scene.game.rect.expand(1.0).contains_rect(scene.game.clip)
            }
        );
        let camera = scene.camera.unwrap();
        near(camera.clip, [20.0, 580.0, 360.0, 880.0]);
        assert!(camera.rect.expand(1.0).contains_rect(camera.clip), "no gaps around the camera");
        assert!(scene.camera_behind);

        // A model stands on the bottom edge of its window, as tall as it.
        let visible = Rect::from_min_max(pos2(0.4, 0.2), pos2(0.6, 1.0));
        let model = Shape { size: vec2(1920.0, 1080.0), visible };
        let scene = arrange(WINDOW, GAME, Some(model), &layout, Some(&picture));
        let rect = scene.camera.unwrap().rect;
        let top = rect.min.y + rect.height() * 0.2;
        assert!((top - 580.0).abs() < 1.0 && (rect.max.y - 880.0).abs() < 1.0, "{rect:?}");
        assert!((rect.center().x - 190.0).abs() < 1.0, "{rect:?}");

        // A place chosen by hand puts the camera on top of the layout.
        let layout =
            Layout { place: Place::TopLeft, opening: Opening::Unused, ..Layout::default() };
        let scene = arrange(WINDOW, GAME, Some(WEBCAM), &layout, Some(&picture));
        near(scene.camera.unwrap().rect, [0.0, 0.0, 400.0, 225.0]);
        assert!(!scene.camera_behind);
    }

    #[test]
    fn a_picture_without_openings_is_a_background() {
        let picture = frame(&[]);
        let scene = arrange(WINDOW, GAME, None, &Layout::default(), Some(&picture));
        near(scene.canvas, [0.0, 0.0, 1600.0, 900.0]);
        let game = scene.game.rect;
        assert!(game.min.x > 30.0 && game.min.y > 30.0 && game.max.y < 870.0);
    }

    #[test]
    fn see_through_colours_are_multiplied() {
        let picture = Picture::new(1, 2, vec![200, 100, 50, 128, 200, 100, 50, 0]);
        assert_eq!(picture.pixels, [100, 50, 25, 128, 0, 0, 0, 0]);
    }
}
