//! The camera over the game: a webcam, or a picture another program shares through Spout2.

use std::time::{Duration, Instant};

use eframe::egui::{Rect, TextureId, pos2, vec2};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use serde::{Deserialize, Serialize};

use crate::devices::{Card, SavedCard};
use crate::effects::Effects;
use crate::exhibit::Exhibit;
use crate::gpu::{Screen, Sheet};
use crate::layout::Shape;
use crate::spout::{self, Frame, Receiver, VTUBE_STUDIO};
use crate::video::{self, Problem, Video};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CameraChoice {
    Webcam(SavedCard),
    /// The name of a Spout2 sender.
    Spout(String),
}

impl CameraChoice {
    pub fn vtube_studio() -> Self {
        Self::Spout(VTUBE_STUDIO.into())
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Webcam(card) => &card.name,
            Self::Spout(sender) if sender == VTUBE_STUDIO => "VTube Studio (Spout2)",
            Self::Spout(sender) => sender,
        }
    }

    /// Whether this is the given device.
    pub fn is(&self, device: &Card) -> bool {
        matches!(self, Self::Webcam(webcam) if webcam.link == device.link)
    }

    /// A model only fills part of its picture, so it starts out larger than a webcam.
    pub fn usual_size(&self) -> f32 {
        match self {
            Self::Webcam(_) => 0.25,
            Self::Spout(_) => 0.6,
        }
    }
}

/// A running camera.
pub struct Camera {
    choice: CameraChoice,
    source: Source,
}

enum Source {
    Webcam { video: Video, screen: Box<Screen> },
    Spout { receiver: Receiver, sheet: Option<Sheet>, visible: Visible },
}

impl Camera {
    pub fn start(
        choice: CameraChoice,
        device: &wgpu::Device,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let source = match &choice {
            CameraChoice::Webcam(card) => Source::Webcam {
                video: Video::start(Exhibit::Card, Some(card.clone()), None, wake),
                screen: Box::new(Screen::new(device)),
            },
            CameraChoice::Spout(sender) => Source::Spout {
                receiver: Receiver::start(sender.clone(), wake),
                sheet: None,
                visible: Visible::default(),
            },
        };
        Self { choice, source }
    }

    pub fn choice(&self) -> &CameraChoice {
        &self.choice
    }

    /// Moves the newest picture to the graphics card.
    pub fn refresh(&mut self, gpu: &RenderState) {
        match &mut self.source {
            Source::Webcam { video, screen } => {
                if let Some(picture) = video.take_picture() {
                    screen.show(gpu, &picture, &Effects::default());
                    video.recycle(picture);
                }
            }
            Source::Spout { receiver, sheet, visible } => {
                if let Some(frame) = receiver.take_frame() {
                    let size = (frame.width, frame.height);
                    Sheet::show(sheet, gpu, size, frame.blue_first, &frame.data);
                    visible.update(&frame, Instant::now());
                    receiver.recycle(frame);
                }
            }
        }
    }

    /// What to draw, while there is a picture.
    pub fn view(&self) -> Option<(TextureId, Shape)> {
        match &self.source {
            Source::Webcam { video, screen } => {
                let live = video.status().phase == video::Phase::Live;
                let (id, size) = screen.image().filter(|_| live)?;
                Some((id, Shape { size, visible: WHOLE }))
            }
            Source::Spout { receiver, sheet, visible } => {
                let live = receiver.phase() == spout::Phase::Live;
                let (id, size) = sheet.as_ref().filter(|_| live)?.image();
                Some((id, Shape { size, visible: visible.shown }))
            }
        }
    }

    /// Why there is no picture, and what to do about it.
    pub fn problem(&self) -> Option<String> {
        let name = self.choice.name();
        match &self.source {
            Source::Webcam { video, .. } => match video.status().phase {
                video::Phase::Live | video::Phase::Opening => None,
                video::Phase::Trouble(Problem::InUse) => {
                    Some(format!("Another program is using {name}."))
                }
                video::Phase::Trouble(Problem::NotAllowed) => {
                    Some("Windows is blocking camera access.".into())
                }
                video::Phase::Trouble(_) => Some(format!("No picture from {name}.")),
            },
            Source::Spout { receiver, .. } => match receiver.phase() {
                spout::Phase::Live => None,
                spout::Phase::Waiting if self.choice == CameraChoice::vtube_studio() => Some(
                    "Waiting for VTube Studio. Open it and turn on Spout2 in its settings.".into(),
                ),
                spout::Phase::Waiting => Some(format!("Waiting for {name}.")),
                spout::Phase::Unreadable => Some(format!("Can't read the picture from {name}.")),
            },
        }
    }

    /// Stops the camera and frees its textures.
    pub fn stop(self, gpu: &RenderState) {
        match self.source {
            Source::Webcam { video, screen } => {
                screen.free(gpu);
                // Closing a camera can take a moment, and the game should not wait for it.
                std::thread::spawn(move || drop(video));
            }
            Source::Spout { sheet, .. } => {
                if let Some(sheet) = sheet {
                    sheet.free(gpu);
                }
            }
        }
    }
}

const WHOLE: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

/// Follows which part of a see-through picture has something in it.
///
/// It keeps the largest area of the last few seconds, so a model that sways or blinks does not
/// make its own position jump.
struct Visible {
    shown: Rect,
    now: Option<Rect>,
    before: Option<Rect>,
    turn_at: Option<Instant>,
    last: Option<Instant>,
}

impl Default for Visible {
    fn default() -> Self {
        Self { shown: WHOLE, now: None, before: None, turn_at: None, last: None }
    }
}

impl Visible {
    const REMEMBER: Duration = Duration::from_secs(4);

    fn update(&mut self, frame: &Frame, time: Instant) {
        let Some(area) = filled_area(frame) else { return };
        let turn_at = *self.turn_at.get_or_insert(time + Self::REMEMBER);
        if time >= turn_at {
            self.before = self.now.take();
            self.turn_at = Some(time + Self::REMEMBER);
        }
        let now = self.now.map_or(area, |now| now.union(area));
        self.now = Some(now);
        let goal = self.before.map_or(now, |before| before.union(now));

        // The first picture counts at once. Later changes are followed smoothly.
        let step =
            self.last.map_or(1.0, |last| 1.0 - (-3.0 * (time - last).as_secs_f32().min(0.1)).exp());
        self.last = Some(time);
        self.shown = Rect::from_min_max(
            self.shown.min.lerp(goal.min, step),
            self.shown.max.lerp(goal.max, step),
        );
    }
}

/// The box around everything that is not see-through, or none in an empty picture.
fn filled_area(frame: &Frame) -> Option<Rect> {
    /// Checking every fourth pixel is enough, and leaves the processor alone.
    const STEP: usize = 4;
    let (width, height) = (frame.width as usize, frame.height as usize);
    let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
    for y in (0..height).step_by(STEP) {
        let row = &frame.data[y * width * 4..(y + 1) * width * 4];
        let filled = |x: &usize| row[x * 4 + 3] > 16;
        let Some(first) = (0..width).step_by(STEP).find(filled) else { continue };
        let last = (0..width).step_by(STEP).rev().find(filled).unwrap_or(first);
        (left, right) = (left.min(first), right.max((last + STEP).min(width)));
        (top, bottom) = (top.min(y), bottom.max((y + STEP).min(height)));
    }
    let size = vec2(width as f32, height as f32);
    let corner = |x: usize, y: usize| (vec2(x as f32, y as f32) / size).to_pos2();
    (right > left).then(|| Rect::from_min_max(corner(left, top), corner(right, bottom)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 100 by 100 and empty, except for a box given as left, top, right, bottom.
    fn frame([left, top, right, bottom]: [usize; 4]) -> Frame {
        let mut data = vec![0; 100 * 100 * 4];
        for y in top..bottom {
            for x in left..right {
                data[(y * 100 + x) * 4 + 3] = 255;
            }
        }
        Frame { width: 100, height: 100, data, blue_first: true }
    }

    fn near(actual: Rect, expected: [f32; 4]) {
        let actual = [actual.min.x, actual.min.y, actual.max.x, actual.max.y];
        let close = actual.iter().zip(expected).all(|(a, e)| (a - e).abs() < 0.02);
        assert!(close, "got {actual:?}, expected {expected:?}");
    }

    #[test]
    fn finds_the_model_in_its_picture() {
        near(filled_area(&frame([40, 20, 60, 100])).unwrap(), [0.4, 0.2, 0.6, 1.0]);
        assert_eq!(filled_area(&frame([0, 0, 0, 0])), None);
    }

    #[test]
    fn a_wave_moves_the_model_smoothly_and_not_for_long() {
        let (still, waving) = (frame([40, 20, 60, 100]), frame([40, 20, 80, 100]));
        let start = Instant::now();
        let at = |frames: u32| start + Duration::from_millis(16) * frames;
        let mut visible = Visible::default();
        visible.update(&still, at(0));
        near(visible.shown, [0.4, 0.2, 0.6, 1.0]);

        visible.update(&waving, at(1));
        assert!(visible.shown.max.x < 0.63, "it must not jump");
        (2..200).for_each(|i| visible.update(&waving, at(i)));
        near(visible.shown, [0.4, 0.2, 0.8, 1.0]);
        // Long after the wave it is back.
        (200..1200).for_each(|i| visible.update(&still, at(i)));
        near(visible.shown, [0.4, 0.2, 0.6, 1.0]);
    }
}
