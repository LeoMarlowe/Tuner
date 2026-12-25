//! Zero-dependency native Windows Open / Save file dialogs via COM `IFileOpenDialog` & `IFileSaveDialog`.

use std::path::PathBuf;

#[cfg(windows)]
pub fn pick_atmos_media_file() -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };

    let name1 = wide("Atmos & Surround Audio/Video");
    let spec1 = wide("*.mkv;*.mka;*.mp4;*.m4a;*.mov;*.thd;*.mlp;*.ec3;*.eac3;*.ac3;*.wav;*.flac;*.m2ts;*.ts;*.dts;*.opus");
    let name2 = wide("All Files");
    let spec2 = wide("*.*");

    let filters = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(name1.as_ptr()),
            pszSpec: PCWSTR(spec1.as_ptr()),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(name2.as_ptr()),
            pszSpec: PCWSTR(spec2.as_ptr()),
        },
    ];
    let title = wide("Open Dolby Atmos or Surround File");

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        let _ = dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);

        let owner = crate::chrome::main_hwnd().unwrap_or_default();
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        path_str.map(PathBuf::from)
    }
}

#[cfg(windows)]
pub fn pick_export_save_path(default_file_name: &str, ext: &str, filter_label: &str) -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileSaveDialog, IFileSaveDialog, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
        SIGDN_FILESYSPATH,
    };

    let name1 = wide(filter_label);
    let spec1 = wide(&format!("*.{ext}"));
    let filters = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(name1.as_ptr()),
        pszSpec: PCWSTR(spec1.as_ptr()),
    }];
    let title = wide("Export Binaural Atmos Audio");
    let def_name = wide(default_file_name);
    let def_ext = wide(ext);

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        let _ = dialog.SetDefaultExtension(PCWSTR(def_ext.as_ptr()));
        let _ = dialog.SetFileName(PCWSTR(def_name.as_ptr()));
        let _ = dialog.SetOptions(FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM);

        let owner = crate::chrome::main_hwnd().unwrap_or_default();
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        path_str.map(PathBuf::from)
    }
}

#[cfg(windows)]
pub fn pick_open_text_file(title_str: &str, filter_label: &str, spec: &str) -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };

    let name1 = wide(filter_label);
    let spec1 = wide(spec);
    let name2 = wide("All Files");
    let spec2 = wide("*.*");
    let filters = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(name1.as_ptr()),
            pszSpec: PCWSTR(spec1.as_ptr()),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(name2.as_ptr()),
            pszSpec: PCWSTR(spec2.as_ptr()),
        },
    ];
    let title = wide(title_str);

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        let _ = dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        let owner = crate::chrome::main_hwnd().unwrap_or_default();
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        path_str.map(PathBuf::from)
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(not(windows))]
pub fn pick_atmos_media_file() -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn pick_export_save_path(_default_file_name: &str, _ext: &str, _filter_label: &str) -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn pick_open_text_file(_title_str: &str, _filter_label: &str, _spec: &str) -> Option<PathBuf> {
    None
}
