//! Draws what the viewer shows once more for clips: always in full size, and without the menus.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui_wgpu::RenderState;
use eframe::{egui, wgpu};

use crate::canvas::{self, Canvas};
use crate::clock::Pace;
use crate::recorder::Feed;

/// How many pictures can be on their way from the graphics card.
const BUFFERS: usize = 4;

pub struct ClipView {
    /// Which session this draws for.
    pub session: u64,
    pace: Pace,
    canvas: Canvas,
    spare: Arc<Mutex<Vec<wgpu::Buffer>>>,
    ready: Sender<(wgpu::Buffer, i64)>,
}

impl ClipView {
    /// Clips of a game in HD have its size. Larger ones are kept at a size that can be shared.
    pub fn size_for(game: egui::Vec2) -> (u32, u32) {
        if game.y > 1080.0 { (2560, 1440) } else { (1920, 1080) }
    }

    pub fn new(gpu: &RenderState, size: (u32, u32), feed: Feed) -> Self {
        let canvas = Canvas::new(gpu, size);
        let buffers = (0..BUFFERS).map(|_| canvas.buffer(&gpu.device));
        let spare = Arc::new(Mutex::new(buffers.collect::<Vec<_>>()));
        let (ready, pictures) = channel::<(wgpu::Buffer, i64)>();
        let (session, returned) = (feed.id, spare.clone());
        // Copying takes a moment, which the window should not have to wait for.
        thread::spawn(move || {
            for (buffer, time) in pictures {
                if let Some(mut frame) = feed.pool.frame(size, time)
                    && canvas::read(&buffer, size, &mut frame.data)
                {
                    feed.picture(frame);
                }
                buffer.unmap();
                returned.lock().unwrap().push(buffer);
            }
        });
        Self { session, pace: Pace::default(), canvas, spare, ready }
    }

    /// Takes a picture of what `draw` draws. `time` is when the game showed it.
    pub fn take(&mut self, gpu: &RenderState, time: i64, draw: impl Fn(&egui::Painter)) {
        // Hands over the pictures that the graphics card has finished.
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        if !self.pace.is_due(time) {
            return;
        }
        let Some(buffer) = self.spare.lock().unwrap().pop() else { return };
        self.pace.take(time);
        // There is no text in what the viewer shows.
        self.canvas.draw(gpu, &buffer, false, draw);
        let (ready, spare, done) = (self.ready.clone(), self.spare.clone(), buffer.clone());
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| match result {
            Ok(()) => drop(ready.send((done, time))),
            Err(_) => spare.lock().unwrap().push(done),
        });
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Color32, Rect, pos2};

    use super::*;
    use crate::clock::SECOND;
    use crate::encoder::nv12_length;
    use crate::gpu::{self, Sheet};

    #[test]
    fn colours_and_places_are_right() {
        let gpu = gpu::tests::gpu();
        let (feed, next) = Feed::for_test();
        // Rows of this length are padded by the graphics card.
        let (width, height) = (648, 360);
        let mut view = ClipView::new(&gpu, (width, height), feed);
        assert_eq!(view.session, 7);
        let sheet = |color: [u8; 4]| {
            let mut sheet = None;
            Sheet::show(&mut sheet, &gpu, (1, 1), false, &color);
            sheet.unwrap().image().0
        };
        // Nintendo's red, as in the test for the card's own pictures.
        let (red, white) = (sheet([230, 0, 18, 255]), sheet([255; 4]));
        let draw = |painter: &egui::Painter| {
            assert_eq!(painter.pixels_per_point(), 1.0);
            let part =
                |left, top, right, bottom| Rect::from_min_max(pos2(left, top), pos2(right, bottom));
            let whole = part(0.0, 0.0, 1.0, 1.0);
            let tint = Color32::WHITE;
            painter.image(red, part(0.0, 0.0, 300.0, 200.0), whole, tint);
            painter.image(white, part(300.0, 0.0, 648.0, 200.0), whole, tint);
        };
        let mut taken = Vec::new();
        for i in 0..5 {
            view.take(&gpu, SECOND + i * SECOND / 60, draw);
            // A second drawing of the same moment is not another picture.
            view.take(&gpu, SECOND + i * SECOND / 60 + 10, draw);
            gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            taken.extend(next());
        }
        let times: Vec<i64> = taken.iter().map(|frame| frame.time).collect();
        assert_eq!(times, [0, 1, 2, 3, 4].map(|i| SECOND + i * SECOND / 60));

        let frame = &taken[4];
        assert_eq!(frame.data.len(), nv12_length(width, height));
        let at = |x: usize, y: usize| {
            let (row, colors) = (width as usize, (width * height) as usize);
            let color = colors + y / 2 * row + x / 2 * 2;
            [frame.data[y * row + x], frame.data[color], frame.data[color + 1]]
        };
        let near = |actual: [u8; 3], expected: [u8; 3]| {
            let close = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 1);
            assert!(close, "got {actual:?}, expected {expected:?}");
        };
        near(at(4, 4), [59, 113, 228]);
        near(at(290, 190), [59, 113, 228]);
        near(at(310, 4), [235, 128, 128]);
        near(at(647, 198), [235, 128, 128]);
        near(at(4, 210), [16, 128, 128]);
        near(at(647, 359), [16, 128, 128]);
    }
}
