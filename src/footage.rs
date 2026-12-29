//! Reads video and sound files: any moment of them, as fast as they are needed.

use std::collections::VecDeque;
use std::path::Path;

use eframe::egui::{Color32, ColorImage};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HSTRING, Result};

use crate::audio::RATE;
use crate::clock::SECOND;
use crate::video::{Color, Layout, Picture};

/// Left and right.
pub type Frame = [f32; 2];

/// Going further ahead than this is quicker by jumping than by reading everything in between.
const JUMP: i64 = 2 * SECOND;
/// Sound needs a short run-up after a jump, or it begins with a crackle.
const RUN_UP: i64 = RATE as i64 / 20;
/// A gap in the sound that is shorter than this is only an uneven time.
const GAP: i64 = RATE as i64 / 25;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const SOUND: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

/// What a file has to offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub length: i64,
    /// The size of its pictures, if it has any.
    pub size: Option<(u32, u32)>,
    pub has_sound: bool,
}

/// Looks at a file. Needs Media Foundation, like everything here.
pub fn facts(path: &Path) -> Result<Facts> {
    unsafe {
        let reader = open(path)?;
        let length = length(&reader)?;
        let has_sound = reader.GetNativeMediaType(SOUND, 0).is_ok();
        let size = reader.GetNativeMediaType(VIDEO, 0).ok().and_then(|kind| visible(&kind));
        Ok(Facts { length, size, has_sound })
    }
}

fn open(path: &Path) -> Result<IMFSourceReader> {
    unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path), None) }
}

/// Opens a file for only one of its streams, which comes out as `output`.
fn open_stream(path: &Path, stream: u32, output: &IMFMediaType) -> Result<IMFSourceReader> {
    unsafe {
        let reader = open(path)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(stream, true)?;
        reader.SetCurrentMediaType(stream, None, output)?;
        Ok(reader)
    }
}

fn length(reader: &IMFSourceReader) -> Result<i64> {
    let source = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
    let length = unsafe { reader.GetPresentationAttribute(source, &MF_PD_DURATION)? };
    Ok(i64::try_from(&length).unwrap_or(0))
}

/// Goes to a time, which must not be after the end.
fn jump(reader: &IMFSourceReader, time: i64) -> Result<()> {
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(time.max(0))) }
}

/// What comes next in a stream.
struct Next {
    sample: Option<(i64, IMFSample)>,
    /// The samples from here on are different from those before.
    changed: bool,
    ended: bool,
}

fn next(reader: &IMFSourceReader, stream: u32) -> Result<Next> {
    let (mut flags, mut time, mut sample) = (0, 0, None);
    unsafe {
        let (flags, time) = (Some(&raw mut flags), Some(&raw mut time));
        reader.ReadSample(stream, 0, None, flags, time, Some(&mut sample))?;
    }
    let has = |flag: MF_SOURCE_READER_FLAG| flags & flag.0 as u32 != 0;
    Ok(Next {
        sample: sample.map(|sample| (time, sample)),
        changed: has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED),
        ended: has(MF_SOURCE_READERF_ENDOFSTREAM) || has(MF_SOURCE_READERF_ERROR),
    })
}

/// The bytes of a sample, for as long as `look` takes.
fn with_bytes<T>(sample: &IMFSample, look: impl FnOnce(&[u8]) -> T) -> Result<T> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut start, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut start, None, Some(&mut length))?;
        let result = look(std::slice::from_raw_parts(start, length as usize));
        buffer.Unlock()?;
        Ok(result)
    }
}

fn frame_size(kind: &IMFMediaType) -> Option<(u32, u32)> {
    let size = unsafe { kind.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    Some(((size >> 32) as u32, size as u32))
}

/// The part of the pictures that is meant to be seen. H.264 always has a multiple of 16 rows.
fn visible(kind: &IMFMediaType) -> Option<(u32, u32)> {
    let mut area = MFVideoArea::default();
    let size = size_of::<MFVideoArea>();
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size) };
    let found = unsafe { kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) };
    let whole = frame_size(kind)?;
    match found {
        Ok(()) if area.Area.cx > 0 && area.Area.cy > 0 => {
            Some(((area.Area.cx as u32).min(whole.0), (area.Area.cy as u32).min(whole.1)))
        }
        _ => Some(whole),
    }
}

/// Shows the picture of any moment in a file.
pub struct PictureReader {
    reader: IMFSourceReader,
    length: i64,
    size: (u32, u32),
    /// How many bytes a row takes, with what is not meant to be seen.
    stride: u32,
    color: Color,
    shown: Option<(i64, IMFSample)>,
    next: Option<(i64, IMFSample)>,
    ended: bool,
}

// SAFETY: Media Foundation's objects may be used from any thread that has joined the
// multithreaded apartment, which every thread that reads files does.
unsafe impl Send for PictureReader {}

impl PictureReader {
    pub fn open(path: &Path) -> Result<Self> {
        let output = unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            kind
        };
        let reader = open_stream(path, VIDEO, &output)?;
        let mut this = Self {
            length: length(&reader)?,
            reader,
            size: (0, 0),
            stride: 0,
            color: Color { bt709: true, full_range: false },
            shown: None,
            next: None,
            ended: false,
        };
        this.read_format()?;
        Ok(this)
    }

    fn read_format(&mut self) -> Result<()> {
        unsafe {
            let kind = self.reader.GetCurrentMediaType(VIDEO)?;
            let size = visible(&kind).ok_or(MF_E_INVALIDMEDIATYPE)?;
            // NV12 has one colour for two pixels in each direction.
            self.size = (size.0 & !1, size.1 & !1);
            let whole = frame_size(&kind).map_or(size.0, |(width, _)| width);
            self.stride = kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(whole).max(whole);
            let matrix = kind.GetUINT32(&MF_MT_YUV_MATRIX).unwrap_or(0) as i32;
            let range = kind.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).unwrap_or(0) as i32;
            self.color = Color {
                // Files that do not say it follow the custom for their size.
                bt709: match matrix {
                    _ if matrix == MFVideoTransferMatrix_BT601.0 => false,
                    _ if matrix == MFVideoTransferMatrix_BT709.0 => true,
                    _ => size.1 >= 720,
                },
                full_range: MFNominalRange(range) == MFNominalRange_0_255,
            };
        }
        Ok(())
    }

    fn read(&mut self) -> Result<()> {
        while self.next.is_none() && !self.ended {
            let next = next(&self.reader, VIDEO)?;
            if next.changed {
                self.read_format()?;
            }
            (self.next, self.ended) = (next.sample, next.ended);
        }
        Ok(())
    }

    /// Goes to the picture that is shown at `time`. Returns whether it is another one than before.
    pub fn go_to(&mut self, time: i64) -> Result<bool> {
        // After the end, the last picture stays.
        let time = time.min(self.length - 1);
        let newest = self.next.as_ref().or(self.shown.as_ref()).map_or(i64::MIN, |(at, _)| *at);
        let is_before = self.shown.as_ref().is_none_or(|(shown, _)| time < *shown);
        let mut changed = false;
        if is_before || (time > newest.saturating_add(JUMP) && !self.ended) {
            // Before the first picture there is nothing else to find.
            if self.shown.is_some() || time > 0 {
                jump(&self.reader, time)?;
                (self.shown, self.next, self.ended) = (None, None, false);
            }
        }
        loop {
            self.read()?;
            match &self.next {
                Some((next, _)) if *next <= time || self.shown.is_none() => {
                    self.shown = self.next.take();
                    changed = true;
                }
                _ => return Ok(changed),
            }
        }
    }

    /// Goes to the nearest picture before `time` that stands alone, which takes the least work.
    pub fn go_near(&mut self, time: i64) -> Result<()> {
        jump(&self.reader, time.min(self.length - 1))?;
        (self.shown, self.next, self.ended) = (None, None, false);
        self.read()?;
        self.shown = self.next.take();
        Ok(())
    }

    /// The picture this is at.
    pub fn picture(&self) -> Option<Picture> {
        let (_, sample) = self.shown.as_ref()?;
        let ((width, height), stride) = (self.size, self.stride as usize);
        let data = with_bytes(sample, |bytes| {
            // The colours begin after all rows, also those that are not meant to be seen.
            let rows = bytes.len() / stride * 2 / 3;
            let plane = |from: usize, rows: u32| {
                bytes.get(from..).unwrap_or_default().chunks(stride).take(rows as usize)
            };
            let mut data = Vec::with_capacity((width * height * 3 / 2) as usize);
            for row in plane(0, height).chain(plane(rows * stride, height / 2)) {
                data.extend_from_slice(row.get(..width as usize)?);
            }
            Some(data)
        });
        let data = data.ok()??;
        let is_whole = data.len() == (width * height * 3 / 2) as usize;
        let (layout, color, arrived) = (Layout::Nv12, self.color, std::time::Instant::now());
        is_whole.then_some(Picture { width, height, layout, color, data, arrived })
    }
}

/// A small copy of a picture, at most `width` wide.
pub fn shrink(picture: &Picture, width: usize) -> ColorImage {
    let (from_width, from_height) = (picture.width as usize, picture.height as usize);
    let width = width.min(from_width).max(1);
    let height = (from_height * width / from_width).max(1);
    let colors = from_width * from_height;
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            // Four spots of each part are enough for something this small.
            let mut sum = [0.0f32; 3];
            for (dx, dy) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
                let sx = ((x * 4 + dx) * from_width / (width * 4)).min(from_width - 1);
                let sy = ((y * 4 + dy) * from_height / (height * 4)).min(from_height - 1);
                let color = colors + sy / 2 * from_width + sx / 2 * 2;
                for (sum, at) in sum.iter_mut().zip([sy * from_width + sx, color, color + 1]) {
                    *sum += f32::from(picture.data.get(at).copied().unwrap_or(128)) / 4.0;
                }
            }
            let (light, u, v) = if picture.color.full_range {
                (sum[0], sum[1] - 128.0, sum[2] - 128.0)
            } else {
                let color = |value: f32| (value - 128.0) * 255.0 / 224.0;
                ((sum[0] - 16.0) * 255.0 / 219.0, color(sum[1]), color(sum[2]))
            };
            let [r, g, b] = if picture.color.bt709 {
                [light + 1.5748 * v, light - 0.1873 * u - 0.4681 * v, light + 1.8556 * u]
            } else {
                [light + 1.402 * v, light - 0.3441 * u - 0.7141 * v, light + 1.772 * u]
            }
            .map(|value| value.round().clamp(0.0, 255.0) as u8);
            pixels.push(Color32::from_rgb(r, g, b));
        }
    }
    ColorImage::new([width, height], pixels)
}

/// Gives the sound of any moment in a file, in stereo at 48 kHz.
pub struct SoundReader {
    reader: IMFSourceReader,
    length: i64,
    waiting: VecDeque<Frame>,
    /// The number of the first frame that is waiting, counted from the beginning of the file.
    first: i64,
    ended: bool,
}

// SAFETY: see `PictureReader`.
unsafe impl Send for SoundReader {}

impl SoundReader {
    pub fn open(path: &Path) -> Result<Self> {
        let output = unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
            kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
            kind.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8)?;
            kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 8)?;
            kind
        };
        let reader = open_stream(path, SOUND, &output)?;
        Ok(Self {
            length: length(&reader)?,
            reader,
            waiting: VecDeque::new(),
            first: 0,
            ended: false,
        })
    }

    fn end(&self) -> i64 {
        self.first + self.waiting.len() as i64
    }

    /// Adds the sound from frame number `from` on to `mix`, each frame as loud as `volume` says for
    /// its place in `mix`.
    pub fn add(
        &mut self,
        from: i64,
        mix: &mut [Frame],
        volume: impl Fn(usize) -> f32,
    ) -> Result<()> {
        if from < self.first || from > self.end() + i64::from(RATE) {
            let time = (from - RUN_UP) * SECOND / i64::from(RATE);
            if time >= self.length {
                return Ok(());
            }
            jump(&self.reader, time)?;
            self.waiting.clear();
            (self.first, self.ended) = (from.min(0), false);
        }
        while self.end() < from + mix.len() as i64 && !self.ended {
            self.read()?;
            // Whatever is over is not needed again.
            let old = (from - self.first).clamp(0, self.waiting.len() as i64);
            self.waiting.drain(..old as usize);
            self.first += old;
        }
        for (i, frame) in mix.iter_mut().enumerate() {
            let at = usize::try_from(from + i as i64 - self.first).ok();
            if let Some(sound) = at.and_then(|at| self.waiting.get(at)) {
                let volume = volume(i);
                *frame = [0, 1].map(|side| frame[side] + sound[side] * volume);
            }
        }
        Ok(())
    }

    fn read(&mut self) -> Result<()> {
        let next = next(&self.reader, SOUND)?;
        self.ended = next.ended;
        let Some((time, sample)) = next.sample else { return Ok(()) };
        let number = (time * i64::from(RATE) + SECOND / 2) / SECOND;
        if self.waiting.is_empty() {
            self.first = number;
        }
        let missing = number - self.end();
        if missing > GAP {
            self.waiting.extend(std::iter::repeat_n([0.0; 2], missing as usize));
        }
        with_bytes(&sample, |bytes| {
            let value = |bytes: &[u8]| f32::from_le_bytes(bytes.try_into().unwrap_or_default());
            self.waiting.extend(bytes.as_chunks::<8>().0.iter().map(|frame| {
                let (left, right) = frame.split_at(4);
                [value(left), value(right)]
            }));
        })
    }
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::clip_file::ClipFile;
    use crate::clips::{Style, VideoType};
    use crate::encoder::tests::turn;
    use crate::encoder::{Encoder, MediaFoundation, nv12_length};

    pub const SIZE: (u32, u32) = (640, 360);

    /// A made-up clip. The brightness of each picture tells its number, and in the middle of every
    /// second it beeps for a tenth of a second.
    pub fn clip(path: &Path, video_type: VideoType, seconds: i64, size: (u32, u32)) {
        let _turn = turn();
        let mut encoder = Encoder::open(size, Style::default()).unwrap();
        let (mut packets, pixels) = (Vec::new(), (size.0 * size.1) as usize);
        for i in 0..seconds * 60 {
            let mut data = vec![brightness(i); nv12_length(size.0, size.1)];
            data[pixels..].fill(128);
            packets.extend(encoder.encode(&data, i * SECOND / 60, false).unwrap());
        }
        let kind = encoder.output_type(&packets[0]).unwrap();
        packets.extend(encoder.finish().unwrap());
        let mut file = ClipFile::create(path, video_type, &kind, 0).unwrap();
        let sound: Vec<i16> = (0..seconds * i64::from(RATE))
            .flat_map(|i| [(beep(i) * f32::from(i16::MAX)) as i16; 2])
            .collect();
        for (i, packet) in packets.iter().enumerate() {
            file.picture(packet).unwrap();
            file.sound(&sound[i * 1600..(i + 1) * 1600]).unwrap();
        }
        file.finish(seconds * SECOND).unwrap();
    }

    /// Steps that survive encoding, and only come again after 40 pictures.
    pub fn brightness(number: i64) -> u8 {
        (30 + number % 40 * 5) as u8
    }

    pub fn beep(frame: i64) -> f32 {
        let wave = (frame as f32 * std::f32::consts::TAU / 48.0).sin() * 0.5;
        if (24_000..28_800).contains(&(frame % 48_000)) { wave } else { 0.0 }
    }

    /// The number, up to a multiple of 40, of the picture that was made this bright.
    pub fn number(picture: &Picture) -> i64 {
        let middle = (picture.width * (picture.height / 2) + picture.width / 2) as usize;
        ((f32::from(picture.data[middle]) - 30.0) / 5.0).round() as i64
    }

    /// A folder that is removed again after the test.
    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Self {
            let name = format!("arisurecord-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn every_moment_can_be_found() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("footage");
        // Not a multiple of 16, so there are rows that nobody should see.
        let size = (640, 360);
        for video_type in VideoType::ALL {
            let path = folder.0.join(format!("a.{}", video_type.extension()));
            clip(&path, video_type, 5, size);
            let facts = facts(&path).unwrap();
            assert_eq!((facts.size, facts.has_sound), (Some(size), true), "{video_type:?}");
            assert!((facts.length - 5 * SECOND).abs() < SECOND / 20, "{}", facts.length);

            let mut reader = PictureReader::open(&path).unwrap();
            // Forwards, by a jump, backwards, within the same picture, and after the end.
            for wanted in [0, 1, 2, 7, 200, 201, 199, 30, 0, 299, 150] {
                let time = wanted * SECOND / 60 + SECOND / 200;
                assert!(reader.go_to(time).unwrap(), "{video_type:?} {wanted}");
                let picture = reader.picture().unwrap();
                assert_eq!((picture.width, picture.height), size);
                assert_eq!(number(&picture), wanted % 40, "{video_type:?} {wanted}");
                assert!(!reader.go_to(time + SECOND / 200).unwrap());
            }
            reader.go_to(60 * SECOND).unwrap();
            assert_eq!(number(&reader.picture().unwrap()), 299 % 40);

            let mut reader = SoundReader::open(&path).unwrap();
            for from in [0, 4800, 9600, 100_000, 20_000, 180_000, 119_000] {
                let mut mix = vec![[0.0; 2]; 4800];
                reader.add(from, &mut mix, |_| 1.0).unwrap();
                // A run through all of it would find small differences in when it begins.
                let expected: Vec<f32> = (from..from + 4800).map(beep).collect();
                let loud = |values: &mut dyn Iterator<Item = f32>| {
                    values.map(|value| value * value).sum::<f32>()
                };
                let (is, should) =
                    (loud(&mut mix.iter().map(|f| f[0])), loud(&mut expected.iter().copied()));
                assert!((is - should).abs() < 25.0, "{video_type:?} at {from}: {is}, not {should}");
            }
            // Half as loud, and nothing after the end.
            let mut mix = vec![[0.0; 2]; 48_000];
            reader.add(4 * 48_000 + 24_500, &mut mix, |i| if i < 100 { 0.0 } else { 0.5 }).unwrap();
            let loudest = |part: &[Frame]| part.iter().map(|f| f[0].abs()).fold(0.0, f32::max);
            assert!(loudest(&mix[..100]) < 1e-6);
            assert!((loudest(&mix[100..4000]) - 0.25).abs() < 0.03);
            assert!(loudest(&mix[30_000..]) < 1e-6);
        }
    }

    #[test]
    fn small_pictures_have_the_right_colours() {
        // Nintendo's red, as in the test for the card's own pictures.
        let mut data = vec![59; 64 * 32];
        data.extend([113, 228].repeat(32 * 16));
        let color = Color { bt709: true, full_range: false };
        let arrived = std::time::Instant::now();
        let picture = Picture { width: 64, height: 32, layout: Layout::Nv12, color, data, arrived };
        let small = shrink(&picture, 16);
        assert_eq!(small.resolution(), [16, 8]);
        for pixel in small.pixels() {
            let near = [(pixel.r(), 230), (pixel.g(), 0), (pixel.b(), 18)];
            assert!(near.iter().all(|(is, should): &(u8, u8)| is.abs_diff(*should) <= 3));
        }
    }
}
