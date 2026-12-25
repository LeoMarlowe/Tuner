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
            if src != dll_path {
                match (std::fs::metadata(&src), std::fs::metadata(&dll_path)) {
                    (Ok(ms), Ok(md)) => {
                        ms.len() != md.len()
                            || ms.modified().ok() > md.modified().ok()
                    }
                    _ => false,
                }
            } else {
                false
            }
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
            Some(guid) => attach_device_elevated(guid),
            None => Err(anyhow::anyhow!("Missing device GUID")),
        },
        "--detach" => match args.get(2) {
            Some(guid) => detach_device_elevated(guid),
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
fn run_quiet_cmd(program: &str, args: &[&str]) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = std::process::Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if !status.success() {
        anyhow::bail!("{program} {:?} failed with {status}", args);
    }
    Ok(())
}

#[cfg(windows)]
fn ensure_data_acls(dir: &Path) {
    let dir_s = dir.to_string_lossy().to_string();
    // Grant ALL APPLICATION PACKAGES (S-1-15-2-1), LOCAL SERVICE (S-1-5-19), and Users (S-1-5-32-545)
    // Read+Execute on folder/DLL and Modify on ipc_state.bin so audiodg.exe & tuner.exe share state seamlessly.
    let _ = run_quiet_cmd(
        "icacls",
        &[
            &dir_s,
            "/grant",
            "*S-1-15-2-1:(OI)(CI)RX",
            "/grant",
            "*S-1-5-19:(OI)(CI)M",
            "/grant",
            "*S-1-5-32-545:(OI)(CI)M",
            "/T",
            "/Q",
        ],
    );
    let ipc_file = dir.join("ipc_state.bin");
    if ipc_file.exists() {
        let ipc_s = ipc_file.to_string_lossy().to_string();
        let _ = run_quiet_cmd(
            "icacls",
            &[
                &ipc_s,
                "/grant",
                "*S-1-15-2-1:M",
                "/grant",
                "*S-1-5-19:M",
                "/grant",
                "*S-1-5-32-545:M",
                "/Q",
            ],
        );
    }
}

#[cfg(windows)]
pub fn install_engine_elevated() -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE,
        REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let data_dir = program_data_dir();
    std::fs::create_dir_all(data_dir.join("backups"))?;

    let src = find_source_apo_dll()
        .ok_or_else(|| anyhow::anyhow!("tuner_apo.dll not found next to tuner.exe"))?;
    let dst = installed_apo_dll_path();

    // If audiodg.exe currently holds tuner_apo.dll open, stop Audiosrv briefly to replace cleanly.
    let mut restarted = false;
    if src != dst {
        if std::fs::copy(&src, &dst).is_err() {
            let _ = run_quiet_cmd("net", &["stop", "Audiosrv", "/y"]);
            restarted = true;
            std::thread::sleep(std::time::Duration::from_millis(400));
            std::fs::copy(&src, &dst)?;
        }
    }

    // Ensure IPC state file exists with proper ACLs before Audiosrv starts.
    let _ = tuner_core::ipc::SharedMemory::open_at(&data_dir.join("ipc_state.bin"));
    ensure_data_acls(&data_dir);

    // Register COM CLSID + AudioProcessingObjects metadata + DisableProtectedAudioDG = 1
    let dst_str = dst.to_string_lossy().to_string();
    unsafe {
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
    }

    if restarted {
        let _ = run_quiet_cmd("net", &["start", "Audiosrv"]);
    }
    Ok(())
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
                guids.push(guid);
            }
        }
        let _ = RegCloseKey(root);
    }
    guids
}

/// Grant Administrators FullControl on multiple MMDevice `FxProperties` keys in a SINGLE PowerShell call
/// so attaching every connected & paired playback device takes under a second.
#[cfg(windows)]
fn take_fx_keys_ownership_batch(guids: &[String]) -> anyhow::Result<()> {
    if guids.is_empty() {
        return Ok(());
    }
    let list_literal = guids
        .iter()
        .map(|g| format!("'{}'", g.replace('\'', "")))
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        r#"
$ErrorActionPreference = 'Continue'
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class TokBatch {{
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool OpenProcessToken(IntPtr h, uint a, out IntPtr t);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool LookupPrivilegeValue(string s, string n, out long l);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool AdjustTokenPrivileges(IntPtr t, bool d, ref TP n, int b, IntPtr p, IntPtr r);
  [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
  [StructLayout(LayoutKind.Sequential, Pack=1)] struct TP {{ public int C; public long L; public int A; }}
  public static void Enable(string priv) {{
    IntPtr t; if (OpenProcessToken(GetCurrentProcess(), 0x28, out t)) {{
      TP tp; tp.C = 1; tp.A = 2; LookupPrivilegeValue(null, priv, out tp.L);
      AdjustTokenPrivileges(t, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero);
    }}
  }}
}}
"@
[TokBatch]::Enable("SeTakeOwnershipPrivilege")
[TokBatch]::Enable("SeRestorePrivilege")
$admin = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-544")
foreach ($guid in @({list_literal})) {{
  $sub = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$guid\FxProperties"
  try {{
    $k = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($sub, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::TakeOwnership)
    if ($k -ne $null) {{
      $acl = $k.GetAccessControl([System.Security.AccessControl.AccessControlSections]::Owner)
      $acl.SetOwner($admin)
      $k.SetAccessControl($acl)
      $k.Close()
      $k2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($sub, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::ChangePermissions)
      if ($k2 -ne $null) {{
        $acl2 = $k2.GetAccessControl()
        $rule = New-Object System.Security.AccessControl.RegistryAccessRule($admin, "FullControl", "ContainerInherit,ObjectInherit", "None", "Allow")
        $acl2.SetAccessRule($rule)
        $k2.SetAccessControl($acl2)
        $k2.Close()
      }}
    }}
  }} catch {{}}
}}
"#
    );
    run_quiet_cmd(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ],
    )
}

/// One-click install & automatic attachment to EVERY active and paired non-Hands-Free Windows output
/// in a single elevated pass with ONE `Audiosrv` restart.
#[cfg(windows)]
pub fn install_and_attach_all_elevated() -> anyhow::Result<()> {
    install_engine_elevated()?;
    let guids = enumerate_attachable_render_guids();
    if !guids.is_empty() {
        let _ = take_fx_keys_ownership_batch(&guids);
        for guid in &guids {
            let _ = attach_device_registry_only(guid);
        }
        restart_audio_service();
    }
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

/// PowerShell helper to grant Administrators FullControl on an MMDevice `FxProperties` key
/// (Windows protects `MMDevices` keys with TrustedInstaller ownership by default).
#[cfg(windows)]
fn take_fx_key_ownership(guid: &str) -> anyhow::Result<()> {
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$sub = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}\FxProperties"
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class Tok {{
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool OpenProcessToken(IntPtr h, uint a, out IntPtr t);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool LookupPrivilegeValue(string s, string n, out long l);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool AdjustTokenPrivileges(IntPtr t, bool d, ref TP n, int b, IntPtr p, IntPtr r);
  [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
  [StructLayout(LayoutKind.Sequential, Pack=1)] struct TP {{ public int C; public long L; public int A; }}
  public static void Enable(string priv) {{
    IntPtr t; if (OpenProcessToken(GetCurrentProcess(), 0x28, out t)) {{
      TP tp; tp.C = 1; tp.A = 2; LookupPrivilegeValue(null, priv, out tp.L);
      AdjustTokenPrivileges(t, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero);
    }}
  }}
}}
"@
[Tok]::Enable("SeTakeOwnershipPrivilege")
[Tok]::Enable("SeRestorePrivilege")
$admin = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-544")
$k = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($sub, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::TakeOwnership)
if ($k -ne $null) {{
  $acl = $k.GetAccessControl([System.Security.AccessControl.AccessControlSections]::Owner)
  $acl.SetOwner($admin)
  $k.SetAccessControl($acl)
  $k.Close()
  $k2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($sub, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::ChangePermissions)
  $acl2 = $k2.GetAccessControl()
  $rule = New-Object System.Security.AccessControl.RegistryAccessRule($admin, "FullControl", "ContainerInherit,ObjectInherit", "None", "Allow")
  $acl2.SetAccessRule($rule)
  $k2.SetAccessControl($acl2)
  $k2.Close()
}}
"#
    );
    run_quiet_cmd(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script],
    )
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
    let _ = run_quiet_cmd("net", &["stop", "Audiosrv", "/y"]);
    std::thread::sleep(std::time::Duration::from_millis(250));
    let _ = run_quiet_cmd("net", &["start", "Audiosrv"]);
}

#[cfg(windows)]
pub fn attach_device_elevated(endpoint_or_guid: &str) -> anyhow::Result<()> {
    // Always ensure engine DLL & COM registration are up to date first.
    install_engine_elevated()?;

    let guid = extract_endpoint_guid(endpoint_or_guid);
    let _ = take_fx_key_ownership(&guid);
    attach_device_registry_only(&guid)?;
    restart_audio_service();
    Ok(())
}

#[cfg(windows)]
fn attach_device_registry_only(guid: &str) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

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
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
    };

    let guid = extract_endpoint_guid(endpoint_or_guid);
    let _ = take_fx_key_ownership(&guid);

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
                if let Some(d) = backup.disable_sysfx {
                    let bytes = d.to_le_bytes();
                    let _ = RegSetValueExW(hkey, PCWSTR(wide(KEY_DISABLE_SYSFX).as_ptr()), 0, REG_DWORD, Some(&bytes));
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
    restart_audio_service();
    Ok(())
}

#[cfg(windows)]
pub fn uninstall_engine_elevated() -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_LOCAL_MACHINE};

    // First detach every backed-up device cleanly
    let backups_dir = program_data_dir().join("backups");
    if let Ok(entries) = std::fs::read_dir(&backups_dir) {
        for entry in entries.flatten() {
            if let Some(stem) = entry.path().file_stem().and_then(|s| s.to_str()) {
                let _ = detach_device_elevated(stem);
            }
        }
    }

    let _ = run_quiet_cmd("net", &["stop", "Audiosrv", "/y"]);
    std::thread::sleep(std::time::Duration::from_millis(300));

    unsafe {
        let clsid_key = format!(r"SOFTWARE\Classes\CLSID\{TUNER_APO_CLSID_STR}");
        let apo_key =
            format!(r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{TUNER_APO_CLSID_STR}");
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(&clsid_key).as_ptr()));
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(&apo_key).as_ptr()));
    }

    let _ = std::fs::remove_file(installed_apo_dll_path());
    let _ = run_quiet_cmd("net", &["start", "Audiosrv"]);
    Ok(())
}
