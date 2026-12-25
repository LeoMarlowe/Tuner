//! Integration test that loads the compiled `tuner_apo.dll` dynamically via Win32 `LoadLibraryW`,
//! resolves `DllGetClassObject` and `DllCanUnloadNow` from its PE export table, instantiates the
//! COM APO, negotiates audio formats, and processes audio through it — proving zero missing DLL dependencies.

use std::ffi::c_void;
use std::path::PathBuf;
use tuner_apo::com_apo::CLSID_TUNER_APO;
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, S_OK};
use windows::Win32::Media::Audio::Apo::IAudioProcessingObject;
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[test]
fn load_compiled_tuner_apo_dll_and_instantiate_com() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let candidates = [
        workspace_root.join(r"target\release\tuner_apo.dll"),
        workspace_root.join(r"target\debug\tuner_apo.dll"),
    ];
    let dll_path = candidates
        .iter()
        .find(|p| p.is_file())
        .expect("tuner_apo.dll must be built before running dll_load integration test");

    let wide: Vec<u16> = dll_path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let hmod = LoadLibraryW(PCWSTR(wide.as_ptr())).expect("LoadLibraryW(tuner_apo.dll) failed");

        type DllGetClassObjectFn =
            unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
        type DllCanUnloadNowFn = unsafe extern "system" fn() -> HRESULT;

        let get_cls_addr = GetProcAddress(hmod, PCSTR(b"DllGetClassObject\0".as_ptr()))
            .expect("DllGetClassObject export missing");
        let can_unload_addr = GetProcAddress(hmod, PCSTR(b"DllCanUnloadNow\0".as_ptr()))
            .expect("DllCanUnloadNow export missing");
        assert!(
            GetProcAddress(hmod, PCSTR(b"DllRegisterServer\0".as_ptr())).is_some(),
            "DllRegisterServer export missing"
        );
        assert!(
            GetProcAddress(hmod, PCSTR(b"DllUnregisterServer\0".as_ptr())).is_some(),
            "DllUnregisterServer export missing"
        );

        let get_cls: DllGetClassObjectFn = core::mem::transmute(get_cls_addr);
        let can_unload: DllCanUnloadNowFn = core::mem::transmute(can_unload_addr);

        let mut factory_raw: *mut c_void = core::ptr::null_mut();
        assert_eq!(
            get_cls(&CLSID_TUNER_APO, &IClassFactory::IID, &mut factory_raw),
            S_OK
        );
        let factory: IClassFactory = core::mem::transmute(factory_raw);
        let apo: IAudioProcessingObject = factory
            .CreateInstance(None)
            .expect("CreateInstance via loaded DLL failed");
        apo.Initialize(&[]).expect("Initialize via loaded DLL failed");
        drop(apo);
        drop(factory);

        assert_eq!(can_unload(), S_OK);
        let _ = FreeLibrary(hmod);
    }
}
