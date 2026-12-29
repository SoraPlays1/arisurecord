//! Checks a real card without opening the window: `cargo run --release --example check`.
//!
//! Prints the devices found, then the picture speed and sound level over a few seconds.
//! Sound is kept muted.
//!
//! Options: `--seconds N`, `--save FILE` to keep one picture as the card sent it, and
//! `--mode WIDTHxHEIGHT@FPS` with an optional `:mjpeg` or `:nv12`. `--device NAME` checks that card
//! or webcam instead of the one that looks like a capture card.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use arisurecord::audio::Audio;
use arisurecord::devices::{SavedCard, SoundChoice};
use arisurecord::exhibit::Exhibit;
use arisurecord::modes::{Mode, PixelFormat, menu_modes};
use arisurecord::video::{Layout, Phase, Video};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let option = |name: &str| {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
    };
    let seconds: u64 = option("--seconds").and_then(|s| s.parse().ok()).unwrap_or(8);
    let mode = option("--mode").map(|text| parse_mode(text).expect("use WIDTHxHEIGHT@FPS"));

    let device =
        option("--device").map(|name| SavedCard { name: name.into(), link: String::new() });

    let started = Instant::now();
    let (wake, woken) = std::sync::mpsc::channel();
    let wake = Mutex::new(wake);
    let video = Video::start(Exhibit::Card, device, mode, move || {
        let _ = wake.lock().unwrap().send(());
    });
    let audio = Audio::start(Some(SoundChoice::Auto), 1.0, true, || {}).expect("audio");

    let mut arrivals = Vec::new();
    let mut card = None;
    let mut phase = None;
    let mut peak = 0f32;
    let mut delays = Vec::new();
    let mut shape = None;
    let save = option("--save");
    let mut brightness = (255u8, 0u8);
    while started.elapsed() < Duration::from_secs(seconds) {
        let _ = woken.recv_timeout(Duration::from_millis(50));
        let status = video.status();
        if phase != Some(status.phase) {
            println!("{:6.2}s  {:?}", started.elapsed().as_secs_f32(), status.phase);
            phase = Some(status.phase);
        }
        if status.card != card {
            card = status.card.clone();
            audio.play(Some(SoundChoice::Auto), status.card.clone());
        }
        if let Some(picture) = video.take_picture() {
            if arrivals.is_empty() {
                println!("{:6.2}s  first picture", started.elapsed().as_secs_f32());
            }
            arrivals.push(picture.arrived);
            shape = Some((picture.width, picture.height, picture.layout, picture.color));
            if let (Some(path), 60) = (save, arrivals.len()) {
                std::fs::write(path, &picture.data).expect("could not save the picture");
            }
            let step = if picture.layout == Layout::Yuy2 { 2 } else { 1 };
            let size = (picture.width * picture.height) as usize * step;
            for y in picture.data[..size].iter().step_by(step * 97) {
                brightness = (brightness.0.min(*y), brightness.1.max(*y));
            }
            video.recycle(picture);
        }
        let health = audio.health();
        peak = peak.max(health.peak);
        delays.push(health.delay_ms);
    }

    let status = video.status();
    println!("\nCards:  {:?}", status.cards.iter().map(|c| &c.name).collect::<Vec<_>>());
    println!("Using:  {:?}", status.card.map(|c| c.name));
    println!("Mode:   {:?}  as {shape:?}", status.mode.map(|m| (m.label(), m.format)));
    let (dark, light) = brightness;
    println!("Light:  from {dark} to {light}, where black is 16 and white is 235");
    println!("Menu:   {} modes", menu_modes(&status.modes).len());

    let gaps: Vec<f64> = arrivals
        .windows(2)
        .skip(30) // The first half second is the card warming up.
        .map(|pair| (pair[1] - pair[0]).as_secs_f64() * 1000.0)
        .collect();
    if gaps.is_empty() {
        println!("Speed:  not enough pictures ({})", arrivals.len());
    } else {
        let average = gaps.iter().sum::<f64>() / gaps.len() as f64;
        let worst = gaps.iter().copied().fold(0.0, f64::max);
        println!(
            "Speed:  {:.2} fps over {} pictures, longest gap {worst:.1} ms",
            1000.0 / average,
            gaps.len()
        );
    }

    let sound = audio.status();
    let health = audio.health();
    delays.sort_unstable();
    println!("Sound:  {:?} -> {:?}", sound.input.map(|s| s.name), sound.output);
    println!(
        "        loudest {peak:.4}, delay typically {} ms, at most {} ms, {} skips, {} dropouts",
        delays[delays.len() / 2],
        delays[delays.len() - 1],
        health.skips,
        health.dropouts
    );
    if status.phase != Phase::Live {
        std::process::exit(1);
    }
}

fn parse_mode(text: &str) -> Option<Mode> {
    let (size, format) = text.split_once(':').unwrap_or((text, "yuy2"));
    let (size, fps) = size.split_once('@')?;
    let (width, height) = size.split_once('x')?;
    Some(Mode {
        width: width.parse().ok()?,
        height: height.parse().ok()?,
        fps_num: fps.parse().ok()?,
        fps_den: 1,
        format: match format {
            "yuy2" => PixelFormat::Yuy2,
            "nv12" => PixelFormat::Nv12,
            "mjpeg" => PixelFormat::Mjpeg,
            _ => return None,
        },
    })
}
