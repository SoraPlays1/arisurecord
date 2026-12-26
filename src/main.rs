// Without this, Windows opens a console window next to the app.
#![windows_subsystem = "windows"]

use std::sync::Arc;

use arisuviewer::app::App;
use eframe::egui_wgpu::{SurfaceConfig, WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::{egui, wgpu};

fn main() -> eframe::Result {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::DX12;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Arisuviewer")
            .with_app_id("Arisuviewer")
            .with_icon(Arc::new(icon()))
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([480.0, 270.0]),
        wgpu_options: WgpuConfiguration {
            wgpu_setup: WgpuSetup::CreateNew(setup),
            surface: SurfaceConfig {
                // Always shows the newest picture without tearing and without waiting in line.
                present_mode: wgpu::PresentMode::Mailbox,
                desired_maximum_frame_latency: Some(1),
            },
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native("Arisuviewer", options, Box::new(|cc| Ok(Box::new(App::new(cc)?))))
}

/// A play triangle on a rounded square, drawn here to avoid shipping an image file.
fn icon() -> egui::IconData {
    const SIZE: i32 = 64;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let edge = |v: i32| (12 - v.min(SIZE - 1 - v)).max(0);
            let inside = edge(x).pow(2) + edge(y).pow(2) <= 144;
            let triangle = x >= 24 && (y - 32).abs() * 3 <= (46 - x) * 2;
            rgba.extend(match (inside, triangle) {
                (false, _) => [0, 0, 0, 0],
                (true, false) => [32, 110, 220, 255],
                (true, true) => [255, 255, 255, 255],
            });
        }
    }
    egui::IconData { rgba, width: SIZE as u32, height: SIZE as u32 }
}
