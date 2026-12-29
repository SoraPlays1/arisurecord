//! Writes an edited clip into a new file.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread::{self, JoinHandle};

use eframe::egui::mutex::RwLock;
use eframe::egui::{Color32, Painter, Rect, pos2};
use eframe::egui_wgpu::{RenderState, Renderer, RendererOptions};
use eframe::wgpu;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use crate::audio::RATE;
use crate::canvas::{self, Canvas};
use crate::capture::video_size;
use crate::clip_file::ClipFile;
use crate::clips::{Style, VideoType};
use crate::clock::SECOND;
use crate::edit::{Edit, title};
use crate::effects::Effects;
use crate::encoder::{Encoder, MediaFoundation, Packet};
use crate::extras::{self, Props};
use crate::gpu::Screen;
use crate::layout::fit;
use crate::recorder::cannot_save;
use crate::reel::{Band, Reel};
use crate::theme;
use crate::video::Picture;

/// How many pictures are on their way at once: to be drawn, and to come back.
const AHEAD: usize = 4;

/// What to write, and where to.
pub struct Job {
    pub edit: Edit,
    pub path: PathBuf,
    pub video_type: VideoType,
    pub style: Style,
}

/// An edited clip that is being written.
pub struct Export {
    path: PathBuf,
    /// How much is done, in thousandths.
    progress: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Export {
    /// `wake` is called whenever there is some progress.
    pub fn start(gpu: &RenderState, job: Job, wake: impl Fn() + Send + 'static) -> Self {
        let (progress, stop) = (Arc::<AtomicU32>::default(), Arc::<AtomicBool>::default());
        let (gpu, path) = (own_renderer(gpu), job.path.clone());
        let (done, asked) = (progress.clone(), stop.clone());
        let thread = thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            write(&gpu, &job, &asked, |thousandths| {
                if done.swap(thousandths, Ordering::Relaxed) != thousandths {
                    wake();
                }
            })
        });
        Self { path, progress, stop, thread: Some(thread) }
    }

    /// From 0 to 1.
    pub fn progress(&self) -> f32 {
        self.progress.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Stops and removes what there is of the file.
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// The finished file, or why there is none. Nothing while it is still being written.
    pub fn result(&mut self) -> Option<Result<PathBuf, String>> {
        let thread = self.thread.take_if(|thread| thread.is_finished())?;
        let result = thread.join().unwrap_or_else(|_| Err("Something went wrong.".into()));
        Some(result.map(|()| self.path.clone()))
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The same graphics card with a renderer of its own. The one of the window can only do one thing at
/// a time.
fn own_renderer(gpu: &RenderState) -> RenderState {
    let options = RendererOptions { dithering: false, ..RendererOptions::default() };
    let renderer = Renderer::new(&gpu.device, gpu.target_format, options);
    RenderState { renderer: Arc::new(RwLock::new(renderer)), ..gpu.clone() }
}

fn cannot_read(file: &Path) -> String {
    format!("“{}” can't be read. Is it still there?", title(file))
}

fn write(
    gpu: &RenderState,
    job: &Job,
    stop: &AtomicBool,
    progress: impl Fn(u32),
) -> Result<(), String> {
    let failed = |error: windows::core::Error| cannot_save(&error.message());
    let _media = MediaFoundation::start().map_err(failed)?;
    let size = video_size(job.edit.size());
    if let Some(folder) = job.path.parent() {
        fs::create_dir_all(folder).map_err(|error| cannot_save(&error.to_string()))?;
    }
    // Half a clip must not look like a whole one.
    let unfinished = job.path.with_extension("unfinished");
    let result = write_to(gpu, job, size, &unfinished, stop, progress).and_then(|()| {
        fs::rename(&unfinished, &job.path).map_err(|error| cannot_save(&error.to_string()))
    });
    if result.is_err() {
        let _ = fs::remove_file(&unfinished);
    }
    result
}

/// Reads all pictures, each with nothing in its place if it is the same as the one before.
fn read(edit: Edit, fps: u32, count: i64) -> Receiver<Result<Option<Picture>, String>> {
    let (send, pictures) = sync_channel(AHEAD);
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let _media = MediaFoundation::start();
        let edit = Arc::new(edit);
        let mut reel = Reel::new(edit.clone());
        for number in 0..count {
            let time = middle(number, fps);
            let next = match reel.go_to(time) {
                Ok(true) => Ok(reel.picture()),
                Ok(false) => Ok(None),
                Err(_) => {
                    let piece = edit.find(time).map(|(i, _)| &edit.pieces[i]);
                    Err(piece.map_or_else(String::new, |piece| cannot_read(&piece.file)))
                }
            };
            // Nobody wants the rest if writing has stopped.
            if send.send(next).is_err() {
                return;
            }
        }
    });
    pictures
}

/// The middle of the time in which a picture is shown. Clips are never quite even, and there the
/// right one is found most surely.
fn middle(number: i64, fps: u32) -> i64 {
    (number * 2 + 1) * SECOND / i64::from(fps) / 2
}

fn write_to(
    gpu: &RenderState,
    job: &Job,
    size: (u32, u32),
    path: &Path,
    stop: &AtomicBool,
    progress: impl Fn(u32),
) -> Result<(), String> {
    let failed = |error: windows::core::Error| cannot_save(&error.message());
    let (edit, fps) = (&job.edit, job.style.fps);
    let length = edit.length();
    let count = (length * i64::from(fps) / SECOND).max(1);
    let pictures = read(edit.clone(), fps, count);

    let canvas = Canvas::new(gpu, size);
    canvas.ctx().set_fonts(theme::fonts(canvas.ctx()));
    let props = Props::load(gpu, edit);
    let mut screen = Screen::new(&gpu.device);
    let mut spare: Vec<_> = (0..AHEAD).map(|_| canvas.buffer(&gpu.device)).collect();
    let mut drawn: VecDeque<(i64, wgpu::Buffer, wgpu::SubmissionIndex)> = VecDeque::new();
    let mut output = Output {
        encoder: Encoder::open(size, job.style).map_err(failed)?,
        file: None,
        band: Band::new(Arc::new(edit.clone())),
        path,
        video_type: job.video_type,
        length,
    };

    let mut data = Vec::new();
    for number in 0..count + AHEAD as i64 {
        if stop.load(Ordering::Acquire) {
            return Err("The clip was not saved, because you stopped it.".into());
        }
        // The oldest picture comes back when all are on their way, and in the end one by one.
        if (spare.is_empty() || number >= count)
            && let Some((oldest, buffer, sent)) = drawn.pop_front()
        {
            let wait = wgpu::PollType::Wait { submission_index: Some(sent), timeout: None };
            let _ = gpu.device.poll(wait);
            data.clear();
            if !canvas::read(&buffer, size, &mut data) {
                return Err("The graphics card stopped working.".into());
            }
            buffer.unmap();
            spare.push(buffer);
            output.picture(&data, oldest * SECOND / i64::from(fps)).map_err(failed)?;
            progress((oldest * 1000 / count) as u32);
        }
        if number >= count {
            continue;
        }
        match pictures.recv() {
            Ok(Ok(Some(picture))) => screen.show(gpu, &picture, &Effects::default()),
            Ok(Ok(None)) => {}
            Ok(Err(problem)) => return Err(problem),
            Err(_) => return Err("Something went wrong while reading the clips.".into()),
        }
        let Some(buffer) = spare.pop() else { continue };
        let sent = canvas.draw(gpu, &buffer, true, |painter| {
            draw(painter, painter.clip_rect(), &screen, edit, middle(number, fps), &props);
        });
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        drawn.push_back((number, buffer, sent));
    }
    output.finish().map_err(failed)
}

/// Draws a moment of an edited clip into `area`.
pub fn draw(painter: &Painter, area: Rect, screen: &Screen, edit: &Edit, time: i64, props: &Props) {
    if let Some((image, size)) = screen.image() {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(image, fit(size, area), whole, Color32::WHITE);
    }
    extras::draw(painter, area, edit, time, props);
}

/// The file, with what is needed to make its video and its sound.
struct Output<'a> {
    encoder: Encoder,
    file: Option<ClipFile>,
    band: Band,
    path: &'a Path,
    video_type: VideoType,
    length: i64,
}

impl Output<'_> {
    fn picture(&mut self, data: &[u8], time: i64) -> windows::core::Result<()> {
        let done = self.encoder.encode(data, time, false)?;
        self.write(done)
    }

    fn write(&mut self, packets: Vec<Packet>) -> windows::core::Result<()> {
        for packet in packets {
            if self.file.is_none() && packet.key {
                let kind = self.encoder.output_type(&packet)?;
                self.file = Some(ClipFile::create(self.path, self.video_type, &kind, 0)?);
            }
            if let Some(file) = &mut self.file {
                file.picture(&packet)?;
            }
            self.sound(packet.time)?;
        }
        Ok(())
    }

    /// Writes the sound up to a certain time, at least a tenth of a second at once.
    fn sound(&mut self, until: i64) -> windows::core::Result<()> {
        let Some(file) = &mut self.file else { return Ok(()) };
        let end = until * i64::from(RATE) / SECOND;
        let missing = end - file.frames();
        if missing < i64::from(RATE) / 10 && until < self.length {
            return Ok(());
        }
        let mix = self.band.mix(file.frames(), missing.max(0) as usize);
        let whole = |s: f32| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        let sound: Vec<i16> = mix.into_iter().flat_map(|frame| frame.map(whole)).collect();
        file.sound(&sound)
    }

    fn finish(mut self) -> windows::core::Result<()> {
        let rest = self.encoder.drain()?;
        self.write(rest)?;
        self.sound(self.length)?;
        match self.file.take() {
            Some(file) => file.finish(self.length),
            None => Err(windows::Win32::Foundation::E_FAIL.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use image::{Rgba, RgbaImage};

    use super::*;
    use crate::edit::{Extra, Piece, Side, What, new_text};
    use crate::footage::tests::{Folder, SIZE, clip, number};
    use crate::footage::{self, PictureReader, SoundReader};
    use crate::gpu;

    fn wait(export: &mut Export) -> Result<PathBuf, String> {
        let start = Instant::now();
        loop {
            if let Some(result) = export.result() {
                return result;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "it never ended");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn job(edit: &Edit, path: PathBuf, video_type: VideoType) -> Job {
        Job { edit: edit.clone(), path, video_type, style: Style::default() }
    }

    #[test]
    fn the_file_is_what_was_edited() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("export");
        let gpu = gpu::tests::gpu();
        let mut edit = Edit::default();
        // The second one is smaller and has another shape, so it gets black edges.
        for (name, size) in [("a.mp4", SIZE), ("b.mp4", (320, 240))] {
            clip(&folder.0.join(name), VideoType::Mp4, 3, size);
            edit.add(Piece::new(folder.0.join(name), 3 * SECOND, size));
        }
        edit.trim(0, Side::Start, SECOND);
        let red = folder.0.join("red.png");
        RgbaImage::from_pixel(64, 64, Rgba([230, 0, 18, 255])).save(&red).unwrap();
        let what = What::Picture { file: red, at: pos2(0.25, 0.25), size: 0.1 };
        edit.extras.push(Extra { from: SECOND, to: 2 * SECOND, what });
        edit.extras.push(Extra { from: 0, to: SECOND, what: new_text() });

        for video_type in [VideoType::Mp4, VideoType::Mkv] {
            let path = folder.0.join("done").with_extension(video_type.extension());
            let mut export = Export::start(&gpu, job(&edit, path.clone(), video_type), || ());
            assert_eq!(wait(&mut export).unwrap(), path);
            assert!(export.progress() > 0.9);
            assert!(!path.with_extension("unfinished").exists());
            let facts = footage::facts(&path).unwrap();
            assert_eq!(facts.size, Some(SIZE));
            assert!((facts.length - 5 * SECOND).abs() < SECOND / 25, "{}", facts.length);

            let mut reader = PictureReader::open(&path).unwrap();
            for i in 0..300 {
                assert!(reader.go_to(middle(i, 60)).unwrap());
                let picture = reader.picture().unwrap();
                let expected = if i < 120 { (i + 60) % 40 } else { (i - 120) % 40 };
                assert_eq!(number(&picture), expected, "picture {i}");
                let light = |x: usize, y: usize| picture.data[y * SIZE.0 as usize + x];
                let red = (57..=62).contains(&light(160, 90)) && {
                    let at = (SIZE.0 * SIZE.1) as usize + 45 * SIZE.0 as usize + 160;
                    picture.data[at + 1] > 200
                };
                assert_eq!(red, (60..120).contains(&i), "picture {i}");
                // Letters are white, with a dark edge around them.
                let row = (0..SIZE.0 as usize).map(|x| light(x, 295));
                let (dark, white) = row.fold((255, 0), |(d, w), l| (d.min(l), w.max(l)));
                assert_eq!(dark < 40 && white > 232, i < 60, "picture {i}: {dark} {white}");
                assert_eq!(light(2, 180) < 20, i >= 120, "picture {i}");
            }
            let mut sound = SoundReader::open(&path).unwrap();
            let mut mix = vec![[0.0; 2]; 5 * 48_000];
            sound.add(0, &mut mix, |_| 1.0).unwrap();
            let beep = |from: usize| {
                mix[from * 48..(from + 40) * 48].iter().map(|f| f[0].abs()).fold(0.0, f32::max)
            };
            for time in [530, 1530, 2530, 3530, 4530] {
                assert!(beep(time) > 0.4 && beep(time - 200) < 0.02, "at {time}");
            }
        }

        let mut stopped =
            Export::start(&gpu, job(&edit, folder.0.join("no.mp4"), VideoType::Mp4), || ());
        stopped.cancel();
        assert!(wait(&mut stopped).unwrap_err().contains("you stopped it"));
        edit.pieces[1].file = folder.0.join("gone.mp4");
        let mut broken =
            Export::start(&gpu, job(&edit, folder.0.join("no.mp4"), VideoType::Mp4), || ());
        assert_eq!(wait(&mut broken).unwrap_err(), "“gone” can't be read. Is it still there?");
        let left: Vec<_> = fs::read_dir(&folder.0).unwrap().flatten().map(|f| f.path()).collect();
        assert!(left.iter().all(|path| !path.to_string_lossy().contains("no.")), "{left:?}");
    }

    /// Full HD has to be faster than watching it.
    #[test]
    fn large_clips_do_not_take_long() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("speed");
        let gpu = gpu::tests::gpu();
        let mut edit = Edit::default();
        clip(&folder.0.join("a.mp4"), VideoType::Mp4, 5, (1920, 1080));
        edit.add(Piece::new(folder.0.join("a.mp4"), 5 * SECOND, (1920, 1080)));
        edit.extras.push(Extra { from: 0, to: 5 * SECOND, what: new_text() });
        let start = Instant::now();
        let job = job(&edit, folder.0.join("b.mp4"), VideoType::Mp4);
        wait(&mut Export::start(&gpu, job, || ())).unwrap();
        println!("5 seconds of Full HD were written in {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
