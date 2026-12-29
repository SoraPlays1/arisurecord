//! Turns pictures into H.264 video, on the graphics card where possible.
//!
//! Pictures go in as NV12 from normal memory. That works with every encoder, whichever graphics
//! card it sits on, and costs little next to the encoding.

use std::mem::ManuallyDrop;
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, Result};

use crate::clips::Style;
use crate::clock::SECOND;

/// An encoder that does nothing for this long is broken.
const PATIENCE: Duration = Duration::from_secs(2);
/// NVIDIA's encoder says that it has finished while it is still tidying up on another thread. Closing
/// it right then crashes the app every now and then. Tidying up takes a few milliseconds.
const REST: Duration = Duration::from_millis(500);

/// One encoded picture.
#[derive(Clone, Debug)]
pub struct Packet {
    pub time: i64,
    /// It needs no earlier picture, so a clip can begin here.
    pub key: bool,
    pub data: Vec<u8>,
}

/// Keeps Windows' media system running while it exists.
pub struct MediaFoundation;

impl MediaFoundation {
    pub fn start() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
        Ok(Self)
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Hardware,
    Software,
}

pub struct Encoder {
    active: Active,
    /// Others to turn to when this one fails at its first picture.
    others: Vec<IMFActivate>,
    works: bool,
}

/// An encoder that is ready for pictures.
struct Active {
    transform: IMFTransform,
    /// Encoders in hardware say when they want a picture and when they have finished one.
    events: Option<IMFMediaEventGenerator>,
    /// How many pictures the hardware is waiting for.
    wanted: u32,
    size: (u32, u32),
    style: Style,
}

impl Encoder {
    /// Opens the best encoder. This can take half a second.
    pub fn open(size: (u32, u32), style: Style) -> Result<Self> {
        let mut all = list(Kind::Hardware).unwrap_or_default();
        all.extend(list(Kind::Software)?);
        Self::open_one_of(all, size, style)
    }

    fn open_one_of(mut all: Vec<IMFActivate>, size: (u32, u32), style: Style) -> Result<Self> {
        let mut last = MF_E_TOPO_CODEC_NOT_FOUND.into();
        while !all.is_empty() {
            match Active::prepare(&all.remove(0), size, style) {
                Ok(active) => return Ok(Self { active, others: all, works: false }),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// Takes a picture and returns whatever is finished, which can lag a little behind. `key` asks
    /// for a picture that a clip can begin with.
    pub fn encode(&mut self, nv12: &[u8], time: i64, key: bool) -> Result<Vec<Packet>> {
        match self.active.encode(nv12, time, key) {
            Ok(done) => {
                self.works |= !done.is_empty();
                Ok(done)
            }
            // Some only fail now, for example when the driver allows no more recordings at once.
            Err(_) if !self.works && !self.others.is_empty() => {
                let others = std::mem::take(&mut self.others);
                *self = Self::open_one_of(others, self.active.size, self.active.style)?;
                self.encode(nv12, time, key)
            }
            Err(error) => Err(error),
        }
    }

    /// Returns what was still on its way. No more pictures can follow.
    pub fn finish(mut self) -> Result<Vec<Packet>> {
        self.drain()
    }

    /// The same for someone who still wants to know what this made.
    pub fn drain(&mut self) -> Result<Vec<Packet>> {
        self.active.finish()
    }

    /// What this makes, as a file needs to know it. `key` is a packet to begin with.
    pub fn output_type(&self, key: &Packet) -> Result<IMFMediaType> {
        self.active.output_type(key)
    }
}

impl Active {
    fn prepare(found: &IMFActivate, size: (u32, u32), style: Style) -> Result<Self> {
        unsafe {
            let transform: IMFTransform = found.ActivateObject()?;
            let asynchronous = transform
                .GetAttributes()
                .and_then(|attributes| {
                    let asynchronous = attributes.GetUINT32(&MF_TRANSFORM_ASYNC)? != 0;
                    attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                    Ok(asynchronous)
                })
                .unwrap_or(false);

            let bits = style.bitrate(size);
            if let Ok(codec) = transform.cast::<ICodecAPI>() {
                // Not every encoder knows every one of these, and all of them work without.
                let set = |name: &GUID, value: VARIANT| {
                    let _ = codec.SetValue(name, &value);
                };
                let mode = eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32;
                set(&CODECAPI_AVEncCommonRateControlMode, mode.into());
                set(&CODECAPI_AVEncCommonMeanBitRate, bits.into());
                set(&CODECAPI_AVEncCommonMaxBitRate, (bits + bits / 2).into());
                // A clip can only begin at a picture that needs no earlier one, so there is one
                // in every second.
                set(&CODECAPI_AVEncMPVGOPSize, style.fps.into());
                // Pictures must come out in the order they went in.
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
                set(&CODECAPI_AVLowLatencyMode, true.into());
            }

            let output = picture_type(&MFVideoFormat_H264, size, style.fps)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bits)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            transform.SetOutputType(0, &output, 0)?;
            let input = picture_type(&MFVideoFormat_NV12, size, style.fps)?;
            transform.SetInputType(0, &input, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let events = if asynchronous { Some(transform.cast()?) } else { None };
            Ok(Self { transform, events, wanted: 0, size, style })
        }
    }

    fn encode(&mut self, nv12: &[u8], time: i64, key: bool) -> Result<Vec<Packet>> {
        let mut done = Vec::new();
        let sample = sample(nv12, time, SECOND / i64::from(self.style.fps))?;
        if key && let Ok(codec) = self.transform.cast::<ICodecAPI>() {
            unsafe {
                let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into());
            }
        }
        if self.events.is_some() {
            let start = Instant::now();
            while self.wanted == 0 {
                if self.next_event(&mut done)?.is_none() {
                    if start.elapsed() > PATIENCE {
                        return Err(MF_E_TRANSFORM_NEED_MORE_INPUT.into());
                    }
                    sleep(Duration::from_micros(500));
                }
            }
            self.wanted -= 1;
            unsafe { self.transform.ProcessInput(0, &sample, 0)? };
            while self.next_event(&mut done)?.is_some() {}
        } else {
            unsafe { self.transform.ProcessInput(0, &sample, 0)? };
            while let Some(packet) = self.take()? {
                done.push(packet);
            }
        }
        Ok(done)
    }

    fn finish(&mut self) -> Result<Vec<Packet>> {
        let mut done = Vec::new();
        unsafe {
            self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        if self.events.is_some() {
            let start = Instant::now();
            while start.elapsed() < PATIENCE {
                match self.next_event(&mut done)? {
                    Some(event) if event == METransformDrainComplete => break,
                    Some(_) => {}
                    None => sleep(Duration::from_micros(500)),
                }
            }
        } else {
            while let Some(packet) = self.take()? {
                done.push(packet);
            }
        }
        Ok(done)
    }

    fn output_type(&self, key: &Packet) -> Result<IMFMediaType> {
        unsafe {
            let kind = self.transform.GetOutputCurrentType(0)?;
            if kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0) == 0 {
                kind.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &sequence_header(&key.data))?;
            }
            Ok(kind)
        }
    }

    /// Handles one message from the hardware, if there is one.
    fn next_event(&mut self, done: &mut Vec<Packet>) -> Result<Option<MF_EVENT_TYPE>> {
        let Some(events) = &self.events else { return Ok(None) };
        let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(event) => event,
            Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
            Err(error) => return Err(error),
        };
        let kind = unsafe {
            event.GetStatus()?.ok()?;
            MF_EVENT_TYPE(event.GetType()? as i32)
        };
        if kind == METransformNeedInput {
            self.wanted += 1;
        } else if kind == METransformHaveOutput {
            done.extend(self.take()?);
        }
        Ok(Some(kind))
    }

    /// Takes one finished picture.
    fn take(&mut self) -> Result<Option<Packet>> {
        unsafe {
            let info = self.transform.GetOutputStreamInfo(0)?;
            let brings_own = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let empty = if info.dwFlags & brings_own != 0 {
                None
            } else {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1))?)?;
                Some(sample)
            };
            let mut output = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(empty),
                ..Default::default()
            }];
            let result = self.transform.ProcessOutput(0, &mut output, &mut 0);
            let [output] = output;
            drop(ManuallyDrop::into_inner(output.pEvents));
            let sample = ManuallyDrop::into_inner(output.pSample);
            match result {
                Ok(()) => {}
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let kind = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &kind, 0)?;
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
            let Some(sample) = sample else { return Ok(None) };
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut start, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut start, None, Some(&mut length))?;
            let data = std::slice::from_raw_parts(start, length as usize).to_vec();
            buffer.Unlock()?;
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            Ok(Some(Packet { time: sample.GetSampleTime()?, key, data }))
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        let old = Old(self.transform.clone());
        if self.events.is_none() {
            old.close();
            return;
        }
        let media = MediaFoundation::start();
        thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            sleep(REST);
            old.close();
            drop(media);
        });
    }
}

/// An encoder that is no longer needed.
struct Old(IMFTransform);

// SAFETY: encoders in hardware work on threads of their own, so they can be used from any thread
// that has joined the multithreaded apartment.
unsafe impl Send for Old {}

impl Old {
    fn close(self) {
        unsafe {
            let _ = self.0.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.0.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            // Hardware encoders are only freed by this.
            if let Ok(shutdown) = self.0.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

pub fn nv12_length(width: u32, height: u32) -> usize {
    (width * height * 3 / 2) as usize
}

fn list(kind: Kind) -> Result<Vec<IMFActivate>> {
    let flags = match kind {
        Kind::Hardware => MFT_ENUM_FLAG_HARDWARE,
        Kind::Software => MFT_ENUM_FLAG_SYNCMFT,
    };
    let video =
        |format| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: format };
    let (input, output) = (video(MFVideoFormat_NV12), video(MFVideoFormat_H264));
    unsafe {
        let (mut start, mut count) = (std::ptr::null_mut(), 0);
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut start,
            &mut count,
        )?;
        let found = (0..count as usize).filter_map(|i| start.add(i).read()).collect();
        CoTaskMemFree(Some(start.cast()));
        Ok(found)
    }
}

fn picture_type(format: &GUID, (width, height): (u32, u32), fps: u32) -> Result<IMFMediaType> {
    let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, format)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        kind.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        kind.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(kind)
    }
}

/// Wraps data the way Windows' media functions want it.
pub fn sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut start = std::ptr::null_mut();
        buffer.Lock(&mut start, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), start, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}

/// The parts of a picture that describe the whole video. They stand before its first slice.
pub fn sequence_header(packet: &[u8]) -> Vec<u8> {
    let starts: Vec<usize> =
        (0..packet.len().saturating_sub(3)).filter(|&i| packet[i..i + 3] == [0, 0, 1]).collect();
    let mut header = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        const SEQUENCE: u8 = 7;
        const PICTURE: u8 = 8;
        let end = starts.get(n + 1).map_or(packet.len(), |&next| next);
        if matches!(packet[start + 3] & 0x1F, SEQUENCE | PICTURE) {
            let mut end = end;
            while end > start && packet[end - 1] == 0 {
                end -= 1;
            }
            header.extend([0, 0, 0, 1]);
            header.extend(&packet[start + 3..end]);
        }
    }
    header
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The app opens one encoder at a time. Several at once are much slower to open, so tests that
    /// need one take turns.
    pub fn turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A grey picture with a white bar that moves, so that no two are the same.
    pub fn picture(width: u32, height: u32, number: usize) -> Vec<u8> {
        let mut data = vec![60; nv12_length(width, height)];
        let (width, pixels) = (width as usize, (width * height) as usize);
        for row in data[..pixels].chunks_mut(width) {
            let at = number * 8 % (width - 16);
            row[at..at + 16].fill(235);
        }
        data[pixels..].fill(128);
        data
    }

    fn check(kind: Kind) {
        let _turn = turn();
        let _media = MediaFoundation::start().unwrap();
        let size = (640, 360);
        let found = list(kind).unwrap();
        if found.is_empty() && kind == Kind::Hardware {
            return eprintln!("this PC has no hardware encoder");
        }
        let mut encoder = Encoder::open_one_of(found, size, Style::default()).unwrap();
        let frame = SECOND / 60;
        let mut packets = Vec::new();
        for i in 0..150 {
            // Real pictures do not come at even times, and there are gaps between them.
            let time = 7 * SECOND + i * frame + if i > 100 { SECOND } else { i % 3 * 9000 };
            packets.extend(
                encoder.encode(&picture(size.0, size.1, i as usize), time, i == 77).unwrap(),
            );
        }
        let kind = encoder.output_type(&packets[0]).unwrap();
        assert!(unsafe { kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) }.unwrap() > 8);
        packets.extend(encoder.finish().unwrap());

        assert_eq!(packets.len(), 150);
        assert!(packets.is_sorted_by_key(|packet| packet.time));
        assert_eq!(packets[0].time, 7 * SECOND);
        assert_eq!(packets[149].time, 8 * SECOND + 149 * frame);
        let keys: Vec<usize> = (0..150).filter(|&i| packets[i].key).collect();
        println!("{keys:?}, {} bytes", packets.iter().map(|p| p.data.len()).sum::<usize>());
        assert!(keys.starts_with(&[0]) && keys.contains(&77), "{keys:?}");
        assert!(keys.windows(2).all(|pair| pair[1] - pair[0] <= 60), "{keys:?}");
        assert!(sequence_header(&packets[0].data).len() > 8);
    }

    /// Like a driver that lets an encoder open, but refuses its first picture.
    #[test]
    fn another_encoder_takes_over() {
        let _turn = turn();
        let _media = MediaFoundation::start().unwrap();
        let size = (640, 360);
        let mut encoder = Encoder::open(size, Style::default()).unwrap();
        encoder.active =
            Active::prepare(&list(Kind::Software).unwrap()[0], size, Style::default()).unwrap();
        unsafe { encoder.active.transform.SetInputType(0, None, 0).unwrap() };
        encoder.others = list(Kind::Software).unwrap();
        let mut packets = Vec::new();
        for i in 0..5 {
            let data = picture(size.0, size.1, i);
            packets.extend(encoder.encode(&data, i as i64 * SECOND / 60, false).unwrap());
        }
        packets.extend(encoder.finish().unwrap());
        assert_eq!(packets.len(), 5);
        assert!(packets[0].key);
    }

    /// Opens and closes encoders for ten seconds. Only useful several times at once, because the
    /// crash that this looks for needs a busy PC.
    #[test]
    #[ignore]
    fn closing_never_crashes() {
        let _media = MediaFoundation::start().unwrap();
        let (start, size) = (Instant::now(), (640, 360));
        let mut rounds = 0;
        while start.elapsed() < Duration::from_secs(10) {
            let mut encoder = Encoder::open(size, Style::default()).unwrap();
            let data = picture(size.0, size.1, rounds);
            for i in 0..60 {
                encoder.encode(&data, i * SECOND / 60, false).unwrap();
            }
            encoder.finish().unwrap();
            rounds += 1;
        }
        println!("{rounds} rounds");
    }

    #[test]
    fn hardware_makes_video() {
        check(Kind::Hardware);
    }

    #[test]
    fn software_makes_video() {
        check(Kind::Software);
    }
}
