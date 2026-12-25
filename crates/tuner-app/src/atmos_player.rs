//! Real-time WASAPI Dolby Atmos Player & Background Offline Binaural Export Coordinator.
//!
//! Streams decoded 3D Dolby Atmos (TrueHD Atmos, E-AC-3 JOC Atmos, Multichannel WAV/MKV/MP4,
//! or Built-in 3D Demo) through `AtmosBinauralRenderer` + optional active device Tuner EQ/DSP
//! directly to the selected Windows audio output device while feeding 60 FPS 3D object snapshots
//! and 32-band FFT spectrum telemetry back to the GUI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tuner_core::atmos::container::probe_media_file;
use tuner_core::atmos::decoder::AtmosStreamDecoder;
use tuner_core::atmos::exporter::{export_binaural_track, ExportFormat, ExportProgress};
use tuner_core::atmos::scene::{
    AtmosRenderConfig, AtmosSceneSnapshot, DemoScene, MediaFileProbe,
};
use tuner_core::dsp::TunerDspEngine;
use tuner_core::ipc::{now_millis, ApoTelemetryPod, DspParamsPod};

enum PlayerCmd {
    StartDemo {
        scene: DemoScene,
        endpoint_id: String,
        apply_local_dsp: bool,
    },
    SetDemoScene(DemoScene),
    LoadFile {
        probe: MediaFileProbe,
        track_index: usize,
        seek_secs: f64,
        endpoint_id: String,
        apply_local_dsp: bool,
        autoplay: bool,
    },
    SetPlaying(bool),
    Seek(f64),
    SwitchTrack(usize),
    Stop,
    SetEndpoint {
        endpoint_id: String,
        apply_local_dsp: bool,
    },
    UpdateRenderConfig(AtmosRenderConfig),
    UpdateDspParams(DspParamsPod),
}

struct SharedPlayerState {
    snapshot: AtmosSceneSnapshot,
    telemetry: ApoTelemetryPod,
    last_error: Option<String>,
    probe: Option<MediaFileProbe>,
    selected_track: usize,
    is_demo: bool,
    demo_scene: DemoScene,
}

pub struct AtmosPlayer {
    tx: mpsc::Sender<PlayerCmd>,
    state: Arc<Mutex<SharedPlayerState>>,
    playing: Arc<AtomicBool>,
    render_config: AtmosRenderConfig,
    export: Option<ActiveExport>,
}

struct ActiveExport {
    output_path: PathBuf,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<ExportProgress>>,
    result: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

#[derive(Clone, Debug)]
pub struct ExportStatusView {
    pub output_path: PathBuf,
    pub progress: ExportProgress,
    pub done: Option<Result<PathBuf, String>>,
}

impl AtmosPlayer {
    pub fn new(initial_hrir: String, initial_params: DspParamsPod) -> Self {
        let mut render_config = AtmosRenderConfig::default();
        render_config.engine = tuner_core::atmos::scene::AtmosSpatialEngine::NeumannKu100;
        if !initial_hrir.is_empty() {
            render_config.hrir_path = initial_hrir;
        }

        let state = Arc::new(Mutex::new(SharedPlayerState {
            snapshot: AtmosSceneSnapshot::default(),
            telemetry: ApoTelemetryPod::default(),
            last_error: None,
            probe: None,
            selected_track: 0,
            is_demo: false,
            demo_scene: DemoScene::OverheadFlyby,
        }));
        let playing = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();

        let state_bg = state.clone();
        let playing_bg = playing.clone();
        let cfg_bg = render_config.clone();
        let _ = std::thread::Builder::new()
            .name("tuner-atmos-player".into())
            .spawn(move || {
                run_player_loop(rx, state_bg, playing_bg, cfg_bg, initial_params);
            });

        Self {
            tx,
            state,
            playing,
            render_config,
            export: None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub fn render_config(&self) -> &AtmosRenderConfig {
        &self.render_config
    }

    pub fn update_render_config(&mut self, cfg: AtmosRenderConfig) {
        self.render_config = cfg.clone();
        let _ = self.tx.send(PlayerCmd::UpdateRenderConfig(cfg));
    }

    pub fn update_dsp_params(&self, params: DspParamsPod) {
        let _ = self.tx.send(PlayerCmd::UpdateDspParams(params));
    }

    pub fn set_endpoint(&self, endpoint_id: String, apply_local_dsp: bool) {
        let _ = self.tx.send(PlayerCmd::SetEndpoint {
            endpoint_id,
            apply_local_dsp,
        });
    }

    pub fn start_demo(&self, scene: DemoScene, endpoint_id: String, apply_local_dsp: bool) {
        let _ = self.tx.send(PlayerCmd::StartDemo {
            scene,
            endpoint_id,
            apply_local_dsp,
        });
    }

    pub fn set_demo_scene(&self, scene: DemoScene) {
        let _ = self.tx.send(PlayerCmd::SetDemoScene(scene));
    }

    pub fn open_file(
        &self,
        path: PathBuf,
        endpoint_id: String,
        apply_local_dsp: bool,
    ) -> Result<MediaFileProbe, String> {
        let probe = probe_media_file(&path).map_err(|e| format!("{e}"))?;
        let track_index = probe.default_track_index;
        let _ = self.tx.send(PlayerCmd::LoadFile {
            probe: probe.clone(),
            track_index,
            seek_secs: 0.0,
            endpoint_id,
            apply_local_dsp,
            autoplay: true,
        });
        Ok(probe)
    }

    pub fn toggle_play_pause(&self, endpoint_id: String, apply_local_dsp: bool) {
        let has_source = self
            .state
            .lock()
            .map(|s| s.probe.is_some() || s.is_demo)
            .unwrap_or(false);
        if !has_source {
            let scene = self.demo_scene();
            self.start_demo(scene, endpoint_id, apply_local_dsp);
            return;
        }
        let next = !self.is_playing();
        let _ = self.tx.send(PlayerCmd::SetPlaying(next));
    }

    pub fn stop(&self) {
        let _ = self.tx.send(PlayerCmd::Stop);
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(PlayerCmd::Seek(secs.max(0.0)));
    }

    pub fn switch_track(&self, track_index: usize) {
        let _ = self.tx.send(PlayerCmd::SwitchTrack(track_index));
    }

    pub fn snapshot(&self) -> AtmosSceneSnapshot {
        self.state
            .lock()
            .map(|s| s.snapshot.clone())
            .unwrap_or_default()
    }

    pub fn telemetry(&self) -> ApoTelemetryPod {
        self.state
            .lock()
            .map(|s| s.telemetry)
            .unwrap_or_default()
    }

    pub fn probe(&self) -> Option<MediaFileProbe> {
        self.state.lock().ok().and_then(|s| s.probe.clone())
    }

    pub fn selected_track(&self) -> usize {
        self.state.lock().map(|s| s.selected_track).unwrap_or(0)
    }

    pub fn is_demo(&self) -> bool {
        self.state.lock().map(|s| s.is_demo).unwrap_or(false)
    }

    pub fn demo_scene(&self) -> DemoScene {
        self.state
            .lock()
            .map(|s| s.demo_scene)
            .unwrap_or(DemoScene::OverheadFlyby)
    }

    pub fn take_error(&self) -> Option<String> {
        self.state.lock().ok().and_then(|mut s| s.last_error.take())
    }

    /// Launch high-speed background offline binaural export for the currently loaded file.
    pub fn start_export(
        &mut self,
        output_path: PathBuf,
        format: ExportFormat,
        dsp_params: Option<DspParamsPod>,
    ) -> Result<(), String> {
        let (probe, track_idx) = {
            let guard = self.state.lock().map_err(|_| "Player lock error".to_string())?;
            let Some(p) = guard.probe.clone() else {
                return Err("Open an Atmos or surround media file first".into());
            };
            (p, guard.selected_track)
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(ExportProgress {
            fraction: 0.0,
            rendered_secs: 0.0,
            duration_secs: probe.duration_secs,
            speed_x: 0.0,
            stage: "Starting render...".into(),
        }));
        let result = Arc::new(Mutex::new(None));

        let cancel_bg = cancel.clone();
        let prog_bg = progress.clone();
        let res_bg = result.clone();
        let out_bg = output_path.clone();
        let cfg = self.render_config.clone();

        let _ = std::thread::Builder::new()
            .name("tuner-atmos-export".into())
            .spawn(move || {
                let r = export_binaural_track(
                    &probe,
                    track_idx,
                    &out_bg,
                    format,
                    cfg,
                    dsp_params,
                    &cancel_bg,
                    |p| {
                        if let Ok(mut g) = prog_bg.lock() {
                            *g = p;
                        }
                    },
                )
                .map(|()| out_bg.clone())
                .map_err(|e| format!("{e}"));
                if let Ok(mut g) = res_bg.lock() {
                    *g = Some(r);
                }
            });

        self.export = Some(ActiveExport {
            output_path,
            cancel,
            progress,
            result,
        });
        Ok(())
    }

    pub fn cancel_export(&self) {
        if let Some(ref exp) = self.export {
            exp.cancel.store(true, Ordering::Release);
        }
    }

    pub fn clear_finished_export(&mut self) {
        let is_done = self
            .export
            .as_ref()
            .and_then(|e| e.result.lock().ok().map(|r| r.is_some()))
            .unwrap_or(false);
        if is_done {
            self.export = None;
        }
    }

    pub fn export_status(&self) -> Option<ExportStatusView> {
        let exp = self.export.as_ref()?;
        let progress = exp.progress.lock().ok()?.clone();
        let done = exp.result.lock().ok()?.clone();
        Some(ExportStatusView {
            output_path: exp.output_path.clone(),
            progress,
            done,
        })
    }
}

/// High-precision 8-lobe (16-tap) Hann-windowed `f64` Sinc stereo resampler for lossless-grade
/// sample-rate conversion when stream sample rate differs from Windows audio endpoint mix format
/// (e.g. 48 kHz Atmos -> 44.1 kHz Bluetooth A2DP or 96/192 kHz DAC).
fn resample_stereo(src: &[f32], src_sr: u32, dst_sr: u32, dst: &mut Vec<f32>) {
    dst.clear();
    let src_frames = src.len() / 2;
    if src_frames == 0 {
        return;
    }
    if src_sr == dst_sr || src_sr == 0 || dst_sr == 0 {
        dst.extend_from_slice(src);
        return;
    }
    let ratio = src_sr as f64 / dst_sr as f64;
    let out_frames = ((src_frames as f64) / ratio).round().max(1.0) as usize;
    let cutoff = (dst_sr as f64 / src_sr as f64).min(1.0);
    const LOBES: f64 = 8.0;
    let radius = LOBES / cutoff;
    let half_w = radius.ceil() as isize;
    let last_frame = (src_frames - 1) as isize;

    dst.reserve(out_frames * 2);
    for i in 0..out_frames {
        let center = i as f64 * ratio;
        let base = center.floor() as isize;
        let mut acc_l = 0.0_f64;
        let mut acc_r = 0.0_f64;
        let mut wsum = 0.0_f64;
        for k in (base - half_w)..=(base + half_w) {
            let d = center - (k as f64);
            if d.abs() > radius {
                continue;
            }
            let x = cutoff * d;
            let sinc = if x.abs() < 1e-12 {
                1.0
            } else {
                let a = std::f64::consts::PI * x;
                a.sin() / a
            };
            let win = 0.5 * (1.0 + (std::f64::consts::PI * d / radius).cos());
            let w = cutoff * sinc * win;
            let idx = k.clamp(0, last_frame) as usize;
            acc_l += (src[idx * 2] as f64) * w;
            acc_r += (src[idx * 2 + 1] as f64) * w;
            wsum += w;
        }
        if wsum.abs() > 1e-12 {
            acc_l /= wsum;
            acc_r /= wsum;
        }
        dst.push(acc_l as f32);
        dst.push(acc_r as f32);
    }
}

#[cfg(windows)]
struct WasapiOutput {
    client: windows::Win32::Media::Audio::IAudioClient,
    render: windows::Win32::Media::Audio::IAudioRenderClient,
    sample_rate: u32,
    channels: usize,
    buffer_frames: usize,
}

#[cfg(windows)]
impl WasapiOutput {
    fn open(endpoint_id: &str) -> anyhow::Result<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::Media::Audio::{
            eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
            MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
        };
        use windows::Win32::System::Com::{
            CoCreateInstance, CoTaskMemFree, CLSCTX_ALL,
        };

        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = if endpoint_id.is_empty() {
                enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?
            } else {
                let wide: Vec<u16> = endpoint_id
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                enumerator
                    .GetDevice(PCWSTR(wide.as_ptr()))
                    .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))?
            };

            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let fmt_ptr = client.GetMixFormat()?;
            let sr = (*fmt_ptr).nSamplesPerSec;
            let ch = ((*fmt_ptr).nChannels as usize).clamp(1, 8);
            // 50 ms shared-mode buffer for silky smooth decoding
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 500_000, 0, fmt_ptr, None)?;
            CoTaskMemFree(Some(fmt_ptr as *const core::ffi::c_void));

            let buffer_frames = client.GetBufferSize()? as usize;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;

            Ok(Self {
                client,
                render,
                sample_rate: sr,
                channels: ch,
                buffer_frames,
            })
        }
    }

    fn available_frames(&self) -> anyhow::Result<usize> {
        unsafe {
            let pad = self.client.GetCurrentPadding()? as usize;
            Ok(self.buffer_frames.saturating_sub(pad))
        }
    }

    fn write_stereo(&self, stereo: &[f32], scratch: &mut Vec<f32>) -> anyhow::Result<()> {
        let frames = stereo.len() / 2;
        if frames == 0 {
            return Ok(());
        }
        let ch = self.channels;
        scratch.resize(frames * ch, 0.0);
        scratch.fill(0.0);
        for f in 0..frames {
            let l = stereo[f * 2];
            let r = stereo[f * 2 + 1];
            let base = f * ch;
            scratch[base] = l;
            if ch >= 2 {
                scratch[base + 1] = r;
            }
        }
        unsafe {
            let dst = self.render.GetBuffer(frames as u32)? as *mut f32;
            core::ptr::copy_nonoverlapping(scratch.as_ptr(), dst, frames * ch);
            self.render.ReleaseBuffer(frames as u32, 0)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WasapiOutput {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn run_player_loop(
    rx: mpsc::Receiver<PlayerCmd>,
    state: Arc<Mutex<SharedPlayerState>>,
    playing_flag: Arc<AtomicBool>,
    mut render_cfg: AtmosRenderConfig,
    mut dsp_params: DspParamsPod,
) {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }

    let mut decoder: Option<AtmosStreamDecoder> = None;
    let mut active_probe: Option<MediaFileProbe> = None;
    let mut active_track: usize = 0;
    let mut endpoint_id = String::new();
    let mut apply_local_dsp = true;
    let mut is_playing = false;

    #[cfg(windows)]
    let mut wasapi: Option<WasapiOutput> = None;
    let mut dsp = TunerDspEngine::new(48_000.0, 2);
    let mut resampled = Vec::with_capacity(4096);
    let mut device_scratch = Vec::with_capacity(8192);
    let mut last_snap_time = Instant::now();

    loop {
        // Drain pending commands; block lazily when idle so CPU usage is 0.0%!
        let cmd = if is_playing {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        if let Some(c) = cmd {
            match c {
                PlayerCmd::StartDemo {
                    scene,
                    endpoint_id: ep,
                    apply_local_dsp: loc,
                } => {
                    endpoint_id = ep;
                    apply_local_dsp = loc;
                    active_probe = None;
                    #[cfg(windows)]
                    {
                        wasapi = WasapiOutput::open(&endpoint_id).ok();
                    }
                    let sr = {
                        #[cfg(windows)]
                        {
                            wasapi.as_ref().map(|w| w.sample_rate).unwrap_or(48_000)
                        }
                        #[cfg(not(windows))]
                        {
                            48_000
                        }
                    };
                    dsp = TunerDspEngine::new(sr as f32, 2);
                    let dec = AtmosStreamDecoder::open_demo(scene, sr, render_cfg.clone());
                    let snap = dec.snapshot(true);
                    decoder = Some(dec);
                    is_playing = true;
                    playing_flag.store(true, Ordering::Release);
                    if let Ok(mut g) = state.lock() {
                        g.probe = None;
                        g.is_demo = true;
                        g.demo_scene = scene;
                        g.snapshot = snap;
                        g.last_error = None;
                    }
                }
                PlayerCmd::SetDemoScene(scene) => {
                    if let Some(ref mut dec) = decoder {
                        dec.set_demo_scene(scene);
                    }
                    if let Ok(mut g) = state.lock() {
                        g.demo_scene = scene;
                    }
                }
                PlayerCmd::LoadFile {
                    probe,
                    track_index,
                    seek_secs,
                    endpoint_id: ep,
                    apply_local_dsp: loc,
                    autoplay,
                } => {
                    endpoint_id = ep;
                    apply_local_dsp = loc;
                    match AtmosStreamDecoder::open_file(
                        probe.clone(),
                        track_index,
                        seek_secs,
                        render_cfg.clone(),
                    ) {
                        Ok(dec) => {
                            #[cfg(windows)]
                            {
                                wasapi = WasapiOutput::open(&endpoint_id).ok();
                            }
                            let out_sr = {
                                #[cfg(windows)]
                                {
                                    wasapi
                                        .as_ref()
                                        .map(|w| w.sample_rate)
                                        .unwrap_or(dec.sample_rate())
                                }
                                #[cfg(not(windows))]
                                {
                                    dec.sample_rate()
                                }
                            };
                            dsp = TunerDspEngine::new(out_sr as f32, 2);
                            let snap = dec.snapshot(autoplay);
                            decoder = Some(dec);
                            active_probe = Some(probe.clone());
                            active_track = track_index;
                            is_playing = autoplay;
                            playing_flag.store(autoplay, Ordering::Release);
                            if let Ok(mut g) = state.lock() {
                                g.probe = Some(probe);
                                g.selected_track = track_index;
                                g.is_demo = false;
                                g.snapshot = snap;
                                g.last_error = None;
                            }
                        }
                        Err(e) => {
                            is_playing = false;
                            playing_flag.store(false, Ordering::Release);
                            if let Ok(mut g) = state.lock() {
                                g.last_error = Some(format!("Decode error: {e}"));
                            }
                        }
                    }
                }
                PlayerCmd::SetPlaying(play) => {
                    if decoder.is_some() {
                        is_playing = play;
                        playing_flag.store(play, Ordering::Release);
                        #[cfg(windows)]
                        {
                            if play && wasapi.is_none() {
                                wasapi = WasapiOutput::open(&endpoint_id).ok();
                            } else if !play {
                                wasapi = None;
                            }
                        }
                        if let Ok(mut g) = state.lock() {
                            g.snapshot.is_playing = play;
                            if !play {
                                g.telemetry = ApoTelemetryPod::default();
                            }
                        }
                    }
                }
                PlayerCmd::Seek(secs) => {
                    if let Some(ref probe) = active_probe {
                        match AtmosStreamDecoder::open_file(
                            probe.clone(),
                            active_track,
                            secs,
                            render_cfg.clone(),
                        ) {
                            Ok(dec) => {
                                let snap = dec.snapshot(is_playing);
                                decoder = Some(dec);
                                if let Ok(mut g) = state.lock() {
                                    g.snapshot = snap;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut g) = state.lock() {
                                    g.last_error = Some(format!("Seek failed: {e}"));
                                }
                            }
                        }
                    }
                }
                PlayerCmd::SwitchTrack(idx) => {
                    if let Some(ref probe) = active_probe {
                        let cur_pos = decoder.as_ref().map(|d| d.position_secs()).unwrap_or(0.0);
                        match AtmosStreamDecoder::open_file(
                            probe.clone(),
                            idx,
                            cur_pos,
                            render_cfg.clone(),
                        ) {
                            Ok(dec) => {
                                active_track = idx;
                                let snap = dec.snapshot(is_playing);
                                decoder = Some(dec);
                                if let Ok(mut g) = state.lock() {
                                    g.selected_track = idx;
                                    g.snapshot = snap;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut g) = state.lock() {
                                    g.last_error = Some(format!("Track switch failed: {e}"));
                                }
                            }
                        }
                    }
                }
                PlayerCmd::Stop => {
                    is_playing = false;
                    playing_flag.store(false, Ordering::Release);
                    #[cfg(windows)]
                    {
                        wasapi = None;
                    }
                    if let Ok(mut g) = state.lock() {
                        g.snapshot.is_playing = false;
                        g.telemetry = ApoTelemetryPod::default();
                    }
                }
                PlayerCmd::SetEndpoint {
                    endpoint_id: ep,
                    apply_local_dsp: loc,
                } => {
                    let changed = ep != endpoint_id;
                    endpoint_id = ep;
                    apply_local_dsp = loc;
                    #[cfg(windows)]
                    if changed && is_playing {
                        wasapi = WasapiOutput::open(&endpoint_id).ok();
                        if let Some(ref w) = wasapi {
                            dsp = TunerDspEngine::new(w.sample_rate as f32, 2);
                        }
                    }
                }
                PlayerCmd::UpdateRenderConfig(cfg) => {
                    render_cfg = cfg;
                    if let Some(ref mut dec) = decoder {
                        dec.update_render_config(&render_cfg);
                    }
                }
                PlayerCmd::UpdateDspParams(p) => {
                    dsp_params = p;
                }
            }
            continue;
        }

        // Streaming playback step
        if !is_playing {
            continue;
        }

        #[cfg(windows)]
        {
            let Some(ref mut dec) = decoder else {
                is_playing = false;
                playing_flag.store(false, Ordering::Release);
                continue;
            };
            if wasapi.is_none() {
                wasapi = WasapiOutput::open(&endpoint_id).ok();
            }
            let Some(ref out) = wasapi else {
                is_playing = false;
                playing_flag.store(false, Ordering::Release);
                if let Ok(mut g) = state.lock() {
                    g.last_error = Some("Could not open Windows audio device".into());
                }
                continue;
            };

            let avail = match out.available_frames() {
                Ok(a) => a,
                Err(_) => {
                    wasapi = WasapiOutput::open(&endpoint_id).ok();
                    continue;
                }
            };
            if avail < 128 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            let out_sr = out.sample_rate.max(48_000);
            let src_sr = dec.sample_rate().max(48_000);
            let want_out = avail.min(1024);
            let want_src = ((want_out as f64) * (src_sr as f64 / out_sr as f64))
                .ceil()
                .max(64.0) as usize;

            match dec.read_stereo_frames(want_src) {
                Ok(chunk) => {
                    resample_stereo(&chunk.stereo_interleaved, chunk.sample_rate, out_sr, &mut resampled);
                    let max_samples = avail * 2;
                    if resampled.len() > max_samples {
                        resampled.truncate(max_samples);
                    }

                    // Apply user's active device EQ/DSP (without double-virtualizing!)
                    let mut p = dsp_params;
                    p.surround_virtualizer = 0; // AtmosBinauralRenderer already rendered full 3D binaural!
                    if !render_cfg.apply_device_dsp || !apply_local_dsp {
                        p.master_enabled = 0;
                    }
                    dsp.apply_params(&p);
                    dsp.process_interleaved(&mut resampled);

                    if out.write_stereo(&resampled, &mut device_scratch).is_err() {
                        wasapi = WasapiOutput::open(&endpoint_id).ok();
                    }

                    if last_snap_time.elapsed() >= Duration::from_millis(18) {
                        let snap = dec.snapshot(true);
                        let tel = dsp.telemetry(now_millis());
                        if let Ok(mut g) = state.lock() {
                            g.snapshot = snap;
                            g.telemetry = tel;
                        }
                        last_snap_time = Instant::now();
                    }

                    if chunk.eof {
                        is_playing = false;
                        playing_flag.store(false, Ordering::Release);
                        let snap = dec.snapshot(false);
                        if let Ok(mut g) = state.lock() {
                            g.snapshot = snap;
                            g.telemetry = ApoTelemetryPod::default();
                        }
                        wasapi = None;
                    }
                }
                Err(e) => {
                    is_playing = false;
                    playing_flag.store(false, Ordering::Release);
                    wasapi = None;
                    if let Ok(mut g) = state.lock() {
                        g.last_error = Some(format!("Playback error: {e}"));
                        g.snapshot.is_playing = false;
                    }
                }
            }
        }

        #[cfg(not(windows))]
        {
            std::thread::sleep(Duration::from_millis(20));
            let _ = (&mut decoder, &mut resampled, &mut device_scratch, &mut dsp, &mut last_snap_time);
        }
    }
}
