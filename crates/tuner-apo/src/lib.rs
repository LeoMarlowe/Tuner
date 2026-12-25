//! Pure-Rust Windows Audio Processing Object (`tuner_apo.dll`) COM entry points & registration.

pub mod com_apo;
pub mod media_type;

use crate::com_apo::{ComTunerApo, ACTIVE_APO_OBJECTS, CLSID_TUNER_APO, TUNER_APO_FLAGS};
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use tuner_core::TUNER_APO_CLSID_STR;
use windows::core::{implement, GUID, HRESULT, Interface, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, HINSTANCE, S_FALSE,
    S_OK, TRUE,
};
use windows::Win32::Media::Audio::Apo::{IAudioSystemEffects, IAudioSystemEffects2};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

static MODULE_HANDLE: AtomicIsize = AtomicIsize::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

/// Exported engine revision marker checked by `tuner-app` so GUI-only updates never needlessly
/// prompt to reinstall `tuner_apo.dll`, while real DSP/IPC upgrades trigger a single clean update.
/// Bump this integer whenever `tuner_apo.dll` DSP or `IPC_VERSION` changes!
#[no_mangle]
pub static TUNER_APO_ENGINE_MARKER: [u8; 24] = *b"TUNER_APO_ENGINE_REV=4\0\0";

#[no_mangle]
pub extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        MODULE_HANDLE.store(hinst.0 as isize, Ordering::Release);
    }
    TRUE
}

#[implement(IClassFactory)]
struct TunerClassFactory;

impl IClassFactory_Impl for TunerClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Option<&windows::core::IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if ppvobject.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *ppvobject = core::ptr::null_mut();
        }
        if punkouter.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if riid.is_null() {
            return Err(E_POINTER.into());
        }
        let hr = unsafe { ComTunerApo::create_raw(&*riid, ppvobject) };
        if hr.is_ok() {
            Ok(())
        } else {
            Err(hr.into())
        }
    }

    fn LockServer(&self, flock: BOOL) -> windows::core::Result<()> {
        if flock.as_bool() {
            SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
        } else {
            SERVER_LOCKS.fetch_sub(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = core::ptr::null_mut();
    if rclsid.is_null() || riid.is_null() {
        return E_POINTER;
    }
    if *rclsid != CLSID_TUNER_APO {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = TunerClassFactory.into();
    factory.query(riid, ppv)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_APO_OBJECTS.load(Ordering::Acquire) == 0
        && SERVER_LOCKS.load(Ordering::Acquire) == 0
    {
        S_OK
    } else {
        S_FALSE
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn reg_set_sz(key: HKEY, name: Option<&str>, val: &str) -> bool {
    let wname = name.map(wide);
    let wval = wide(val);
    let bytes = core::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2);
    let name_ptr = match &wname {
        Some(v) => PCWSTR(v.as_ptr()),
        None => PCWSTR::null(),
    };
    RegSetValueExW(key, name_ptr, 0, REG_SZ, Some(bytes)).is_ok()
}

unsafe fn reg_set_dword(key: HKEY, name: &str, val: u32) -> bool {
    let wname = wide(name);
    let bytes = val.to_le_bytes();
    RegSetValueExW(key, PCWSTR(wname.as_ptr()), 0, REG_DWORD, Some(&bytes)).is_ok()
}

fn guid_braced(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    let mut path_buf = [0u16; 512];
    let hmod = windows::Win32::Foundation::HMODULE(MODULE_HANDLE.load(Ordering::Acquire) as *mut c_void);
    let len = GetModuleFileNameW(hmod, &mut path_buf) as usize;
    if len == 0 {
        return E_FAIL;
    }
    let dll_path = String::from_utf16_lossy(&path_buf[..len]);

    // 1. Register COM InprocServer32
    let clsid_key_path = format!(r"SOFTWARE\Classes\CLSID\{TUNER_APO_CLSID_STR}");
    let inproc_key_path = format!(r"{clsid_key_path}\InprocServer32");
    let mut hkey = HKEY::default();
    if RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        PCWSTR(wide(&clsid_key_path).as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        None,
        &mut hkey,
        None,
    )
    .is_err()
    {
        return E_FAIL;
    }
    let _ = reg_set_sz(hkey, None, "Tuner Audio Engine APO");
    let _ = RegCloseKey(hkey);

    if RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        PCWSTR(wide(&inproc_key_path).as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        None,
        &mut hkey,
        None,
    )
    .is_err()
    {
        return E_FAIL;
    }
    let _ = reg_set_sz(hkey, None, &dll_path);
    let _ = reg_set_sz(hkey, Some("ThreadingModel"), "Both");
    let _ = RegCloseKey(hkey);

    // 2. Register AudioProcessingObjects metadata for Windows Audio Engine
    let apo_key_path = format!(
        r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{TUNER_APO_CLSID_STR}"
    );
    if RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        PCWSTR(wide(&apo_key_path).as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        None,
        &mut hkey,
        None,
    )
    .is_err()
    {
        return E_FAIL;
    }
    let _ = reg_set_sz(hkey, Some("FriendlyName"), "Tuner Audio Engine APO");
    let _ = reg_set_sz(hkey, Some("Copyright"), "Tuner");
    let _ = reg_set_dword(hkey, "MajorVersion", 1);
    let _ = reg_set_dword(hkey, "MinorVersion", 0);
    let _ = reg_set_dword(hkey, "Flags", TUNER_APO_FLAGS as u32);
    let _ = reg_set_dword(hkey, "MinInputConnections", 1);
    let _ = reg_set_dword(hkey, "MaxInputConnections", 1);
    let _ = reg_set_dword(hkey, "MinOutputConnections", 1);
    let _ = reg_set_dword(hkey, "MaxOutputConnections", 1);
    let _ = reg_set_dword(hkey, "MaxInstances", u32::MAX);
    let _ = reg_set_dword(hkey, "NumAPOInterfaces", 2);
    let _ = reg_set_sz(hkey, Some("APOInterface0"), &guid_braced(&IAudioSystemEffects::IID));
    let _ = reg_set_sz(hkey, Some("APOInterface1"), &guid_braced(&IAudioSystemEffects2::IID));
    let _ = RegCloseKey(hkey);

    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    let clsid_key_path = format!(r"SOFTWARE\Classes\CLSID\{TUNER_APO_CLSID_STR}");
    let apo_key_path = format!(
        r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{TUNER_APO_CLSID_STR}"
    );
    let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(&clsid_key_path).as_ptr()));
    let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(&apo_key_path).as_ptr()));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_type::{FloatAudioMediaType, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT};
    use std::f32::consts::TAU;
    use windows::Win32::Foundation::{BOOL, FALSE};
    use windows::Win32::Media::Audio::Apo::{
        IAudioMediaType, IAudioMediaType_Impl, IAudioProcessingObject,
        IAudioProcessingObjectConfiguration, IAudioProcessingObjectRT, UNCOMPRESSEDAUDIOFORMAT,
        APO_CONNECTION_BUFFER_TYPE_EXTERNAL, APO_CONNECTION_DESCRIPTOR, APO_CONNECTION_PROPERTY,
        BUFFER_VALID,
    };
    use windows::Win32::Media::Audio::WAVEFORMATEX;

    #[implement(IAudioMediaType)]
    struct Pcm16TestMediaType {
        wfx: WAVEFORMATEX,
        uncompressed: UNCOMPRESSEDAUDIOFORMAT,
    }

    impl Pcm16TestMediaType {
        fn new(ch: u32, sr: u32) -> IAudioMediaType {
            let pcm_guid = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
            Self {
                wfx: WAVEFORMATEX {
                    wFormatTag: 1,
                    nChannels: ch as u16,
                    nSamplesPerSec: sr,
                    nAvgBytesPerSec: sr * ch * 2,
                    nBlockAlign: (ch * 2) as u16,
                    wBitsPerSample: 16,
                    cbSize: 0,
                },
                uncompressed: UNCOMPRESSEDAUDIOFORMAT {
                    guidFormatType: pcm_guid,
                    dwSamplesPerFrame: ch,
                    dwBytesPerSampleContainer: 2,
                    dwValidBitsPerSample: 16,
                    fFramesPerSecond: sr as f32,
                    dwChannelMask: 3,
                },
            }
            .into()
        }
    }

    impl IAudioMediaType_Impl for Pcm16TestMediaType_Impl {
        fn IsCompressedFormat(&self) -> windows::core::Result<BOOL> {
            Ok(FALSE)
        }
        fn IsEqual(&self, _: Option<&IAudioMediaType>) -> windows::core::Result<u32> {
            Ok(0)
        }
        fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
            &self.wfx as *const WAVEFORMATEX as *mut WAVEFORMATEX
        }
        fn GetUncompressedAudioFormat(
            &self,
            out: *mut UNCOMPRESSEDAUDIOFORMAT,
        ) -> windows::core::Result<()> {
            unsafe {
                *out = self.uncompressed;
            }
            Ok(())
        }
    }

    #[test]
    fn com_apo_full_lifecycle_and_format_negotiation() {
        unsafe {
            // 1. Obtain IClassFactory via DllGetClassObject
            let mut factory_raw: *mut c_void = core::ptr::null_mut();
            let hr = DllGetClassObject(&CLSID_TUNER_APO, &IClassFactory::IID, &mut factory_raw);
            assert_eq!(hr, S_OK);
            let factory: IClassFactory = core::mem::transmute(factory_raw);

            // 2. Create APO and QI all interfaces
            let apo: IAudioProcessingObject = factory.CreateInstance(None).expect("create APO");
            let rt: IAudioProcessingObjectRT = apo.cast().expect("QI IAudioProcessingObjectRT");
            let cfg: IAudioProcessingObjectConfiguration =
                apo.cast().expect("QI IAudioProcessingObjectConfiguration");
            let _fx: IAudioSystemEffects = apo.cast().expect("QI IAudioSystemEffects");
            let fx2: IAudioSystemEffects2 = apo.cast().expect("QI IAudioSystemEffects2");

            // Verify registration properties
            let props_ptr = apo.GetRegistrationProperties().expect("GetRegistrationProperties");
            assert_eq!((*props_ptr).clsid, CLSID_TUNER_APO);
            assert_eq!((*props_ptr).u32NumAPOInterfaces, 2);
            windows::Win32::System::Com::CoTaskMemFree(Some(props_ptr as *const c_void));

            // Verify effects list
            let mut eff_ptr: *mut GUID = core::ptr::null_mut();
            let mut eff_count: u32 = 0;
            fx2.GetEffectsList(&mut eff_ptr, &mut eff_count, windows::Win32::Foundation::HANDLE::default())
                .expect("GetEffectsList");
            assert_eq!(eff_count, 1);
            windows::Win32::System::Com::CoTaskMemFree(Some(eff_ptr as *const c_void));

            // 3. Initialize
            apo.Initialize(&[]).expect("Initialize");

            // 4. Format negotiation: 32-bit float -> S_OK; 16-bit PCM -> S_FALSE + proposed float!
            let float_mt = FloatAudioMediaType::create(2, 48000.0, 3);
            let pcm16_mt = Pcm16TestMediaType::new(2, 48000);

            let mut supported_raw: *mut c_void = core::ptr::null_mut();
            let hr_float = (apo.vtable().IsInputFormatSupported)(
                apo.as_raw(),
                float_mt.as_raw(),
                float_mt.as_raw(),
                &mut supported_raw,
            );
            assert_eq!(hr_float, S_OK);
            let _supported_float: IAudioMediaType = core::mem::transmute(supported_raw);

            let mut proposed_raw: *mut c_void = core::ptr::null_mut();
            let hr_pcm = (apo.vtable().IsInputFormatSupported)(
                apo.as_raw(),
                core::ptr::null_mut(),
                pcm16_mt.as_raw(),
                &mut proposed_raw,
            );
            assert_eq!(hr_pcm, S_FALSE, "16-bit PCM must return S_FALSE and propose 32-bit float");
            assert!(!proposed_raw.is_null());
            let proposed: IAudioMediaType = core::mem::transmute(proposed_raw);
            let mut proposed_fmt = UNCOMPRESSEDAUDIOFORMAT::default();
            proposed.GetUncompressedAudioFormat(&mut proposed_fmt).unwrap();
            assert_eq!(proposed_fmt.guidFormatType, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
            assert_eq!(proposed_fmt.dwValidBitsPerSample, 32);

            // 5. LockForProcess & APOProcess
            let frames = 480usize;
            let mut buf = vec![0.0_f32; frames * 2];
            for i in 0..frames {
                let s = 0.25 * (TAU * 1000.0 * i as f32 / 48000.0).sin();
                buf[i * 2] = s;
                buf[i * 2 + 1] = s;
            }

            let in_desc = APO_CONNECTION_DESCRIPTOR {
                Type: APO_CONNECTION_BUFFER_TYPE_EXTERNAL,
                pBuffer: buf.as_ptr() as usize,
                u32MaxFrameCount: frames as u32,
                pFormat: core::mem::ManuallyDrop::new(Some(float_mt.clone())),
                u32Signature: 0,
            };
            let out_desc = APO_CONNECTION_DESCRIPTOR {
                Type: APO_CONNECTION_BUFFER_TYPE_EXTERNAL,
                pBuffer: buf.as_mut_ptr() as usize,
                u32MaxFrameCount: frames as u32,
                pFormat: core::mem::ManuallyDrop::new(Some(float_mt.clone())),
                u32Signature: 0,
            };
            let in_ptrs = [&in_desc as *const _];
            let out_ptrs = [&out_desc as *const _];
            cfg.LockForProcess(&in_ptrs, &out_ptrs)
                .expect("LockForProcess");

            let in_prop = APO_CONNECTION_PROPERTY {
                pBuffer: buf.as_ptr() as usize,
                u32ValidFrameCount: frames as u32,
                u32BufferFlags: BUFFER_VALID,
                u32Signature: 0,
            };
            let mut out_prop = APO_CONNECTION_PROPERTY {
                pBuffer: buf.as_mut_ptr() as usize,
                u32ValidFrameCount: 0,
                u32BufferFlags: BUFFER_VALID,
                u32Signature: 0,
            };
            let in_prop_ptrs = [&in_prop as *const _];
            let mut out_prop_ptrs = [&mut out_prop as *mut _];
            rt.APOProcess(1, in_prop_ptrs.as_ptr(), 1, out_prop_ptrs.as_mut_ptr());
            assert_eq!(out_prop.u32ValidFrameCount, frames as u32);
            assert!(buf.iter().all(|s| s.is_finite()));

            cfg.UnlockForProcess().expect("UnlockForProcess");

            // Drop all COM references and verify zero leaks (DllCanUnloadNow == S_OK)
            drop(fx2);
            drop(_fx);
            drop(cfg);
            drop(rt);
            drop(apo);
            drop(factory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
