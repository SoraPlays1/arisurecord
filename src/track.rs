//! Keeps recorded sound in step with recorded pictures.
//!
//! Sound arrives in small pieces, each with the time it was heard. The sound device's clock and the
//! PC's clock never run at quite the same speed, and a PC that is silent sends nothing at all. A
//! track turns that into one unbroken line of sound in which every moment has its place.

use std::collections::VecDeque;

use crate::audio::RATE;
use crate::clock::SECOND;

/// Left and right.
pub type Frame = [i16; 2];

/// Pieces arrive this unevenly without anything being wrong.
const JITTER: i64 = RATE as i64 * 3 / 1000;
/// Further off than this, sound is missing or doubled rather than drifting.
const BREAK: i64 = RATE as i64 * 40 / 1000;

#[derive(Default)]
pub struct Track {
    /// When frame 0 was heard. Frames are counted from there.
    origin: Option<i64>,
    frames: VecDeque<Frame>,
    /// The number of the first frame that is still here.
    first: i64,
    /// Whether the newest frame was really heard, rather than filled in.
    heard: bool,
}

impl Track {
    /// The number of the frame that is heard at `time`, once there is any sound.
    pub fn frame_at(&self, time: i64) -> Option<i64> {
        Some((time - self.origin?) * i64::from(RATE) / SECOND)
    }

    /// The number of the frame that comes next.
    pub fn end(&self) -> i64 {
        self.first + self.frames.len() as i64
    }

    /// Adds interleaved stereo sound whose first frame was heard at `time`.
    pub fn push(&mut self, time: i64, sound: &[f32]) {
        self.origin.get_or_insert(time);
        let mut sound = sound.as_chunks::<2>().0;
        let late = self.frame_at(time).unwrap_or_default() - self.end();
        // After silence nobody hears a jump, so the sound goes exactly where it belongs.
        let allowed = if self.heard { BREAK } else { 0 };
        if late > allowed {
            self.silence(late);
        } else if late < -allowed {
            sound = &sound[(-late as usize).min(sound.len())..];
        } else if late > JITTER
            && let Some(&last) = self.frames.back()
        {
            // One frame more or less in each piece cannot be heard, and it makes up for the clocks.
            self.frames.push_back(last);
        } else if late < -JITTER {
            sound = sound.get(1..).unwrap_or_default();
        }
        self.heard |= !sound.is_empty();
        let whole = |s: f32| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        self.frames.extend(sound.iter().map(|frame| frame.map(whole)));
    }

    /// Fills up with silence when nothing has been heard until `time`.
    pub fn silent_until(&mut self, time: i64) {
        self.origin.get_or_insert(time);
        let missing = self.frame_at(time).unwrap_or_default() - self.end();
        if missing > BREAK {
            self.silence(missing);
        }
    }

    fn silence(&mut self, frames: i64) {
        self.frames.extend(std::iter::repeat_n([0; 2], frames as usize));
        self.heard = false;
    }

    /// The frame with this number. Those that are not here are silent.
    fn frame(&self, number: i64) -> Frame {
        let at = usize::try_from(number - self.first).ok();
        at.and_then(|at| self.frames.get(at)).copied().unwrap_or_default()
    }

    pub fn forget_before(&mut self, time: i64) {
        let old = self.frame_at(time).unwrap_or_default() - self.first;
        let old = old.clamp(0, self.frames.len() as i64);
        self.frames.drain(..old as usize);
        self.first += old;
    }
}

/// Everything a clip lets people hear: what it shows, with the person's voice on top.
///
/// Both tracks count their frames from the same moment, so a number means the same time in both.
#[derive(Default)]
pub struct Mix {
    subject: Track,
    voice: Track,
}

impl Mix {
    /// Adds sound of what the clip shows.
    pub fn push(&mut self, time: i64, sound: &[f32]) {
        self.begin(time);
        self.subject.push(time, sound);
    }

    /// Adds what the microphone heard.
    pub fn push_voice(&mut self, time: i64, sound: &[f32]) {
        self.begin(time);
        self.voice.push(time, sound);
    }

    fn begin(&mut self, time: i64) {
        self.subject.origin.get_or_insert(time);
        self.voice.origin.get_or_insert(time);
    }

    pub fn frame_at(&self, time: i64) -> Option<i64> {
        self.subject.frame_at(time)
    }

    /// The number of the first frame that is not complete yet.
    pub fn end(&self) -> i64 {
        self.subject.end().min(self.voice.end())
    }

    pub fn silent_until(&mut self, time: i64) {
        self.begin(time);
        self.subject.silent_until(time);
        self.voice.silent_until(time);
    }

    /// The frames from number `from` up to `to`, interleaved. Those that are not here are silent.
    pub fn read(&self, from: i64, to: i64) -> Vec<i16> {
        (from..to)
            .flat_map(|number| {
                let (subject, voice) = (self.subject.frame(number), self.voice.frame(number));
                [0, 1].map(|side| subject[side].saturating_add(voice[side]))
            })
            .collect()
    }

    pub fn forget_before(&mut self, time: i64) {
        self.subject.forget_before(time);
        self.voice.forget_before(time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIECE: usize = 480;
    const MS: i64 = SECOND / 1000;

    fn piece(value: f32) -> Vec<f32> {
        vec![value; PIECE * 2]
    }

    impl Track {
        fn read(&self, from: i64, to: i64) -> Vec<i16> {
            (from..to).flat_map(|number| self.frame(number)).collect()
        }
    }

    #[test]
    fn voice_and_game_stay_together() {
        let mut mix = Mix::default();
        // The voice is a little ahead, starts later, and is louder than fits on top of the game.
        for i in 0..100 {
            mix.push(i * 10 * MS, &piece(0.5));
            if i >= 30 {
                mix.push_voice(i * 10 * MS + 3 * MS, &piece(if i < 60 { 0.25 } else { 0.9 }));
            }
        }
        let heard = |ms: i64| mix.read(ms * 48, ms * 48 + 1)[0];
        assert_eq!([heard(100), heard(302)], [16384; 2]);
        assert_eq!([heard(304), heard(602)], [16384 + 8192; 2]);
        assert_eq!(heard(700), i16::MAX);
        assert_eq!(mix.end(), 48_000);
        // What is not complete yet waits, until it is certain that the microphone is silent.
        for i in 100..150 {
            mix.push(i * 10 * MS, &piece(0.5));
        }
        assert_eq!(mix.end(), 1003 * 48);
        mix.silent_until(1400 * MS);
        assert_eq!(mix.end(), 1400 * 48);
        assert_eq!(mix.read(1200 * 48, 1200 * 48 + 1), [16384; 2]);
        mix.forget_before(1000 * MS);
        assert_eq!(mix.read(1200 * 48, 1200 * 48 + 1), [16384; 2]);
    }

    #[test]
    fn uneven_arrival_changes_nothing() {
        let mut track = Track::default();
        for i in 0..100 {
            track.push(5 * SECOND + i * 10 * MS + (i % 3 - 1) * MS, &piece(0.5));
        }
        // The first piece is the only one that sets the time.
        assert_eq!(track.end(), 100 * PIECE as i64);
        assert!(track.read(0, track.end()).iter().all(|&s| s == 16384));
    }

    #[test]
    fn different_clocks_stay_together() {
        // A device that runs 0.05% fast or slow is a bad one. In ten minutes that is 0.3 seconds.
        for speed in [0.9995, 1.0005] {
            let mut track = Track::default();
            let mut worst = 0;
            for i in 0..60_000 {
                let time = (f64::from(i) * 10.0 * MS as f64 * speed) as i64;
                track.push(time, &piece(0.1));
                let off = track.frame_at(time).unwrap() + PIECE as i64 - track.end();
                worst = worst.max(off.abs());
            }
            assert!(worst <= JITTER + 2, "{worst} frames off at {speed}");
            // Nothing was silenced on the way.
            assert!(track.frames.iter().all(|frame| frame[0] != 0));
        }
    }

    #[test]
    fn gaps_become_silence_of_the_same_length() {
        let mut track = Track::default();
        track.push(0, &piece(1.0));
        track.silent_until(500 * MS);
        assert_eq!(track.end(), 24_000);
        // Sound from before that moment came too late, so only its end still fits.
        track.push(495 * MS, &piece(1.0));
        track.push(1000 * MS, &piece(1.0));
        let second = track.read(24_480, 48_000);
        assert!(second.iter().all(|&s| s == 0));
        assert_eq!(track.read(48_000, 48_001), [i16::MAX; 2]);
        assert_eq!(track.end(), 48_480);
    }

    #[test]
    fn doubled_sound_is_left_out() {
        let mut track = Track::default();
        for i in 0..20 {
            track.push(i * 10 * MS, &piece(0.2));
        }
        track.push(100 * MS, &piece(0.9));
        assert_eq!(track.end(), 20 * PIECE as i64);
        assert!(track.read(0, track.end()).iter().all(|&s| s < 10_000));
    }

    #[test]
    fn old_sound_can_go_without_moving_the_rest() {
        let mut track = Track::default();
        for i in 0..100u8 {
            track.push(i64::from(i) * 10 * MS, &piece(f32::from(i) / 100.0));
        }
        let before = track.read(40_000, 40_010);
        track.forget_before(500 * MS);
        assert_eq!(track.read(40_000, 40_010), before);
        assert_eq!(track.end(), 48_000);
        assert_eq!(track.read(0, 2), [0; 4]);
        assert_eq!(track.frames.len(), 24_000);
    }
}
