//! Writes finished video and sound into an MP4 file.

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{HSTRING, Result};

use crate::audio::RATE;
use crate::clock::SECOND;
use crate::encoder::{FPS, Packet, sample};

/// Bytes in a second of AAC sound, which is 192 kbit/s: the most that Windows makes.
const SOUND_QUALITY: u32 = 24_000;

pub struct ClipFile {
    writer: IMFSinkWriter,
    video: u32,
    sound: u32,
    /// The time at which the clip begins.
    start: i64,
    /// The newest picture. How long it lasts is only known when the next one comes.
    newest: Option<(i64, IMFSample)>,
    /// How many frames of sound are in the file.
    frames: i64,
}

// SAFETY: Media Foundation's objects may be used from any thread that has joined the
// multithreaded apartment, which every thread that writes clips does.
unsafe impl Send for ClipFile {}

impl ClipFile {
    /// Starts a file with the video that `video` describes. `start` is when its first picture was
    /// taken.
    pub fn create(path: &Path, video: &IMFMediaType, start: i64) -> Result<Self> {
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.unwrap();
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            // Without this, writing pictures can wait for sound that has not been heard yet.
            attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let path = HSTRING::from(path);
            let writer = MFCreateSinkWriterFromURL(&path, None, &attributes)?;

            let stream = writer.AddStream(video)?;
            writer.SetInputMediaType(stream, video, None)?;

            let format = |kind| -> Result<IMFMediaType> {
                let format = MFCreateMediaType()?;
                format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                format.SetGUID(&MF_MT_SUBTYPE, kind)?;
                format.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                format.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
                format.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                Ok(format)
            };
            let made = format(&MFAudioFormat_AAC)?;
            made.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SOUND_QUALITY)?;
            let sound = writer.AddStream(&made)?;
            let given = format(&MFAudioFormat_PCM)?;
            given.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            given.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)?;
            writer.SetInputMediaType(sound, &given, None)?;

            writer.BeginWriting()?;
            Ok(Self { writer, video: stream, sound, start, newest: None, frames: 0 })
        }
    }

    /// Adds the next picture.
    pub fn picture(&mut self, packet: &Packet) -> Result<()> {
        let time = packet.time - self.start;
        unsafe {
            let new = sample(&packet.data, time, SECOND / i64::from(FPS))?;
            if packet.key {
                new.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.write_newest(time)?;
            self.newest = Some((time, new));
        }
        Ok(())
    }

    /// Writes the newest picture, which lasts until `end`.
    fn write_newest(&mut self, end: i64) -> Result<()> {
        let Some((time, picture)) = self.newest.take() else { return Ok(()) };
        unsafe {
            picture.SetSampleDuration((end - time).max(1))?;
            self.writer.WriteSample(self.video, &picture)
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
        unsafe {
            let sample = sample(&bytes, at(from), at(self.frames) - at(from))?;
            self.writer.WriteSample(self.sound, &sample)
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
        unsafe { self.writer.Finalize() }
    }
}
