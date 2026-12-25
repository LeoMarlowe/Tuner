//! Lock-free, cross-session shared memory IPC between `tuner.exe` (Session 1 user) and
//! `tuner_apo.dll` (Session 0 `audiodg.exe` LocalService / AppContainer).
//!
//! Uses an unnamed Windows file mapping backed by `C:\ProgramData\Tuner\ipc_state.bin`.
//! In NT's Memory Manager, every process mapping the same file shares the exact same physical
//! RAM pages — giving sub-microsecond cache-coherent lock-free atomic reads/writes across
//! Session 0 and Session 1 without requiring `SeCreateGlobalPrivilege` or admin rights at runtime,
//! AND automatically persisting device profiles across reboots!

use crate::dsp::biquad::FilterKind;
use crate::dsp::spectrum::SPECTRUM_BANDS;
use crate::profile::{AudioProfile, DeviceConfig, IntelligentEqMode, ProfileSlot, MAX_PARAMETRIC_BANDS};
use crate::{device_id_hash, extract_endpoint_guid_str};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const IPC_MAGIC: u32 = 0x5455_4E52; // "TUNR"
pub const IPC_VERSION: u32 = 3;
pub const MAX_DEVICE_SLOTS: usize = 32;
pub const HRIR_PATH_CAP: usize = 260;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ParametricBandPod {
    pub enabled: u8,
    pub kind: u8,
    pub _pad: [u8; 2],
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for ParametricBandPod {
    fn default() -> Self {
        Self {
            enabled: 0,
            kind: FilterKind::Peaking as u8,
            _pad: [0; 2],
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 1.41,
        }
    }
}

/// Plain-old-data real-time DSP parameter snapshot read lock-free by `tuner_apo.dll`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DspParamsPod {
    pub master_enabled: u8,
    pub active_slot: u8,
    pub performance_mode: u8,
    pub intelligent_eq: u8,
    pub graphic_eq_enabled: u8,
    pub surround_virtualizer: u8,
    pub volume_leveler: u8,
    pub dialogue_enhancer: u8,
    pub limiter_enabled: u8,
    pub parametric_enabled: u8,
    pub parametric_count: u8,
    pub small_speaker_boost: u8,
    pub loudness_compensation: u8,
    pub crossfeed_enabled: u8,
    pub _pad1: [u8; 2],
    pub graphic_bands: [f32; 10],
    pub surround_intensity: f32,
    pub surround_room_size: f32,
    pub small_speaker_amount: f32,
    pub loudness_amount: f32,
    pub crossfeed_amount: f32,
    /// Live Windows master volume scalar (0.0..=1.0) for ISO 226 Fletcher-Munson compensation.
    pub endpoint_volume: f32,
    pub volume_leveler_amount: f32,
    pub dialogue_amount: f32,
    pub preamp_db: f32,
    pub balance: f32,
    pub bass_boost_db: f32,
    pub clarity_amount: f32,
    pub parametric_bands: [ParametricBandPod; MAX_PARAMETRIC_BANDS],
    pub hrir_path_len: u32,
    pub hrir_path_utf8: [u8; HRIR_PATH_CAP],
}

impl Default for DspParamsPod {
    fn default() -> Self {
        Self::from_device(&DeviceConfig::new("default", "Default"))
    }
}

impl DspParamsPod {
    pub fn from_device(dev: &DeviceConfig) -> Self {
        Self::from_device_with_volume(dev, 0.50)
    }

    pub fn from_device_with_volume(dev: &DeviceConfig, endpoint_volume: f32) -> Self {
        let mut pod = Self::from_profile(dev.enabled, dev.active_slot, dev.active_profile(), dev);
        pod.endpoint_volume = endpoint_volume.clamp(0.05, 1.0);
        pod
    }

    pub fn from_profile(
        master_enabled: bool,
        slot: ProfileSlot,
        profile: &AudioProfile,
        device: &DeviceConfig,
    ) -> Self {
        let mut parametric = [ParametricBandPod::default(); MAX_PARAMETRIC_BANDS];
        let count = device.parametric_bands.len().min(MAX_PARAMETRIC_BANDS);
        for (dst, src) in parametric
            .iter_mut()
            .take(count)
            .zip(device.parametric_bands.iter())
        {
            *dst = ParametricBandPod {
                enabled: u8::from(src.enabled),
                kind: src.kind as u8,
                _pad: [0; 2],
                freq_hz: src.freq_hz,
                gain_db: src.gain_db,
                q: src.q,
            };
        }

        // Resolve spatial model:
        // - "" or "__ku100__" -> Baked-in studio-measured Neumann KU100 (SADIE II D1) 14-ch HRIR
        // - "__kemar__" -> Baked-in studio-measured KEMAR (SADIE II D2) 14-ch HRIR
        // - "__analytic__" -> Zero-latency mathematical HRTF
        // - concrete path -> External 14-channel HeSuVi .wav HRIR
        let _ = device;
        let resolved_hrir = if profile.hrir_path.is_empty() {
            crate::profile::HRIR_KU100_SENTINEL
        } else {
            profile.hrir_path.as_str()
        };
        let mut hrir_bytes = [0u8; HRIR_PATH_CAP];
        let raw = resolved_hrir.as_bytes();
        let copy_len = raw.len().min(HRIR_PATH_CAP);
        hrir_bytes[..copy_len].copy_from_slice(&raw[..copy_len]);

        Self {
            master_enabled: u8::from(master_enabled),
            active_slot: slot as u8,
            performance_mode: u8::from(profile.performance_mode && slot.supports_performance_mode()),
            intelligent_eq: profile.intelligent_eq as u8,
            graphic_eq_enabled: u8::from(profile.graphic_eq_enabled),
            surround_virtualizer: u8::from(profile.surround_virtualizer),
            volume_leveler: u8::from(profile.volume_leveler),
            dialogue_enhancer: u8::from(profile.dialogue_enhancer),
            limiter_enabled: u8::from(profile.limiter_enabled),
            parametric_enabled: u8::from(device.parametric_enabled),
            parametric_count: count as u8,
            small_speaker_boost: u8::from(profile.small_speaker_boost),
            loudness_compensation: u8::from(profile.loudness_compensation),
            crossfeed_enabled: u8::from(profile.crossfeed_enabled),
            _pad1: [0; 2],
            graphic_bands: profile.graphic_bands,
            surround_intensity: profile.surround_intensity,
            surround_room_size: profile.surround_room_size,
            small_speaker_amount: profile.small_speaker_amount,
            loudness_amount: profile.loudness_amount,
            crossfeed_amount: profile.crossfeed_amount,
            endpoint_volume: 0.50,
            volume_leveler_amount: profile.volume_leveler_amount,
            dialogue_amount: profile.dialogue_amount,
            preamp_db: (profile.preamp_db
                + if device.parametric_enabled {
                    device.parametric_preamp_db
                } else {
                    0.0
                })
            .clamp(-20.0, 12.0),
            balance: profile.balance,
            bass_boost_db: profile.bass_boost_db,
            clarity_amount: profile.clarity_amount,
            parametric_bands: parametric,
            hrir_path_len: copy_len as u32,
            hrir_path_utf8: hrir_bytes,
        }
    }

    pub fn hrir_path_str(&self) -> &str {
        let len = (self.hrir_path_len as usize).min(HRIR_PATH_CAP);
        std::str::from_utf8(&self.hrir_path_utf8[..len]).unwrap_or("")
    }

    pub fn slot(&self) -> ProfileSlot {
        ProfileSlot::from_u8(self.active_slot)
    }

    pub fn intelligent_eq_mode(&self) -> IntelligentEqMode {
        IntelligentEqMode::from_u8(self.intelligent_eq)
    }
}

/// Real-time telemetry pushed back from `tuner_apo.dll` to `tuner.exe` on every audio block.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ApoTelemetryPod {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub limiter_gr_db: f32,
    pub sample_rate: u32,
    pub channels: u32,
    pub using_measured_hrir: u32,
    pub frames_processed: u64,
    pub last_heartbeat_ms: u64,
    pub spectrum: [f32; SPECTRUM_BANDS],
}

impl Default for ApoTelemetryPod {
    fn default() -> Self {
        Self {
            peak_l: 0.0,
            peak_r: 0.0,
            rms_l: 0.0,
            rms_r: 0.0,
            limiter_gr_db: 0.0,
            sample_rate: 0,
            channels: 0,
            using_measured_hrir: 0,
            frames_processed: 0,
            last_heartbeat_ms: 0,
            spectrum: [0.0; SPECTRUM_BANDS],
        }
    }
}

/// One lock-free per-device slot inside shared memory.
#[repr(C)]
pub struct DeviceIpcSlot {
    /// Full endpoint ID hash (e.g. `{0.0.0.00000000}.{guid}`), 0 = unused.
    pub device_hash: AtomicU64,
    /// Bare GUID hash (`{guid}`), so APO matches regardless of prefix format.
    pub guid_hash: AtomicU64,
    /// Seqlock counter for `params` (even = readable, odd = writer updating).
    pub config_seq: AtomicU64,
    pub params: DspParamsPod,
    /// Seqlock counter for `telemetry`.
    pub telemetry_seq: AtomicU64,
    pub telemetry: ApoTelemetryPod,
}

#[repr(C)]
pub struct SharedIpcBlock {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub active_default_hash: AtomicU64,
    pub slots: [DeviceIpcSlot; MAX_DEVICE_SLOTS],
}

pub fn default_ipc_path() -> PathBuf {
    let program_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    program_data.join("Tuner").join("ipc_state.bin")
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Safe handle to the mapped `SharedIpcBlock` shared across `tuner.exe` and `tuner_apo.dll`.
pub struct SharedMemory {
    ptr: *mut SharedIpcBlock,
    path: PathBuf,
    #[cfg(windows)]
    _file_handle: windows::Win32::Foundation::HANDLE,
    #[cfg(windows)]
    _map_handle: windows::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    _backing: Box<SharedIpcBlock>,
}

unsafe impl Send for SharedMemory {}
unsafe impl Sync for SharedMemory {}

impl SharedMemory {
    /// Open or create the shared memory file. Safe to call from both `tuner.exe` and `audiodg.exe`.
    pub fn open_default() -> anyhow::Result<Self> {
        let primary = default_ipc_path();
        if let Ok(shm) = Self::open_at(&primary) {
            return Ok(shm);
        }
        // Fallback if ProgramData\Tuner isn't created/writable yet (e.g. before first install)
        let fallback = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Tuner")
            .join("ipc_state.bin");
        Self::open_at(&fallback)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(windows)]
    pub fn open_at(path: &Path) -> anyhow::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, SetEndOfFile, SetFilePointerEx, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN,
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_ALWAYS,
        };
        use windows::Win32::System::Memory::{
            CreateFileMappingW, MapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE,
        };

        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let size = std::mem::size_of::<SharedIpcBlock>() as i64;

        unsafe {
            let file = CreateFileW(
                PCWSTR(wide.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )?;
            if file == INVALID_HANDLE_VALUE {
                anyhow::bail!("CreateFileW returned INVALID_HANDLE_VALUE");
            }

            // Ensure file is at least `size` bytes so CreateFileMappingW succeeds cleanly.
            let mut cur_size = 0i64;
            let _ = windows::Win32::Storage::FileSystem::GetFileSizeEx(file, &mut cur_size);
            if cur_size < size {
                let _ = SetFilePointerEx(file, size, None, FILE_BEGIN);
                let _ = SetEndOfFile(file);
            }

            let mapping = CreateFileMappingW(
                file,
                None,
                PAGE_READWRITE,
                (size >> 32) as u32,
                (size & 0xFFFF_FFFF) as u32,
                PCWSTR::null(),
            );
            let mapping = match mapping {
                Ok(h) if !h.is_invalid() => h,
                Ok(_) => {
                    let _ = CloseHandle(file);
                    anyhow::bail!("CreateFileMappingW returned invalid handle");
                }
                Err(e) => {
                    let _ = CloseHandle(file);
                    return Err(e.into());
                }
            };

            let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size as usize);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                let _ = CloseHandle(file);
                anyhow::bail!("MapViewOfFile returned null");
            }

            let ptr = view.Value as *mut SharedIpcBlock;
            let block = &*ptr;
            if block.magic.load(Ordering::Acquire) != IPC_MAGIC
                || block.version.load(Ordering::Acquire) != IPC_VERSION
            {
                std::ptr::write_bytes(ptr as *mut u8, 0, size as usize);
                block.version.store(IPC_VERSION, Ordering::Release);
                block.magic.store(IPC_MAGIC, Ordering::Release);
            }

            Ok(Self {
                ptr,
                path: path.to_path_buf(),
                _file_handle: file,
                _map_handle: mapping,
            })
        }
    }

    #[cfg(not(windows))]
    pub fn open_at(path: &Path) -> anyhow::Result<Self> {
        let mut backing: Box<SharedIpcBlock> = unsafe { Box::new(std::mem::zeroed()) };
        backing.version.store(IPC_VERSION, Ordering::Release);
        backing.magic.store(IPC_MAGIC, Ordering::Release);
        let ptr = &mut *backing as *mut SharedIpcBlock;
        Ok(Self {
            ptr,
            path: path.to_path_buf(),
            _backing: backing,
        })
    }

    #[inline]
    fn block(&self) -> &SharedIpcBlock {
        unsafe { &*self.ptr }
    }

    /// Find existing slot index for `endpoint_id`, or allocate a free slot (slot 0 is reserved as fallback).
    pub fn publish_device(&self, endpoint_id: &str, params: &DspParamsPod) -> usize {
        let full_hash = device_id_hash(endpoint_id);
        let guid_hash = device_id_hash(extract_endpoint_guid_str(endpoint_id));
        let block = self.block();

        // Look for an existing slot matching this device
        let mut target_idx = None;
        let mut free_idx = None;
        for i in 1..MAX_DEVICE_SLOTS {
            let h = block.slots[i].device_hash.load(Ordering::Acquire);
            let gh = block.slots[i].guid_hash.load(Ordering::Acquire);
            if h == full_hash || (gh != 0 && gh == guid_hash) {
                target_idx = Some(i);
                break;
            }
            if h == 0 && free_idx.is_none() {
                free_idx = Some(i);
            }
        }
        let idx = target_idx.or(free_idx).unwrap_or(0);
        self.write_slot(idx, full_hash, guid_hash, params);
        idx
    }

    /// Publish fallback default parameters to slot 0 (used if an unknown device connects).
    pub fn publish_default(&self, endpoint_id: &str, params: &DspParamsPod) {
        let full_hash = device_id_hash(endpoint_id);
        let guid_hash = device_id_hash(extract_endpoint_guid_str(endpoint_id));
        self.block().active_default_hash.store(full_hash, Ordering::Release);
        self.write_slot(0, full_hash, guid_hash, params);
    }

    fn write_slot(&self, idx: usize, full_hash: u64, guid_hash: u64, params: &DspParamsPod) {
        unsafe {
            let slot = &mut (*self.ptr).slots[idx];
            slot.device_hash.store(full_hash, Ordering::Release);
            slot.guid_hash.store(guid_hash, Ordering::Release);
            let seq = slot.config_seq.load(Ordering::Relaxed);
            // Make sequence odd to indicate writer is active
            let odd = if seq & 1 == 1 { seq } else { seq.wrapping_add(1) };
            slot.config_seq.store(odd, Ordering::Release);
            std::ptr::write_volatile(&mut slot.params, *params);
            slot.config_seq.store(odd.wrapping_add(1), Ordering::Release);
        }
    }

    /// Locate the best slot index for an APO endpoint ID (falls back to slot 0 if not yet registered).
    /// Strictly zero-allocation so it is safe to call from the real-time audio callback.
    pub fn resolve_slot_for_endpoint(&self, endpoint_id: &str) -> usize {
        if endpoint_id.is_empty() {
            return 0;
        }
        let full_hash = device_id_hash(endpoint_id);
        let guid_hash = device_id_hash(extract_endpoint_guid_str(endpoint_id));
        let block = self.block();
        for i in 1..MAX_DEVICE_SLOTS {
            let h = block.slots[i].device_hash.load(Ordering::Acquire);
            let gh = block.slots[i].guid_hash.load(Ordering::Acquire);
            if h == full_hash || (gh != 0 && gh == guid_hash) {
                return i;
            }
        }
        0
    }

    /// Wait-free seqlock read of DSP parameters for `slot_idx`. Returns `Some((seq, params))`
    /// only if `seq != last_seen_seq`, keeping RT callback cost to a single atomic load when unchanged!
    #[inline]
    pub fn read_params_if_changed(&self, slot_idx: usize, last_seq: u64) -> Option<(u64, DspParamsPod)> {
        let idx = slot_idx.min(MAX_DEVICE_SLOTS - 1);
        let slot = &self.block().slots[idx];
        let s1 = slot.config_seq.load(Ordering::Acquire);
        if s1 == last_seq || (s1 & 1) == 1 || s1 == 0 {
            return None;
        }
        let params = unsafe { std::ptr::read_volatile(&slot.params) };
        std::sync::atomic::fence(Ordering::Acquire);
        let s2 = slot.config_seq.load(Ordering::Acquire);
        if s1 == s2 {
            Some((s1, params))
        } else {
            None
        }
    }

    /// Read current params unconditionally (for tests / initial sync).
    pub fn read_params(&self, slot_idx: usize) -> Option<DspParamsPod> {
        let idx = slot_idx.min(MAX_DEVICE_SLOTS - 1);
        let slot = &self.block().slots[idx];
        for _ in 0..8 {
            let s1 = slot.config_seq.load(Ordering::Acquire);
            if (s1 & 1) == 1 || s1 == 0 {
                continue;
            }
            let params = unsafe { std::ptr::read_volatile(&slot.params) };
            std::sync::atomic::fence(Ordering::Acquire);
            let s2 = slot.config_seq.load(Ordering::Acquire);
            if s1 == s2 {
                return Some(params);
            }
        }
        None
    }

    /// Push live telemetry from the RT audio thread back to the UI (non-blocking).
    #[inline]
    pub fn write_telemetry(&self, slot_idx: usize, tel: &ApoTelemetryPod) {
        let idx = slot_idx.min(MAX_DEVICE_SLOTS - 1);
        unsafe {
            let slot = &mut (*self.ptr).slots[idx];
            let seq = slot.telemetry_seq.load(Ordering::Relaxed);
            let odd = if seq & 1 == 1 { seq } else { seq.wrapping_add(1) };
            slot.telemetry_seq.store(odd, Ordering::Release);
            std::ptr::write_volatile(&mut slot.telemetry, *tel);
            slot.telemetry_seq.store(odd.wrapping_add(1), Ordering::Release);
        }
    }

    /// Read live telemetry for a given Windows endpoint ID (or fallback slot 0).
    pub fn read_telemetry_for_endpoint(&self, endpoint_id: &str) -> ApoTelemetryPod {
        let idx = self.resolve_slot_for_endpoint(endpoint_id);
        let tel = self.read_telemetry_slot(idx);
        if tel.last_heartbeat_ms > 0 {
            return tel;
        }
        if idx != 0 {
            return self.read_telemetry_slot(0);
        }
        tel
    }

    pub fn read_telemetry_slot(&self, slot_idx: usize) -> ApoTelemetryPod {
        let idx = slot_idx.min(MAX_DEVICE_SLOTS - 1);
        let slot = &self.block().slots[idx];
        for _ in 0..4 {
            let s1 = slot.telemetry_seq.load(Ordering::Acquire);
            if (s1 & 1) == 1 || s1 == 0 {
                continue;
            }
            let tel = unsafe { std::ptr::read_volatile(&slot.telemetry) };
            std::sync::atomic::fence(Ordering::Acquire);
            let s2 = slot.telemetry_seq.load(Ordering::Acquire);
            if s1 == s2 {
                return tel;
            }
        }
        ApoTelemetryPod::default()
    }
}

#[cfg(windows)]
impl Drop for SharedMemory {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Memory::{UnmapViewOfFile, MEMORY_MAPPED_VIEW_ADDRESS};
        unsafe {
            if !self.ptr.is_null() {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.ptr as *mut core::ffi::c_void,
                });
            }
            let _ = CloseHandle(self._map_handle);
            let _ = CloseHandle(self._file_handle);
        }
    }
}
