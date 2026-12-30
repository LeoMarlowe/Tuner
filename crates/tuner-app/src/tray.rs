//! Ultra-low-RAM pure-Win32 System Tray Daemon, Global Shortcuts (`Ctrl+Alt+T`, `Ctrl+Alt+P`),
//! and Bespoke Dark Obsidian Rounded Custom Tray Menu.
//!
//! Runs completely without OpenGL / `eframe` / GPU drivers (`tuner.exe --tray` or `--minimized`),
//! keeping background RAM at ~5–8 MB while maintaining live per-device IPC, hotplug detection,
//! global hotkeys, instant left-click GUI launch/restore, and a custom dark menu matching Tuner's UI.

use std::path::{Path, PathBuf};
use tuner_core::ipc::{DspParamsPod, SharedMemory};
use tuner_core::profile::{discover_hrirs, ProfileSlot, TunerStore};

#[cfg(windows)]
const TRAY_WINDOW_CLASS: &str = "TunerTrayMessageWindow";
#[cfg(windows)]
const MENU_WINDOW_CLASS: &str = "TunerDarkTrayMenuWindow";
#[cfg(windows)]
const TRAY_DAEMON_MUTEX: &str = "Local\\TunerTrayDaemon_v1";
#[cfg(windows)]
const FORCE_QUIT_EVENT: &str = "Local\\TunerForceQuitEvent_v1";

#[cfg(windows)]
const WM_TRAY_ICON: u32 = 0x8001;
#[cfg(windows)]
const WM_TRAY_RELOAD_CONFIG: u32 = 0x8002;
#[cfg(windows)]
const WM_TRAY_DEVICE_EVENT: u32 = 0x8003;
#[cfg(windows)]
const WM_TRAY_DESTROY: u32 = 0x8004;

#[cfg(windows)]
const HOTKEY_TOGGLE_POWER: i32 = 1;
#[cfg(windows)]
const HOTKEY_CYCLE_PROFILE: i32 = 2;

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Locate the running tray daemon window (checks top-level hidden window first, plus legacy `HWND_MESSAGE`).
#[cfg(windows)]
fn find_tray_daemon_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, HWND_MESSAGE};
    let cls = wide(TRAY_WINDOW_CLASS);
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            if !hwnd.0.is_null() {
                return Some(hwnd);
            }
        }
        if let Ok(hwnd) = FindWindowExW(HWND_MESSAGE, None, PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            if !hwnd.0.is_null() {
                return Some(hwnd);
            }
        }
    }
    None
}

/// Ensure the lightweight pure-Win32 tray daemon is running in the background.
/// Safe to call on GUI startup; pings an existing daemon to self-heal its tray icon if needed.
pub fn ensure_tray_daemon_running() {
    #[cfg(windows)]
    {
        if std::env::var_os("TUNER_FRAME").is_some() {
            return;
        }
        use std::os::windows::process::CommandExt;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        if let Some(hwnd) = find_tray_daemon_hwnd() {
            unsafe {
                let _ = PostMessageW(hwnd, WM_TRAY_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
            }
            return;
        }
        if let Ok(exe) = std::env::current_exe() {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--tray").creation_flags(CREATE_NO_WINDOW);
            if let Some(dir) = std::env::var_os("TUNER_DATA") {
                cmd.env("TUNER_DATA", dir);
            }
            let _ = cmd.spawn();
        }
    }
}

/// Notify the running tray daemon to reload `config.json` (updates tray icon, tooltip, and hotkeys).
pub fn notify_tray_reload() {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        if let Some(hwnd) = find_tray_daemon_hwnd() {
            unsafe {
                let _ = PostMessageW(hwnd, WM_TRAY_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Ask the running tray daemon to shut down cleanly (used on full Quit or self-update handoff).
pub fn notify_tray_quit() {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        if let Some(hwnd) = find_tray_daemon_hwnd() {
            unsafe {
                let _ = PostMessageW(hwnd, WM_TRAY_DESTROY, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Check (and reset) whether the tray daemon requested the GUI to perform a full Quit.
pub fn take_force_quit_signal() -> bool {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            OpenEventW, ResetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, SYNCHRONIZATION_ACCESS_RIGHTS,
        };
        let name = wide(FORCE_QUIT_EVENT);
        unsafe {
            let Ok(h) = OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000),
                false,
                PCWSTR(name.as_ptr()),
            ) else {
                return false;
            };
            let signaled = WaitForSingleObject(h, 0) == WAIT_OBJECT_0;
            if signaled {
                let _ = ResetEvent(h);
            }
            let _ = CloseHandle(h);
            signaled
        }
    }
    #[cfg(not(windows))]
    false
}

/// Find an already-open Tuner GUI window and bring it to the foreground, or launch `tuner.exe` cleanly.
#[cfg(windows)]
fn open_or_focus_gui() {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let title = wide("Tuner");
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                return;
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--ui");
        if let Some(dir) = std::env::var_os("TUNER_DATA") {
            cmd.env("TUNER_DATA", dir);
        }
        let _ = cmd.spawn();
    }
}

/// Signal any open Tuner GUI window to exit completely (not minimize to tray).
#[cfg(windows)]
fn signal_gui_force_quit() {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, LPARAM, WPARAM};
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};

    unsafe {
        let ev_name = wide(FORCE_QUIT_EVENT);
        if let Ok(ev) = CreateEventW(None, true, false, PCWSTR(ev_name.as_ptr())) {
            let _ = SetEvent(ev);
            let title = wide("Tuner");
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
                if !hwnd.0.is_null() {
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            // Brief grace wait so GUI reads the signaled event before we close our handle
            std::thread::sleep(std::time::Duration::from_millis(80));
            let _ = CloseHandle(ev);
        }
    }
}

/// Ask Windows Memory Manager to trim unused initialization pages from our pure-Win32 tray daemon.
#[cfg(windows)]
fn trim_working_set() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn SetProcessWorkingSetSize(hprocess: isize, min: usize, max: usize) -> i32;
    }
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Promote Tuner's Windows 11 tray icon out of the hidden overflow chevron (`^`) on first registration,
/// ONLY if the user hasn't already made an explicit visibility choice (`IsPromoted` value is absent).
/// If the user ever intentionally hides Tuner in Windows Settings (`IsPromoted = 0`), we strictly respect it!
#[cfg(windows)]
fn promote_tray_icon_if_unset() {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
    };

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe_str = exe.to_string_lossy().to_string();
    let root_path = wide(r"Control Panel\NotifyIconSettings");
    let exe_val_name = wide("ExecutablePath");
    let promoted_val_name = wide("IsPromoted");

    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(root_path.as_ptr()),
            0,
            KEY_READ,
            &mut root,
        )
        .is_err()
        {
            return;
        }

        let mut idx = 0u32;
        loop {
            let mut sub_buf = [0u16; 128];
            let mut sub_len = sub_buf.len() as u32;
            if RegEnumKeyExW(
                root,
                idx,
                PWSTR(sub_buf.as_mut_ptr()),
                &mut sub_len,
                None,
                PWSTR::null(),
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            idx += 1;

            let mut sub = HKEY::default();
            if RegOpenKeyExW(
                root,
                PCWSTR(sub_buf.as_ptr()),
                0,
                KEY_READ | KEY_SET_VALUE,
                &mut sub,
            )
            .is_err()
            {
                continue;
            }

            let mut ty = REG_VALUE_TYPE::default();
            let mut sz = 0u32;
            let matches_exe = if RegQueryValueExW(
                sub,
                PCWSTR(exe_val_name.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut sz),
            )
            .is_ok()
                && ty == REG_SZ
                && sz >= 2
            {
                let mut raw = vec![0u8; sz as usize];
                if RegQueryValueExW(
                    sub,
                    PCWSTR(exe_val_name.as_ptr()),
                    None,
                    Some(&mut ty),
                    Some(raw.as_mut_ptr()),
                    Some(&mut sz),
                )
                .is_ok()
                {
                    let u16s: Vec<u16> = raw
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let trimmed = u16s.split(|&c| c == 0).next().unwrap_or(&[]);
                    String::from_utf16_lossy(trimmed).eq_ignore_ascii_case(&exe_str)
                } else {
                    false
                }
            } else {
                false
            };

            if matches_exe {
                // Only set IsPromoted = 1 when Windows hasn't recorded an explicit user preference yet.
                let mut p_sz = 0u32;
                let has_pref = RegQueryValueExW(
                    sub,
                    PCWSTR(promoted_val_name.as_ptr()),
                    None,
                    None,
                    None,
                    Some(&mut p_sz),
                )
                .is_ok();
                if !has_pref {
                    let one = 1u32.to_le_bytes();
                    let _ = RegSetValueExW(
                        sub,
                        PCWSTR(promoted_val_name.as_ptr()),
                        0,
                        REG_DWORD,
                        Some(&one),
                    );
                }
            }
            let _ = RegCloseKey(sub);
        }
        let _ = RegCloseKey(root);
    }
}

/// Build a crisp DPI-aware Win32 HICON matching Tuner's acoustic medallion logo.
/// For the active state, loads our embedded multi-resolution `Tuner.ico` (Resource ID 1) at exact
/// Windows small-icon DPI dimensions so it stays razor-sharp even on dark taskbars.
#[cfg(windows)]
unsafe fn create_tray_hicon(active: bool) -> windows::Win32::UI::WindowsAndMessaging::HICON {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, GetSystemMetrics, LoadImageW, HICON, ICONINFO, IMAGE_ICON,
        LR_DEFAULTCOLOR, SM_CXSMICON, SM_CYSMICON,
    };

    if active {
        if let Ok(hinst) = GetModuleHandleW(None) {
            let cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let cy = GetSystemMetrics(SM_CYSMICON).max(16);
            // Owned copy (no LR_SHARED) so `DestroyIcon` in cleanup is always safe.
            if let Ok(h) = LoadImageW(
                hinst,
                PCWSTR(1usize as *const u16),
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR,
            ) {
                if !h.is_invalid() {
                    return HICON(h.0);
                }
            }
        }
    }

    let size = 32i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
    let Ok(hbm_color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
        return HICON::default();
    };

    if !bits_ptr.is_null() {
        let pixels = core::slice::from_raw_parts_mut(bits_ptr as *mut u8, (size * size * 4) as usize);
        let c = 15.5_f32;
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 - c;
                let dy = y as f32 - c;
                let qx = dx.abs() - 7.0;
                let qy = dy.abs() - 7.0;
                let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 8.0;
                let cov = (0.5 - sdf).clamp(0.0, 1.0);
                let dist = dx.hypot(dy);
                let ang = dy.atan2(dx);
                let in_arc = ang.abs() < 0.9 || (std::f32::consts::PI - ang.abs()) < 0.9;

                // Subtle rim highlight so the icon remains clearly visible on pitch-black taskbars
                let rim = ((sdf + 1.1).abs() < 0.75) as u8 as f32;
                let (mut r, mut g, mut b) = (26.0_f32 + rim * 28.0, 26.0_f32 + rim * 28.0, 32.0_f32 + rim * 32.0);
                if dist < 3.6 {
                    let k = (3.6 - dist).clamp(0.0, 1.0);
                    let core_v = if active { 250.0 } else { 150.0 };
                    r = r * (1.0 - k) + core_v * k;
                    g = g * (1.0 - k) + core_v * k;
                    b = b * (1.0 - k) + core_v * k;
                } else if in_arc && ((dist - 7.8).abs() < 1.4 || (dist - 11.4).abs() < 1.3) {
                    if active {
                        r = 95.0;
                        g = 180.0;
                        b = 255.0;
                    } else {
                        r = 128.0;
                        g = 128.0;
                        b = 136.0;
                    }
                }

                let idx = ((y * size + x) * 4) as usize;
                let a = (cov * 255.0).round() as u8;
                pixels[idx] = (b * cov).round() as u8;
                pixels[idx + 1] = (g * cov).round() as u8;
                pixels[idx + 2] = (r * cov).round() as u8;
                pixels[idx + 3] = a;
            }
        }
    }

    let hbm_mask = CreateBitmap(size, size, 1, 1, None);
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(hbm_color);
    let _ = DeleteObject(hbm_mask);
    icon
}

/// Run the ultra-low-RAM pure-Win32 Tray Daemon (`tuner.exe --tray` / `--minimized`).
/// Never loads OpenGL, `eframe`, or GPU drivers (~5–8 MB RAM).
#[cfg(windows)]
pub fn run_tray_daemon(data_dir: PathBuf) -> anyhow::Result<()> {
    use crate::audio_devices::{
        enumerate_playback_devices, get_endpoint_master_volume, set_default_playback_device,
        spawn_device_watcher, AudioDeviceInfo, DeviceEvent,
    };
    use std::sync::mpsc;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyIcon, DispatchMessageW, GetCursorPos, GetMessageW,
        GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SetTimer, SetWindowLongPtrW, TranslateMessage, GWLP_USERDATA, MSG,
        WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };

    // Single tray daemon instance guard
    let mtx_name = wide(TRAY_DAEMON_MUTEX);
    let _mtx = unsafe {
        let h = CreateMutexW(None, false, PCWSTR(mtx_name.as_ptr()))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return Ok(());
        }
        h
    };

    struct DaemonCtx {
        config_path: PathBuf,
        store: TunerStore,
        shm: Option<SharedMemory>,
        devices: Vec<AudioDeviceInfo>,
        default_atmos: String,
        default_atmos_dry: String,
        active_endpoint_id: String,
        active_device_name: String,
        endpoint_volume: f32,
        dev_rx: mpsc::Receiver<DeviceEvent>,
        icon_active: windows::Win32::UI::WindowsAndMessaging::HICON,
        icon_bypassed: windows::Win32::UI::WindowsAndMessaging::HICON,
        wm_taskbar_created: u32,
        tray_added: bool,
        menu_hwnd: Option<HWND>,
        cleaned_up: bool,
    }

    impl DaemonCtx {
        fn sync_from_disk_and_devices(&mut self, hwnd: HWND) {
            // Only replace in-memory store when `config.json` reads & parses cleanly;
            // NEVER wipe active profiles to `TunerStore::default()` (`Game`) on a transient Windows file lock!
            match TunerStore::try_load(&self.config_path) {
                Ok(Some(loaded)) => self.store = loaded,
                Ok(None) => {}
                Err(_) => {}
            }
            let devices = enumerate_playback_devices();
            for d in &devices {
                let entry = self.store.ensure_device(&d.endpoint_id, &d.friendly_name);
                if entry.auto_hrir_cinema.is_empty() && !self.default_atmos.is_empty() {
                    entry.auto_hrir_cinema = self.default_atmos.clone();
                }
                if entry.auto_hrir_performance.is_empty() && !self.default_atmos_dry.is_empty() {
                    entry.auto_hrir_performance = self.default_atmos_dry.clone();
                }
            }
            let chosen = if self.store.follow_default_device {
                devices
                    .iter()
                    .find(|d| d.is_default)
                    .or_else(|| devices.first())
            } else if !self.store.last_selected_device_id.is_empty() {
                devices
                    .iter()
                    .find(|d| d.endpoint_id.eq_ignore_ascii_case(&self.store.last_selected_device_id))
                    .or_else(|| devices.iter().find(|d| d.is_default))
                    .or_else(|| devices.first())
            } else {
                devices.iter().find(|d| d.is_default).or_else(|| devices.first())
            };

            if let Some(d) = chosen {
                self.active_endpoint_id = d.endpoint_id.clone();
                self.active_device_name = d.friendly_name.clone();
            } else if !self.store.last_selected_device_id.is_empty() {
                self.active_endpoint_id = self.store.last_selected_device_id.clone();
                self.active_device_name = self
                    .store
                    .get_device(&self.active_endpoint_id)
                    .map(|c| c.display_name.clone())
                    .unwrap_or_else(|| "Default Output".into());
            } else {
                self.active_endpoint_id = "default".into();
                self.active_device_name = "Default Output".into();
                self.store.ensure_device("default", "Default Output");
            }
            self.devices = devices;
            self.endpoint_volume = get_endpoint_master_volume(&self.active_endpoint_id);

            self.publish_ipc();
            unsafe {
                sync_hotkeys(hwnd, self.store.global_hotkeys);
                self.refresh_tray_icon(hwnd);
            }
        }

        fn switch_output_index(&mut self, hwnd: HWND, idx: usize) {
            let menu_devs = self.menu_devices();
            let Some((ep_id, name)) = menu_devs.get(idx).map(|(id, n, _)| (id.clone(), n.clone()))
            else {
                return;
            };
            let _ = set_default_playback_device(&ep_id);
            self.active_endpoint_id = ep_id.clone();
            self.active_device_name = name.clone();
            self.store.ensure_device(&ep_id, &name);
            self.store.last_selected_device_id = ep_id;
            let _ = self.store.save(&self.config_path);
            self.sync_from_disk_and_devices(hwnd);
        }

        /// Non-Hands-Free active outputs shown in the quick tray switcher (max 5 to keep menu compact).
        fn menu_devices(&self) -> Vec<(String, String, bool)> {
            let mut list: Vec<(String, String, bool)> = self
                .devices
                .iter()
                .filter(|d| !d.is_hands_free)
                .take(5)
                .map(|d| (d.endpoint_id.clone(), d.friendly_name.clone(), d.is_default))
                .collect();
            if list.is_empty() {
                list.push((
                    self.active_endpoint_id.clone(),
                    self.active_device_name.clone(),
                    true,
                ));
            }
            list
        }

        fn publish_ipc(&mut self) {
            if self.shm.is_none() {
                self.shm = SharedMemory::open_default().ok();
            }
            if let Some(ref shm) = self.shm {
                for cfg in self.store.devices.values() {
                    let vol = if cfg.endpoint_id.eq_ignore_ascii_case(&self.active_endpoint_id) {
                        self.endpoint_volume
                    } else {
                        0.50
                    };
                    shm.publish_device(
                        &cfg.endpoint_id,
                        &DspParamsPod::from_device_with_volume(cfg, vol),
                    );
                }
                if let Some(active) = self.store.get_device(&self.active_endpoint_id) {
                    shm.publish_default(
                        &active.endpoint_id,
                        &DspParamsPod::from_device_with_volume(active, self.endpoint_volume),
                    );
                }
            }
        }

        fn active_state(&self) -> (String, ProfileSlot, bool) {
            if let Some(dev) = self.store.get_device(&self.active_endpoint_id) {
                (dev.display_name.clone(), dev.active_slot, dev.enabled)
            } else {
                (self.active_device_name.clone(), ProfileSlot::Game, true)
            }
        }

        fn toggle_power(&mut self, hwnd: HWND) {
            let dev = self
                .store
                .ensure_device(&self.active_endpoint_id, &self.active_device_name);
            dev.enabled = !dev.enabled;
            let _ = self.store.save(&self.config_path);
            self.publish_ipc();
            unsafe { self.refresh_tray_icon(hwnd) };
        }

        fn select_profile(&mut self, hwnd: HWND, slot: ProfileSlot) {
            let dev = self
                .store
                .ensure_device(&self.active_endpoint_id, &self.active_device_name);
            dev.active_slot = slot;
            let _ = self.store.save(&self.config_path);
            self.publish_ipc();
            unsafe { self.refresh_tray_icon(hwnd) };
        }

        fn cycle_profile(&mut self, hwnd: HWND) {
            let (_, cur, _) = self.active_state();
            let next = ProfileSlot::ALL[(cur as usize + 1) % ProfileSlot::ALL.len()];
            self.select_profile(hwnd, next);
        }

        unsafe fn refresh_tray_icon(&mut self, hwnd: HWND) {
            let (name, slot, enabled) = self.active_state();
            let tip = format!(
                "Tuner — {} ({}{})",
                name,
                slot.title(),
                if enabled { "" } else { ", Bypassed" }
            );
            let mut nid = NOTIFYICONDATAW {
                cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: if enabled {
                    self.icon_active
                } else {
                    self.icon_bypassed
                },
                ..Default::default()
            };
            set_tooltip(&mut nid, &tip);

            if self.tray_added {
                if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
                    return;
                }
                // Explorer/taskbar dropped our icon (e.g., Windhawk reload or explorer.exe restart) -> self-heal!
                self.tray_added = false;
            }
            promote_tray_icon_if_unset();
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.tray_added = true;
                promote_tray_icon_if_unset();
            } else if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
                // Spurious TaskbarCreated (e.g. monitor plug) while icon was still registered
                self.tray_added = true;
            }
        }

        unsafe fn cleanup(&mut self, hwnd: HWND) {
            if self.cleaned_up {
                return;
            }
            self.cleaned_up = true;
            let _ = KillTimer(hwnd, 1);
            if let Some(mh) = self.menu_hwnd.take() {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(mh);
            }
            sync_hotkeys(hwnd, false);
            let nid = NOTIFYICONDATAW {
                cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyIcon(self.icon_active);
            let _ = DestroyIcon(self.icon_bypassed);
        }
    }

    fn set_tooltip(nid: &mut NOTIFYICONDATAW, text: &str) {
        nid.szTip.fill(0);
        for (i, ch) in text.encode_utf16().take(nid.szTip.len() - 1).enumerate() {
            nid.szTip[i] = ch;
        }
    }

    unsafe fn sync_hotkeys(hwnd: HWND, enabled: bool) {
        let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_POWER);
        let _ = UnregisterHotKey(hwnd, HOTKEY_CYCLE_PROFILE);
        if enabled {
            let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
            let _ = RegisterHotKey(hwnd, HOTKEY_TOGGLE_POWER, mods, b'T' as u32);
            let _ = RegisterHotKey(hwnd, HOTKEY_CYCLE_PROFILE, mods, b'P' as u32);
        }
    }

    unsafe extern "system" fn daemon_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DaemonCtx;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ctx = &mut *ptr;

        // Re-register tray icon automatically whenever Explorer/taskbar restarts or reloads!
        if ctx.wm_taskbar_created != 0 && msg == ctx.wm_taskbar_created {
            ctx.tray_added = false;
            ctx.refresh_tray_icon(hwnd);
            return LRESULT(0);
        }

        match msg {
            WM_TIMER => {
                // Self-heal tray icon if early boot raced ahead of Explorer taskbar initialization
                if !ctx.tray_added {
                    ctx.refresh_tray_icon(hwnd);
                }
                // Keep ISO 226 Fletcher-Munson loudness synced to Windows master volume even while tray'd
                if !ctx.active_endpoint_id.is_empty() {
                    let vol = get_endpoint_master_volume(&ctx.active_endpoint_id);
                    if (vol - ctx.endpoint_volume).abs() > 0.01 {
                        ctx.endpoint_volume = vol;
                        ctx.publish_ipc();
                    }
                }
                return LRESULT(0);
            }
            WM_HOTKEY => {
                let id = wparam.0 as i32;
                if id == HOTKEY_TOGGLE_POWER {
                    ctx.toggle_power(hwnd);
                } else if id == HOTKEY_CYCLE_PROFILE {
                    ctx.cycle_profile(hwnd);
                }
                return LRESULT(0);
            }
            WM_TRAY_RELOAD_CONFIG => {
                ctx.sync_from_disk_and_devices(hwnd);
                return LRESULT(0);
            }
            WM_TRAY_DEVICE_EVENT => {
                let mut changed = false;
                while ctx.dev_rx.try_recv().is_ok() {
                    changed = true;
                }
                if changed {
                    ctx.sync_from_disk_and_devices(hwnd);
                }
                return LRESULT(0);
            }
            WM_TRAY_DESTROY => {
                ctx.cleanup(hwnd);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            WM_MENU_ACTION => {
                ctx.menu_hwnd = None;
                let cmd = wparam.0 as u32;
                match cmd {
                    MENU_CMD_TOGGLE_POWER => ctx.toggle_power(hwnd),
                    MENU_CMD_OPEN => open_or_focus_gui(),
                    MENU_CMD_QUIT => {
                        signal_gui_force_quit();
                        ctx.cleanup(hwnd);
                        PostQuitMessage(0);
                    }
                    c if (MENU_CMD_PROFILE_BASE..MENU_CMD_PROFILE_BASE + 7).contains(&c) => {
                        let slot = ProfileSlot::from_u8((c - MENU_CMD_PROFILE_BASE) as u8);
                        ctx.select_profile(hwnd, slot);
                    }
                    c if (MENU_CMD_DEVICE_BASE..MENU_CMD_DEVICE_BASE + 16).contains(&c) => {
                        ctx.switch_output_index(hwnd, (c - MENU_CMD_DEVICE_BASE) as usize);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_TRAY_ICON => {
                let ev = (lparam.0 & 0xFFFF) as u32;
                if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                    if let Some(mh) = ctx.menu_hwnd.take() {
                        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(mh);
                    }
                    open_or_focus_gui();
                    return LRESULT(0);
                }
                if ev == WM_RBUTTONUP {
                    if let Some(mh) = ctx.menu_hwnd.take() {
                        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(mh);
                    }
                    // Refresh latest config & devices before showing dark menu
                    ctx.sync_from_disk_and_devices(hwnd);
                    let (dev_name, active_slot, enabled) = ctx.active_state();
                    let devices_for_menu: Vec<(String, bool)> = ctx
                        .menu_devices()
                        .into_iter()
                        .map(|(_, name, is_def)| (name, is_def))
                        .collect();
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    ctx.menu_hwnd = show_dark_tray_menu(
                        hwnd,
                        pt,
                        dev_name,
                        devices_for_menu,
                        active_slot,
                        enabled,
                    );
                    return LRESULT(0);
                }
            }
            _ => {}
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = wide(TRAY_WINDOW_CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(daemon_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        // Use a hidden top-level tool window (NOT HWND_MESSAGE!) so Windows delivers
        // `TaskbarCreated` broadcasts whenever explorer.exe or taskbar mods restart!
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(wide("TunerTray").as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )?;
        let wm_taskbar_created =
            RegisterWindowMessageW(PCWSTR(wide("TaskbarCreated").as_ptr()));

        let (dev_tx, dev_rx) = mpsc::channel();
        let hwnd_raw = hwnd.0 as isize;
        spawn_device_watcher(dev_tx, move || {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut core::ffi::c_void),
                WM_TRAY_DEVICE_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        });

        let hrirs = discover_hrirs(&[data_dir.join("hrir")]);
        let default_atmos = hrirs
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("atmos"))
            .map(|h| h.path.to_string_lossy().to_string())
            .unwrap_or_default();
        let default_atmos_dry = hrirs
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("atmos-"))
            .map(|h| h.path.to_string_lossy().to_string())
            .unwrap_or_default();

        let config_path = data_dir.join("config.json");
        let icon_active = create_tray_hicon(true);
        let icon_bypassed = create_tray_hicon(false);
        let ctx = Box::new(DaemonCtx {
            config_path,
            store: TunerStore::default(),
            shm: SharedMemory::open_default().ok(),
            devices: Vec::new(),
            default_atmos,
            default_atmos_dry,
            active_endpoint_id: String::new(),
            active_device_name: "Default Output".into(),
            endpoint_volume: 0.50,
            dev_rx,
            icon_active,
            icon_bypassed,
            wm_taskbar_created,
            tray_added: false,
            menu_hwnd: None,
            cleaned_up: false,
        });
        let ctx_ptr = Box::into_raw(ctx);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);

        // Load config/devices and add tray icon cleanly (auto-promotes on first run & self-heals via timer/TaskbarCreated)
        (*ctx_ptr).sync_from_disk_and_devices(hwnd);
        let _ = SetTimer(hwnd, 1, 1000, None);
        trim_working_set();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = Box::from_raw(ctx_ptr);
        let _ = CloseHandle(_mtx);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn run_tray_daemon(_data_dir: PathBuf) -> anyhow::Result<()> {
    Ok(())
}

// =================================================================================================
// Bespoke Dark Obsidian Rounded Custom Win32 Tray Menu (matches Tuner's #141416 / #26262A palette)
// =================================================================================================

#[cfg(windows)]
const WM_MENU_ACTION: u32 = 0x8010;
#[cfg(windows)]
const MENU_CMD_TOGGLE_POWER: u32 = 100;
#[cfg(windows)]
const MENU_CMD_OPEN: u32 = 101;
#[cfg(windows)]
const MENU_CMD_QUIT: u32 = 102;
#[cfg(windows)]
const MENU_CMD_PROFILE_BASE: u32 = 200;
#[cfg(windows)]
const MENU_CMD_DEVICE_BASE: u32 = 300;

#[cfg(windows)]
#[derive(Clone)]
enum MenuRowKind {
    SectionLabel(&'static str),
    PowerToggle { enabled: bool },
    Separator,
    Device { idx: usize, name: String, active: bool },
    Profile { slot: ProfileSlot, active: bool },
    Action { label: &'static str, cmd: u32, danger: bool },
}

#[cfg(windows)]
struct MenuRow {
    kind: MenuRowKind,
    top: i32,
    bottom: i32,
}

#[cfg(windows)]
impl MenuRow {
    fn clickable(&self) -> bool {
        !matches!(self.kind, MenuRowKind::SectionLabel(_) | MenuRowKind::Separator)
    }

    fn command(&self) -> Option<u32> {
        match self.kind {
            MenuRowKind::PowerToggle { .. } => Some(MENU_CMD_TOGGLE_POWER),
            MenuRowKind::Device { idx, .. } => Some(MENU_CMD_DEVICE_BASE + idx as u32),
            MenuRowKind::Profile { slot, .. } => Some(MENU_CMD_PROFILE_BASE + slot as u32),
            MenuRowKind::Action { cmd, .. } => Some(cmd),
            _ => None,
        }
    }
}

#[cfg(windows)]
struct DarkMenuState {
    owner: windows::Win32::Foundation::HWND,
    rows: Vec<MenuRow>,
    hovered: Option<usize>,
    dpi_scale: f32,
    width: i32,
    height: i32,
    tracking_mouse: bool,
    screenshot_out: Option<PathBuf>,
}

#[cfg(windows)]
fn colorref(r: u8, g: u8, b: u8) -> u32 {
    (b as u32) << 16 | (g as u32) << 8 | (r as u32)
}

#[cfg(windows)]
unsafe fn show_dark_tray_menu(
    owner: windows::Win32::Foundation::HWND,
    anchor: windows::Win32::Foundation::POINT,
    _device_name: String,
    devices: Vec<(String, bool)>,
    active_slot: ProfileSlot,
    enabled: bool,
) -> Option<windows::Win32::Foundation::HWND> {
    create_dark_menu_window(owner, anchor, devices, active_slot, enabled, None)
}

/// Optional screenshot capture helper for visual QA of the custom dark tray menu (`--screenshot-tray-menu <path>`).
#[cfg(windows)]
pub fn capture_dark_menu_screenshot(out_png: &Path) -> anyhow::Result<()> {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, TranslateMessage, MSG};
    let pt = POINT { x: 420, y: 560 };
    let demo_devices = vec![
        ("Headphones (soundcore Space Q45)".into(), true),
        ("Speakers (Realtek(R) Audio)".into(), false),
    ];
    unsafe {
        let Some(_hwnd) = create_dark_menu_window(
            HWND::default(),
            pt,
            demo_devices,
            ProfileSlot::Music,
            true,
            Some(out_png.to_path_buf()),
        ) else {
            anyhow::bail!("Failed to create dark tray menu window");
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

#[cfg(windows)]
unsafe fn create_dark_menu_window(
    owner: windows::Win32::Foundation::HWND,
    anchor: windows::Win32::Foundation::POINT,
    devices: Vec<(String, bool)>,
    active_slot: ProfileSlot,
    enabled: bool,
    screenshot_out: Option<PathBuf>,
) -> Option<windows::Win32::Foundation::HWND> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
        GetDC, GetDeviceCaps, GetMonitorInfoW, MonitorFromPoint, ReleaseDC, RoundRect,
        SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
        DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_RIGHT,
        DT_SINGLELINE, DT_VCENTER, FF_SWISS, LOGPIXELSY, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, LoadCursorW,
        PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
        ShowWindow, CS_DROPSHADOW, GWLP_USERDATA, IDC_ARROW, IDC_HAND, SetCursor, SW_SHOW,
        WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_NCDESTROY, WM_PAINT, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    const WM_MOUSELEAVE: u32 = 0x02A3;

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const core::ffi::c_void,
            size: u32,
        ) -> i32;
    }

    // Query system DPI cleanly using GDI LOGPIXELSY
    let screen_dc = GetDC(None);
    let dpi = if !screen_dc.is_invalid() {
        let d = GetDeviceCaps(screen_dc, LOGPIXELSY).max(96);
        ReleaseDC(None, screen_dc);
        d
    } else {
        96
    };
    let s = |v: f32| -> i32 { (v * (dpi as f32 / 96.0)).round() as i32 };

    let mut rows = Vec::new();
    let mut y = s(8.0);
    let push_row = |rows: &mut Vec<MenuRow>, y: &mut i32, kind: MenuRowKind, h: f32| {
        let top = *y;
        let bottom = top + s(h);
        *y = bottom;
        rows.push(MenuRow { kind, top, bottom });
    };

    push_row(&mut rows, &mut y, MenuRowKind::PowerToggle { enabled }, 36.0);
    push_row(&mut rows, &mut y, MenuRowKind::Separator, 10.0);
    push_row(&mut rows, &mut y, MenuRowKind::SectionLabel("OUTPUT"), 20.0);
    for (idx, (name, active)) in devices.into_iter().enumerate() {
        push_row(&mut rows, &mut y, MenuRowKind::Device { idx, name, active }, 29.0);
    }
    push_row(&mut rows, &mut y, MenuRowKind::Separator, 10.0);
    push_row(&mut rows, &mut y, MenuRowKind::SectionLabel("PROFILE"), 20.0);
    for slot in ProfileSlot::ALL {
        push_row(
            &mut rows,
            &mut y,
            MenuRowKind::Profile {
                slot,
                active: slot == active_slot,
            },
            28.0,
        );
    }
    push_row(&mut rows, &mut y, MenuRowKind::Separator, 10.0);
    push_row(
        &mut rows,
        &mut y,
        MenuRowKind::Action {
            label: "Open Tuner",
            cmd: MENU_CMD_OPEN,
            danger: false,
        },
        31.0,
    );
    push_row(
        &mut rows,
        &mut y,
        MenuRowKind::Action {
            label: "Quit Tuner",
            cmd: MENU_CMD_QUIT,
            danger: true,
        },
        31.0,
    );
    let width = s(262.0);
    let height = y + s(8.0);

    // Position right above/beside the tray click, clamped inside monitor work area
    let mon = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: core::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut wx, mut wy) = (anchor.x - width / 2, anchor.y - height - s(8.0));
    if GetMonitorInfoW(mon, &mut mi).as_bool() {
        let wr = mi.rcWork;
        let pad = s(8.0);
        if wx + width > wr.right - pad {
            wx = wr.right - pad - width;
        }
        if wx < wr.left + pad {
            wx = wr.left + pad;
        }
        if wy < wr.top + pad {
            wy = anchor.y + s(8.0);
        }
        if wy + height > wr.bottom - pad {
            wy = wr.bottom - pad - height;
        }
    }

    unsafe extern "system" fn menu_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DarkMenuState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let st = &mut *ptr;

        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && st.screenshot_out.is_none() {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
            }
            WM_KEYDOWN => {
                if wparam.0 as u16 == VK_ESCAPE.0 {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                if !st.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    st.tracking_mouse = true;
                }
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let next_hover = st
                    .rows
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.clickable() && py >= r.top && py < r.bottom)
                    .map(|(i, _)| i);
                if let Ok(cur) = LoadCursorW(
                    None,
                    if next_hover.is_some() { IDC_HAND } else { IDC_ARROW },
                ) {
                    SetCursor(cur);
                }
                if next_hover != st.hovered {
                    st.hovered = next_hover;
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                st.tracking_mouse = false;
                if st.hovered.is_some() {
                    st.hovered = None;
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let cmd = st
                    .rows
                    .iter()
                    .find(|r| r.clickable() && py >= r.top && py < r.bottom)
                    .and_then(MenuRow::command);
                let owner = st.owner;
                let _ = DestroyWindow(hwnd);
                if let Some(c) = cmd {
                    if !owner.0.is_null() {
                        let _ = PostMessageW(owner, WM_MENU_ACTION, WPARAM(c as usize), LPARAM(0));
                    }
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mem_dc = CreateCompatibleDC(hdc);
                let bmp = CreateCompatibleBitmap(hdc, st.width, st.height);
                let old_bmp = SelectObject(mem_dc, bmp);

                let sc = |v: f32| -> i32 { (v * st.dpi_scale).round() as i32 };

                // Obsidian surface fill (#141416)
                let bg_brush = CreateSolidBrush(COLORREF(colorref(0x14, 0x14, 0x16)));
                let full_rect = RECT {
                    left: 0,
                    top: 0,
                    right: st.width,
                    bottom: st.height,
                };
                FillRect(mem_dc, &full_rect, bg_brush);
                let _ = DeleteObject(bg_brush);

                // Fonts (Segoe UI Variable Text / Segoe UI ClearType)
                let make_font = |pt: f32, weight: i32| {
                    let face = wide("Segoe UI");
                    let mut lf = [0u16; 32];
                    let n = face.len().min(32);
                    lf[..n].copy_from_slice(&face[..n]);
                    CreateFontW(
                        -sc(pt),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET.0 as u32,
                        OUT_DEFAULT_PRECIS.0 as u32,
                        CLIP_DEFAULT_PRECIS.0 as u32,
                        CLEARTYPE_QUALITY.0 as u32,
                        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                        PCWSTR(lf.as_ptr()),
                    )
                };
                let font_regular = make_font(13.0, 400);
                let font_medium = make_font(13.0, 600);
                let font_small = make_font(11.5, 500);
                let old_font = SelectObject(mem_dc, font_regular);
                SetBkMode(mem_dc, TRANSPARENT);

                let hover_brush = CreateSolidBrush(COLORREF(colorref(0x26, 0x26, 0x2A)));
                let sep_brush = CreateSolidBrush(COLORREF(colorref(0x26, 0x26, 0x2C)));
                let emerald_brush = CreateSolidBrush(COLORREF(colorref(0x58, 0xD6, 0x8D)));
                let accent_brush = CreateSolidBrush(COLORREF(colorref(0x5B, 0xA8, 0xFF)));
                let muted_brush = CreateSolidBrush(COLORREF(colorref(0x42, 0x42, 0x48)));
                let knob_brush = CreateSolidBrush(COLORREF(colorref(0xF5, 0xF5, 0xF7)));
                let null_pen = CreatePen(PS_SOLID, 0, COLORREF(colorref(0x26, 0x26, 0x2A)));
                let old_pen = SelectObject(mem_dc, null_pen);

                let draw_circle = |cx: i32, cy: i32, r: i32, brush: windows::Win32::Graphics::Gdi::HBRUSH, col: u32| {
                    let pen = CreatePen(PS_SOLID, 1, COLORREF(col));
                    let p0 = SelectObject(mem_dc, pen);
                    let b0 = SelectObject(mem_dc, brush);
                    let _ = Ellipse(mem_dc, cx - r, cy - r, cx + r, cy + r);
                    SelectObject(mem_dc, b0);
                    SelectObject(mem_dc, p0);
                    let _ = DeleteObject(pen);
                };

                for (i, row) in st.rows.iter().enumerate() {
                    let is_hover = st.hovered == Some(i);
                    if is_hover {
                        let b0 = SelectObject(mem_dc, hover_brush);
                        let _ = RoundRect(
                            mem_dc,
                            sc(8.0),
                            row.top + sc(1.0),
                            st.width - sc(8.0),
                            row.bottom - sc(1.0),
                            sc(10.0),
                            sc(10.0),
                        );
                        SelectObject(mem_dc, b0);
                    }

                    let cy = (row.top + row.bottom) / 2;
                    match &row.kind {
                        MenuRowKind::SectionLabel(title) => {
                            SelectObject(mem_dc, font_small);
                            SetTextColor(mem_dc, COLORREF(colorref(0x6C, 0x6C, 0x74)));
                            let mut r = RECT {
                                left: sc(16.0),
                                top: row.top,
                                right: st.width - sc(16.0),
                                bottom: row.bottom,
                            };
                            let mut txt: Vec<u16> = title.encode_utf16().collect();
                            DrawTextW(mem_dc, &mut txt, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                        }
                        MenuRowKind::Device { name, active, .. } => {
                            if *active {
                                draw_circle(
                                    sc(20.0),
                                    cy,
                                    sc(3.5),
                                    emerald_brush,
                                    colorref(0x58, 0xD6, 0x8D),
                                );
                            }
                            SelectObject(mem_dc, if *active { font_medium } else { font_regular });
                            SetTextColor(
                                mem_dc,
                                COLORREF(if *active || is_hover {
                                    colorref(0xF5, 0xF5, 0xF7)
                                } else {
                                    colorref(0xB8, 0xB8, 0xC0)
                                }),
                            );
                            let mut r = RECT {
                                left: sc(34.0),
                                top: row.top,
                                right: st.width - sc(16.0),
                                bottom: row.bottom,
                            };
                            let mut txt: Vec<u16> = name.encode_utf16().collect();
                            DrawTextW(
                                mem_dc,
                                &mut txt,
                                &mut r,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                            );
                        }
                        MenuRowKind::PowerToggle { enabled } => {
                            SelectObject(mem_dc, font_medium);
                            SetTextColor(mem_dc, COLORREF(colorref(0xF5, 0xF5, 0xF7)));
                            let mut r = RECT {
                                left: sc(16.0),
                                top: row.top,
                                right: st.width - sc(64.0),
                                bottom: row.bottom,
                            };
                            let mut txt: Vec<u16> = if *enabled {
                                "Audio Processing"
                            } else {
                                "Bypassed"
                            }
                            .encode_utf16()
                            .collect();
                            DrawTextW(
                                mem_dc,
                                &mut txt,
                                &mut r,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                            );

                            // Mini sleek pill toggle switch on right
                            let tw = sc(32.0);
                            let th = sc(18.0);
                            let tx = st.width - sc(16.0) - tw;
                            let ty = cy - th / 2;
                            let (track_br, track_col) = if *enabled {
                                (emerald_brush, colorref(0x58, 0xD6, 0x8D))
                            } else {
                                (muted_brush, colorref(0x42, 0x42, 0x48))
                            };
                            let p_tr = CreatePen(PS_SOLID, 1, COLORREF(track_col));
                            let p0 = SelectObject(mem_dc, p_tr);
                            let b0 = SelectObject(mem_dc, track_br);
                            let _ = RoundRect(mem_dc, tx, ty, tx + tw, ty + th, th, th);
                            SelectObject(mem_dc, b0);
                            SelectObject(mem_dc, p0);
                            let _ = DeleteObject(p_tr);

                            let kr = sc(6.5);
                            let kx = if *enabled {
                                tx + tw - sc(9.0)
                            } else {
                                tx + sc(9.0)
                            };
                            draw_circle(kx, cy, kr, knob_brush, colorref(0xF5, 0xF5, 0xF7));
                        }
                        MenuRowKind::Separator => {
                            let sep_r = RECT {
                                left: sc(14.0),
                                top: cy,
                                right: st.width - sc(14.0),
                                bottom: cy + 1,
                            };
                            FillRect(mem_dc, &sep_r, sep_brush);
                        }
                        MenuRowKind::Profile { slot, active } => {
                            if *active {
                                draw_circle(
                                    sc(20.0),
                                    cy,
                                    sc(3.5),
                                    accent_brush,
                                    colorref(0x5B, 0xA8, 0xFF),
                                );
                            }
                            SelectObject(mem_dc, if *active { font_medium } else { font_regular });
                            SetTextColor(
                                mem_dc,
                                COLORREF(if *active || is_hover {
                                    colorref(0xF5, 0xF5, 0xF7)
                                } else {
                                    colorref(0xB8, 0xB8, 0xC0)
                                }),
                            );
                            let mut r = RECT {
                                left: sc(34.0),
                                top: row.top,
                                right: st.width - sc(16.0),
                                bottom: row.bottom,
                            };
                            let mut txt: Vec<u16> = slot.title().encode_utf16().collect();
                            DrawTextW(
                                mem_dc,
                                &mut txt,
                                &mut r,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                            );
                        }
                        MenuRowKind::Action { label, danger, .. } => {
                            SelectObject(mem_dc, font_regular);
                            let col = if *danger && is_hover {
                                colorref(0xE8, 0x6A, 0x65)
                            } else if *danger {
                                colorref(0xC8, 0x8A, 0x88)
                            } else {
                                colorref(0xF5, 0xF5, 0xF7)
                            };
                            SetTextColor(mem_dc, COLORREF(col));
                            let mut r = RECT {
                                left: sc(16.0),
                                top: row.top,
                                right: st.width - sc(16.0),
                                bottom: row.bottom,
                            };
                            let mut txt: Vec<u16> = label.encode_utf16().collect();
                            DrawTextW(
                                mem_dc,
                                &mut txt,
                                &mut r,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                            );
                            if !*danger {
                                SelectObject(mem_dc, font_small);
                                SetTextColor(mem_dc, COLORREF(colorref(0x63, 0x63, 0x66)));
                                let mut hint: Vec<u16> = "Click icon".encode_utf16().collect();
                                DrawTextW(
                                    mem_dc,
                                    &mut hint,
                                    &mut r,
                                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                                );
                            }
                        }
                    }
                }

                let _ = BitBlt(hdc, 0, 0, st.width, st.height, mem_dc, 0, 0, SRCCOPY);

                // Optional screenshot save for visual QA
                if let Some(out_path) = st.screenshot_out.take() {
                    save_bitmap_to_png(mem_dc, bmp, st.width, st.height, &out_path);
                    PostQuitMessage(0);
                }

                SelectObject(mem_dc, old_pen);
                SelectObject(mem_dc, old_font);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(null_pen);
                let _ = DeleteObject(hover_brush);
                let _ = DeleteObject(sep_brush);
                let _ = DeleteObject(emerald_brush);
                let _ = DeleteObject(accent_brush);
                let _ = DeleteObject(muted_brush);
                let _ = DeleteObject(knob_brush);
                let _ = DeleteObject(font_regular);
                let _ = DeleteObject(font_medium);
                let _ = DeleteObject(font_small);
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(mem_dc);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = Box::from_raw(ptr);
                return LRESULT(0);
            }
            _ => {}
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let cls = wide(MENU_WINDOW_CLASS);
    let wc = WNDCLASSW {
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(menu_wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    RegisterClassW(&wc);

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        PCWSTR(cls.as_ptr()),
        PCWSTR::null(),
        WS_POPUP,
        wx,
        wy,
        width,
        height,
        None,
        None,
        hinst,
        None,
    )
    .ok()?;

    // Native Windows 11 rounded corners + dark border + drop shadow via DWM!
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: u32 = 2;
    let dark_val: u32 = 1;
    let round_val: u32 = DWMWCP_ROUND;
    let border_val: u32 = colorref(0x2A, 0x2A, 0x30);
    DwmSetWindowAttribute(
        hwnd.0 as isize,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark_val as *const u32 as *const core::ffi::c_void,
        4,
    );
    DwmSetWindowAttribute(
        hwnd.0 as isize,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &round_val as *const u32 as *const core::ffi::c_void,
        4,
    );
    DwmSetWindowAttribute(
        hwnd.0 as isize,
        DWMWA_BORDER_COLOR,
        &border_val as *const u32 as *const core::ffi::c_void,
        4,
    );

    let state = Box::new(DarkMenuState {
        owner,
        rows,
        hovered: if screenshot_out.is_some() { Some(4) } else { None },
        dpi_scale: dpi as f32 / 96.0,
        width,
        height,
        tracking_mouse: false,
        screenshot_out,
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    Some(hwnd)
}

#[cfg(windows)]
unsafe fn save_bitmap_to_png(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    w: i32,
    h: i32,
    out_path: &Path,
) {
    use windows::Win32::Graphics::Gdi::{
        GetDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    GetDIBits(
        hdc,
        bmp,
        0,
        h as u32,
        Some(bgra.as_mut_ptr() as *mut core::ffi::c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    let _ = image::save_buffer(out_path, &bgra, w as u32, h as u32, image::ColorType::Rgba8);
}
