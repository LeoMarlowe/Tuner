//! Windows Core Audio (`IMMDeviceEnumerator` + `IMMNotificationClient`) playback device discovery
//! and live hotplug / default-device change monitoring.

use std::sync::mpsc;
use tuner_core::{extract_endpoint_guid, TUNER_APO_CLSID_STR};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub endpoint_id: String,
    pub guid: String,
    pub friendly_name: String,
    pub device_desc: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub is_headphones: bool,
    pub is_hands_free: bool,
    pub apo_attached: bool,
}

#[derive(Clone, Debug)]
pub enum DeviceEvent {
    DevicesChanged,
    DefaultChanged(String),
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Inspect `FxProperties` in registry to see if `TUNER_APO_CLSID_STR` is currently hooked on this endpoint.
#[cfg(windows)]
pub fn is_apo_attached_to_endpoint(endpoint_id: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };

    let guid = extract_endpoint_guid(endpoint_id);
    let subkey = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}\FxProperties"
    );
    let needle = TUNER_APO_CLSID_STR.to_ascii_lowercase();
    let keys_to_check = [
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5",  // SFX
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6",  // MFX
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7",  // EFX
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},13", // CompositeFX SFX
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},14", // CompositeFX MFX
        "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15", // CompositeFX EFX
    ];

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(&subkey).as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut attached = false;
        for val_name in keys_to_check {
            let wname = wide(val_name);
            let mut size = 0u32;
            if RegQueryValueExW(hkey, PCWSTR(wname.as_ptr()), None, None, None, Some(&mut size))
                .is_ok()
                && size >= 4
            {
                let mut buf = vec![0u8; size as usize];
                if RegQueryValueExW(
                    hkey,
                    PCWSTR(wname.as_ptr()),
                    None,
                    None,
                    Some(buf.as_mut_ptr()),
                    Some(&mut size),
                )
                .is_ok()
                {
                    let u16s: Vec<u16> = buf
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let text = String::from_utf16_lossy(&u16s).to_ascii_lowercase();
                    if text.contains(&needle) {
                        attached = true;
                        break;
                    }
                }
            }
        }
        let _ = RegCloseKey(hkey);
        attached
    }
}

#[cfg(not(windows))]
pub fn is_apo_attached_to_endpoint(_endpoint_id: &str) -> bool {
    false
}

/// Enumerate all active Windows audio playback endpoints with format & APO attachment metadata.
#[cfg(windows)]
pub fn enumerate_playback_devices() -> Vec<AudioDeviceInfo> {
    use windows::Win32::Devices::FunctionDiscovery::{
        PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName,
    };
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };

    let mut result = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return result;
        };

        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|dev| {
                let pw = dev.GetId().ok()?;
                if pw.is_null() {
                    return None;
                }
                let s = pw.to_string().ok();
                CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
                s
            })
            .unwrap_or_default();

        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return result;
        };
        let count = collection.GetCount().unwrap_or(0);

        for i in 0..count {
            let Ok(dev) = collection.Item(i) else {
                continue;
            };
            let endpoint_id = match dev.GetId() {
                Ok(pw) if !pw.is_null() => {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
                    s
                }
                _ => continue,
            };

            let (mut friendly_name, mut device_desc) = (String::new(), String::new());
            if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
                if let Ok(pv) = store.GetValue(&PKEY_Device_FriendlyName) {
                    if let Ok(pw) = PropVariantToStringAlloc(&pv) {
                        if !pw.is_null() {
                            friendly_name = pw.to_string().unwrap_or_default();
                            CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
                        }
                    }
                }
                if let Ok(pv) = store.GetValue(&PKEY_Device_DeviceDesc) {
                    if let Ok(pw) = PropVariantToStringAlloc(&pv) {
                        if !pw.is_null() {
                            device_desc = pw.to_string().unwrap_or_default();
                            CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
                        }
                    }
                }
            }
            if friendly_name.is_empty() {
                friendly_name = if device_desc.is_empty() {
                    "Audio Output".to_string()
                } else {
                    device_desc.clone()
                };
            }

            let (mut sample_rate, mut channels) = (48000u32, 2u32);
            if let Ok(client) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                if let Ok(fmt_ptr) = client.GetMixFormat() {
                    if !fmt_ptr.is_null() {
                        sample_rate = (*fmt_ptr).nSamplesPerSec;
                        channels = (*fmt_ptr).nChannels as u32;
                        CoTaskMemFree(Some(fmt_ptr as *const core::ffi::c_void));
                    }
                }
            }

            let lower = friendly_name.to_ascii_lowercase();
            let is_hands_free = lower.contains("hands-free")
                || lower.contains("ag audio")
                || (sample_rate <= 16000 && channels <= 1);
            let is_headphones = lower.contains("headphone")
                || lower.contains("headset")
                || lower.contains("soundcore")
                || lower.contains("anker")
                || lower.contains("space q")
                || lower.contains("buds")
                || lower.contains("airpod")
                || lower.contains("ear")
                || lower.contains("q45")
                || lower.contains("xm")
                || lower.contains("wh-")
                || lower.contains("bose")
                || lower.contains("sennheiser")
                || lower.contains("hyperx")
                || lower.contains("steelseries")
                || lower.contains("hands-free");

            let guid = extract_endpoint_guid(&endpoint_id);
            let apo_attached = is_apo_attached_to_endpoint(&endpoint_id);
            let is_default = !default_id.is_empty() && endpoint_id.eq_ignore_ascii_case(&default_id);

            result.push(AudioDeviceInfo {
                endpoint_id,
                guid,
                friendly_name,
                device_desc,
                is_default,
                sample_rate,
                channels,
                is_headphones,
                is_hands_free,
                apo_attached,
            });
        }
    }

    // Default device first, then alphabetical.
    result.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.friendly_name.cmp(&b.friendly_name)));
    result
}

#[cfg(not(windows))]
pub fn enumerate_playback_devices() -> Vec<AudioDeviceInfo> {
    Vec::new()
}

/// Read the live Windows master volume scalar (`0.0..=1.0`) for an audio endpoint
/// so ISO 226 Fletcher-Munson equal-loudness compensation adapts seamlessly to volume keys & earcup wheels.
#[cfg(windows)]
pub fn get_endpoint_master_volume(endpoint_id: &str) -> f32 {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return 0.5;
        };
        let dev = if !endpoint_id.is_empty() {
            let wid = wide(endpoint_id);
            enumerator
                .GetDevice(PCWSTR(wid.as_ptr()))
                .ok()
                .or_else(|| enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok())
        } else {
            enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()
        };
        let Some(dev) = dev else {
            return 0.5;
        };
        if let Ok(ep_vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
            if let Ok(scalar) = ep_vol.GetMasterVolumeLevelScalar() {
                if scalar.is_finite() {
                    return scalar.clamp(0.0, 1.0);
                }
            }
        }
    }
    0.5
}

#[cfg(not(windows))]
pub fn get_endpoint_master_volume(_endpoint_id: &str) -> f32 {
    0.5
}

/// Switch the live Windows default audio playback endpoint (Console + Multimedia + Communications)
/// directly from inside Tuner with zero admin rights, via Windows Core Audio `IPolicyConfigVista`
/// (supported on Windows Vista through Windows 11 24H2+) with fallback to `IPolicyConfig`.
#[cfg(windows)]
pub fn set_default_playback_device(endpoint_id: &str) -> anyhow::Result<()> {
    use windows::core::{GUID, HRESULT, PCWSTR};
    use windows::Win32::Media::Audio::{eCommunications, eConsole, eMultimedia, ERole};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    if endpoint_id.is_empty() {
        anyhow::bail!("Empty audio endpoint ID");
    }

    // Primary (Win11 / Win10 / Win8 / Win7 / Vista): CPolicyConfigVistaClient + IPolicyConfigVista (slot 12)
    const CLSID_POLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x294935ce_f637_4e7c_a41b_ab255460b862);
    const IID_IPOLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);
    // Fallback: CPolicyConfigClient + IPolicyConfig (slot 13)
    const CLSID_POLICY_CONFIG_WIN7: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_IPOLICY_CONFIG_WIN7: GUID = GUID::from_u128(0xf8679f50_850a_40cf_9c74_4d21cf4d88c8);

    #[repr(C)]
    struct IPolicyConfigVistaVtbl {
        _iunknown: [*const core::ffi::c_void; 2],
        release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
        // Slots 3..11 (9 methods: GetMixFormat .. SetPropertyValue)
        _reserved: [*const core::ffi::c_void; 9],
        // Slot 12: SetDefaultEndpoint(PCWSTR wszDeviceId, ERole role)
        set_default_endpoint:
            unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, ERole) -> HRESULT,
    }

    #[repr(C)]
    struct IPolicyConfigWin7Vtbl {
        _iunknown: [*const core::ffi::c_void; 2],
        release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
        // Slots 3..12 (10 methods: includes ResetDeviceFormat)
        _reserved: [*const core::ffi::c_void; 10],
        // Slot 13: SetDefaultEndpoint(PCWSTR wszDeviceId, ERole role)
        set_default_endpoint:
            unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, ERole) -> HRESULT,
    }

    unsafe {
        use windows::core::Interface;
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wid = wide(endpoint_id);

        // 1. Try IPolicyConfigVista first (verified S_OK on Windows 11!)
        if let Ok(unk) =
            CoCreateInstance::<_, windows::core::IUnknown>(&CLSID_POLICY_CONFIG_VISTA, None, CLSCTX_ALL)
        {
            let mut raw_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
            if unk.query(&IID_IPOLICY_CONFIG_VISTA, &mut raw_ptr).is_ok() && !raw_ptr.is_null() {
                let vtbl = &**(raw_ptr as *mut *const IPolicyConfigVistaVtbl);
                let mut first_err: Option<HRESULT> = None;
                for role in [eConsole, eMultimedia, eCommunications] {
                    let r = (vtbl.set_default_endpoint)(raw_ptr, PCWSTR(wid.as_ptr()), role);
                    if r.is_err() && first_err.is_none() {
                        first_err = Some(r);
                    }
                }
                (vtbl.release)(raw_ptr);
                if let Some(err) = first_err {
                    err.ok()?;
                }
                return Ok(());
            }
        }

        // 2. Fallback to Win7 IPolicyConfig
        let unk: windows::core::IUnknown =
            CoCreateInstance(&CLSID_POLICY_CONFIG_WIN7, None, CLSCTX_ALL)?;
        let mut raw_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        unk.query(&IID_IPOLICY_CONFIG_WIN7, &mut raw_ptr).ok()?;
        if raw_ptr.is_null() {
            anyhow::bail!("IPolicyConfig returned null pointer");
        }
        let vtbl = &**(raw_ptr as *mut *const IPolicyConfigWin7Vtbl);
        let mut first_err: Option<HRESULT> = None;
        for role in [eConsole, eMultimedia, eCommunications] {
            let r = (vtbl.set_default_endpoint)(raw_ptr, PCWSTR(wid.as_ptr()), role);
            if r.is_err() && first_err.is_none() {
                first_err = Some(r);
            }
        }
        (vtbl.release)(raw_ptr);
        if let Some(err) = first_err {
            err.ok()?;
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn set_default_playback_device_succeeds_on_current_default() {
        let devs = enumerate_playback_devices();
        if let Some(cur) = devs.iter().find(|d| d.is_default) {
            set_default_playback_device(&cur.endpoint_id)
                .expect("IPolicyConfigVista SetDefaultEndpoint should return S_OK");
        }
    }
}

#[cfg(not(windows))]
pub fn set_default_playback_device(_endpoint_id: &str) -> anyhow::Result<()> {
    Ok(())
}

/// Spawn a lightweight background thread registered with Windows Core Audio `IMMNotificationClient`
/// so plugging in headphones or switching the Windows default device notifies Tuner instantly.
#[cfg(windows)]
pub fn spawn_device_watcher(
    tx: mpsc::Sender<DeviceEvent>,
    repaint: impl Fn() + Send + Sync + 'static,
) {
    use std::sync::Arc;
    use windows::core::{implement, PCWSTR};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
        IMMNotificationClient_Impl, MMDeviceEnumerator, DEVICE_STATE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

    #[implement(IMMNotificationClient)]
    struct Watcher {
        tx: mpsc::Sender<DeviceEvent>,
        repaint: Arc<dyn Fn() + Send + Sync>,
    }

    impl IMMNotificationClient_Impl for Watcher_Impl {
        fn OnDeviceStateChanged(&self, _pwstrdeviceid: &PCWSTR, _dwnewstate: DEVICE_STATE) -> windows::core::Result<()> {
            let _ = self.tx.send(DeviceEvent::DevicesChanged);
            (self.repaint)();
            Ok(())
        }
        fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
            let _ = self.tx.send(DeviceEvent::DevicesChanged);
            (self.repaint)();
            Ok(())
        }
        fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
            let _ = self.tx.send(DeviceEvent::DevicesChanged);
            (self.repaint)();
            Ok(())
        }
        fn OnDefaultDeviceChanged(
            &self,
            flow: EDataFlow,
            role: ERole,
            pwstrdefaultdeviceid: &PCWSTR,
        ) -> windows::core::Result<()> {
            if flow == eRender && role == eConsole {
                // CRITICAL: Windows passes NULL when Audiosrv restarts or the last device disconnects!
                let id = if pwstrdefaultdeviceid.is_null() {
                    String::new()
                } else {
                    unsafe { pwstrdefaultdeviceid.to_string().unwrap_or_default() }
                };
                let _ = self.tx.send(DeviceEvent::DefaultChanged(id));
                (self.repaint)();
            }
            Ok(())
        }
        fn OnPropertyValueChanged(&self, _pwstrdeviceid: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
            Ok(())
        }
    }

    let repaint = Arc::new(repaint);
    let _ = std::thread::Builder::new()
        .name("tuner-device-watch".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return;
            };
            let client: IMMNotificationClient = Watcher { tx, repaint }.into();
            if enumerator.RegisterEndpointNotificationCallback(&client).is_err() {
                return;
            }
            // Keep thread and COM registration alive until process exits.
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        });
}

#[cfg(not(windows))]
pub fn spawn_device_watcher(
    _tx: mpsc::Sender<DeviceEvent>,
    _repaint: impl Fn() + Send + Sync + 'static,
) {
}
