//! Frameless dark rounded window chrome via Windows DWM + HWND tracking for system tray restore.

use std::sync::atomic::{AtomicIsize, Ordering};

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

#[cfg(windows)]
pub fn style_window(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const core::ffi::c_void,
            size: u32,
        ) -> i32;
    }

    fn colorref(r: u8, g: u8, b: u8) -> u32 {
        (b as u32) << 16 | (g as u32) << 8 | r as u32
    }

    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return;
    };
    let hwnd = window.hwnd.get();
    MAIN_HWND.store(hwnd, Ordering::Release);

    let set = |attribute: u32, value: u32| unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute,
            &value as *const u32 as *const core::ffi::c_void,
            4,
        );
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    set(DWMWA_CAPTION_COLOR, colorref(0, 0, 0));
    set(DWMWA_TEXT_COLOR, colorref(0x9B, 0x99, 0x94));
    // Tuner paints its own antialiased 16px rounded shell so Windows doesn't clip to 8px or add an outline.
    set(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
    set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND);

    // Apply the embedded multi-resolution Win32 .ico resource to taskbar & Alt+Tab
    unsafe {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED,
            WM_SETICON,
        };
        if let Ok(hinst) = GetModuleHandleW(None) {
            let hwnd_w = HWND(hwnd as *mut core::ffi::c_void);
            // Resource ID 1 is where `winresource` embeds `set_icon(...)`
            let id1 = PCWSTR(1usize as *const u16);
            if let Ok(big) = LoadImageW(hinst, id1, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED) {
                let _ = SendMessageW(hwnd_w, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big.0 as isize));
            }
            if let Ok(small) = LoadImageW(hinst, id1, IMAGE_ICON, 16, 16, LR_SHARED) {
                let _ = SendMessageW(hwnd_w, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(small.0 as isize));
            }
        }
    }
}

#[cfg(windows)]
pub fn show_and_focus_main_window() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    let raw = MAIN_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(windows)]
pub fn main_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    let raw = MAIN_HWND.load(Ordering::Acquire);
    if raw == 0 {
        None
    } else {
        Some(windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void))
    }
}

#[cfg(windows)]
pub fn hide_main_window() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    let raw = MAIN_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

#[cfg(windows)]
pub fn is_main_window_visible() -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    let raw = MAIN_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return true;
    }
    unsafe { IsWindowVisible(HWND(raw as *mut core::ffi::c_void)).as_bool() }
}

#[cfg(not(windows))]
pub fn style_window(_cc: &eframe::CreationContext<'_>) {}
#[cfg(not(windows))]
pub fn show_and_focus_main_window() {}
#[cfg(not(windows))]
pub fn hide_main_window() {}
#[cfg(not(windows))]
pub fn is_main_window_visible() -> bool {
    true
}
