//! Plays short sounds that the app makes itself.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

use crate::audio::RATE;

const HEADER: usize = 44;

/// What plays now. Windows reads it all the time until the sound is over, so it has to stay.
static FILE: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// A sound that ends when this is dropped. Only one can play at a time.
pub struct Playing {
    until: Instant,
}

impl Playing {
    /// Begins at once, and does not wait for the end.
    pub fn start(new: Vec<u8>) -> Self {
        let seconds = (new.len() - HEADER) as f32 / (RATE * 2) as f32;
        let mut file = FILE.lock().unwrap();
        silence();
        *file = new;
        unsafe {
            let flags = SND_MEMORY | SND_ASYNC | SND_NODEFAULT;
            let _ = PlaySoundW(PCWSTR(file.as_ptr().cast()), None, flags);
        }
        Self { until: Instant::now() + Duration::from_secs_f32(seconds) }
    }

    pub fn is_over(&self) -> bool {
        Instant::now() >= self.until
    }

    /// Lets it play to its end, even if nobody knows about it any more.
    pub fn leave(self) {
        std::mem::forget(self);
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if !self.is_over() {
            silence();
        }
    }
}

fn silence() {
    unsafe {
        let _ = PlaySoundW(None, None, SND_NODEFAULT);
    }
}

/// A sound with one side as Windows wants to play it, a whole WAV file.
pub fn file(sound: impl IntoIterator<Item = f32>) -> Vec<u8> {
    let whole = |s: f32| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
    let sound: Vec<u8> = sound.into_iter().map(whole).flat_map(i16::to_le_bytes).collect();
    let length = sound.len() as u32;
    let mut file = Vec::with_capacity(HEADER + sound.len());
    file.extend(b"RIFF");
    file.extend((HEADER as u32 - 8 + length).to_le_bytes());
    file.extend(b"WAVEfmt ");
    // The kind of sound, one side, samples and bytes in a second, bytes and bits in a sample.
    file.extend(16u32.to_le_bytes());
    file.extend([1u16, 1].into_iter().flat_map(u16::to_le_bytes));
    file.extend([RATE, RATE * 2].into_iter().flat_map(u32::to_le_bytes));
    file.extend([2u16, 16].into_iter().flat_map(u16::to_le_bytes));
    file.extend(b"data");
    file.extend(length.to_le_bytes());
    file.extend(sound);
    file
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The sound in such a file.
    pub fn read(file: &[u8]) -> Vec<i16> {
        file[HEADER..].as_chunks::<2>().0.iter().map(|&s| i16::from_le_bytes(s)).collect()
    }

    /// What Windows needs to know before it can play something. Playing it here would disturb the
    /// test that looks for programs with sound.
    #[test]
    fn windows_can_read_it() {
        let file = file([0.0, 0.5, -1.0, 9.0]);
        let number = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        assert_eq!([&file[..4], &file[8..16], &file[36..40]], [&b"RIFF"[..], b"WAVEfmt ", b"data"]);
        assert_eq!((number(4), number(40)), (file.len() as u32 - 8, 8));
        assert_eq!(
            [number(16), number(20), number(24), number(28)],
            [16, 0x1_0001, 48_000, 96_000]
        );
        assert_eq!(number(32), 0x10_0002);
        assert_eq!(read(&file), [0, 16383, -32767, 32767]);
    }
}
