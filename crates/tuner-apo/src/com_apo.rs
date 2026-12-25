//! Pure-Rust multi-interface COM implementation of the Tuner Windows Audio Processing Object (APO).
//! Implements:
//! - `IAudioProcessingObject` (with exact `S_OK` / `S_FALSE` / `APOERR_FORMAT_NOT_SUPPORTED` contract)
//! - `IAudioProcessingObjectRT` (`APOProcess`, `CalcInputFrames`, `CalcOutputFrames`)
//! - `IAudioProcessingObjectConfiguration` (`LockForProcess`, `UnlockForProcess`)
//! - `IAudioSystemEffects` & `IAudioSystemEffects2`

use crate::media_type::{
    is_valid_float_format, read_uncompressed_format, FloatAudioMediaType,
    APOERR_ALREADY_INITIALIZED, APOERR_ALREADY_LOCKED, APOERR_ALREADY_UNLOCKED,
    APOERR_FORMAT_NOT_SUPPORTED, APOERR_INVALID_CONNECTION_FORMAT, APOERR_NOT_INITIALIZED,
    HRESULT_S_FALSE, HRESULT_S_OK,
};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use tuner_core::dsp::TunerDspEngine;
use tuner_core::ipc::{now_millis, SharedMemory};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};
use windows::Win32::Foundation::{
    E_INVALIDARG, E_NOINTERFACE, E_POINTER, HANDLE, S_OK,
};
use windows::Win32::Media::Audio::Apo::{
    APOInitBaseStruct, APOInitSystemEffects, APOInitSystemEffects2, APOInitSystemEffects3,
    IAudioMediaType, IAudioProcessingObject, IAudioProcessingObjectConfiguration,
    IAudioProcessingObjectConfiguration_Vtbl, IAudioProcessingObjectRT,
    IAudioProcessingObjectRT_Vtbl, IAudioProcessingObject_Vtbl, IAudioSystemEffects,
    IAudioSystemEffects2, IAudioSystemEffects2_Vtbl, IAudioSystemEffects_Vtbl,
    APO_CONNECTION_DESCRIPTOR, APO_CONNECTION_PROPERTY, APO_FLAG, APO_FLAG_BITSPERSAMPLE_MUST_MATCH,
    APO_FLAG_FRAMESPERSECOND_MUST_MATCH, APO_FLAG_INPLACE, APO_FLAG_SAMPLESPERFRAME_MUST_MATCH,
    APO_REG_PROPERTIES, BUFFER_INVALID, BUFFER_SILENT, BUFFER_VALID,
};
use windows::Win32::System::Com::{CoTaskMemAlloc, CoTaskMemFree};

/// `{7E4C91A2-3B8F-4D5E-9A14-8C2F6B0D5E41}`
pub const CLSID_TUNER_APO: GUID = GUID::from_u128(0x7e4c91a2_3b8f_4d5e_9a14_8c2f6b0d5e41);

/// In-place APO where sample rate, channel count, and bit depth match across input & output.
pub const TUNER_APO_FLAGS: i32 = APO_FLAG_INPLACE.0
    | APO_FLAG_SAMPLESPERFRAME_MUST_MATCH.0
    | APO_FLAG_FRAMESPERSECOND_MUST_MATCH.0
    | APO_FLAG_BITSPERSAMPLE_MUST_MATCH.0;

pub static ACTIVE_APO_OBJECTS: AtomicU32 = AtomicU32::new(0);

/// Mutable audio engine state accessed under COM's Initialize -> LockForProcess -> APOProcess -> UnlockForProcess lifecycle.
struct ApoState {
    initialized: bool,
    endpoint_id: String,
    channels: u32,
    sample_rate: f32,
    shm: Option<SharedMemory>,
    slot_idx: usize,
    last_param_seq: u64,
    telemetry_divider: u32,
    dsp: TunerDspEngine,
}

impl ApoState {
    fn new() -> Self {
        let shm = SharedMemory::open_default().ok();
        let mut state = Self {
            initialized: false,
            endpoint_id: String::new(),
            channels: 2,
            sample_rate: 48000.0,
            shm,
            slot_idx: 0,
            last_param_seq: 0,
            telemetry_divider: 0,
            dsp: TunerDspEngine::new(48000.0, 2),
        };
        if let Some(ref shm) = state.shm {
            if let Some(params) = shm.read_params(0) {
                state.dsp.apply_params(&params);
            }
        }
        state
    }
}

/// Multi-interface COM object matching Windows COM binary ABI (4 embedded vtable pointers).
#[repr(C)]
pub struct ComTunerApo {
    vtbl_apo: *const IAudioProcessingObject_Vtbl,
    vtbl_rt: *const IAudioProcessingObjectRT_Vtbl,
    vtbl_cfg: *const IAudioProcessingObjectConfiguration_Vtbl,
    vtbl_sysfx2: *const IAudioSystemEffects2_Vtbl,
    ref_count: AtomicU32,
    locked: AtomicBool,
    state: UnsafeCell<ApoState>,
}

impl ComTunerApo {
    pub fn create_raw(riid: &GUID, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        unsafe {
            *ppv = core::ptr::null_mut();
        }
        let obj = Box::new(Self {
            vtbl_apo: &VTBL_APO,
            vtbl_rt: &VTBL_RT,
            vtbl_cfg: &VTBL_CFG,
            vtbl_sysfx2: &VTBL_SYSFX2,
            ref_count: AtomicU32::new(1),
            locked: AtomicBool::new(false),
            state: UnsafeCell::new(ApoState::new()),
        });
        ACTIVE_APO_OBJECTS.fetch_add(1, Ordering::Relaxed);
        let raw = Box::into_raw(obj);
        let hr = unsafe { qi_impl(raw, riid, ppv) };
        // Release the initial reference (QI added one if it succeeded, otherwise frees immediately).
        unsafe {
            release_impl(raw);
        }
        hr
    }
}

#[inline]
unsafe fn from_iface<const OFFSET: isize>(this: *mut c_void) -> *mut ComTunerApo {
    (this as *mut *const c_void).offset(-OFFSET) as *mut ComTunerApo
}

unsafe fn qi_impl(obj: *mut ComTunerApo, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = core::ptr::null_mut();
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = &*riid;
    let ptr: *mut c_void = if *iid == IUnknown::IID || *iid == IAudioProcessingObject::IID {
        &mut (*obj).vtbl_apo as *mut _ as *mut c_void
    } else if *iid == IAudioProcessingObjectRT::IID {
        &mut (*obj).vtbl_rt as *mut _ as *mut c_void
    } else if *iid == IAudioProcessingObjectConfiguration::IID {
        &mut (*obj).vtbl_cfg as *mut _ as *mut c_void
    } else if *iid == IAudioSystemEffects::IID || *iid == IAudioSystemEffects2::IID {
        &mut (*obj).vtbl_sysfx2 as *mut _ as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    addref_impl(obj);
    *ppv = ptr;
    S_OK
}

unsafe fn addref_impl(obj: *mut ComTunerApo) -> u32 {
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn release_impl(obj: *mut ComTunerApo) -> u32 {
    let prev = (*obj).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(obj));
        ACTIVE_APO_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn vtbl_qi<const OFFSET: isize>(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_impl(from_iface::<OFFSET>(this), riid, ppv)
}

unsafe extern "system" fn vtbl_addref<const OFFSET: isize>(this: *mut c_void) -> u32 {
    addref_impl(from_iface::<OFFSET>(this))
}

unsafe extern "system" fn vtbl_release<const OFFSET: isize>(this: *mut c_void) -> u32 {
    release_impl(from_iface::<OFFSET>(this))
}

const fn iunknown_vtbl<const OFFSET: isize>() -> IUnknown_Vtbl {
    IUnknown_Vtbl {
        QueryInterface: vtbl_qi::<OFFSET>,
        AddRef: vtbl_addref::<OFFSET>,
        Release: vtbl_release::<OFFSET>,
    }
}

// =========================================================================
// IAudioProcessingObject (OFFSET = 0)
// =========================================================================

unsafe extern "system" fn apo_reset(this: *mut c_void) -> HRESULT {
    let obj = from_iface::<0>(this);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        (*(*obj).state.get()).dsp.reset();
    }));
    S_OK
}

unsafe extern "system" fn apo_get_latency(this: *mut c_void, ptime: *mut i64) -> HRESULT {
    if ptime.is_null() {
        return E_POINTER;
    }
    let obj = from_iface::<0>(this);
    let state = &*(*obj).state.get();
    let lat_samples = state.dsp.latency_samples() as f64;
    // HNSTIME is in 100-nanosecond units (10_000_000 ticks/sec)
    let hns = ((lat_samples / (state.sample_rate as f64).max(8000.0)) * 10_000_000.0).round() as i64;
    *ptime = hns;
    S_OK
}

unsafe extern "system" fn apo_get_reg_properties(
    _this: *mut c_void,
    ppregprops: *mut *mut APO_REG_PROPERTIES,
) -> HRESULT {
    if ppregprops.is_null() {
        return E_POINTER;
    }
    *ppregprops = core::ptr::null_mut();

    // Allocate space for APO_REG_PROPERTIES + 1 extra GUID (for 2 interfaces total)
    let size = core::mem::size_of::<APO_REG_PROPERTIES>() + core::mem::size_of::<GUID>();
    let mem = CoTaskMemAlloc(size) as *mut APO_REG_PROPERTIES;
    if mem.is_null() {
        return windows::Win32::Foundation::E_OUTOFMEMORY;
    }
    core::ptr::write_bytes(mem as *mut u8, 0, size);

    let props = &mut *mem;
    props.clsid = CLSID_TUNER_APO;
    props.Flags = APO_FLAG(TUNER_APO_FLAGS);
    write_wide_buf(&mut props.szFriendlyName, "Tuner Audio Engine APO");
    write_wide_buf(&mut props.szCopyrightInfo, "Tuner");
    props.u32MajorVersion = 1;
    props.u32MinorVersion = 0;
    props.u32MinInputConnections = 1;
    props.u32MaxInputConnections = 1;
    props.u32MinOutputConnections = 1;
    props.u32MaxOutputConnections = 1;
    props.u32MaxInstances = u32::MAX;
    props.u32NumAPOInterfaces = 2;
    let ifaces = props.iidAPOInterfaceList.as_mut_ptr();
    *ifaces.add(0) = IAudioSystemEffects::IID;
    *ifaces.add(1) = IAudioSystemEffects2::IID;

    *ppregprops = mem;
    S_OK
}

fn write_wide_buf(dst: &mut [u16], text: &str) {
    let mut i = 0;
    for ch in text.encode_utf16() {
        if i + 1 >= dst.len() {
            break;
        }
        dst[i] = ch;
        i += 1;
    }
    if i < dst.len() {
        dst[i] = 0;
    }
}

unsafe extern "system" fn apo_initialize(
    this: *mut c_void,
    cbdatasize: u32,
    pbydata: *const u8,
) -> HRESULT {
    let obj = from_iface::<0>(this);
    let state = &mut *(*obj).state.get();
    if state.initialized {
        return APOERR_ALREADY_INITIALIZED;
    }

    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !pbydata.is_null() && (cbdatasize as usize) >= core::mem::size_of::<APOInitBaseStruct>() {
            // Safely extract the MMDeviceCollection depending on which APOInitSystemEffects* version Windows passed.
            let sz = cbdatasize as usize;
            let collection_opt = if sz == core::mem::size_of::<APOInitSystemEffects3>() {
                let init3 = &*(pbydata as *const APOInitSystemEffects3);
                init3.pDeviceCollection.as_ref()
            } else if sz >= core::mem::size_of::<APOInitSystemEffects2>() {
                let init2 = &*(pbydata as *const APOInitSystemEffects2);
                init2.pDeviceCollection.as_ref()
            } else if sz >= core::mem::size_of::<APOInitSystemEffects>() {
                let init1 = &*(pbydata as *const APOInitSystemEffects);
                init1.pDeviceCollection.as_ref()
            } else {
                None
            };

            if let Some(collection) = collection_opt {
                if let Ok(count) = collection.GetCount() {
                    let mut fallback_id = String::new();
                    for idx in 0..count {
                        if let Ok(dev) = collection.Item(idx) {
                            if let Ok(pwstr) = dev.GetId() {
                                if let Ok(id_str) = pwstr.to_string() {
                                    if fallback_id.is_empty() {
                                        fallback_id = id_str.clone();
                                    }
                                    // Prefer the real MMDevice render endpoint ID ({0.0.0.00000000}.{guid})
                                    // over internal software/topology device IDs ({2}.\\?\...).
                                    if id_str.starts_with("{0.0.0.") {
                                        state.endpoint_id = id_str;
                                        CoTaskMemFree(Some(pwstr.0 as *const c_void));
                                        break;
                                    }
                                }
                                CoTaskMemFree(Some(pwstr.0 as *const c_void));
                            }
                        }
                    }
                    if state.endpoint_id.is_empty() && !fallback_id.is_empty() {
                        state.endpoint_id = fallback_id;
                    }
                }
            }
        }

        if state.shm.is_none() {
            state.shm = SharedMemory::open_default().ok();
        }
        if let Some(ref shm) = state.shm {
            state.slot_idx = shm.resolve_slot_for_endpoint(&state.endpoint_id);
            if let Some((seq, params)) = shm.read_params_if_changed(state.slot_idx, 0) {
                state.last_param_seq = seq;
                state.dsp.apply_params(&params);
            }
        }
    }));

    state.initialized = true;
    S_OK
}

/// Shared format negotiation logic enforcing Microsoft's exact `S_OK` / `S_FALSE` / `APOERR_FORMAT_NOT_SUPPORTED` contract.
unsafe fn negotiate_format(
    popposite: *mut c_void,
    prequested: *mut c_void,
    ppsupported: *mut *mut c_void,
) -> HRESULT {
    if ppsupported.is_null() {
        return E_POINTER;
    }
    *ppsupported = core::ptr::null_mut();
    if prequested.is_null() {
        return E_POINTER;
    }

    let Some(req) = read_uncompressed_format(prequested) else {
        return APOERR_FORMAT_NOT_SUPPORTED;
    };

    // Determine target channel count, sample rate, and mask (must match opposite format for in-place APO)
    let (target_ch, target_sr, target_mask) = if let Some(opp) = read_uncompressed_format(popposite) {
        if !(1..=8).contains(&opp.dwSamplesPerFrame) || !(8000.0..=384000.0).contains(&opp.fFramesPerSecond) {
            return APOERR_FORMAT_NOT_SUPPORTED;
        }
        (opp.dwSamplesPerFrame, opp.fFramesPerSecond, opp.dwChannelMask)
    } else {
        if !(1..=8).contains(&req.dwSamplesPerFrame) || !(8000.0..=384000.0).contains(&req.fFramesPerSecond) {
            return APOERR_FORMAT_NOT_SUPPORTED;
        }
        (req.dwSamplesPerFrame, req.fFramesPerSecond, req.dwChannelMask)
    };

    // Exact match: 32-bit IEEE float with matching channels & sample rate -> return S_OK and AddRef requested!
    if is_valid_float_format(&req)
        && req.dwSamplesPerFrame == target_ch
        && (req.fFramesPerSecond - target_sr).abs() < 0.5
    {
        let mt: &IAudioMediaType = &*(&prequested as *const *mut c_void as *const IAudioMediaType);
        let cloned: IAudioMediaType = mt.clone();
        *ppsupported = core::mem::transmute(cloned);
        return HRESULT_S_OK;
    }

    // Close match (e.g. 16-bit or 24-bit int PCM): propose 32-bit IEEE float and return S_FALSE!
    let proposed = FloatAudioMediaType::create(target_ch, target_sr, target_mask);
    *ppsupported = core::mem::transmute(proposed);
    HRESULT_S_FALSE
}

unsafe extern "system" fn apo_is_input_format_supported(
    _this: *mut c_void,
    poppositeformat: *mut c_void,
    prequestedinputformat: *mut c_void,
    ppsupportedinputformat: *mut *mut c_void,
) -> HRESULT {
    negotiate_format(poppositeformat, prequestedinputformat, ppsupportedinputformat)
}

unsafe extern "system" fn apo_is_output_format_supported(
    _this: *mut c_void,
    poppositeformat: *mut c_void,
    prequestedoutputformat: *mut c_void,
    ppsupportedoutputformat: *mut *mut c_void,
) -> HRESULT {
    negotiate_format(poppositeformat, prequestedoutputformat, ppsupportedoutputformat)
}

unsafe extern "system" fn apo_get_input_channel_count(
    this: *mut c_void,
    pu32channelcount: *mut u32,
) -> HRESULT {
    if pu32channelcount.is_null() {
        return E_POINTER;
    }
    let obj = from_iface::<0>(this);
    *pu32channelcount = (*(*obj).state.get()).channels;
    S_OK
}

static VTBL_APO: IAudioProcessingObject_Vtbl = IAudioProcessingObject_Vtbl {
    base__: iunknown_vtbl::<0>(),
    Reset: apo_reset,
    GetLatency: apo_get_latency,
    GetRegistrationProperties: apo_get_reg_properties,
    Initialize: apo_initialize,
    IsInputFormatSupported: apo_is_input_format_supported,
    IsOutputFormatSupported: apo_is_output_format_supported,
    GetInputChannelCount: apo_get_input_channel_count,
};

// =========================================================================
// IAudioProcessingObjectRT (OFFSET = 1)
// =========================================================================

unsafe extern "system" fn rt_apo_process(
    this: *mut c_void,
    u32numinputconnections: u32,
    ppinputconnections: *const *const APO_CONNECTION_PROPERTY,
    u32numoutputconnections: u32,
    ppoutputconnections: *mut *mut APO_CONNECTION_PROPERTY,
) {
    if u32numinputconnections == 0
        || u32numoutputconnections == 0
        || ppinputconnections.is_null()
        || ppoutputconnections.is_null()
    {
        return;
    }

    let obj = from_iface::<1>(this);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let in_prop = *ppinputconnections;
        let out_prop = *ppoutputconnections;
        if in_prop.is_null() || out_prop.is_null() {
            return;
        }
        let in_ref = &*in_prop;
        let out_ref = &mut *out_prop;

        let frames = in_ref.u32ValidFrameCount as usize;
        out_ref.u32ValidFrameCount = in_ref.u32ValidFrameCount;

        if in_ref.u32BufferFlags == BUFFER_INVALID || frames == 0 {
            out_ref.u32BufferFlags = BUFFER_INVALID;
            return;
        }

        let state = &mut *(*obj).state.get();
        let channels = state.channels as usize;
        let total_samples = frames.saturating_mul(channels);

        let in_ptr = in_ref.pBuffer as *const f32;
        let out_ptr = out_ref.pBuffer as *mut f32;
        if out_ptr.is_null() || total_samples == 0 {
            out_ref.u32BufferFlags = BUFFER_SILENT;
            return;
        }

        // Wait-free check for live UI parameter updates (single atomic load when unchanged!)
        if let Some(ref shm) = state.shm {
            // Re-resolve endpoint slot periodically if previously fell back to slot 0
            if state.slot_idx == 0 && !state.endpoint_id.is_empty() && (state.telemetry_divider & 63) == 0 {
                let resolved = shm.resolve_slot_for_endpoint(&state.endpoint_id);
                if resolved != 0 {
                    state.slot_idx = resolved;
                    state.last_param_seq = 0;
                }
            }
            if let Some((seq, params)) = shm.read_params_if_changed(state.slot_idx, state.last_param_seq) {
                state.last_param_seq = seq;
                state.dsp.apply_params(&params);
            }
        }

        let out_slice = core::slice::from_raw_parts_mut(out_ptr, total_samples);

        if in_ref.u32BufferFlags == BUFFER_SILENT || in_ptr.is_null() {
            out_slice.fill(0.0);
            state.dsp.process_interleaved(out_slice);
            // Check if reverb/limiter tail still has audible energy; otherwise mark silent to save power
            let has_tail = out_slice.iter().any(|&s| s.abs() > 1e-6);
            out_ref.u32BufferFlags = if has_tail { BUFFER_VALID } else { BUFFER_SILENT };
        } else {
            if in_ptr as *const c_void != out_ptr as *const c_void {
                core::ptr::copy_nonoverlapping(in_ptr, out_ptr, total_samples);
            }
            state.dsp.process_interleaved(out_slice);
            out_ref.u32BufferFlags = BUFFER_VALID;
        }

        // Push live spectrum & peak telemetry back to UI every 2 blocks (~20 ms)
        state.telemetry_divider = state.telemetry_divider.wrapping_add(1);
        if (state.telemetry_divider & 1) == 0 {
            if let Some(ref shm) = state.shm {
                let tel = state.dsp.telemetry(now_millis());
                shm.write_telemetry(state.slot_idx, &tel);
            }
        }
    }));
}

unsafe extern "system" fn rt_calc_input_frames(_this: *mut c_void, output_frames: u32) -> u32 {
    output_frames
}

unsafe extern "system" fn rt_calc_output_frames(_this: *mut c_void, input_frames: u32) -> u32 {
    input_frames
}

static VTBL_RT: IAudioProcessingObjectRT_Vtbl = IAudioProcessingObjectRT_Vtbl {
    base__: iunknown_vtbl::<1>(),
    APOProcess: rt_apo_process,
    CalcInputFrames: rt_calc_input_frames,
    CalcOutputFrames: rt_calc_output_frames,
};

// =========================================================================
// IAudioProcessingObjectConfiguration (OFFSET = 2)
// =========================================================================

unsafe extern "system" fn cfg_lock_for_process(
    this: *mut c_void,
    u32numinputconnections: u32,
    ppinputconnections: *const *const APO_CONNECTION_DESCRIPTOR,
    u32numoutputconnections: u32,
    ppoutputconnections: *const *const APO_CONNECTION_DESCRIPTOR,
) -> HRESULT {
    let obj = from_iface::<2>(this);
    let state = &mut *(*obj).state.get();
    if !state.initialized {
        return APOERR_NOT_INITIALIZED;
    }
    if (*obj).locked.load(Ordering::Acquire) {
        return APOERR_ALREADY_LOCKED;
    }
    if u32numinputconnections != 1
        || u32numoutputconnections != 1
        || ppinputconnections.is_null()
        || ppoutputconnections.is_null()
    {
        return E_INVALIDARG;
    }

    let in_desc = *ppinputconnections;
    let out_desc = *ppoutputconnections;
    if in_desc.is_null() || out_desc.is_null() {
        return E_POINTER;
    }

    let in_fmt_opt = (*in_desc).pFormat.as_ref();
    let out_fmt_opt = (*out_desc).pFormat.as_ref();
    let (Some(in_mt), Some(out_mt)) = (in_fmt_opt, out_fmt_opt) else {
        return APOERR_INVALID_CONNECTION_FORMAT;
    };

    let mut in_fmt = windows::Win32::Media::Audio::Apo::UNCOMPRESSEDAUDIOFORMAT::default();
    let mut out_fmt = windows::Win32::Media::Audio::Apo::UNCOMPRESSEDAUDIOFORMAT::default();
    if in_mt.GetUncompressedAudioFormat(&mut in_fmt).is_err()
        || out_mt.GetUncompressedAudioFormat(&mut out_fmt).is_err()
    {
        return APOERR_INVALID_CONNECTION_FORMAT;
    }
    if !is_valid_float_format(&in_fmt)
        || !is_valid_float_format(&out_fmt)
        || in_fmt.dwSamplesPerFrame != out_fmt.dwSamplesPerFrame
        || (in_fmt.fFramesPerSecond - out_fmt.fFramesPerSecond).abs() > 0.5
    {
        return APOERR_INVALID_CONNECTION_FORMAT;
    }

    state.channels = in_fmt.dwSamplesPerFrame;
    state.sample_rate = in_fmt.fFramesPerSecond;
    state.dsp.configure(state.sample_rate, state.channels as usize);
    state.dsp.reset();

    if let Some(ref shm) = state.shm {
        state.slot_idx = shm.resolve_slot_for_endpoint(&state.endpoint_id);
        if let Some(params) = shm.read_params(state.slot_idx) {
            state.dsp.apply_params(&params);
        }
    }

    (*obj).locked.store(true, Ordering::Release);
    S_OK
}

unsafe extern "system" fn cfg_unlock_for_process(this: *mut c_void) -> HRESULT {
    let obj = from_iface::<2>(this);
    if !(*obj).locked.swap(false, Ordering::AcqRel) {
        return APOERR_ALREADY_UNLOCKED;
    }
    S_OK
}

static VTBL_CFG: IAudioProcessingObjectConfiguration_Vtbl =
    IAudioProcessingObjectConfiguration_Vtbl {
        base__: iunknown_vtbl::<2>(),
        LockForProcess: cfg_lock_for_process,
        UnlockForProcess: cfg_unlock_for_process,
    };

// =========================================================================
// IAudioSystemEffects & IAudioSystemEffects2 (OFFSET = 3)
// =========================================================================

/// `AUDIO_EFFECT_TYPE_EQUALIZER` (`{FC1CFC9B-B9D6-4CFA-B5E0-4BB2166878B2}`)
const AUDIO_EFFECT_TYPE_EQUALIZER: GUID = GUID::from_u128(0xfc1cfc9b_b9d6_4cfa_b5e0_4bb2166878b2);

unsafe extern "system" fn sysfx2_get_effects_list(
    _this: *mut c_void,
    ppeffectsids: *mut *mut GUID,
    pceffects: *mut u32,
    _event: HANDLE,
) -> HRESULT {
    if ppeffectsids.is_null() || pceffects.is_null() {
        return E_POINTER;
    }
    let mem = CoTaskMemAlloc(core::mem::size_of::<GUID>()) as *mut GUID;
    if mem.is_null() {
        *ppeffectsids = core::ptr::null_mut();
        *pceffects = 0;
        return windows::Win32::Foundation::E_OUTOFMEMORY;
    }
    *mem = AUDIO_EFFECT_TYPE_EQUALIZER;
    *ppeffectsids = mem;
    *pceffects = 1;
    S_OK
}

static VTBL_SYSFX2: IAudioSystemEffects2_Vtbl = IAudioSystemEffects2_Vtbl {
    base__: IAudioSystemEffects_Vtbl {
        base__: iunknown_vtbl::<3>(),
    },
    GetEffectsList: sysfx2_get_effects_list,
};
