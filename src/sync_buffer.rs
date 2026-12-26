//! Holds sound between the card and the speakers, and keeps the delay short.
//!
//! The card and the speakers run on separate clocks, so sound slowly piles up or runs out.
//! Instead of letting the delay grow, this skips a few milliseconds with a crossfade.

use std::collections::VecDeque;

type Frame = [f32; 2];

pub struct SyncBuffer {
    frames: VecDeque<Frame>,
    target: usize,
    slack: usize,
    max: usize,
    fade: usize,
    window: usize,
    window_left: usize,
    window_min: usize,
    filling: bool,
    fade_in_left: usize,
    pub skips: u32,
    pub dropouts: u32,
}

impl SyncBuffer {
    pub fn new(rate: u32) -> Self {
        let ms = |ms: u32| (rate * ms / 1000) as usize;
        Self {
            frames: VecDeque::with_capacity(ms(200)),
            target: ms(15),
            slack: ms(10),
            max: ms(80),
            fade: ms(5),
            window: ms(2000),
            window_left: ms(2000),
            window_min: usize::MAX,
            filling: true,
            fade_in_left: 0,
            skips: 0,
            dropouts: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Forgets everything held, for example after the speakers changed.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.filling = true;
    }

    /// Adds interleaved stereo sound from the card.
    pub fn push(&mut self, samples: &[f32]) {
        self.frames.extend(samples.as_chunks::<2>().0);
        if self.frames.len() > self.max {
            self.skip(self.frames.len() - self.target);
        }
    }

    /// Fills `out` with interleaved stereo sound for the speakers, or silence if there is none.
    pub fn pop(&mut self, out: &mut [f32]) {
        let out = out.as_chunks_mut::<2>().0;
        if self.filling {
            if self.frames.len() < self.target + out.len() {
                out.fill([0.0; 2]);
                return;
            }
            self.filling = false;
            self.fade_in_left = self.fade;
            self.restart_window();
        }

        for slot in out.iter_mut() {
            let Some(mut frame) = self.frames.pop_front() else {
                *slot = [0.0; 2];
                if !self.filling {
                    self.filling = true;
                    self.dropouts += 1;
                }
                continue;
            };
            if self.fade_in_left > 0 {
                let gain = 1.0 - self.fade_in_left as f32 / self.fade as f32;
                frame = frame.map(|s| s * gain);
                self.fade_in_left -= 1;
            }
            *slot = frame;
        }
        if self.filling {
            return;
        }

        // Sound that never got used over a whole window is pure delay, so drop it.
        self.window_min = self.window_min.min(self.frames.len());
        self.window_left = self.window_left.saturating_sub(out.len());
        if self.window_left == 0 {
            if self.window_min > self.target + self.slack {
                self.skip(self.window_min - self.target);
            }
            self.restart_window();
        }
    }

    fn restart_window(&mut self) {
        self.window_left = self.window;
        self.window_min = usize::MAX;
    }

    /// Drops the oldest `count` frames, blending across the cut so it does not click.
    fn skip(&mut self, count: usize) {
        let fade = self.fade.min(self.frames.len() - count).min(count);
        for i in 0..fade {
            let t = (i + 1) as f32 / (fade + 1) as f32;
            let old = self.frames[i];
            let new = &mut self.frames[count + i];
            for (n, o) in new.iter_mut().zip(old) {
                *n = o * (1.0 - t) + *n * t;
            }
        }
        self.frames.drain(..count);
        self.skips += 1;
        self.restart_window();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const MS: usize = 48;

    fn sound(ms: usize) -> Vec<f32> {
        vec![0.5; ms * MS * 2]
    }

    fn play(buffer: &mut SyncBuffer, ms: usize) -> Vec<f32> {
        let mut out = vec![9.0; ms * MS * 2];
        buffer.pop(&mut out);
        out
    }

    #[test]
    fn stays_silent_until_enough_sound_has_arrived() {
        let mut buffer = SyncBuffer::new(RATE);
        buffer.push(&sound(10));
        assert!(play(&mut buffer, 10).iter().all(|s| *s == 0.0));
        buffer.push(&sound(20));
        assert!(play(&mut buffer, 10).iter().any(|s| *s > 0.4));
    }

    #[test]
    fn steady_sound_is_never_cut() {
        let mut buffer = SyncBuffer::new(RATE);
        buffer.push(&sound(20));
        for _ in 0..2000 {
            buffer.push(&sound(10));
            play(&mut buffer, 10);
        }
        assert_eq!((buffer.skips, buffer.dropouts), (0, 0));
    }

    /// The OBS failure this app exists to avoid: delay creeping up to a second over hours.
    #[test]
    fn delay_stays_short_for_hours_when_the_card_runs_fast() {
        let mut buffer = SyncBuffer::new(RATE);
        let mut longest = 0;
        for i in 0..720_000 {
            buffer.push(&sound(10));
            if i % 50 == 0 {
                buffer.push(&[0.5, 0.5]); // 0.02% fast, a typical cheap clock
            }
            play(&mut buffer, 10);
            longest = longest.max(buffer.len());
        }
        assert!(longest <= 40 * MS, "delay reached {} ms", longest / MS);
        assert_eq!(buffer.dropouts, 0);
        assert!(buffer.skips > 0);
    }

    #[test]
    fn a_sudden_backlog_is_dropped_at_once() {
        let mut buffer = SyncBuffer::new(RATE);
        buffer.push(&sound(500));
        assert!(buffer.len() <= 15 * MS);
        assert_eq!(buffer.skips, 1);
    }

    #[test]
    fn running_dry_gives_silence_then_recovers() {
        let mut buffer = SyncBuffer::new(RATE);
        buffer.push(&sound(30));
        play(&mut buffer, 10);
        let out = play(&mut buffer, 40);
        assert_eq!(*out.last().unwrap(), 0.0);
        assert_eq!(buffer.dropouts, 1);
        buffer.push(&sound(40));
        assert!(play(&mut buffer, 10).iter().any(|s| *s > 0.4));
    }

    #[test]
    fn skipping_does_not_click() {
        let mut buffer = SyncBuffer::new(RATE);
        let ramp: Vec<f32> =
            (0..100 * MS).flat_map(|i| [(i as f32 * 0.002).sin() * 0.5; 2]).collect();
        buffer.push(&ramp);
        assert_eq!(buffer.skips, 1);
        let kept: Vec<f32> = buffer.frames.iter().map(|f| f[0]).collect();
        let jump = kept.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.02, "largest jump was {jump}");
    }
}
