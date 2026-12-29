//! Writes finished video and sound into a file of the chosen type.

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{GUID, HSTRING, Result};

use crate::audio::RATE;
use crate::clips::VideoType;
use crate::clock::SECOND;
use crate::encoder::{Packet, sample};
use crate::mkv::Mkv;

/// Bytes in a second of AAC sound, which is 192 kbit/s: the most that Windows makes.
pub const SOUND_QUALITY: u32 = 24_000;

pub struct ClipFile {
    writer: Writer,
    /// The time at which the clip begins.
    start: i64,
    /// The newest picture. How long it lasts is only known when the next one comes.
    newest: Option<(i64, Packet)>,
    /// How many frames of sound are in the file.
    frames: i64,
}

enum Writer {
    /// Windows writes MP4 by itself.
    Windows(Mp4),
    Mkv(Box<Mkv>),
}

struct Mp4 {
    writer: IMFSinkWriter,
    video: u32,
    sound: u32,
    /// The file, if it becomes a MOV in the end.
    mov: Option<PathBuf>,
}

// SAFETY: Media Foundation's objects may be used from any thread that has joined the
// multithreaded apartment, which every thread that writes clips does.
unsafe impl Send for ClipFile {}

impl ClipFile {
    /// Starts a file with the video that `video` describes. `start` is when its first picture was
    /// taken.
    pub fn create(
        path: &Path,
        video_type: VideoType,
        video: &IMFMediaType,
        start: i64,
    ) -> Result<Self> {
        let writer = match video_type {
            VideoType::Mp4 | VideoType::Mov => {
                Writer::Windows(Mp4::create(path, video_type == VideoType::Mov, video)?)
            }
            VideoType::Mkv => Writer::Mkv(Box::new(Mkv::create(path, video)?)),
        };
        Ok(Self { writer, start, newest: None, frames: 0 })
    }

    /// Adds the next picture.
    pub fn picture(&mut self, packet: &Packet) -> Result<()> {
        let time = packet.time - self.start;
        self.write_newest(time)?;
        self.newest = Some((time, packet.clone()));
        Ok(())
    }

    /// Writes the newest picture, which lasts until `end`.
    fn write_newest(&mut self, end: i64) -> Result<()> {
        let Some((time, picture)) = self.newest.take() else { return Ok(()) };
        let length = (end - time).max(1);
        match &mut self.writer {
            Writer::Windows(file) => file.picture(&picture, time, length),
            Writer::Mkv(file) => file.picture(&picture, time, length),
        }
    }

    /// Adds the sound that comes next, interleaved. It begins together with the first picture.
    pub fn sound(&mut self, sound: &[i16]) -> Result<()> {
        if sound.is_empty() {
            return Ok(());
        }
        let at = |frames: i64| frames * SECOND / i64::from(RATE);
        let from = self.frames;
        self.frames += sound.len() as i64 / 2;
        let bytes: Vec<u8> = sound.iter().flat_map(|s| s.to_le_bytes()).collect();
        let sample = sample(&bytes, at(from), at(self.frames) - at(from))?;
        match &mut self.writer {
            Writer::Windows(file) => unsafe { file.writer.WriteSample(file.sound, &sample) },
            Writer::Mkv(file) => file.sound(&sample),
        }
    }

    /// How many frames of sound are in the file.
    pub fn frames(&self) -> i64 {
        self.frames
    }

    pub fn start(&self) -> i64 {
        self.start
    }

    /// Completes the file. The last picture lasts until `end`.
    pub fn finish(mut self, end: i64) -> Result<()> {
        self.write_newest(end - self.start)?;
        match self.writer {
            Writer::Windows(file) => file.finish(),
            Writer::Mkv(file) => file.finish(),
        }
    }
}

/// Stereo sound at the speed that everything here uses.
pub fn sound_type(kind: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let format = MFCreateMediaType()?;
        format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        format.SetGUID(&MF_MT_SUBTYPE, kind)?;
        format.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        format.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        format.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        if *kind == MFAudioFormat_AAC {
            format.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SOUND_QUALITY)?;
        } else {
            format.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            format.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)?;
        }
        Ok(format)
    }
}

impl Mp4 {
    fn create(path: &Path, mov: bool, video: &IMFMediaType) -> Result<Self> {
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.unwrap();
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            // Without this, writing pictures can wait for sound that has not been heard yet.
            attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &attributes)?;

            let stream = writer.AddStream(video)?;
            writer.SetInputMediaType(stream, video, None)?;
            let sound = writer.AddStream(&sound_type(&MFAudioFormat_AAC)?)?;
            writer.SetInputMediaType(sound, &sound_type(&MFAudioFormat_PCM)?, None)?;
            writer.BeginWriting()?;
            Ok(Self { writer, video: stream, sound, mov: mov.then(|| path.into()) })
        }
    }

    fn picture(&mut self, packet: &Packet, time: i64, length: i64) -> Result<()> {
        unsafe {
            let sample = sample(&packet.data, time, length)?;
            if packet.key {
                sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.writer.WriteSample(self.video, &sample)
        }
    }

    fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize()? };
        // Windows only lets go of the file after this.
        drop(self.writer);
        match self.mov {
            Some(path) => Ok(call_it_mov(&path)?),
            None => Ok(()),
        }
    }
}

/// MP4 was made from MOV, and the two still have the same insides. Which one a file is stands in
/// its first few bytes.
fn call_it_mov(path: &Path) -> std::io::Result<()> {
    const MOV: &[u8; 4] = b"qt  ";
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let mut head = [0; 20];
    file.read_exact(&mut head)?;
    if &head[4..8] != b"ftyp" || head[3] < 20 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    // The type, its version, and the first in the list of all that it can also be read as.
    head[8..12].copy_from_slice(MOV);
    head[12..16].fill(0);
    head[16..20].copy_from_slice(MOV);
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&head)
}
