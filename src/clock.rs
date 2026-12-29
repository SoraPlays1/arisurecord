//! The clock that Windows stamps captured pictures and sound with.

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// Times are in units of 100 ns, as Windows counts them.
pub const SECOND: i64 = 10_000_000;

pub fn now() -> i64 {
    let (mut count, mut each_second) = (0, 0);
    unsafe {
        // Neither can fail on any Windows since XP.
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut each_second);
    }
    (i128::from(count) * i128::from(SECOND) / i128::from(each_second.max(1))) as i64
}

/// Limits how many pictures are taken, for sources that send more than a video needs.
pub struct Pace {
    due: i64,
    every: i64,
}

impl Default for Pace {
    fn default() -> Self {
        Self::new(60)
    }
}

impl Pace {
    pub fn new(fps: u32) -> Self {
        // Slightly more often, so that nothing is lost of a source that runs a little fast.
        Self { due: 0, every: SECOND * 60 / 61 / i64::from(fps) }
    }

    pub fn is_due(&self, time: i64) -> bool {
        time >= self.due
    }

    /// Counts a picture that was taken at `time`.
    pub fn take(&mut self, time: i64) {
        // After a break this starts afresh. Half a step leaves room for a picture that comes early.
        self.due = (self.due + self.every).max(time + self.every / 2);
    }

    /// When the next picture is wanted.
    pub fn due(&self) -> i64 {
        self.due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts how many pictures are taken in ten seconds from a source with this speed.
    fn taken(fps: f64, uneven: i64) -> usize {
        let mut pace = Pace::default();
        (0..(fps * 10.0) as i64)
            .filter(|i| {
                let time = SECOND * 50 + (*i as f64 / fps * SECOND as f64) as i64;
                let time = time + (i * 7 % 5 - 2) * uneven / 2;
                let due = pace.is_due(time);
                if due {
                    pace.take(time);
                }
                due
            })
            .count()
    }

    #[test]
    fn every_picture_of_a_console_is_kept() {
        for fps in [30.0, 50.0, 59.94, 60.0, 60.2] {
            assert_eq!(taken(fps, 0), (fps * 10.0) as usize, "{fps}");
            // Pictures arrive a few milliseconds early or late.
            assert_eq!(taken(fps, SECOND * 3 / 1000), (fps * 10.0) as usize, "{fps} uneven");
        }
    }

    #[test]
    fn fast_screens_are_slowed_down() {
        for fps in [120.0, 144.0, 165.0, 240.0] {
            let taken = taken(fps, 0);
            assert!((590..=620).contains(&taken), "{taken} at {fps}");
        }
    }
}
