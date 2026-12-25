//! Windows Audio Processing Object (APO) installer, per-device `FxProperties` attachment/chaining,
//! lossless backup/restore, ACL setup for `audiodg.exe`, and UAC elevation helper.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tuner_core::{extract_endpoint_guid, TUNER_APO_CLSID_STR};

const KEY_SFX_SINGLE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5";
const KEY_MFX_SINGLE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6";
const KEY_EFX_SINGLE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
const KEY_EFX_COMPOSITE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15";
const KEY_EFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
const KEY_DISABLE_SYSFX: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
const AUDIO_SIGNALPROCESSINGMODE_DEFAULT: &str = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}";

#[derive(Clone, Debug, Default)]
pub struct EngineStatus {
    pub dll_installed: bool,
    pub dll_outdated: bool,
    pub com_registered: bool,
    pub protected_dg_disabled: bool,
}

impl EngineStatus {
    pub fn is_ready(&self) -> bool {
        self.dll_installed && !self.dll_outdated && self.com_registered && self.protected_dg_disabled
    }
}

pub fn program_data_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Tuner")
}

pub fn installed_apo_dll_path() -> PathBuf {
    program_data_dir().join("tuner_apo.dll")
}

/// Locate the compiled `tuner_apo.dll` next to `tuner.exe` (or in Cargo target dir during dev).
pub fn find_source_apo_dll() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("tuner_apo.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let installed = installed_apo_dll_path();
    if installed.is_file() {
        return Some(installed);
    }
    None
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Compare two files by exact byte length and content (never fragile timestamps, which can drift
/// across NTFS copies, reboots, timezone/DST shifts, or AV scans).
pub fn files_identical(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() || ma.len() == 0 {
        return false;
    }
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(ba), Ok(bb)) => ba == bb,
        _ => false,
    }
}

/// SHA-256 of the shipped `v0.0.4` `tuner_apo.dll` (IPC v3 + baked KU100/KEMAR HRIRs + Hadamard FDN +
/// 3-band multiband leveler + ISO 226 loudness + crossfeed), which predates the `TUNER_APO_ENGINE_REV=4` tag.
const V004_APO_SHA256: &str = "4e2a9b5b18190b6649f9a738302b3ef1c6b69d54c2a7e8be72e5ec76cc335664";

/// Extract the embedded `TUNER_APO_ENGINE_REV=<N>` DSP/ABI revision from a `tuner_apo.dll` binary.
pub fn read_apo_engine_rev(path: &Path) -> Option<u32> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).ok()?;
    let needle = b"TUNER_APO_ENGINE_REV=";
    if let Some(pos) = bytes.windows(needle.len()).position(|w| w == needle) {
        let rest = &bytes[pos + needle.len()..];
        let digits: Vec<u8> = rest
            .iter()
            .copied()
            .take_while(|b| b.is_ascii_digit())
            .collect();
        if let Ok(s) = std::str::from_utf8(&digits) {
            if let Ok(rev) = s.parse::<u32>() {
                return Some(rev);
            }
        }
    }
    // Recognize the exact `v0.0.4` flagship DSP binary as revision 4
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hex == V004_APO_SHA256 {
        return Some(4);
    }
    None
}

/// Returns `true` only when the bundled `src` APO DLL actually carries a newer DSP/ABI revision
/// than the installed `dst` DLL — immune to file timestamp drift, reboots, and GUI-only rebuilds!
pub fn apo_dll_needs_update(src: &Path, dst: &Path) -> bool {
    if src == dst || !src.is_file() {
        return false;
    }
    if !dst.is_file() {
        return true;
    }
    if files_identical(src, dst) {
        return false;
    }
    match (read_apo_engine_rev(src), read_apo_engine_rev(dst)) {
        (Some(src_rev), Some(dst_rev)) => src_rev > dst_rev,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => true,
    }
}

#[cfg(windows)]
pub fn inspect_engine_status() -> EngineStatus {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };

    let dll_path = installed_apo_dll_path();
    let dll_installed = dll_path.is_file();
    let dll_outdated = if dll_installed {
        if let Some(src) = find_source_apo_dll() {
            apo_dll_needs_update(&src, &dll_path)
        } else {
            false
        }
    } else {
        false
    };

    let com_registered = unsafe {
        let mut hkey = HKEY::default();
        let path = format!(r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{TUNER_APO_CLSID_STR}");
        let ok = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(&path).as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok();
        if ok {
            let _ = RegCloseKey(hkey);
        }
        ok
    };

    let protected_dg_disabled = unsafe {
        let mut hkey = HKEY::default();
        let mut val = 0u32;
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio").as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok()
        {
            let mut size = 4u32;
            let _ = RegQueryValueExW(
                hkey,
                PCWSTR(wide("DisableProtectedAudioDG").as_ptr()),
                None,
                None,
                Some(&mut val as *mut u32 as *mut u8),
                Some(&mut size),
            );
            let _ = RegCloseKey(hkey);
        }
        val == 1
    };

    EngineStatus {
        dll_installed,
        dll_outdated,
        com_registered,
        protected_dg_disabled,
    }
}

#[cfg(not(windows))]
pub fn inspect_engine_status() -> EngineStatus {
    EngineStatus::default()
}

/// Relaunch `tuner.exe` with UAC elevation (`runas`) to execute a privileged APO setup command,
/// waiting briefly for it to complete cleanly.
#[cfg(windows)]
pub fn run_elevated_action(args: &[&str]) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe()?;
    let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let joined = args
        .iter()
        .map(|a| {
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                (*a).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let params_w = wide(&joined);
    let verb_w = wide("runas");

    let mut info = SHELLEXECUTEINFOW {
        cbSize: core::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(exe_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    unsafe {
        ShellExecuteExW(&mut info)?;
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 0u32;
            let _ = windows::Win32::System::Threading::GetExitCodeProcess(info.hProcess, &mut code);
            let _ = windows::Win32::Foundation::CloseHandle(info.hProcess);
            if code != 0 {
                anyhow::bail!("Elevated setup exited with code {code}");
            }
        }
    }
    Ok(())
}

/// Strictly validate and canonicalize a Windows MMDevice GUID (`{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`).
/// Accepts either a full endpoint ID (`{0.0.0.00000000}.{guid}`) or bare `{guid}`, and rejects
/// any other characters (preventing path traversal, registry escape, or injection of any kind).
pub fn validate_strict_guid(input: &str) -> anyhow::Result<String> {
    let g = extract_endpoint_guid(input);
    let b = g.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        anyhow::bail!("Invalid MMDevice GUID format");
    }
    for (idx, &ch) in b.iter().enumerate().skip(1).take(36) {
        if matches!(idx, 9 | 14 | 19 | 24) {
            if ch != b'-' {
                anyhow::bail!("Invalid MMDevice GUID hyphen position");
            }
        } else if !ch.is_ascii_hexdigit() {
            anyhow::bail!("Invalid non-hex character in MMDevice GUID");
        }
    }
    Ok(g)
}

/// Resolve an absolute path inside `%SystemRoot%\System32` (never bare command names, eliminating CWD/PATH hijack when elevated).
#[cfg(windows)]
fn system32_exe(exe_name: &str) -> PathBuf {
    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    sys_root.join("System32").join(exe_name)
}

/// Handle privileged CLI commands (`--install-engine`, `--attach-all`, `--uninstall-engine`, `--attach <guid>`, `--detach <guid>`).
/// Returns `Some(exit_code)` if a CLI setup command was handled, or `None` to launch the normal GUI.
#[cfg(windows)]
pub fn maybe_handle_elevated_cli(args: &[String]) -> Option<i32> {
    let cmd = args.get(1).map(String::as_str)?;
    let res = match cmd {
        "--install-engine" => install_and_attach_all_elevated(),
        "--attach-all" => install_and_attach_all_elevated(),
        "--uninstall-engine" => uninstall_engine_elevated(),
        "--attach" => match args.get(2) {
            Some(raw) => validate_strict_guid(raw).and_then(|g| attach_device_elevated(&g)),
            None => Err(anyhow::anyhow!("Missing device GUID")),
        },
        "--detach" => match args.get(2) {
            Some(raw) => validate_strict_guid(raw).and_then(|g| detach_device_elevated(&g)),
            None => Err(anyhow::anyhow!("Missing device GUID")),
        },
        _ => return None,
    };
    match res {
        Ok(()) => Some(0),
        Err(err) => {
            let _ = std::fs::write(program_data_dir().join("last_setup_error.txt"), format!("{err:#}"));
            Some(1)
        }
    }
}

#[cfg(not(windows))]
pub fn maybe_handle_elevated_cli(_args: &[String]) -> Option<i32> {
    None
}

#[cfg(windows)]
fn run_system32_cmd(exe_name: &str, args: &[&str]) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe_path = system32_exe(exe_name);
    let status = std::process::Command::new(&exe_path)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if !status.success() {
        anyhow::bail!("{} {:?} failed with {status}", exe_path.display(), args);
    }
    Ok(())
}

/// Enforce strict least-privilege NTFS ACLs on `C:\ProgramData\Tuner` (including upgrading prior installs!):
/// - Owner reset to `BUILTIN\Administrators` (`S-1-5-32-544`) recursively.
/// - `C:\ProgramData\Tuner` & `tuner_apo.dll`: FullControl ONLY for SYSTEM & Administrators;
///   Read+Execute ONLY (`RX`) for `LOCAL SERVICE`, `ALL APPLICATION PACKAGES`, and `BUILTIN\Users`.
///   No non-admin user or process can overwrite or replace `tuner_apo.dll`!
/// - `C:\ProgramData\Tuner\backups`: Admin & SYSTEM ONLY (`/inheritance:r`, zero non-admin access!).
/// - `C:\ProgramData\Tuner\ipc_state.bin`: ONLY file writable by `Users` / `LOCAL SERVICE` /
///   `ALL APPLICATION PACKAGES`, with strict `(R,W)` (no Delete, no Execute, no TakeOwnership!).
#[cfg(windows)]
fn ensure_data_acls(dir: &Path) -> anyhow::Result<()> {
    let dir_s = dir.to_string_lossy().to_string();
    let backups_dir = dir.join("backups");
    let backups_s = backups_dir.to_string_lossy().to_string();
    let ipc_file = dir.join("ipc_state.bin");
    let ipc_s = ipc_file.to_string_lossy().to_string();
    let dll_file = installed_apo_dll_path();
    let dll_s = dll_file.to_string_lossy().to_string();

    // 1. Reset ownership to Administrators recursively so prior installs owned by a standard user are locked down.
    let _ = run_system32_cmd("icacls.exe", &[&dir_s, "/setowner", "*S-1-5-32-544", "/T", "/C", "/Q"]);

    // 2. Replace DACL on `C:\ProgramData\Tuner`: Admin/SYSTEM Full, everyone else Read+Execute ONLY!
    run_system32_cmd(
        "icacls.exe",
        &[
            &dir_s,
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "/grant:r",
            "*S-1-5-32-544:(OI)(CI)F",
            "/grant:r",
            "*S-1-5-19:(OI)(CI)RX",
            "/grant:r",
            "*S-1-15-2-1:(OI)(CI)RX",
            "/grant:r",
            "*S-1-5-32-545:(OI)(CI)RX",
            "/Q",
        ],
    )?;

    // 3. Reset all child file ACLs (including `tuner_apo.dll`!) to inherit the strict RX-only parent DACL,
    //    eliminating any legacy explicit Modify grants left over from v0.0.1–v0.0.5 upgrades!
    let _ = run_system32_cmd("icacls.exe", &[&dir_s, "/reset", "/T", "/C", "/Q"]);
    if dll_file.exists() {
        run_system32_cmd(
            "icacls.exe",
            &[
                &dll_s,
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:F",
                "/grant:r",
                "*S-1-5-32-544:F",
                "/grant:r",
                "*S-1-5-19:RX",
                "/grant:r",
                "*S-1-15-2-1:RX",
                "/grant:r",
                "*S-1-5-32-545:RX",
                "/Q",
            ],
        )?;
    }

    // 4. Lock `backups/` strictly to SYSTEM and Administrators ONLY (zero standard-user read/write!).
    if backups_dir.is_dir() {
        run_system32_cmd(
            "icacls.exe",
            &[
                &backups_s,
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:(OI)(CI)F",
                "/grant:r",
                "*S-1-5-32-544:(OI)(CI)F",
                "/T",
                "/C",
                "/Q",
            ],
        )?;
    }

    // 5. Grant strict Read+Write (no Delete, no Execute) ONLY on `ipc_state.bin` for audiodg.exe <-> tuner.exe IPC.
    if ipc_file.exists() {
        run_system32_cmd(
            "icacls.exe",
            &[
                &ipc_s,
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:F",
                "/grant:r",
                "*S-1-5-32-544:F",
                "/grant:r",
                "*S-1-5-19:(R,W)",
                "/grant:r",
                "*S-1-15-2-1:(R,W)",
                "/grant:r",
                "*S-1-5-32-545:(R,W)",
                "/Q",
            ],
        )?;
    }

    Ok(())
}

#[derive(Serialize, Deserialize, Default)]
struct EngineStateBackup {
    /// Original value of `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Audio\DisableProtectedAudioDG`
    /// prior to Tuner installation (`None` if the value did not exist).
    prev_disable_protected_audio_dg: Option<u32>,
}

const ENGINE_STATE_BACKUP_FILE: &str = "engine_state.json";

#[cfg(windows)]
fn read_reg_dword(hkey: windows::Win32::System::Registry::HKEY, name: &str) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegQueryValueExW, REG_DWORD, REG_VALUE_TYPE};
    let mut ty = REG_VALUE_TYPE::default();
    let mut val = 0u32;
    let mut size = 4u32;
    unsafe {
        if RegQueryValueExW(
            hkey,
            PCWSTR(wide(name).as_ptr()),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok()
            && ty == REG_DWORD
        {
            Some(val)
        } else {
            None
        }
    }
}

#[cfg(windows)]
fn backup_engine_state_once(backups_dir: &Path) {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    let state_path = backups_dir.join(ENGINE_STATE_BACKUP_FILE);
    if state_path.exists() {
        return;
    }
    let prev = unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio").as_ptr()),
            0,
            KEY_READ,
            &mut hk,
        )
        .is_ok()
        {
            let v = read_reg_dword(hk, "DisableProtectedAudioDG");
            let _ = RegCloseKey(hk);
            v
        } else {
            None
        }
    };
    let backup = EngineStateBackup {
        prev_disable_protected_audio_dg: prev,
    };
    if let Ok(json) = serde_json::to_string_pretty(&backup) {
        let _ = std::fs::write(&state_path, json);
    }
}

#[cfg(windows)]
fn restore_engine_state(backups_dir: &Path) {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_WRITE, REG_DWORD,
    };
    let state_path = backups_dir.join(ENGINE_STATE_BACKUP_FILE);
    let saved = std::fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str::<EngineStateBackup>(&s).ok());

    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio").as_ptr()),
            0,
            KEY_WRITE,
            &mut hk,
        )
        .is_ok()
        {
            match saved.and_then(|b| b.prev_disable_protected_audio_dg) {
                Some(prev_val) => {
                    let bytes = prev_val.to_le_bytes();
                    let _ = RegSetValueExW(
                        hk,
                        PCWSTR(wide("DisableProtectedAudioDG").as_ptr()),
                        0,
                        REG_DWORD,
                        Some(&bytes),
                    );
                }
                None => {
                    // Value did not exist before Tuner (or legacy install): restore Windows default Protected AudioDG.
                    let _ = RegDeleteValueW(hk, PCWSTR(wide("DisableProtectedAudioDG").as_ptr()));
                }
            }
            let _ = RegCloseKey(hk);
        }
    }
    let _ = std::fs::remove_file(&state_path);
}

/// Replace `C:\ProgramData\Tuner\tuner_apo.dll` reliably even while `audiodg.exe` has the old DLL mapped,
/// register COM/APO keys, and return `true` if `Audiosrv` needs to be restarted to load the new binary.
#[cfg(windows)]
fn install_engine_elevated_inner() -> anyhow::Result<bool> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE,
        REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let data_dir = program_data_dir();
    let backups_dir = data_dir.join("backups");
    std::fs::create_dir_all(&backups_dir)?;
    // Lock down `backups/` immediately before writing any backup files
    backup_engine_state_once(&backups_dir);

    let src = find_source_apo_dll()
        .ok_or_else(|| anyhow::anyhow!("tuner_apo.dll not found next to tuner.exe"))?;
    let dst = installed_apo_dll_path();
    let dst_new = data_dir.join("tuner_apo.dll.new");
    let dst_old = data_dir.join("tuner_apo.dll.old");

    // Clean up any leftover old DLL from a prior hot-swap
    let _ = std::fs::remove_file(&dst_old);
    let _ = std::fs::remove_file(&dst_new);

    let mut dll_changed = false;
    let mut service_stopped = false;
    if src != dst && !files_identical(&src, &dst) {
        dll_changed = true;
        std::fs::copy(&src, &dst_new)?;

        // Strategy 1: On Windows, a DLL currently mapped into `audiodg.exe` can still be renamed aside!
        // Rename `tuner_apo.dll` -> `tuner_apo.dll.old`, then atomically rename `tuner_apo.dll.new` -> `tuner_apo.dll`.
        let swapped = if !dst.exists() {
            std::fs::rename(&dst_new, &dst).is_ok()
        } else if std::fs::rename(&dst, &dst_old).is_ok() {
            match std::fs::rename(&dst_new, &dst) {
                Ok(()) => true,
                Err(_) => {
                    let _ = std::fs::rename(&dst_old, &dst);
                    false
                }
            }
        } else {
            false
        };

        // Strategy 2 (fallback): Stop Audiosrv, wait up to 4 seconds for audiodg.exe to release the DLL, then swap.
        if !swapped {
            let _ = run_system32_cmd("net.exe", &["stop", "Audiosrv", "/y"]);
            service_stopped = true;
            let mut copied = false;
            for _ in 0..26 {
                let _ = std::fs::remove_file(&dst_old);
                if std::fs::copy(&src, &dst).is_ok() && files_identical(&src, &dst) {
                    copied = true;
                    break;
                }
                if dst.exists() && std::fs::rename(&dst, &dst_old).is_ok() {
                    if std::fs::rename(&dst_new, &dst).is_ok() && files_identical(&src, &dst) {
                        copied = true;
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            let _ = std::fs::remove_file(&dst_new);
            if !copied {
                let _ = run_system32_cmd("net.exe", &["start", "Audiosrv"]);
                anyhow::bail!("Could not replace C:\\ProgramData\\Tuner\\tuner_apo.dll while Windows Audio held it locked");
            }
        }

        if !files_identical(&src, &dst) {
            if service_stopped {
                let _ = run_system32_cmd("net.exe", &["start", "Audiosrv"]);
            }
            anyhow::bail!("Installed tuner_apo.dll verification mismatch after copy");
        }
    }

    // Ensure IPC state file exists, then enforce strict least-privilege NTFS ACLs across ProgramData\Tuner!
    let _ = tuner_core::ipc::SharedMemory::open_at(&data_dir.join("ipc_state.bin"));
    ensure_data_acls(&data_dir)?;

    // Register COM CLSID + AudioProcessingObjects metadata + DisableProtectedAudioDG = 1
    let dst_str = dst.to_string_lossy().to_string();
    let reg_res: anyhow::Result<()> = unsafe {
        let write_sz = |subkey: &str, name: Option<&str>, val: &str| -> anyhow::Result<()> {
            let mut hk = HKEY::default();
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide(subkey).as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hk,
                None,
            )
            .ok()?;
            let wval = wide(val);
            let bytes = core::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2);
            let wname = name.map(wide);
            let name_ptr = wname.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr()));
            let r = RegSetValueExW(hk, name_ptr, 0, REG_SZ, Some(bytes)).ok();
            let _ = RegCloseKey(hk);
            r?;
            Ok(())
        };

        let write_dw = |subkey: &str, name: &str, val: u32| -> anyhow::Result<()> {
            let mut hk = HKEY::default();
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide(subkey).as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hk,
                None,
            )
            .ok()?;
            let bytes = val.to_le_bytes();
            let r = RegSetValueExW(hk, PCWSTR(wide(name).as_ptr()), 0, REG_DWORD, Some(&bytes)).ok();
            let _ = RegCloseKey(hk);
            r?;
            Ok(())
        };

        let clsid_key = format!(r"SOFTWARE\Classes\CLSID\{TUNER_APO_CLSID_STR}");
        let inproc_key = format!(r"{clsid_key}\InprocServer32");
        write_sz(&clsid_key, None, "Tuner Audio Engine APO")?;
        write_sz(&inproc_key, None, &dst_str)?;
        write_sz(&inproc_key, Some("ThreadingModel"), "Both")?;

        let apo_key =
            format!(r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{TUNER_APO_CLSID_STR}");
        write_sz(&apo_key, Some("FriendlyName"), "Tuner Audio Engine APO")?;
        write_sz(&apo_key, Some("Copyright"), "Tuner")?;
        write_dw(&apo_key, "MajorVersion", 1)?;
        write_dw(&apo_key, "MinorVersion", 0)?;
        write_dw(&apo_key, "Flags", 15)?;
        write_dw(&apo_key, "MinInputConnections", 1)?;
        write_dw(&apo_key, "MaxInputConnections", 1)?;
        write_dw(&apo_key, "MinOutputConnections", 1)?;
        write_dw(&apo_key, "MaxOutputConnections", 1)?;
        write_dw(&apo_key, "MaxInstances", u32::MAX)?;
        write_dw(&apo_key, "NumAPOInterfaces", 2)?;
        write_sz(&apo_key, Some("APOInterface0"), "{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}")?;
        write_sz(&apo_key, Some("APOInterface1"), "{BAFE99D2-7436-44CE-9E0E-4D89AFBFFF56}")?;

        write_dw(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio",
            "DisableProtectedAudioDG",
            1,
        )?;
        Ok(())
    };

    if let Err(err) = reg_res {
        if service_stopped {
            let _ = run_system32_cmd("net.exe", &["start", "Audiosrv"]);
        }
        return Err(err);
    }

    if service_stopped {
        let _ = run_system32_cmd("net.exe", &["start", "Audiosrv"]);
        let _ = std::fs::remove_file(&dst_old);
        return Ok(false);
    }

    let _ = std::fs::remove_file(data_dir.join("last_setup_error.txt"));
    Ok(dll_changed)
}

/// Enumerate all active or paired/unplugged non-Hands-Free Windows playback device GUIDs directly
/// from `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render` so one UAC click
/// equips every connected AND paired speaker/headphone output automatically.
#[cfg(windows)]
fn enumerate_attachable_render_guids() -> Vec<String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ,
    };

    const DEVICE_STATE_ACTIVE: u32 = 0x0000_0001;
    const DEVICE_STATE_UNPLUGGED: u32 = 0x0000_0008;
    const PKEY_FRIENDLY_NAME: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},14";
    const PKEY_DEVICE_DESC: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";

    let mut guids = Vec::new();
    let root_path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(root_path).as_ptr()),
            0,
            KEY_READ,
            &mut root,
        )
        .is_err()
        {
            return guids;
        }

        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let st = RegEnumKeyExW(
                root,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            );
            if st.is_err() {
                break;
            }
            idx += 1;
            let guid = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if !guid.starts_with('{') {
                continue;
            }

            // Check DeviceState (only attach Active or Unplugged/paired Bluetooth devices, not disabled/not-present ghosts)
            let mut dev_key = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(wide(&guid).as_ptr()), 0, KEY_READ, &mut dev_key).is_err()
            {
                continue;
            }
            let mut state = 0u32;
            let mut sz = 4u32;
            let has_state = RegQueryValueExW(
                dev_key,
                PCWSTR(wide("DeviceState").as_ptr()),
                None,
                None,
                Some(&mut state as *mut u32 as *mut u8),
                Some(&mut sz),
            )
            .is_ok();

            let mut skip_hfp = false;
            let mut props_key = HKEY::default();
            if RegOpenKeyExW(
                dev_key,
                PCWSTR(wide("Properties").as_ptr()),
                0,
                KEY_READ,
                &mut props_key,
            )
            .is_ok()
            {
                let name = read_reg_sz(props_key, PKEY_FRIENDLY_NAME)
                    .or_else(|| read_reg_sz(props_key, PKEY_DEVICE_DESC))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if name.contains("hands-free") || name.contains("ag audio") {
                    skip_hfp = true;
                }
                let _ = RegCloseKey(props_key);
            }
            let _ = RegCloseKey(dev_key);

            if !skip_hfp
                && has_state
                && (state == DEVICE_STATE_ACTIVE || state == DEVICE_STATE_UNPLUGGED)
            {
                if let Ok(valid_guid) = validate_strict_guid(&guid) {
                    guids.push(valid_guid);
                }
            }
        }
        let _ = RegCloseKey(root);
    }
    guids
}

/// Enable a named privilege (e.g. `SeTakeOwnershipPrivilege` / `SeRestorePrivilege`) on the current elevated process token.
#[cfg(windows)]
fn enable_process_privilege(name: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .is_err()
        {
            return;
        }
        let mut luid = LUID::default();
        if LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(wide(name).as_ptr()), &mut luid).is_ok() {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

/// Pure native Win32 ownership & FullControl grant for MMDevice `FxProperties` keys (zero PowerShell,
/// zero command-injection surface, strictly validated GUIDs only).
#[cfg(windows)]
fn take_fx_keys_ownership_native(guids: &[String]) -> anyhow::Result<()> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo, EXPLICIT_ACCESS_W, SET_ACCESS,
        SE_REGISTRY_KEY, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        AllocateAndInitializeSid, FreeSid, ACL, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SID_IDENTIFIER_AUTHORITY,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, REG_SAM_FLAGS,
    };

    if guids.is_empty() {
        return Ok(());
    }

    const READ_CONTROL_FLAG: u32 = 0x0002_0000;
    const WRITE_DAC_FLAG: u32 = 0x0004_0000;
    const WRITE_OWNER_FLAG: u32 = 0x0008_0000;
    const SECURITY_BUILTIN_DOMAIN_RID: u32 = 32;
    const DOMAIN_ALIAS_RID_ADMINS: u32 = 544;

    enable_process_privilege("SeTakeOwnershipPrivilege");
    enable_process_privilege("SeRestorePrivilege");

    unsafe {
        let nt_auth = SID_IDENTIFIER_AUTHORITY {
            Value: [0, 0, 0, 0, 0, 5],
        };
        let mut admin_sid = PSID::default();
        AllocateAndInitializeSid(
            &nt_auth,
            2,
            SECURITY_BUILTIN_DOMAIN_RID,
            DOMAIN_ALIAS_RID_ADMINS,
            0,
            0,
            0,
            0,
            0,
            0,
            &mut admin_sid,
        )?;

        for raw_guid in guids {
            let Ok(guid) = validate_strict_guid(raw_guid) else {
                continue;
            };
            let sub = format!(
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}\FxProperties"
            );
            let wsub = wide(&sub);

            // Step 1: Take ownership (sets owner to BUILTIN\Administrators)
            let mut hk_own = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wsub.as_ptr()),
                0,
                REG_SAM_FLAGS(WRITE_OWNER_FLAG),
                &mut hk_own,
            )
            .is_ok()
            {
                let _ = SetSecurityInfo(
                    HANDLE(hk_own.0),
                    SE_REGISTRY_KEY,
                    OWNER_SECURITY_INFORMATION,
                    admin_sid,
                    PSID::default(),
                    None,
                    None,
                );
                let _ = RegCloseKey(hk_own);
            }

            // Step 2: Grant BUILTIN\Administrators FullControl on the key's DACL
            let mut hk_dac = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wsub.as_ptr()),
                0,
                REG_SAM_FLAGS(READ_CONTROL_FLAG | WRITE_DAC_FLAG),
                &mut hk_dac,
            )
            .is_ok()
            {
                let mut old_dacl: *mut ACL = core::ptr::null_mut();
                let mut sd = PSECURITY_DESCRIPTOR::default();
                let get_err = GetSecurityInfo(
                    HANDLE(hk_dac.0),
                    SE_REGISTRY_KEY,
                    DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    Some(&mut old_dacl),
                    None,
                    Some(&mut sd),
                );
                if get_err.0 == 0 {
                    let ea = EXPLICIT_ACCESS_W {
                        grfAccessPermissions: KEY_ALL_ACCESS.0,
                        grfAccessMode: SET_ACCESS,
                        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                        Trustee: TRUSTEE_W {
                            pMultipleTrustee: core::ptr::null_mut(),
                            MultipleTrusteeOperation: Default::default(),
                            TrusteeForm: TRUSTEE_IS_SID,
                            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                            ptstrName: PWSTR(admin_sid.0 as *mut u16),
                        },
                    };
                    let mut new_dacl: *mut ACL = core::ptr::null_mut();
                    let acl_err = SetEntriesInAclW(
                        Some(&[ea]),
                        if old_dacl.is_null() {
                            None
                        } else {
                            Some(old_dacl as *const ACL)
                        },
                        &mut new_dacl,
                    );
                    if acl_err.0 == 0 && !new_dacl.is_null() {
                        let _ = SetSecurityInfo(
                            HANDLE(hk_dac.0),
                            SE_REGISTRY_KEY,
                            DACL_SECURITY_INFORMATION,
                            PSID::default(),
                            PSID::default(),
                            Some(new_dacl as *const ACL),
                            None,
                        );
                        let _ = LocalFree(HLOCAL(new_dacl as *mut core::ffi::c_void));
                    }
                    if !sd.0.is_null() {
                        let _ = LocalFree(HLOCAL(sd.0));
                    }
                }
                let _ = RegCloseKey(hk_dac);
            }
        }

        FreeSid(admin_sid);
    }
    Ok(())
}

/// One-click install & automatic attachment to EVERY active and paired non-Hands-Free Windows output
/// in a single elevated pass with ONE clean `Audiosrv` restart.
#[cfg(windows)]
pub fn install_and_attach_all_elevated() -> anyhow::Result<()> {
    let dll_changed = install_engine_elevated_inner()?;
    let guids = enumerate_attachable_render_guids();
    if !guids.is_empty() {
        let _ = take_fx_keys_ownership_native(&guids);
        for guid in &guids {
            let _ = attach_device_registry_only(guid);
        }
    }
    if dll_changed || !guids.is_empty() {
        restart_audio_service();
    }
    let _ = std::fs::remove_file(program_data_dir().join("tuner_apo.dll.old"));
    let _ = std::fs::remove_file(program_data_dir().join("last_setup_error.txt"));
    Ok(())
}

#[derive(Serialize, Deserialize, Default)]
struct FxBackup {
    efx_single: Option<String>,
    efx_composite: Option<Vec<String>>,
    efx_modes: Option<Vec<String>>,
    disable_sysfx: Option<u32>,
    sfx_single: Option<String>,
    mfx_single: Option<String>,
}

#[cfg(windows)]
fn read_reg_sz(hkey: windows::Win32::System::Registry::HKEY, name: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegQueryValueExW, REG_SZ, REG_VALUE_TYPE};
    let wname = wide(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    unsafe {
        if RegQueryValueExW(hkey, PCWSTR(wname.as_ptr()), None, Some(&mut ty), None, Some(&mut size)).is_err()
            || ty != REG_SZ
            || size < 2
        {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if RegQueryValueExW(
            hkey,
            PCWSTR(wname.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
        .is_err()
        {
            return None;
        }
        let u16s: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let trimmed = u16s.split(|&c| c == 0).next().unwrap_or(&[]);
        Some(String::from_utf16_lossy(trimmed))
    }
}

#[cfg(windows)]
fn read_reg_multi_sz(hkey: windows::Win32::System::Registry::HKEY, name: &str) -> Option<Vec<String>> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegQueryValueExW, REG_MULTI_SZ, REG_VALUE_TYPE};
    let wname = wide(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    unsafe {
        if RegQueryValueExW(hkey, PCWSTR(wname.as_ptr()), None, Some(&mut ty), None, Some(&mut size)).is_err()
            || ty != REG_MULTI_SZ
            || size < 4
        {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if RegQueryValueExW(
            hkey,
            PCWSTR(wname.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
        .is_err()
        {
            return None;
        }
        let u16s: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let list: Vec<String> = u16s
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        Some(list)
    }
}

#[cfg(windows)]
fn write_reg_multi_sz(
    hkey: windows::Win32::System::Registry::HKEY,
    name: &str,
    values: &[String],
) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegSetValueExW, REG_MULTI_SZ};
    let mut raw: Vec<u16> = Vec::new();
    for s in values {
        raw.extend(s.encode_utf16());
        raw.push(0);
    }
    raw.push(0);
    unsafe {
        let bytes = core::slice::from_raw_parts(raw.as_ptr() as *const u8, raw.len() * 2);
        RegSetValueExW(hkey, PCWSTR(wide(name).as_ptr()), 0, REG_MULTI_SZ, Some(bytes)).ok()?;
    }
    Ok(())
}

#[cfg(windows)]
fn restart_audio_service() {
    let _ = run_system32_cmd("net.exe", &["stop", "Audiosrv", "/y"]);
    // Give audiodg.exe a brief window to unload tuner_apo.dll.old before restarting Audiosrv.
    let old = program_data_dir().join("tuner_apo.dll.old");
    for _ in 0..8 {
        if !old.exists() || std::fs::remove_file(&old).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let _ = run_system32_cmd("net.exe", &["start", "Audiosrv"]);
}

#[cfg(windows)]
pub fn attach_device_elevated(endpoint_or_guid: &str) -> anyhow::Result<()> {
    let guid = validate_strict_guid(endpoint_or_guid)?;
    // Always ensure engine DLL & COM registration are up to date first (single Audiosrv restart below).
    let _ = install_engine_elevated_inner()?;

    let _ = take_fx_keys_ownership_native(std::slice::from_ref(&guid));
    attach_device_registry_only(&guid)?;
    restart_audio_service();
    let _ = std::fs::remove_file(program_data_dir().join("last_setup_error.txt"));
    Ok(())
}

#[cfg(windows)]
fn attach_device_registry_only(guid: &str) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let guid = validate_strict_guid(guid)?;
    let fx_subkey = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}\FxProperties"
    );
    let mut hkey = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(&fx_subkey).as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()?;
    }

    let backup_path = program_data_dir().join("backups").join(format!("{guid}.json"));
    if !backup_path.exists() {
        let mut disable_val = None;
        unsafe {
            let mut v = 0u32;
            let mut sz = 4u32;
            if RegQueryValueExW(
                hkey,
                PCWSTR(wide(KEY_DISABLE_SYSFX).as_ptr()),
                None,
                None,
                Some(&mut v as *mut u32 as *mut u8),
                Some(&mut sz),
            )
            .is_ok()
            {
                disable_val = Some(v);
            }
        }
        let backup = FxBackup {
            efx_single: read_reg_sz(hkey, KEY_EFX_SINGLE),
            efx_composite: read_reg_multi_sz(hkey, KEY_EFX_COMPOSITE),
            efx_modes: read_reg_multi_sz(hkey, KEY_EFX_MODES),
            disable_sysfx: disable_val,
            sfx_single: read_reg_sz(hkey, KEY_SFX_SINGLE),
            mfx_single: read_reg_sz(hkey, KEY_MFX_SINGLE),
        };
        let _ = std::fs::write(&backup_path, serde_json::to_string_pretty(&backup)?);
    }

    let existing_comp = read_reg_multi_sz(hkey, KEY_EFX_COMPOSITE);
    let existing_single = read_reg_sz(hkey, KEY_EFX_SINGLE);

    // Attach cleanly at EFX stage: chain with CompositeFX if another EFX already exists, otherwise set single EFX.
    if let Some(mut list) = existing_comp {
        if !list.iter().any(|s| s.eq_ignore_ascii_case(TUNER_APO_CLSID_STR)) {
            list.push(TUNER_APO_CLSID_STR.to_string());
        }
        write_reg_multi_sz(hkey, KEY_EFX_COMPOSITE, &list)?;
    } else if let Some(prev) = existing_single.filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(TUNER_APO_CLSID_STR)) {
        let list = vec![prev, TUNER_APO_CLSID_STR.to_string()];
        unsafe {
            let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_EFX_SINGLE).as_ptr()));
        }
        write_reg_multi_sz(hkey, KEY_EFX_COMPOSITE, &list)?;
    } else {
        unsafe {
            let wval = wide(TUNER_APO_CLSID_STR);
            let bytes = core::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2);
            RegSetValueExW(hkey, PCWSTR(wide(KEY_EFX_SINGLE).as_ptr()), 0, REG_SZ, Some(bytes)).ok()?;
        }
    }

    // Ensure EFX processing mode includes AUDIO_SIGNALPROCESSINGMODE_DEFAULT
    let mut modes = read_reg_multi_sz(hkey, KEY_EFX_MODES).unwrap_or_default();
    if !modes
        .iter()
        .any(|m| m.eq_ignore_ascii_case(AUDIO_SIGNALPROCESSINGMODE_DEFAULT))
    {
        modes.push(AUDIO_SIGNALPROCESSINGMODE_DEFAULT.to_string());
        write_reg_multi_sz(hkey, KEY_EFX_MODES, &modes)?;
    }

    // Enable Windows Audio Enhancements on this endpoint
    unsafe {
        let zero = 0u32.to_le_bytes();
        let _ = RegSetValueExW(
            hkey,
            PCWSTR(wide(KEY_DISABLE_SYSFX).as_ptr()),
            0,
            REG_DWORD,
            Some(&zero),
        );
        let _ = RegCloseKey(hkey);
    }

    Ok(())
}

#[cfg(windows)]
pub fn detach_device_elevated(endpoint_or_guid: &str) -> anyhow::Result<()> {
    let guid = validate_strict_guid(endpoint_or_guid)?;
    let _ = take_fx_keys_ownership_native(std::slice::from_ref(&guid));
    detach_device_registry_only(&guid)?;
    restart_audio_service();
    Ok(())
}

#[cfg(windows)]
fn detach_device_registry_only(guid: &str) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
    };

    let guid = validate_strict_guid(guid)?;
    let fx_subkey = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}\FxProperties"
    );
    let mut hkey = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(&fx_subkey).as_ptr()),
            0,
            KEY_READ | KEY_WRITE,
            &mut hkey,
        )
        .is_err()
        {
            return Ok(());
        }
    }

    let backup_path = program_data_dir().join("backups").join(format!("{guid}.json"));
    if let Ok(text) = std::fs::read_to_string(&backup_path) {
        if let Ok(backup) = serde_json::from_str::<FxBackup>(&text) {
            unsafe {
                match backup.efx_single {
                    Some(v) => {
                        let wval = wide(&v);
                        let bytes = core::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2);
                        let _ = RegSetValueExW(hkey, PCWSTR(wide(KEY_EFX_SINGLE).as_ptr()), 0, REG_SZ, Some(bytes));
                    }
                    None => {
                        let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_EFX_SINGLE).as_ptr()));
                    }
                }
                match backup.efx_composite {
                    Some(list) => {
                        let _ = write_reg_multi_sz(hkey, KEY_EFX_COMPOSITE, &list);
                    }
                    None => {
                        let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_EFX_COMPOSITE).as_ptr()));
                    }
                }
                match backup.efx_modes {
                    Some(list) => {
                        let _ = write_reg_multi_sz(hkey, KEY_EFX_MODES, &list);
                    }
                    None => {
                        let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_EFX_MODES).as_ptr()));
                    }
                }
                match backup.disable_sysfx {
                    Some(d) => {
                        let bytes = d.to_le_bytes();
                        let _ = RegSetValueExW(hkey, PCWSTR(wide(KEY_DISABLE_SYSFX).as_ptr()), 0, REG_DWORD, Some(&bytes));
                    }
                    None => {
                        let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_DISABLE_SYSFX).as_ptr()));
                    }
                }
            }
            let _ = std::fs::remove_file(&backup_path);
        }
    } else {
        // No backup found: strip Tuner CLSID surgically without touching other vendor APOs.
        if let Some(mut list) = read_reg_multi_sz(hkey, KEY_EFX_COMPOSITE) {
            list.retain(|s| !s.eq_ignore_ascii_case(TUNER_APO_CLSID_STR));
            if list.is_empty() {
                unsafe {
                    let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_EFX_COMPOSITE).as_ptr()));
                }
            } else {
                let _ = write_reg_multi_sz(hkey, KEY_EFX_COMPOSITE, &list);
            }
        }
        if let Some(single) = read_reg_sz(hkey, KEY_EFX_SINGLE) {
            if single.eq_ignore_ascii_case(TUNER_APO_CLSID_STR) {
                unsafe {
                    let _ = RegDeleteValueW(hkey, PCWSTR(wide(KEY_EFX_SINGLE).as_ptr()));
                }
            }
        }
    }

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    Ok(())
}

#[cfg(windows)]
pub fn uninstall_engine_elevated() -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_LOCAL_MACHINE};

    let data_dir = program_data_dir();
    let backups_dir = data_dir.join("backups");

    // 1. Collect strictly validated device GUIDs from admin-only backups (rejecting anything non-GUID!)
    let mut guids = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&backups_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if let Ok(valid_guid) = validate_strict_guid(stem) {
                    guids.push(valid_guid);
                }
            }
        }
    }

    if !guids.is_empty() {
        let _ = take_fx_keys_ownership_native(&guids);
        for guid in &guids {
            let _ = detach_device_registry_only(guid);
        }
    }

    // 2. Stop Audiosrv once so audiodg.exe releases tuner_apo.dll cleanly
    let _ = run_system32_cmd("net.exe", &["stop", "Audiosrv", "/y"]);
    std::thread::sleep(std::time::Duration::from_millis(400));

    // 3. Remove COM + APO registrations and restore `DisableProtectedAudioDG` to its exact pre-Tuner state!
    unsafe {
        let clsid_key = format!(r"SOFTWARE\Classes\CLSID\{TUNER_APO_CLSID_STR}");
        let apo_key =
            format!(r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{TUNER_APO_CLSID_STR}");
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(&clsid_key).as_ptr()));
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(&apo_key).as_ptr()));
    }
    restore_engine_state(&backups_dir);

    for _ in 0..10 {
        let dll = installed_apo_dll_path();
        if !dll.exists() || std::fs::remove_file(&dll).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    let _ = std::fs::remove_file(data_dir.join("tuner_apo.dll.old"));
    let _ = std::fs::remove_file(data_dir.join("tuner_apo.dll.new"));
    let _ = std::fs::remove_file(data_dir.join("ipc_state.bin"));
    let _ = std::fs::remove_file(data_dir.join("last_setup_error.txt"));
    let _ = run_system32_cmd("net.exe", &["start", "Audiosrv"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apo_revision_check_ignores_timestamps_and_gui_only_rebuilds() {
        let dir = std::env::temp_dir().join(format!("tuner-apo-cmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.dll");
        let b = dir.join("b.dll");

        // Identical bytes with different mtimes -> never outdated
        std::fs::write(&a, b"PE-header-A-TUNER_APO_ENGINE_REV=4\0").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&b, b"PE-header-A-TUNER_APO_ENGINE_REV=4\0").unwrap();
        assert!(files_identical(&a, &b));
        assert!(!apo_dll_needs_update(&a, &b));

        // GUI-only rebuild (different PE timestamp bytes, same ENGINE_REV=4) -> never outdated!
        std::fs::write(&a, b"PE-header-B-TUNER_APO_ENGINE_REV=4\0").unwrap();
        assert!(!apo_dll_needs_update(&a, &b));

        // Genuine DSP upgrade (REV 5 > REV 4) -> triggers update once!
        std::fs::write(&a, b"PE-header-C-TUNER_APO_ENGINE_REV=5\0").unwrap();
        assert!(apo_dll_needs_update(&a, &b));

        // Legacy v0.0.1-v0.0.3 DLL without ENGINE_REV tag -> triggers update!
        std::fs::write(&b, b"legacy-v003-dll-bytes").unwrap();
        assert!(apo_dll_needs_update(&a, &b));

        // Never downgrade a newer installed DLL (REV 5) with an older bundled DLL (REV 4)
        std::fs::write(&a, b"PE-header-D-TUNER_APO_ENGINE_REV=4\0").unwrap();
        std::fs::write(&b, b"PE-header-E-TUNER_APO_ENGINE_REV=5\0").unwrap();
        assert!(!apo_dll_needs_update(&a, &b));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_guid_validator_blocks_command_injection_and_path_traversal() {
        assert_eq!(
            validate_strict_guid("{0.0.0.00000000}.{08E0680D-B32D-4041-8F48-011D0F557040}").unwrap(),
            "{08e0680d-b32d-4041-8f48-011d0f557040}"
        );
        assert_eq!(
            validate_strict_guid("{55c9a3e0-e677-4b46-b90e-8fc018de391a}").unwrap(),
            "{55c9a3e0-e677-4b46-b90e-8fc018de391a}"
        );
        for malicious in [
            "$(calc)",
            "$(Start-Process calc.exe)",
            "engine_state",
            "{08e0680d-b32d-4041-8f48-011d0f557040};calc",
            "{08e0680d-b32d-4041-8f48-011d0f55704z}",
            "..\\..\\Windows\\System32",
            "\"{08e0680d-b32d-4041-8f48-011d0f557040}\"",
            "",
        ] {
            assert!(
                validate_strict_guid(malicious).is_err(),
                "must reject malicious GUID input: {malicious}"
            );
        }
    }
}
