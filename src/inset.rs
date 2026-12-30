//! The second picture: a screen, a program or the card, in a box on top of the first picture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use eframe::egui::{Rect, TextureId, Vec2, pos2};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use serde::{Deserialize, Serialize};

use crate::devices::SavedCard;
use crate::effects::Effects;
use crate::exhibit::Exhibit;
use crate::gpu::{Screen, Small};
use crate::layout::{Dragged, Scene, Shape};
use crate::modes::Mode;
use crate::stickers::Placed;
use crate::video::{Phase, Problem, Status, Video};

/// What is in the box and where that is, as it is remembered between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InsetChoice {
    /// None while there is only one picture.
    pub exhibit: Option<Exhibit>,
    /// None until there was a second picture once, because its shape decides where it starts.
    pub placed: Option<Placed>,
}

/// A running second picture.
pub struct Inset {
    exhibit: Exhibit,
    video: Video,
    screen: Screen,
    small: Small,
    /// Whether the small copies are of an older picture.
    is_stale: bool,
    at_once: Arc<AtomicBool>,
}

/// What to draw.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub shape: Shape,
    large: TextureId,
    small: Option<TextureId>,
}

impl View {
    /// The best picture for a box that is this many pixels wide.
    pub fn image(&self, width: f32) -> TextureId {
        self.small.filter(|_| width < self.shape.size.x * 0.7).unwrap_or(self.large)
    }
}

impl Inset {
    /// `wake` is called whenever there is a new picture or a status change. `at_once` goes with it to
    /// the other picture when the two change places.
    pub fn start(
        exhibit: Exhibit,
        card: Option<SavedCard>,
        mode: Option<Mode>,
        device: &wgpu::Device,
        at_once: Arc<AtomicBool>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            video: Video::start(exhibit.clone(), card, mode, wake),
            exhibit,
            screen: Screen::new(device),
            small: Small::new(device),
            is_stale: false,
            at_once,
        }
    }

    /// Shows this, if it shows something else.
    pub fn show(&mut self, exhibit: &Exhibit) {
        if self.exhibit != *exhibit {
            self.exhibit = exhibit.clone();
            self.video.show(exhibit.clone());
        }
    }

    pub fn use_card(&self, card: Option<SavedCard>, mode: Option<Mode>) {
        self.video.use_card(card, mode);
    }

    pub fn status(&self) -> Status {
        self.video.status()
    }

    /// Changes places with the first picture. Both go on without a break.
    pub fn swap(
        &mut self,
        exhibit: &mut Exhibit,
        video: &mut Video,
        screen: &mut Screen,
        at_once: &mut Arc<AtomicBool>,
    ) {
        std::mem::swap(&mut self.exhibit, exhibit);
        std::mem::swap(&mut self.video, video);
        std::mem::swap(&mut self.screen, screen);
        std::mem::swap(&mut self.at_once, at_once);
        self.is_stale = true;
    }

    /// Moves the newest picture to the graphics card. Returns when it arrived. `at_once` is whether
    /// its pictures are drawn as they come, or together with those of the first picture.
    pub fn refresh(&mut self, gpu: &RenderState, at_once: bool) -> Option<Instant> {
        self.at_once.store(at_once, Ordering::Relaxed);
        let mut arrived = None;
        if let Some(picture) = self.video.take_picture() {
            arrived = Some(picture.arrived);
            self.screen.show(gpu, &picture, &Effects::default());
            self.video.recycle(picture);
        }
        self.screen.refresh(gpu, &Effects::default());
        if arrived.is_some() || self.is_stale {
            self.is_stale = false;
            if let Some(picture) = self.screen.output() {
                self.small.show(gpu, picture);
            }
        }
        arrived
    }

    /// What to draw, while there is a picture.
    pub fn view(&self) -> Option<View> {
        let live = self.video.status().phase == Phase::Live;
        let (large, size) = self.screen.image().filter(|_| live)?;
        Some(View { shape: Shape { size, visible: WHOLE }, large, small: self.small.image() })
    }

    /// Why there is no picture, in a few words.
    pub fn problem(&self) -> Option<&'static str> {
        match self.video.status().phase {
            Phase::Live | Phase::Opening => None,
            Phase::Trouble(Problem::Gone) => Some("not open"),
            Phase::Trouble(Problem::Minimised) => Some("minimised"),
            Phase::Trouble(Problem::InUse) => Some("in use"),
            Phase::Trouble(_) => Some("no picture"),
        }
    }

    /// Stops it and frees its textures.
    pub fn stop(self, gpu: &RenderState) {
        self.screen.free(gpu);
        self.small.free(gpu);
        // Closing a card can take a moment, and the game should not wait for it.
        let video = self.video;
        std::thread::spawn(move || drop(video));
    }
}

const WHOLE: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

/// Where a new box goes: in a corner that the camera is not in. `camera` is what can be seen of it.
pub fn first_place(shape: Shape, scene: &Scene, camera: Option<Rect>) -> Placed {
    const SIZE: f32 = 0.36;
    let stage = scene.stage;
    let size = shape.size * (stage.size() / shape.size).min_elem() * SIZE;
    let room = stage.shrink(stage.height() * 0.03);
    let corners = [(1.0, 1.0), (0.0, 1.0), (1.0, 0.0), (0.0, 0.0)]
        .map(|(x, y)| Rect::from_min_size(room.min + (room.size() - size) * Vec2::new(x, y), size));
    let is_free = |rect: &&Rect| camera.is_none_or(|camera| !camera.intersects(**rect));
    let rect = *corners.iter().find(is_free).unwrap_or(&corners[0]);
    Placed { size: SIZE, at: Dragged::new(rect, shape.visible, stage) }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Pos2, vec2};

    use super::*;
    use crate::layout::{Layout, arrange};

    const WINDOW: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1600.0, 900.0));
    const SCREEN: Shape = Shape { size: vec2(1920.0, 1080.0), visible: WHOLE };

    #[test]
    fn a_new_box_leaves_the_camera_alone() {
        let layout = Layout::default();
        let scene = arrange(WINDOW, SCREEN.size, Some(SCREEN), &layout, None);
        let place = |camera| first_place(SCREEN, &scene, camera).rect(SCREEN, &scene);
        let alone = place(None);
        assert!(WINDOW.contains_rect(alone));
        assert!(alone.center().x > 800.0 && alone.center().y > 450.0, "at the bottom right");
        // The camera starts there too.
        let camera = scene.camera.unwrap().rect;
        assert!(camera.intersects(alone));
        let beside = place(Some(camera));
        assert!(WINDOW.contains_rect(beside) && !camera.intersects(beside));
        // A model that fills everything leaves no room at all.
        assert_eq!(place(Some(WINDOW)), alone);
        // A window that is taller than wide stays inside too.
        let tall = Shape { size: vec2(500.0, 1000.0), ..SCREEN };
        assert!(WINDOW.contains_rect(first_place(tall, &scene, None).rect(tall, &scene)));
    }
}
