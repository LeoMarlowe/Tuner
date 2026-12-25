//! Strict real-time audio-thread allocation audit test.
//! Installs a thread-local counting `#[global_allocator]` and mathematically proves
//! ZERO heap allocations AND ZERO heap deallocations occur on the audio thread during:
//! - Switching between Neumann KU100, KEMAR, Analytic, and external `.wav` HRIR paths
//! - Calling `TunerDspEngine::apply_params` & `process_interleaved` with all DSP stages active
//!   (Parametric EQ, 10-band Graphic EQ, Intelligent EQ, Clarity, Dialogue, ISO 226 Loudness,
//!    Surround Virtualizer + Hadamard FDN, Natural Crossfeed, Small Speaker Boost, 3-Band
//!    Linkwitz-Riley Multiband Volume Leveler, ITU-R BS.1770-4 4x Polyphase FIR True-Peak Limiter,
//!    and 32-band FFT Spectrum Analyzer)
//! - Calling `SharedMemory::resolve_slot_for_endpoint`, `read_params_if_changed`, and `write_telemetry`

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f32::consts::TAU;
use tuner_core::dsp::TunerDspEngine;
use tuner_core::ipc::{DspParamsPod, SharedMemory};
use tuner_core::profile::{
    DeviceConfig, ProfileSlot, HRIR_ANALYTIC_SENTINEL, HRIR_KEMAR_SENTINEL, HRIR_KU100_SENTINEL,
};

struct CountingAlloc;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static DEALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNTING.with(|c| {
            if c.get() {
                ALLOCS.with(|n| n.set(n.get() + 1));
            }
        });
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        COUNTING.with(|c| {
            if c.get() {
                DEALLOCS.with(|n| n.set(n.get() + 1));
            }
        });
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn with_rt_guard<F: FnOnce()>(f: F) -> (usize, usize) {
    ALLOCS.with(|n| n.set(0));
    DEALLOCS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    let a = ALLOCS.with(|n| n.get());
    let d = DEALLOCS.with(|n| n.get());
    (a, d)
}

#[test]
fn real_time_audio_callback_and_hrir_switching_perform_zero_heap_allocations() {
    let sr = 48000.0;
    let mut engine = TunerDspEngine::new(sr, 2);

    // Prepare IPC shared memory (non-RT setup)
    let tmp = std::env::temp_dir().join(format!("tuner_rt_alloc_{}.bin", std::process::id()));
    let shm = SharedMemory::open_at(&tmp).expect("open shm");
    let ep_id = "{0.0.0.00000000}.{08e0680d-b32d-4041-8f48-011d0f557040}";

    // Pre-build several parameter POD snapshots (non-RT UI side)
    let mut dev = DeviceConfig::new(ep_id, "Headphones (soundcore Space Q45)");
    dev.active_slot = ProfileSlot::Movie;
    dev.active_profile_mut().surround_virtualizer = true;
    dev.active_profile_mut().surround_room_size = 0.55;
    dev.active_profile_mut().volume_leveler = true;
    dev.active_profile_mut().loudness_compensation = true;
    dev.active_profile_mut().dialogue_enhancer = true;
    dev.active_profile_mut().hrir_path = HRIR_KU100_SENTINEL.into();
    let pod_ku100 = DspParamsPod::from_device_with_volume(&dev, 0.35);

    dev.active_profile_mut().hrir_path = HRIR_KEMAR_SENTINEL.into();
    let pod_kemar = DspParamsPod::from_device_with_volume(&dev, 0.45);

    dev.active_profile_mut().hrir_path = HRIR_ANALYTIC_SENTINEL.into();
    let pod_analytic = DspParamsPod::from_device_with_volume(&dev, 0.55);

    dev.active_profile_mut().hrir_path = r"C:\nonexistent\custom_hesuvi_test.wav".into();
    let pod_external = DspParamsPod::from_device_with_volume(&dev, 0.55);

    dev.active_slot = ProfileSlot::Music;
    dev.active_profile_mut().surround_virtualizer = false;
    dev.active_profile_mut().crossfeed_enabled = true;
    let pod_crossfeed = DspParamsPod::from_device_with_volume(&dev, 0.65);

    dev.active_profile_mut().apply_budget_speaker_preset(ProfileSlot::Music);
    let pod_speaker = DspParamsPod::from_device_with_volume(&dev, 0.70);

    shm.publish_device(ep_id, &pod_ku100);

    let frames = 480;
    let mut buf = vec![0.0_f32; frames * 2];
    for i in 0..frames {
        let s = 0.35 * (TAU * 660.0 * i as f32 / sr).sin();
        buf[i * 2] = s;
        buf[i * 2 + 1] = s * 0.8;
    }

    // Exercise the full real-time audio loop under strict allocation tracking!
    let (allocs, deallocs) = with_rt_guard(|| {
        let slot = shm.resolve_slot_for_endpoint(ep_id);
        let _ = shm.read_params_if_changed(slot, 0);

        for pod in [
            &pod_ku100,
            &pod_kemar,
            &pod_analytic,
            &pod_ku100,
            &pod_external,
            &pod_crossfeed,
            &pod_speaker,
            &pod_ku100,
        ] {
            engine.apply_params(pod);
            engine.process_interleaved(&mut buf);
        }

        let tel = engine.telemetry(123456);
        shm.write_telemetry(slot, &tel);
    });

    assert_eq!(allocs, 0, "Real-time audio path performed {allocs} heap allocations!");
    assert_eq!(deallocs, 0, "Real-time audio path performed {deallocs} heap deallocations!");
    assert!(buf.iter().all(|s| s.is_finite()));

    drop(engine);
    drop(shm);
    let _ = std::fs::remove_file(&tmp);
}
