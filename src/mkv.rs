//! Writes MKV files, which Windows can play but not make.
//!
//! The file is complete up to the last second at any time, so a crash costs only that. What a player
//! needs to jump around in it is added at the end.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::mem::ManuallyDrop;
use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::Result;

use crate::audio::RATE;
use crate::clip_file::sound_type;
use crate::clock::SECOND;
use crate::encoder::Packet;

/// The names of the parts of a file.
mod id {
    pub const HEADER: u32 = 0x1A45_DFA3;
    pub const SEGMENT: u32 = 0x1853_8067;
    pub const SEEK_HEAD: u32 = 0x114D_9B74;
    pub const SEEK: u32 = 0x4DBB;
    pub const SEEK_ID: u32 = 0x53AB;
    pub const SEEK_POSITION: u32 = 0x53AC;
    pub const VOID: u32 = 0xEC;
    pub const INFO: u32 = 0x1549_A966;
    pub const TRACKS: u32 = 0x1654_AE6B;
    pub const TRACK: u32 = 0xAE;
    pub const CLUSTER: u32 = 0x1F43_B675;
    pub const CLUSTER_TIME: u32 = 0xE7;
    pub const BLOCK: u32 = 0xA3;
    pub const CUES: u32 = 0x1C53_BB6B;
}

/// Times are written in milliseconds, as in almost every such file.
const MS: i64 = SECOND / 1000;
/// Room at the beginning for the table of contents.
const CONTENTS: usize = 100;
/// So much video waits at most for sound that belongs to it.
const PATIENCE: i64 = 3 * SECOND;

pub struct Mkv {
    file: File,
    /// Where everything is counted from.
    segment: u64,
    /// Where the length goes when it is known.
    length_at: u64,
    info: u64,
    tracks: u64,
    sound: Aac,
    /// What is not in the file yet.
    waiting: Vec<Block>,
    /// Where each group begins: when, and at which place in the file.
    groups: Vec<(i64, u64)>,
    /// When the last picture ends.
    end: i64,
}

struct Block {
    time: i64,
    track: Track,
    key: bool,
    data: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Track {
    Video = 1,
    Sound = 2,
}

impl Mkv {
    pub fn create(path: &Path, video: &IMFMediaType) -> Result<Self> {
        let (size, description) = unsafe {
            let size = video.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let mut description = vec![0; video.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)? as usize];
            video.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut description, None)?;
            ((size >> 32, size & 0xFFFF_FFFF), description)
        };
        let sound = Aac::open()?;

        let mut head = Vec::new();
        element(&mut head, id::HEADER, |head| {
            for (name, value) in [(0x4286, 1), (0x42F7, 1), (0x42F2, 4), (0x42F3, 8)] {
                number(head, name, value);
            }
            bytes(head, 0x4282, b"matroska");
            number(head, 0x4287, 4);
            number(head, 0x4285, 2);
        });
        write_id(&mut head, id::SEGMENT);
        // Until the end is known, this stands for “everything that comes”.
        head.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        let segment = head.len() as u64;
        void(&mut head, CONTENTS);

        let info = head.len() as u64;
        let mut length_at = 0;
        element(&mut head, id::INFO, |head| {
            number(head, 0x002A_D7B1, 1_000_000);
            bytes(head, 0x4D80, crate::NAME.as_bytes());
            bytes(head, 0x5741, crate::NAME.as_bytes());
            bytes(head, 0x4489, &0f64.to_be_bytes());
            length_at = head.len() as u64 - 8;
        });
        // The part before it has its own name and length in front.
        length_at += info + part_head(id::INFO, head.len() as u64 - info);

        let tracks = head.len() as u64;
        element(&mut head, id::TRACKS, |head| {
            element(head, id::TRACK, |head| {
                for name in [0xD7, 0x73C5, 0x83] {
                    number(head, name, Track::Video as u64);
                }
                number(head, 0x9C, 0);
                bytes(head, 0x86, b"V_MPEG4/ISO/AVC");
                bytes(head, 0x63A2, &avc_description(&description));
                element(head, 0xE0, |head| {
                    number(head, 0xB0, size.0);
                    number(head, 0xBA, size.1);
                    // The usual HD colours.
                    element(head, 0x55B0, |head| {
                        for name in [0x55B1, 0x55B9, 0x55BA, 0x55BB] {
                            number(head, name, 1);
                        }
                    });
                });
            });
            element(head, id::TRACK, |head| {
                for name in [0xD7, 0x73C5, 0x83] {
                    number(head, name, Track::Sound as u64);
                }
                number(head, 0x9C, 0);
                bytes(head, 0x86, b"A_AAC");
                bytes(head, 0x63A2, &Aac::DESCRIPTION);
                element(head, 0xE1, |head| {
                    bytes(head, 0xB5, &f64::from(RATE).to_be_bytes());
                    number(head, 0x9F, 2);
                });
            });
        });

        let mut file = File::create(path)?;
        file.write_all(&head)?;
        let (waiting, groups) = (Vec::new(), Vec::new());
        Ok(Self { file, segment, length_at, info, tracks, sound, waiting, groups, end: 0 })
    }

    pub fn picture(&mut self, packet: &Packet, time: i64, length: i64) -> Result<()> {
        self.end = time + length;
        let (track, key) = (Track::Video, packet.key);
        self.waiting.push(Block { time, track, key, data: with_lengths(&packet.data) });
        self.write(PATIENCE)
    }

    pub fn sound(&mut self, sample: &IMFSample) -> Result<()> {
        let done = self.sound.encode(sample)?;
        self.add_sound(done);
        self.write(PATIENCE)
    }

    fn add_sound(&mut self, done: Vec<(i64, Vec<u8>)>) {
        for (time, data) in done {
            self.waiting.push(Block { time, track: Track::Sound, key: true, data });
        }
    }

    /// Writes every group whose sound is complete, or that has waited long enough for it.
    fn write(&mut self, patience: i64) -> Result<()> {
        loop {
            let is_key = |block: &&Block| block.track == Track::Video && block.key;
            let mut keys = self.waiting.iter().filter(is_key).map(|block| block.time);
            let (Some(_), Some(next)) = (keys.next(), keys.next()) else { return Ok(()) };
            let newest = self.waiting.iter().map(|block| block.time).max().unwrap_or(0);
            if self.sound.done < next && newest - next < patience {
                return Ok(());
            }
            self.write_group(next)?;
        }
    }

    /// Writes everything that comes before `end`.
    fn write_group(&mut self, end: i64) -> Result<()> {
        let (mut group, rest): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.waiting).into_iter().partition(|block| block.time < end);
        self.waiting = rest;
        group.sort_by_key(|block| block.time);
        // Sound that comes too late for its own group still tells the right time in this one.
        let first = group.iter().find(|block| block.track == Track::Video).or(group.first());
        let Some(start) = first.map(|block| (block.time / MS).max(0)) else { return Ok(()) };

        let mut data = Vec::new();
        element(&mut data, id::CLUSTER, |data| {
            number(data, id::CLUSTER_TIME, start as u64);
            for block in &group {
                write_id(data, id::BLOCK);
                write_length(data, block.data.len() as u64 + 4);
                data.push(0x80 | block.track as u8);
                data.extend(((block.time / MS - start) as i16).to_be_bytes());
                data.push(if block.key { 0x80 } else { 0 });
                data.extend(&block.data);
            }
        });
        let at = self.file.stream_position()?;
        self.groups.push((start, at - self.segment));
        Ok(self.file.write_all(&data)?)
    }

    pub fn finish(mut self) -> Result<()> {
        let done = self.sound.finish()?;
        self.add_sound(done);
        self.write(0)?;
        self.write_group(i64::MAX)?;

        let cues = self.file.stream_position()?;
        let mut data = Vec::new();
        element(&mut data, id::CUES, |data| {
            for &(time, at) in &self.groups {
                element(data, 0xBB, |data| {
                    number(data, 0xB3, time as u64);
                    element(data, 0xB7, |data| {
                        number(data, 0xF7, Track::Video as u64);
                        number(data, 0xF1, at);
                    });
                });
            }
        });
        self.file.write_all(&data)?;
        let end = self.file.stream_position()?;

        self.file.seek(SeekFrom::Start(self.segment - 7))?;
        self.file.write_all(&(end - self.segment).to_be_bytes()[1..])?;
        self.file.seek(SeekFrom::Start(self.length_at))?;
        self.file.write_all(&((self.end / MS) as f64).to_be_bytes())?;

        let mut contents = Vec::new();
        element(&mut contents, id::SEEK_HEAD, |contents| {
            for (name, at) in [(id::INFO, self.info), (id::TRACKS, self.tracks), (id::CUES, cues)] {
                element(contents, id::SEEK, |contents| {
                    bytes(contents, id::SEEK_ID, &name.to_be_bytes());
                    number(contents, id::SEEK_POSITION, at - self.segment);
                });
            }
        });
        let left = CONTENTS - contents.len();
        void(&mut contents, left);
        self.file.seek(SeekFrom::Start(self.segment))?;
        Ok(self.file.write_all(&contents)?)
    }
}

/// The names are chosen so that their first bits tell how long they are.
fn write_id(to: &mut Vec<u8>, id: u32) {
    let skip = id.leading_zeros() as usize / 8;
    to.extend(&id.to_be_bytes()[skip..]);
}

/// A length tells in its first bits how many bytes it takes itself.
fn write_length(to: &mut Vec<u8>, length: u64) {
    let size = (1..8).find(|size| length < (1 << (7 * size)) - 1).unwrap_or(8);
    let marked = length | 1 << (7 * size);
    to.extend(&marked.to_be_bytes()[8 - size..]);
}

/// How much stands before the contents of a part that takes `all` bytes in the file.
fn part_head(id: u32, all: u64) -> u64 {
    let name = 4 - u64::from(id.leading_zeros() / 8);
    let fits = |size: &u64| {
        let length = all - name - size;
        let mut written = Vec::new();
        write_length(&mut written, length);
        written.len() as u64 == *size
    };
    name + (1..=8).find(fits).unwrap_or(8)
}

fn element(to: &mut Vec<u8>, id: u32, fill: impl FnOnce(&mut Vec<u8>)) {
    let mut contents = Vec::new();
    fill(&mut contents);
    bytes(to, id, &contents);
}

fn bytes(to: &mut Vec<u8>, id: u32, contents: &[u8]) {
    write_id(to, id);
    write_length(to, contents.len() as u64);
    to.extend(contents);
}

fn number(to: &mut Vec<u8>, id: u32, value: u64) {
    let skip = (value.leading_zeros() as usize / 8).min(7);
    bytes(to, id, &value.to_be_bytes()[skip..]);
}

/// Fills `length` bytes, at least two, with nothing.
fn void(to: &mut Vec<u8>, length: usize) {
    write_id(to, id::VOID);
    if length < 100 {
        to.push(0x80 | (length - 2) as u8);
        to.extend(std::iter::repeat_n(0, length - 2));
    } else {
        // The same, with a length that takes two bytes.
        to.extend((0x4000 | (length - 3) as u16).to_be_bytes());
        to.extend(std::iter::repeat_n(0, length - 3));
    }
}

/// The parts of a piece of H.264 video, without the marks between them.
fn parts(data: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> =
        (0..data.len().saturating_sub(2)).filter(|&i| data[i..i + 3] == [0, 0, 1]).collect();
    let part = |(n, &start): (usize, &usize)| {
        let end = starts.get(n + 1).map_or(data.len(), |&next| next);
        let part = &data[start + 3..end];
        // The mark after it can have more zeros in front, and a part never ends with one.
        &part[..part.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1)]
    };
    starts.iter().enumerate().map(part).filter(|part| !part.is_empty()).collect()
}

/// The same video with the length of each part in front of it, instead of marks.
fn with_lengths(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len() + 16);
    for part in parts(data) {
        // Marks between pictures. The file has its own.
        const DELIMITER: u8 = 9;
        if part[0] & 0x1F != DELIMITER {
            result.extend((part.len() as u32).to_be_bytes());
            result.extend(part);
        }
    }
    result
}

/// What a player has to know about the video before it can show any of it.
fn avc_description(header: &[u8]) -> Vec<u8> {
    let of_kind = |kind| parts(header).into_iter().filter(move |part| part[0] & 0x1F == kind);
    let (sequence, picture): (Vec<_>, Vec<_>) = (of_kind(7).collect(), of_kind(8).collect());
    let profile = sequence.first().and_then(|part| part.get(1..4)).unwrap_or(&[100, 0, 42]);
    let mut result = vec![1, profile[0], profile[1], profile[2], 0xFF];
    result.push(0xE0 | sequence.len() as u8);
    let add = |result: &mut Vec<u8>, parts: &[&[u8]]| {
        for part in parts {
            result.extend((part.len() as u16).to_be_bytes());
            result.extend(*part);
        }
    };
    add(&mut result, &sequence);
    result.push(picture.len() as u8);
    add(&mut result, &picture);
    if matches!(profile[0], 100 | 110 | 122 | 144) {
        // The usual kind of colour, with eight bits.
        result.extend([0xFD, 0xF8, 0xF8, 0]);
    }
    result
}

/// Windows' own AAC encoder.
struct Aac {
    transform: IMFTransform,
    /// Up to when there is finished sound.
    done: i64,
}

impl Aac {
    /// Plain AAC in stereo at 48 kHz.
    const DESCRIPTION: [u8; 2] = [0x11, 0x90];

    fn open() -> Result<Self> {
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;
            transform.SetInputType(0, &sound_type(&MFAudioFormat_PCM)?, 0)?;
            transform.SetOutputType(0, &sound_type(&MFAudioFormat_AAC)?, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { transform, done: 0 })
        }
    }

    fn encode(&mut self, sample: &IMFSample) -> Result<Vec<(i64, Vec<u8>)>> {
        unsafe { self.transform.ProcessInput(0, sample, 0)? };
        self.take()
    }

    fn finish(&mut self) -> Result<Vec<(i64, Vec<u8>)>> {
        unsafe {
            self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        self.take()
    }

    /// Everything that is finished, with its time.
    fn take(&mut self) -> Result<Vec<(i64, Vec<u8>)>> {
        let mut all = Vec::new();
        loop {
            unsafe {
                let sample = MFCreateSample()?;
                let size = self.transform.GetOutputStreamInfo(0)?.cbSize.max(8192);
                sample.AddBuffer(&MFCreateMemoryBuffer(size)?)?;
                let mut output = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(sample)),
                    ..Default::default()
                }];
                let result = self.transform.ProcessOutput(0, &mut output, &mut 0);
                let [output] = output;
                drop(ManuallyDrop::into_inner(output.pEvents));
                let sample = ManuallyDrop::into_inner(output.pSample);
                match result {
                    Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(all),
                    result => result?,
                }
                let Some(sample) = sample else { return Ok(all) };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut start, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut start, None, Some(&mut length))?;
                let data = std::slice::from_raw_parts(start, length as usize).to_vec();
                buffer.Unlock()?;
                let time = sample.GetSampleTime()?;
                self.done = time + sample.GetSampleDuration()?;
                all.push((time, data));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_tell_their_own_size() {
        let written = |length| {
            let mut to = Vec::new();
            write_length(&mut to, length);
            to
        };
        assert_eq!(written(5), [0x85]);
        assert_eq!(written(126), [0xFE]);
        // All bits set would mean that nobody knows the length.
        assert_eq!(written(127), [0x40, 0x7F]);
        assert_eq!(written(0x1234), [0x52, 0x34]);
        assert_eq!(written(0x12_3456), [0x32, 0x34, 0x56]);
        for inside in [0u64, 3, 125, 126, 127, 128, 16_382, 16_383, 90_000] {
            let mut to = Vec::new();
            bytes(&mut to, id::INFO, &vec![0; inside as usize]);
            assert_eq!(part_head(id::INFO, to.len() as u64), to.len() as u64 - inside);
        }
        for length in [2, 30, 99, 100, 120] {
            let mut to = Vec::new();
            void(&mut to, length);
            assert_eq!(to.len(), length);
        }
    }

    #[test]
    fn video_is_taken_apart() {
        let data =
            [0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 7, 100, 0, 42, 8, 0, 0, 1, 8, 1, 0, 0, 1, 5, 9];
        assert_eq!(parts(&data), [&[9u8, 0xF0][..], &[7, 100, 0, 42, 8], &[8, 1], &[5, 9]]);
        let expected = [0, 0, 0, 5, 7, 100, 0, 42, 8, 0, 0, 0, 2, 8, 1, 0, 0, 0, 2, 5, 9];
        assert_eq!(with_lengths(&data), expected);
        let description = avc_description(&data);
        assert_eq!(description[..8], [1, 100, 0, 42, 0xFF, 0xE1, 0, 5]);
        assert_eq!(description[13..], [1, 0, 2, 8, 1, 0xFD, 0xF8, 0xF8, 0]);
    }
}
