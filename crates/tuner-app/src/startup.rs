//! Windows login autostart (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Tuner`).

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Tuner";

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn is_autostart_enabled() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide(RUN_SUBKEY).as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut size = 0u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(wide(VALUE_NAME).as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && size > 2
    }
}

#[cfg(windows)]
pub fn set_autostart(enabled: bool) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };

    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide(RUN_SUBKEY).as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| anyhow::anyhow!("Cannot open Windows Run registry key: {e}"))?;

        let result = if enabled {
            let exe = std::env::current_exe()?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            let wval = wide(&cmd);
            let bytes = core::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2);
            RegSetValueExW(
                hkey,
                PCWSTR(wide(VALUE_NAME).as_ptr()),
                0,
                REG_SZ,
                Some(bytes),
            )
            .ok()
            .map_err(|e| anyhow::anyhow!("Cannot write startup entry: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(wide(VALUE_NAME).as_ptr()));
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        result
    }
}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool) -> anyhow::Result<()> {
    Ok(())
}
