//! Moving the camera, the stickers and the second picture with the mouse.

use eframe::egui::{CursorIcon, PointerButton, Pos2, Rect, Response, Vec2, vec2};

use crate::layout::{Layout, Scene, Shape, part};
use crate::stickers::{Art, Sticker};

/// How far beside something the mouse can still get hold of it.
const REACH: f32 = 6.0;
/// The same for the corners that change the size of something.
const CORNER_REACH: f32 = 12.0;

/// Something with corners that change its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Thing {
    /// Counted from the lowest.
    Sticker(usize),
    /// The second picture.
    Inset,
}

/// What there is to get hold of. `arts` has the loaded picture of each sticker.
#[derive(Clone, Copy)]
pub struct Pictures<'a> {
    pub camera: Option<Shape>,
    pub inset: Option<Shape>,
    pub arts: &'a [Option<&'a Art>],
}

impl Pictures<'_> {
    fn shape(&self, thing: Thing) -> Option<Shape> {
        match thing {
            Thing::Sticker(index) => Some((*self.arts.get(index)?)?.shape),
            Thing::Inset => self.inset,
        }
    }

    /// Where something is and the part of it that is not see-through. None before it has a place.
    pub fn place(&self, thing: Thing, scene: &Scene, layout: &Layout) -> Option<(Rect, Rect)> {
        let shape = self.shape(thing)?;
        let placed = match thing {
            Thing::Sticker(index) => layout.stickers.get(index)?.placed,
            Thing::Inset => layout.inset.placed,
        };
        Some((placed?.rect(shape, scene), shape.visible))
    }
}

/// Something the mouse holds, or could get hold of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    /// The camera, at this point of its picture.
    Camera(Pos2),
    /// A sticker or the second picture, at this point of it.
    Thing { thing: Thing, point: Pos2 },
    /// One of its corners, from (0, 0) to (1, 1), and how far that corner is from the mouse.
    Corner { thing: Thing, corner: Vec2, off: Vec2 },
}

impl Hold {
    /// What this belongs to, unless it is the camera.
    pub fn thing(self) -> Option<Thing> {
        match self {
            Self::Camera(_) => None,
            Self::Thing { thing, .. } | Self::Corner { thing, .. } => Some(thing),
        }
    }

    fn cursor(self, holding: bool) -> CursorIcon {
        match self {
            Self::Corner { corner, .. } if corner.x == corner.y => CursorIcon::ResizeNwSe,
            Self::Corner { .. } => CursorIcon::ResizeNeSw,
            _ if holding => CursorIcon::Grabbing,
            _ => CursorIcon::Grab,
        }
    }
}

/// Lets the mouse pick something up, and move or resize it. `held` is what it is holding. Returns
/// what is held or could be picked up now.
pub fn drag(
    mouse: &Response,
    held: &mut Option<Hold>,
    scene: &Scene,
    pictures: Pictures,
    layout: &mut Layout,
) -> Option<Hold> {
    let button = PointerButton::Primary;
    if mouse.drag_started_by(button) {
        // A drag only counts after a few pixels, so the mouse can already be beside it now.
        let from = mouse.ctx.input(|i| i.pointer.press_origin());
        *held = from.and_then(|at| under(at, scene, pictures, layout));
    } else if !mouse.dragged_by(button) && !mouse.drag_stopped_by(button) {
        *held = None;
    }
    if let Some((hold, at)) = held.zip(mouse.interact_pointer_pos()) {
        mouse.ctx.set_cursor_icon(hold.cursor(true));
        if let Hold::Camera(point) = hold {
            let shape = pictures.camera?;
            scene.drag(layout, shape.visible, point, at);
            return Some(hold);
        }
        let thing = hold.thing()?;
        let shape = pictures.shape(thing)?;
        let placed = match thing {
            Thing::Sticker(index) => layout.stickers.get_mut(index)?.placed.as_mut()?,
            Thing::Inset => layout.inset.placed.as_mut()?,
        };
        match hold {
            Hold::Thing { point, .. } => placed.drag(shape, scene, point, at),
            Hold::Corner { corner, off, .. } => placed.resize(shape, scene, corner, at + off),
            Hold::Camera(_) => {}
        }
        return Some(hold);
    }
    let at = mouse.hover_pos().filter(|_| !mouse.dragged())?;
    let hold = under(at, scene, pictures, layout)?;
    mouse.ctx.set_cursor_icon(hold.cursor(false));
    Some(hold)
}

/// The topmost thing at a point of the window.
fn under(at: Pos2, scene: &Scene, pictures: Pictures, layout: &Layout) -> Option<Hold> {
    let get = |thing| {
        let (rect, visible) = pictures.place(thing, scene, layout)?;
        let seen = part(rect, visible);
        // The middle of a tiny picture is for moving it.
        let reach = CORNER_REACH.min(seen.size().min_elem() / 3.0);
        for corner in CORNERS {
            let off = seen.min + seen.size() * corner - at;
            if off.length() <= reach {
                return Some(Hold::Corner { thing, corner, off });
            }
        }
        let point = ((at - rect.min) / rect.size()).to_pos2();
        let is_filled = match thing {
            Thing::Sticker(index) => {
                pictures.arts[index]?.is_filled_near(point, Vec2::splat(REACH) / rect.size())
            }
            Thing::Inset => rect.contains(at),
        };
        is_filled.then_some(Hold::Thing { thing, point })
    };
    let camera = || {
        let (spot, shape) = scene.camera.zip(pictures.camera)?;
        let point = ((at - spot.rect.min) / spot.rect.size()).to_pos2();
        spot.seen(shape.visible).contains(at).then_some(Hold::Camera(point))
    };
    let stickers = || (0..pictures.arts.len()).rev().find_map(|index| get(Thing::Sticker(index)));
    let inset = || get(Thing::Inset);
    if !scene.canvas.contains(at) {
        return camera();
    }
    // In the order in which they are drawn, from the top.
    match scene.camera_behind {
        true => stickers().or_else(inset).or_else(camera),
        false => stickers().or_else(camera).or_else(inset),
    }
}

pub const CORNERS: [Vec2; 4] = [vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 1.0)];

/// Where a sticker's picture is. None before it has a place.
pub fn sticker_rect(sticker: &Sticker, art: &Art, scene: &Scene) -> Option<Rect> {
    Some(sticker.placed?.rect(art.shape, scene))
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, Id, Sense, pos2};
    use image::{Rgba, RgbaImage};

    use super::*;
    use crate::layout::{Dragged, arrange};
    use crate::stickers::Placed;

    const WINDOW: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1600.0, 900.0));
    const WEBCAM: Shape = Shape {
        size: vec2(1280.0, 720.0),
        visible: Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
    };

    fn scene(layout: &Layout) -> Scene {
        arrange(WINDOW, vec2(1920.0, 1080.0), Some(WEBCAM), layout, None)
    }

    fn pictures<'a>(arts: &'a [Option<&'a Art>]) -> Pictures<'a> {
        Pictures { camera: Some(WEBCAM), inset: Some(WEBCAM), arts }
    }

    /// Moves the mouse as a person would. Returns the cursor before and during that.
    fn drag_with(
        button: PointerButton,
        layout: &mut Layout,
        arts: &[&Art],
        from: Pos2,
        to: Pos2,
    ) -> [CursorIcon; 2] {
        let ctx = egui::Context::default();
        let mut held = None;
        let arts: Vec<_> = arts.iter().map(|art| Some(*art)).collect();
        let mut frame = |events| {
            let input = egui::RawInput { screen_rect: Some(WINDOW), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let mouse = ui.interact(WINDOW, Id::unique("test"), Sense::click_and_drag());
                let scene = scene(layout);
                let pictures = Pictures { camera: Some(WEBCAM), inset: Some(WEBCAM), arts: &arts };
                drag(&mouse, &mut held, &scene, pictures, layout);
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
        [over, during]
    }

    fn drag_from(layout: &mut Layout, arts: &[&Art], from: Pos2, to: Pos2) -> [CursorIcon; 2] {
        drag_with(PointerButton::Primary, layout, arts, from, to)
    }

    fn near(actual: Rect, expected: [f32; 4]) {
        let actual = [actual.min.x, actual.min.y, actual.max.x, actual.max.y];
        let close = actual.iter().zip(expected).all(|(a, e)| (a - e).abs() < 1.0);
        assert!(close, "got {actual:?}, expected {expected:?}");
    }

    #[test]
    fn mouse_moves_the_camera() {
        // The camera is 400 by 225, so it starts at 1200, 675.
        let camera = |layout: &Layout| scene(layout).camera.unwrap().rect.min;
        let (from, to) = (pos2(1300.0, 700.0), pos2(600.0, 300.0));
        let mut layout = Layout::default();
        let cursors = drag_from(&mut layout, &[], from, to);
        assert!((camera(&layout) - pos2(500.0, 275.0)).length() < 1.0);
        assert_eq!(cursors, [CursorIcon::Grab, CursorIcon::Grabbing]);
        // Beside the camera there is nothing to hold, and the other button does not hold it.
        let mut layout = Layout::default();
        let beside = drag_from(&mut layout, &[], pos2(300.0, 300.0), from);
        assert_eq!(beside, [CursorIcon::Default; 2]);
        drag_with(PointerButton::Secondary, &mut layout, &[], from, to);
        assert_eq!(layout, Layout::default());
    }

    /// A sticker in the middle of the window. At 0.5, a square is 450 by 450 there.
    fn sticker(size: f32) -> Sticker {
        let at = Dragged { point: pos2(0.5, 0.5), at: pos2(0.5, 0.5) };
        Sticker { name: "a.png".into(), shown: true, placed: Some(Placed { size, at }) }
    }

    fn square() -> Art {
        Art::new(RgbaImage::from_pixel(100, 100, Rgba([255; 4])))
    }

    fn place_of(layout: &Layout, index: usize, art: &Art) -> Rect {
        sticker_rect(&layout.stickers[index], art, &scene(layout)).unwrap()
    }

    #[test]
    fn mouse_moves_a_picture() {
        let art = square();
        let mut layout = Layout { stickers: vec![sticker(0.5)], ..Layout::default() };
        near(place_of(&layout, 0, &art), [575.0, 225.0, 1025.0, 675.0]);
        let cursors = drag_from(&mut layout, &[&art], pos2(700.0, 300.0), pos2(500.0, 350.0));
        near(place_of(&layout, 0, &art), [375.0, 275.0, 825.0, 725.0]);
        assert_eq!(cursors, [CursorIcon::Grab, CursorIcon::Grabbing]);
        // It sticks to the edges.
        drag_from(&mut layout, &[&art], pos2(400.0, 300.0), pos2(33.0, 18.0));
        near(place_of(&layout, 0, &art), [0.0, 0.0, 450.0, 450.0]);
        // It lies on top of the camera, so the mouse gets the picture there.
        drag_from(&mut layout, &[&art], pos2(200.0, 200.0), pos2(1300.0, 600.0));
        let moved = layout.clone();
        drag_from(&mut layout, &[&art], pos2(1300.0, 700.0), pos2(1000.0, 500.0));
        assert_ne!(layout.stickers, moved.stickers);
        assert_eq!(layout.dragged, None, "the camera stays");
        // A hidden picture has no art, and then the mouse gets what is behind it.
        let mut layout = moved.clone();
        let hidden = [None];
        let at = pos2(1300.0, 700.0);
        let hold = under(at, &scene(&layout), pictures(&hidden), &layout);
        assert!(matches!(hold, Some(Hold::Camera(_))));
        layout.stickers[0].placed = None;
        let hold = under(at, &scene(&layout), pictures(&[Some(&art)]), &layout);
        assert!(matches!(hold, Some(Hold::Camera(_))));
    }

    #[test]
    fn the_second_picture_moves_like_the_others() {
        let mut layout = Layout::default();
        let rect =
            |layout: &Layout| pictures(&[]).place(Thing::Inset, &scene(layout), layout).unwrap().0;
        let at = Dragged { point: pos2(0.5, 0.5), at: pos2(0.5, 0.5) };
        layout.inset.placed = Some(Placed { size: 0.5, at });
        near(rect(&layout), [400.0, 225.0, 1200.0, 675.0]);
        let cursors = drag_from(&mut layout, &[], pos2(600.0, 400.0), pos2(500.0, 350.0));
        near(rect(&layout), [300.0, 175.0, 1100.0, 625.0]);
        assert_eq!(cursors, [CursorIcon::Grab, CursorIcon::Grabbing]);
        let cursors = drag_from(&mut layout, &[], pos2(1100.0, 625.0), pos2(700.0, 400.0));
        near(rect(&layout), [300.0, 175.0, 700.0, 400.0]);
        assert_eq!(cursors, [CursorIcon::ResizeNwSe; 2]);

        // The camera and the pictures lie on top of it.
        drag_from(&mut layout, &[], pos2(500.0, 300.0), pos2(1390.0, 790.0));
        near(rect(&layout), [1200.0, 675.0, 1600.0, 900.0]);
        let hold = |layout: &Layout, arts: &[Option<&Art>], at| {
            under(at, &scene(layout), pictures(arts), layout)
        };
        let middle = pos2(1400.0, 780.0);
        assert!(matches!(hold(&layout, &[], middle), Some(Hold::Camera(_))));
        layout.stickers = vec![sticker(1.0)];
        let art = square();
        let top = hold(&layout, &[Some(&art)], pos2(1220.0, 780.0)).unwrap();
        assert_eq!(top.thing(), Some(Thing::Sticker(0)));
        // Without a picture there is nothing to get hold of.
        let gone = Pictures { inset: None, camera: None, arts: &[] };
        assert_eq!(under(middle, &scene(&layout), gone, &layout), None);
    }

    #[test]
    fn every_corner_changes_the_size() {
        let art = square();
        let start = Layout { stickers: vec![sticker(0.5)], ..Layout::default() };
        let (nwse, nesw) = (CursorIcon::ResizeNwSe, CursorIcon::ResizeNeSw);
        for (corner, larger, cursor) in [
            ([575.0, 225.0], [475.0, 125.0, 1025.0, 675.0], nwse),
            ([1025.0, 225.0], [575.0, 125.0, 1125.0, 675.0], nesw),
            ([575.0, 675.0], [475.0, 225.0, 1025.0, 775.0], nesw),
            ([1025.0, 675.0], [575.0, 225.0, 1125.0, 775.0], nwse),
        ] {
            let corner = pos2(corner[0], corner[1]);
            let out = (corner - WINDOW.center()) / 225.0;
            // The mouse is not exactly on the corner, and that must not make it jump.
            let from = corner + vec2(5.0, -4.0);
            let mut layout = start.clone();
            let cursors = drag_from(&mut layout, &[&art], from, from + out * 100.0);
            near(place_of(&layout, 0, &art), larger);
            assert_eq!(cursors, [cursor; 2]);
        }
        // Pulled through itself it stays a tiny picture, and it can grow again.
        let mut layout = start.clone();
        drag_from(&mut layout, &[&art], pos2(1025.0, 675.0), pos2(100.0, 100.0));
        let tiny = place_of(&layout, 0, &art);
        near(tiny, [575.0, 225.0, 593.0, 243.0]);
        drag_from(&mut layout, &[&art], tiny.center(), pos2(800.0, 450.0));
        assert_eq!(place_of(&layout, 0, &art).width().round(), 18.0, "its middle moves it");
        // It sticks to the bottom edge, and grows no further than that.
        let mut layout = start.clone();
        drag_from(&mut layout, &[&art], pos2(1025.0, 675.0), pos2(1245.0, 893.0));
        near(place_of(&layout, 0, &art), [575.0, 225.0, 1250.0, 900.0]);
        let mut layout = start.clone();
        drag_from(&mut layout, &[&art], pos2(1025.0, 675.0), pos2(5000.0, 5000.0));
        near(place_of(&layout, 0, &art), [575.0, 225.0, 1475.0, 1125.0]);
    }

    #[test]
    fn the_mouse_reaches_through_empty_parts() {
        // A frame for the whole screen, 40 pixels wide.
        let frame = Art::new(RgbaImage::from_fn(1600, 900, |x, y| {
            let edge = x.min(y).min(1599 - x).min(899 - y) < 40;
            Rgba([255, 255, 255, if edge { 255 } else { 0 }])
        }));
        let art = square();
        let stickers = vec![sticker(0.5), sticker(1.0)];
        let mut layout = Layout { stickers, ..Layout::default() };
        let hold = |at, layout: &Layout| {
            under(at, &scene(layout), pictures(&[Some(&art), Some(&frame)]), layout)
        };
        assert_eq!(hold(pos2(800.0, 20.0), &layout).unwrap().thing(), Some(Thing::Sticker(1)));
        assert_eq!(hold(pos2(800.0, 450.0), &layout).unwrap().thing(), Some(Thing::Sticker(0)));
        assert!(matches!(hold(pos2(1300.0, 750.0), &layout), Some(Hold::Camera(_))));
        assert_eq!(hold(pos2(200.0, 450.0), &layout), None);
        // Where two pictures overlap, the mouse gets the one on top.
        layout.stickers = vec![sticker(1.0), sticker(0.5)];
        let arts = [Some(&frame), Some(&art)];
        let top = under(pos2(800.0, 450.0), &scene(&layout), pictures(&arts), &layout).unwrap();
        assert_eq!(top.thing(), Some(Thing::Sticker(1)));
    }
}
