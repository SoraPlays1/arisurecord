// Without this, Windows opens a console window next to the app.
#![windows_subsystem = "windows"]

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arisurecord::app::{App, SMALLEST_WINDOW, WINDOW_SIZE};
use arisurecord::{NAME, old_name};
use eframe::egui_wgpu::{SurfaceConfig, WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use eframe::{egui, wgpu};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON,
    SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
};
use windows::core::PCWSTR;

fn main() -> eframe::Result {
    let exe = std::env::current_exe().unwrap_or_default();
    let restart = Arc::new(AtomicBool::new(false));
    old_name::bring_settings();

    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::DX12;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(NAME)
            .with_app_id(NAME)
            // Empty, so that eframe leaves the logo from `show_logo` alone.
            .with_icon(Arc::new(egui::IconData::default()))
            .with_inner_size(WINDOW_SIZE)
            .with_min_inner_size(SMALLEST_WINDOW),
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
    let (app_exe, app_restart) = (exe.clone(), restart.clone());
    let result = eframe::run_native(
        NAME,
        options,
        Box::new(|cc| {
            show_logo(cc);
            Ok(Box::new(App::new(cc, app_exe, app_restart)?))
        }),
    );
    // By now the card is free and the settings are saved, so the new version can take over.
    if restart.load(Ordering::Acquire) {
        let _ = Command::new(exe).spawn();
    }
    result
}

/// Shows the logo in the title bar and the taskbar.
///
/// The icon file has a separate drawing for each size. eframe would shrink a single one, which
/// blurs pixel art.
fn show_logo(window: &impl HasWindowHandle) {
    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else {
        return;
    };
    // The number build.rs gives the icon.
    let logo = PCWSTR(std::ptr::without_provenance(1));
    let sizes = [(ICON_BIG, SM_CXICON, SM_CYICON), (ICON_SMALL, SM_CXSMICON, SM_CYSMICON)];
    unsafe {
        let Ok(exe) = GetModuleHandleW(None) else { return };
        for (kind, width, height) in sizes {
            let (width, height) = (GetSystemMetrics(width), GetSystemMetrics(height));
            let icon = LoadImageW(Some(exe.into()), logo, IMAGE_ICON, width, height, LR_SHARED);
            if let Ok(icon) = icon {
                let window = HWND(handle.hwnd.get() as *mut _);
                let (kind, icon) = (WPARAM(kind as usize), LPARAM(icon.0 as isize));
                SendMessageW(window, WM_SETICON, Some(kind), Some(icon));
            }
        }
    }
}
