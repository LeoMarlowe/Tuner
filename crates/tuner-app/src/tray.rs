//! Native Windows System Tray icon, context menu, and global keyboard shortcuts
//! (`Ctrl+Alt+T` toggle active/bypass, `Ctrl+Alt+P` cycle profile) via Win32 `Shell_NotifyIconW`.

use std::sync::{mpsc, Arc, Mutex};
use tuner_core::profile::ProfileSlot;

#[derive(Clone, Debug)]
pub enum TrayAction {
    ShowWindow,
    TogglePower,
    CycleProfile,
    SelectProfile(ProfileSlot),
    Quit,
}

#[derive(Clone, Debug)]
pub struct TrayState {
    pub device_name: String,
    pub active_slot: ProfileSlot,
    pub enabled: bool,
    pub hotkeys_enabled: bool,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            device_name: "Default Audio".into(),
            active_slot: ProfileSlot::Game,
            enabled: true,
            hotkeys_enabled: true,
        }
    }
}

pub struct TrayHandle {
    state: Arc<Mutex<TrayState>>,
    #[cfg(windows)]
    hwnd: Arc<std::sync::atomic::AtomicIsize>,
}

impl TrayHandle {
    pub fn update(&self, device_name: &str, active_slot: ProfileSlot, enabled: bool) {
        if let Ok(mut g) = self.state.lock() {
            g.device_name = device_name.to_string();
            g.active_slot = active_slot;
            g.enabled = enabled;
        }
        self.post(WM_TRAY_REFRESH);
    }

    pub fn set_hotkeys_enabled(&self, enabled: bool) {
        if let Ok(mut g) = self.state.lock() {
            g.hotkeys_enabled = enabled;
        }
        self.post(WM_TRAY_HOTKEYS);
    }

    /// Cleanly removes the tray icon and unregisters global hotkeys on app exit.
    pub fn destroy(&self) {
        self.post(WM_TRAY_DESTROY);
    }

    fn post(&self, msg: u32) {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
            let raw = self.hwnd.load(std::sync::atomic::Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut core::ffi::c_void),
                        msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        #[cfg(not(windows))]
        let _ = msg;
    }
}

#[cfg(windows)]
const WM_TRAY_ICON: u32 = 0x8001;
#[cfg(windows)]
const WM_TRAY_REFRESH: u32 = 0x8002;
#[cfg(windows)]
const WM_TRAY_HOTKEYS: u32 = 0x8003;
#[cfg(windows)]
const WM_TRAY_DESTROY: u32 = 0x8004;
#[cfg(windows)]
const HOTKEY_TOGGLE_POWER: i32 = 1;
#[cfg(windows)]
const HOTKEY_CYCLE_PROFILE: i32 = 2;
#[cfg(windows)]
const CMD_OPEN: u32 = 1001;
#[cfg(windows)]
const CMD_TOGGLE_POWER: u32 = 1002;
#[cfg(windows)]
const CMD_PROFILE_BASE: u32 = 1100;
#[cfg(windows)]
const CMD_QUIT: u32 = 1999;

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Build a crisp 32x32 Win32 HICON matching Tuner's acoustic medallion logo.
/// `active == true`: vibrant acoustic blue wave rings; `active == false`: muted grey bypass icon.
#[cfg(windows)]
unsafe fn create_tray_hicon(active: bool) -> windows::Win32::UI::WindowsAndMessaging::HICON {
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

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
        return windows::Win32::UI::WindowsAndMessaging::HICON::default();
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

                let (mut r, mut g, mut b) = (22.0_f32, 22.0_f32, 26.0_f32);
                if dist < 3.6 {
                    let k = (3.6 - dist).clamp(0.0, 1.0);
                    let core_v = if active { 244.0 } else { 130.0 };
                    r = r * (1.0 - k) + core_v * k;
                    g = g * (1.0 - k) + core_v * k;
                    b = b * (1.0 - k) + core_v * k;
                } else if in_arc && ((dist - 7.8).abs() < 1.3 || (dist - 11.4).abs() < 1.2) {
                    if active {
                        r = 95.0;
                        g = 176.0;
                        b = 255.0;
                    } else {
                        r = 105.0;
                        g = 105.0;
                        b = 112.0;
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

#[cfg(windows)]
pub fn spawn_tray(
    tx: mpsc::Sender<TrayAction>,
    hotkeys_initial: bool,
    repaint: impl Fn() + Send + Sync + 'static,
) -> TrayHandle {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
        DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, PostQuitMessage,
        RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu, TranslateMessage,
        GWLP_USERDATA, HWND_MESSAGE, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG,
        TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
    };

    struct TrayCtx {
        tx: mpsc::Sender<TrayAction>,
        state: Arc<Mutex<TrayState>>,
        repaint: Arc<dyn Fn() + Send + Sync>,
        icon_active: windows::Win32::UI::WindowsAndMessaging::HICON,
        icon_bypassed: windows::Win32::UI::WindowsAndMessaging::HICON,
        cleaned_up: std::sync::atomic::AtomicBool,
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

    unsafe fn cleanup_tray(hwnd: HWND, ctx: &TrayCtx) {
        if ctx.cleaned_up.swap(true, Ordering::AcqRel) {
            return;
        }
        sync_hotkeys(hwnd, false);
        let nid = NOTIFYICONDATAW {
            cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let _ = DestroyIcon(ctx.icon_active);
        let _ = DestroyIcon(ctx.icon_bypassed);
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayCtx;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ctx = &*ptr;

        if msg == WM_HOTKEY {
            let id = wparam.0 as i32;
            if id == HOTKEY_TOGGLE_POWER {
                let _ = ctx.tx.send(TrayAction::TogglePower);
                (ctx.repaint)();
            } else if id == HOTKEY_CYCLE_PROFILE {
                let _ = ctx.tx.send(TrayAction::CycleProfile);
                (ctx.repaint)();
            }
            return LRESULT(0);
        }

        if msg == WM_TRAY_HOTKEYS {
            let on = ctx.state.lock().map(|s| s.hotkeys_enabled).unwrap_or(false);
            sync_hotkeys(hwnd, on);
            return LRESULT(0);
        }

        if msg == WM_TRAY_DESTROY {
            cleanup_tray(hwnd, ctx);
            PostQuitMessage(0);
            return LRESULT(0);
        }

        if msg == WM_TRAY_REFRESH {
            let (tip, enabled) = if let Ok(st) = ctx.state.lock() {
                (
                    format!(
                        "Tuner - {} ({}{})",
                        st.device_name,
                        st.active_slot.title(),
                        if st.enabled { "" } else { ", Bypassed" }
                    ),
                    st.enabled,
                )
            } else {
                ("Tuner".to_string(), true)
            };
            let mut nid = NOTIFYICONDATAW {
                cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_TIP | NIF_ICON,
                hIcon: if enabled {
                    ctx.icon_active
                } else {
                    ctx.icon_bypassed
                },
                ..Default::default()
            };
            set_tooltip(&mut nid, &tip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            return LRESULT(0);
        }

        if msg == WM_TRAY_ICON {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                let _ = ctx.tx.send(TrayAction::ShowWindow);
                (ctx.repaint)();
                return LRESULT(0);
            }
            if ev == WM_RBUTTONUP {
                let st = ctx.state.lock().map(|g| g.clone()).unwrap_or_default();
                if let Ok(menu) = CreatePopupMenu() {
                    let header = wide(&format!("Device: {}", st.device_name));
                    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(header.as_ptr()));
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

                    let pwr_label = wide(if st.enabled {
                        "Audio Processing: On  (Ctrl+Alt+T)"
                    } else {
                        "Audio Processing: Bypassed  (Ctrl+Alt+T)"
                    });
                    let pwr_flags = if st.enabled { MF_STRING | MF_CHECKED } else { MF_STRING };
                    let _ = AppendMenuW(menu, pwr_flags, CMD_TOGGLE_POWER as usize, PCWSTR(pwr_label.as_ptr()));
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

                    for slot in ProfileSlot::ALL {
                        let label = wide(slot.title());
                        let flags = if slot == st.active_slot {
                            MF_STRING | MF_CHECKED
                        } else {
                            MF_STRING
                        };
                        let _ = AppendMenuW(
                            menu,
                            flags,
                            (CMD_PROFILE_BASE + slot as u32) as usize,
                            PCWSTR(label.as_ptr()),
                        );
                    }

                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    let open_w = wide("Open Tuner");
                    let quit_w = wide("Quit Tuner");
                    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, PCWSTR(open_w.as_ptr()));
                    let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, PCWSTR(quit_w.as_ptr()));

                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetForegroundWindow(hwnd);
                    let chosen = TrackPopupMenu(
                        menu,
                        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        None,
                    );
                    let _ = DestroyMenu(menu);

                    let cmd = chosen.0 as u32;
                    if cmd == CMD_OPEN {
                        let _ = ctx.tx.send(TrayAction::ShowWindow);
                        (ctx.repaint)();
                    } else if cmd == CMD_TOGGLE_POWER {
                        let _ = ctx.tx.send(TrayAction::TogglePower);
                        (ctx.repaint)();
                    } else if cmd == CMD_QUIT {
                        cleanup_tray(hwnd, ctx);
                        let _ = ctx.tx.send(TrayAction::Quit);
                        (ctx.repaint)();
                    } else if cmd >= CMD_PROFILE_BASE && cmd < CMD_PROFILE_BASE + 7 {
                        let slot = ProfileSlot::from_u8((cmd - CMD_PROFILE_BASE) as u8);
                        let _ = ctx.tx.send(TrayAction::SelectProfile(slot));
                        (ctx.repaint)();
                    }
                }
                return LRESULT(0);
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    let state = Arc::new(Mutex::new(TrayState {
        hotkeys_enabled: hotkeys_initial,
        ..Default::default()
    }));
    let hwnd_slot = Arc::new(AtomicIsize::new(0));

    let state_bg = state.clone();
    let hwnd_bg = hwnd_slot.clone();
    let repaint_arc: Arc<dyn Fn() + Send + Sync> = Arc::new(repaint);

    let _ = std::thread::Builder::new()
        .name("tuner-tray".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class_name = wide("TunerTrayMessageWindow");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(wide("TunerTray").as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                hinst,
                None,
            ) else {
                return;
            };

            let icon_active = create_tray_hicon(true);
            let icon_bypassed = create_tray_hicon(false);
            let ctx = Box::new(TrayCtx {
                tx,
                state: state_bg,
                repaint: repaint_arc,
                icon_active,
                icon_bypassed,
                cleaned_up: std::sync::atomic::AtomicBool::new(false),
            });
            let ctx_ptr = Box::into_raw(ctx);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
            hwnd_bg.store(hwnd.0 as isize, Ordering::Release);

            // Register global shortcuts only when not running automated headless screenshots
            if hotkeys_initial && std::env::var_os("TUNER_FRAME").is_none() {
                sync_hotkeys(hwnd, true);
            }

            let mut nid = NOTIFYICONDATAW {
                cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: icon_active,
                ..Default::default()
            };
            set_tooltip(&mut nid, "Tuner - Audio Engine");
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });

    TrayHandle {
        state,
        hwnd: hwnd_slot,
    }
}

#[cfg(not(windows))]
pub fn spawn_tray(
    _tx: mpsc::Sender<TrayAction>,
    _hotkeys_initial: bool,
    _repaint: impl Fn() + Send + Sync + 'static,
) -> TrayHandle {
    TrayHandle {
        state: Arc::new(Mutex::new(TrayState::default())),
    }
}
