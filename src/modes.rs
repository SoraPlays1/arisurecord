//! Picture modes a card offers, and which one to use.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PixelFormat {
    Yuy2,
    Nv12,
    Mjpeg,
    /// Anything else. Windows converts it to NV12 for us.
    Other,
}

impl PixelFormat {
    fn is_raw(self) -> bool {
        matches!(self, Self::Yuy2 | Self::Nv12)
    }

    /// Lower is better: YUY2 keeps the most colour detail, MJPEG costs a decode.
    fn rank(self) -> u8 {
        match self {
            Self::Yuy2 => 0,
            Self::Nv12 => 1,
            Self::Mjpeg => 2,
            Self::Other => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub format: PixelFormat,
}

impl Mode {
    pub fn fps(&self) -> f64 {
        f64::from(self.fps_num) / f64::from(self.fps_den.max(1))
    }

    pub fn label(&self) -> String {
        let compressed = if self.format == PixelFormat::Mjpeg { " (compressed)" } else { "" };
        format!("{} × {}, {:.0} fps{compressed}", self.width, self.height, self.fps())
    }

    /// A size that consoles and PCs really output. Other sizes mean the card is rescaling.
    fn is_standard(&self) -> bool {
        matches!(self.height, 720 | 1080 | 1440 | 2160) && self.width * 9 == self.height * 16
    }

    fn is_smooth(&self) -> bool {
        self.fps() > 58.0
    }

    fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// The mode to start in: the sharpest widescreen picture at 60 fps, uncompressed if possible.
///
/// Compressed modes win only when the card cannot send 1080p60 uncompressed, as on USB 2 cards.
pub fn best_mode(modes: &[Mode]) -> Option<Mode> {
    let smooth: Vec<Mode> =
        modes.iter().copied().filter(|m| m.is_standard() && m.is_smooth()).collect();
    let pick = |accept: &dyn Fn(&Mode) -> bool| {
        smooth.iter().copied().filter(|m| accept(m)).min_by(|a, b| {
            (b.height.cmp(&a.height))
                .then(a.fps().total_cmp(&b.fps()))
                .then(a.format.rank().cmp(&b.format.rank()))
        })
    };
    pick(&|m| m.format.is_raw() && m.height >= 1080)
        .or_else(|| pick(&|m| m.height == 1080))
        .or_else(|| pick(&|_| true))
        .or_else(|| {
            modes.iter().copied().max_by(|a, b| {
                (a.area() as f64 * a.fps())
                    .total_cmp(&(b.area() as f64 * b.fps()))
                    .then(b.format.rank().cmp(&a.format.rank()))
            })
        })
}

/// Modes worth showing in the menu: one row per size and speed, sharpest first.
pub fn menu_modes(modes: &[Mode]) -> Vec<Mode> {
    let key = |m: &Mode| (m.area(), m.width, m.fps().round() as u32);
    let mut rows: Vec<Mode> = modes.iter().copied().filter(|m| m.fps() >= 15.0).collect();
    rows.sort_by(|a, b| key(b).cmp(&key(a)).then(a.format.rank().cmp(&b.format.rank())));
    rows.dedup_by_key(|m| key(m));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(width: u32, height: u32, fps: u32, format: PixelFormat) -> Mode {
        Mode { width, height, fps_num: fps, fps_den: 1, format }
    }

    #[test]
    fn usb3_card_starts_in_uncompressed_1080p60() {
        // Taken from the real list of a MacroSilicon USB 3 card, which also offers odd sizes.
        let modes = [
            mode(3840, 2160, 18, PixelFormat::Yuy2),
            mode(2560, 1440, 25, PixelFormat::Yuy2),
            mode(2048, 1152, 60, PixelFormat::Nv12),
            mode(1920, 1200, 60, PixelFormat::Nv12),
            mode(1920, 1080, 60, PixelFormat::Mjpeg),
            mode(1920, 1080, 60, PixelFormat::Nv12),
            mode(1920, 1080, 60, PixelFormat::Yuy2),
            mode(1280, 720, 60, PixelFormat::Yuy2),
        ];
        // 2048x1152 is widescreen too, but no console outputs it, so the card would be rescaling.
        assert_eq!(best_mode(&modes), Some(mode(1920, 1080, 60, PixelFormat::Yuy2)));
    }

    #[test]
    fn usb2_card_uses_compressed_1080p60_over_raw_720p() {
        let modes = [
            mode(1920, 1080, 5, PixelFormat::Yuy2),
            mode(1280, 720, 60, PixelFormat::Yuy2),
            mode(1920, 1080, 60, PixelFormat::Mjpeg),
        ];
        assert_eq!(best_mode(&modes), Some(mode(1920, 1080, 60, PixelFormat::Mjpeg)));
    }

    #[test]
    fn high_end_card_starts_in_4k60_not_1080p240() {
        let modes =
            [mode(1920, 1080, 240, PixelFormat::Nv12), mode(3840, 2160, 60, PixelFormat::Nv12)];
        assert_eq!(best_mode(&modes), Some(mode(3840, 2160, 60, PixelFormat::Nv12)));
    }

    #[test]
    fn ntsc_rate_counts_as_60() {
        let ntsc =
            Mode { fps_num: 60000, fps_den: 1001, ..mode(1920, 1080, 60, PixelFormat::Nv12) };
        assert_eq!(best_mode(&[mode(1920, 1080, 30, PixelFormat::Nv12), ntsc]), Some(ntsc));
    }

    #[test]
    fn slow_card_still_gets_a_mode_and_empty_list_does_not() {
        let slow = mode(1920, 1080, 30, PixelFormat::Yuy2);
        assert_eq!(best_mode(&[mode(640, 480, 30, PixelFormat::Yuy2), slow]), Some(slow));
        assert_eq!(best_mode(&[]), None);
    }

    #[test]
    fn menu_shows_each_size_and_speed_once_sharpest_first() {
        let modes = [
            mode(1280, 720, 60, PixelFormat::Mjpeg),
            mode(1920, 1080, 60, PixelFormat::Mjpeg),
            mode(1920, 1080, 60, PixelFormat::Yuy2),
            mode(1920, 1080, 10, PixelFormat::Yuy2),
            mode(3840, 2160, 18, PixelFormat::Nv12),
        ];
        assert_eq!(
            menu_modes(&modes),
            [
                mode(3840, 2160, 18, PixelFormat::Nv12),
                mode(1920, 1080, 60, PixelFormat::Yuy2),
                mode(1280, 720, 60, PixelFormat::Mjpeg),
            ]
        );
    }
}
