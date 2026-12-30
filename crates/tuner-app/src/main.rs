//! Tuner: Pure-Rust spatial sound & per-device equalizer for Windows.

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod apo_installer;
mod atmos_player;
mod audio_devices;
mod audition;
mod chrome;
mod file_dialog;
mod nyx;
mod startup;
mod theme;
mod tray;
mod ui;
mod updater;

use anyhow::{Context, Result};
use std::path::PathBuf;

fn data_directory() -> Result<PathBuf> {
    let path = match std::env::var_os("TUNER_DATA") {
        Some(custom) => PathBuf::from(custom),
        None => directories::ProjectDirs::from("com", "Tuner", "Tuner")
            .context("no home directory")?
            .data_dir()
            .to_path_buf(),
    };
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

#[cfg(windows)]
fn acquire_single_instance() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let name: Vec<u16> = "Local\\TunerAudioAppSingleInstance_v1"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let title: Vec<u16> = "Tuner".encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
                if !hwnd.0.is_null() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            return None;
        }
        Some(handle)
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // Handle UAC-elevated APO install/attach/detach commands without opening GUI.
    if let Some(code) = apo_installer::maybe_handle_elevated_cli(&args) {
        std::process::exit(code);
    }

    // Visual QA helper for capturing the custom dark tray menu
    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--screenshot-tray-menu") {
        if let Some(out) = args.get(pos + 1) {
            tray::capture_dark_menu_screenshot(std::path::Path::new(out))?;
            return Ok(());
        }
    }

    let data_dir = data_directory()?;

    // Ultra-low-RAM pure-Win32 tray daemon mode (`--tray` or Windows startup `--minimized`):
    // NEVER loads OpenGL / eframe / NVIDIA drivers (~5–8 MB RAM vs ~85 MB GUI!).
    if args.iter().any(|a| a == "--tray" || a == "--minimized") {
        return tray::run_tray_daemon(data_dir);
    }

    let pending_update = updater::PendingLaunch::take();

    // Prevent duplicate GUI instances unless running automated screenshot capture or update handoff
    #[cfg(windows)]
    let _instance_guard =
        if std::env::var_os("TUNER_FRAME").is_none() && pending_update.is_none() {
            match acquire_single_instance() {
                Some(h) => Some(h),
                None => return Ok(()),
            }
        } else {
            None
        };

    // Ensure the lightweight pure-Win32 tray icon & hotkey daemon is running alongside the GUI
    tray::ensure_tray_daemon_running();

    let init_size = std::env::var("TUNER_WINDOW_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
        })
        .unwrap_or([1240.0, 820.0]);

    let options = eframe::NativeOptions {
        vsync: true,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Tuner")
            .with_decorations(false)
            .with_transparent(true)
            .with_taskbar(true)
            .with_inner_size(init_size)
            .with_min_inner_size([960.0, 640.0])
            .with_icon(theme::app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Tuner",
        options,
        Box::new(move |cc| {
            chrome::style_window(cc);
            let app = ui::TunerApp::new(cc, data_dir);
            if let Some(update) = pending_update {
                let _ = update.acknowledge();
                let _ = std::thread::Builder::new()
                    .name("tuner-update-handoff".into())
                    .spawn(move || {
                        let _ = update.complete();
                    });
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
