//! Tuner Desktop Shell: frameless antialiased rounded black window, Nyx field backdrop,
//! left navigation rail with active device switcher & live meters, tray & device hotplug integration.

pub mod atmos_page;
pub mod devices_page;
pub mod eq_stage;
pub mod parametric_page;
pub mod settings_page;
pub mod sound_page;

use self::atmos_page::{show_atmos_page, AtmosPageAction, AtmosUiState};
use self::devices_page::{show_devices_page, DevicePageAction};
use self::eq_stage::StageView;
use self::parametric_page::show_parametric_page;
use self::settings_page::{show_settings_page, SettingsAction};
use self::sound_page::show_sound_page;
use crate::apo_installer::{
    inspect_engine_status, run_elevated_action, EngineStatus,
};
use crate::atmos_player::AtmosPlayer;
use crate::audio_devices::{
    enumerate_playback_devices, get_endpoint_master_volume, set_default_playback_device,
    spawn_device_watcher, AudioDeviceInfo, DeviceEvent,
};
use crate::audition::AuditionBench;
use crate::chrome;
use crate::file_dialog::{pick_atmos_media_file, pick_export_save_path, pick_open_text_file};
use crate::nyx::{dim_for_visibility, Field, Preset};
use crate::startup::{is_autostart_enabled, set_autostart};
use crate::theme::*;
use crate::tray;
use crate::updater::{Phase as UpdatePhase, Updater};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, ColorImage, Frame, Layout, Margin, Rect, RichText,
    Rounding, Sense, Stroke, Ui,
};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tuner_core::ipc::{now_millis, ApoTelemetryPod, DspParamsPod, SharedMemory};
use tuner_core::profile::{discover_hrirs, DeviceConfig, HrirEntry, TunerStore};

const TITLE_BAR: f32 = 44.0;
const RESIZE_EDGE: f32 = 6.0;
const SCROLL_GUTTER: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Sound,
    Atmos,
    Parametric,
    Devices,
    Settings,
}

impl Page {
    const ALL: [Page; 5] = [
        Page::Sound,
        Page::Atmos,
        Page::Parametric,
        Page::Devices,
        Page::Settings,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Sound => "Sound",
            Self::Atmos => "Atmos",
            Self::Parametric => "Parametric",
            Self::Devices => "Devices",
            Self::Settings => "Settings",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Sound => Icon::Sound,
            Self::Atmos => Icon::Atmos,
            Self::Parametric => Icon::Parametric,
            Self::Devices => Icon::Devices,
            Self::Settings => Icon::Settings,
        }
    }
}

pub struct TunerApp {
    config_path: PathBuf,
    store: TunerStore,
    shm: Option<SharedMemory>,
    devices: Vec<AudioDeviceInfo>,
    selected_device_id: String,
    engine: EngineStatus,
    hrirs: Vec<HrirEntry>,
    page: Page,
    stage_view: StageView,
    field: Field,
    audition: AuditionBench,
    atmos_player: AtmosPlayer,
    atmos_ui: AtmosUiState,
    device_rx: mpsc::Receiver<DeviceEvent>,
    updater: Updater,
    setup_rx: Option<mpsc::Receiver<(Result<(), String>, String)>>,
    smooth_scroll_rem: f32,
    autostart_actual: bool,
    import_text: String,
    show_import: bool,
    toast: Option<(String, Instant)>,
    dirty_since: Option<Instant>,
    config_mtime: Option<std::time::SystemTime>,
    last_config_poll: Instant,
    endpoint_volume: f32,
    last_volume_poll: Instant,
    allow_close: bool,
    hidden_to_tray: bool,
    last_telemetry: ApoTelemetryPod,
    device_picker_open: bool,
}

impl TunerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, data_dir: PathBuf) -> Self {
        install(&cc.egui_ctx);
        let config_path = data_dir.join("config.json");
        let config_mtime = std::fs::metadata(&config_path).and_then(|m| m.modified()).ok();
        let mut store = TunerStore::load(&config_path);

        let hrirs = discover_hrirs(&[data_dir.join("hrir")]);
        let default_atmos = hrirs
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("atmos"))
            .map(|h| h.path.to_string_lossy().to_string())
            .unwrap_or_default();
        let default_atmos_dry = hrirs
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("atmos-"))
            .map(|h| h.path.to_string_lossy().to_string())
            .unwrap_or_default();

        let devices = enumerate_playback_devices();
        let engine = inspect_engine_status();

        // Ensure every detected device has an independent saved entry in `store.devices`
        for d in &devices {
            let entry = store.ensure_device(&d.endpoint_id, &d.friendly_name);
            if entry.auto_hrir_cinema.is_empty() && !default_atmos.is_empty() {
                entry.auto_hrir_cinema = default_atmos.clone();
            }
            if entry.auto_hrir_performance.is_empty() && !default_atmos_dry.is_empty() {
                entry.auto_hrir_performance = default_atmos_dry.clone();
            }
        }

        let selected_device_id = if store.follow_default_device {
            devices
                .iter()
                .find(|d| d.is_default)
                .or_else(|| devices.first())
                .map(|d| d.endpoint_id.clone())
                .unwrap_or_else(|| "default".into())
        } else if !store.last_selected_device_id.is_empty()
            && devices
                .iter()
                .any(|d| d.endpoint_id.eq_ignore_ascii_case(&store.last_selected_device_id))
        {
            devices
                .iter()
                .find(|d| d.endpoint_id.eq_ignore_ascii_case(&store.last_selected_device_id))
                .map(|d| d.endpoint_id.clone())
                .unwrap_or_else(|| store.last_selected_device_id.clone())
        } else {
            devices
                .first()
                .map(|d| d.endpoint_id.clone())
                .unwrap_or_else(|| "default".into())
        };

        if store.devices.is_empty() {
            store.ensure_device(&selected_device_id, "Default Output");
        }

        let shm = SharedMemory::open_default().ok();

        let (dev_tx, device_rx) = mpsc::channel();
        let ctx_dev = cc.egui_ctx.clone();
        spawn_device_watcher(dev_tx, move || ctx_dev.request_repaint());

        let ctx_upd = cc.egui_ctx.clone();
        let updater = Updater::new(&data_dir, move || ctx_upd.request_repaint());

        let autostart_actual = is_autostart_enabled();
        let endpoint_volume = get_endpoint_master_volume(&selected_device_id);
        let initial_params = store
            .get_device(&selected_device_id)
            .map(|d| DspParamsPod::from_device_with_volume(d, endpoint_volume))
            .unwrap_or_default();

        let initial_hrir = default_atmos.clone();
        let mut app = Self {
            config_path,
            store,
            shm,
            devices,
            selected_device_id,
            engine,
            hrirs,
            page: Page::Sound,
            stage_view: StageView::Equalizer,
            field: Field::new(),
            audition: AuditionBench::new(initial_params),
            atmos_player: AtmosPlayer::new(initial_hrir, initial_params),
            atmos_ui: AtmosUiState::default(),
            device_rx,
            updater,
            setup_rx: None,
            smooth_scroll_rem: 0.0,
            autostart_actual,
            import_text: String::new(),
            show_import: false,
            toast: None,
            dirty_since: None,
            config_mtime,
            last_config_poll: Instant::now(),
            endpoint_volume,
            last_volume_poll: Instant::now(),
            allow_close: false,
            hidden_to_tray: false,
            last_telemetry: ApoTelemetryPod::default(),
            device_picker_open: false,
        };
        if let Ok(demo) = std::env::var("TUNER_DEMO_VIEW") {
            match demo.as_str() {
                "sound-movie" => {
                    app.active_device_mut().active_slot = tuner_core::profile::ProfileSlot::Movie;
                }
                "sound-speakers" => {
                    let dev = app.active_device_mut();
                    dev.active_slot = tuner_core::profile::ProfileSlot::Music;
                    dev.active_profile_mut()
                        .apply_budget_speaker_preset(tuner_core::profile::ProfileSlot::Music);
                }
                "soundstage" => {
                    app.active_device_mut().active_slot = tuner_core::profile::ProfileSlot::Movie;
                    app.stage_view = StageView::Soundstage;
                }
                "atmos" => {
                    app.page = Page::Atmos;
                    let ep = app.selected_device_id.clone();
                    app.atmos_player.start_demo(
                        tuner_core::atmos::scene::DemoScene::OverheadFlyby,
                        ep,
                        true,
                    );
                }
                "parametric" => {
                    app.page = Page::Parametric;
                }
                "parametric-q45" => {
                    app.page = Page::Parametric;
                    if let Some(q45) = tuner_core::profile::HEADPHONE_PRESETS.first() {
                        let (preamp, bands, _) = tuner_core::profile::parse_autoeq_text(q45.autoeq_txt);
                        let dev = app.active_device_mut();
                        if let Some(g) = preamp {
                            dev.parametric_preamp_db = g;
                        }
                        dev.parametric_bands = bands;
                        dev.parametric_preset_name = q45.name.to_string();
                        dev.parametric_enabled = true;
                    }
                }
                "devices" => {
                    app.page = Page::Devices;
                }
                "settings-nyx" => {
                    app.page = Page::Settings;
                    app.store.appearance.nyx = true;
                }
                _ => {}
            }
        }
        app.publish_all_devices_to_ipc();
        app
    }

    fn current_device_info(&self) -> Option<&AudioDeviceInfo> {
        self.devices
            .iter()
            .find(|d| d.endpoint_id.eq_ignore_ascii_case(&self.selected_device_id))
    }

    fn active_device_mut(&mut self) -> &mut DeviceConfig {
        let name = self
            .current_device_info()
            .map(|d| d.friendly_name.clone())
            .unwrap_or_else(|| "Default Output".into());
        let id = self.selected_device_id.clone();
        self.store.ensure_device(&id, &name)
    }

    fn active_device(&self) -> Option<&DeviceConfig> {
        self.store.get_device(&self.selected_device_id)
    }

    /// Push EVERY saved device profile into its own dedicated lock-free IPC slot simultaneously!
    fn publish_all_devices_to_ipc(&self) {
        if let Some(ref shm) = self.shm {
            for cfg in self.store.devices.values() {
                let vol = if cfg.endpoint_id.eq_ignore_ascii_case(&self.selected_device_id) {
                    self.endpoint_volume
                } else {
                    0.50
                };
                let pod = DspParamsPod::from_device_with_volume(cfg, vol);
                shm.publish_device(&cfg.endpoint_id, &pod);
            }
            if let Some(active) = self.active_device() {
                let pod = DspParamsPod::from_device_with_volume(active, self.endpoint_volume);
                shm.publish_default(&active.endpoint_id, &pod);
                self.audition.update_params(pod);
                self.atmos_player.update_dsp_params(pod);
            }
        } else if let Some(active) = self.active_device() {
            let pod = DspParamsPod::from_device_with_volume(active, self.endpoint_volume);
            self.audition.update_params(pod);
            self.atmos_player.update_dsp_params(pod);
        }
    }

    fn publish_active_device(&mut self) {
        if let Some(active) = self.active_device() {
            let pod = DspParamsPod::from_device_with_volume(active, self.endpoint_volume);
            if let Some(ref shm) = self.shm {
                shm.publish_device(&active.endpoint_id, &pod);
                shm.publish_default(&active.endpoint_id, &pod);
            }
            self.audition.update_params(pod);
            self.atmos_player.update_dsp_params(pod);
        }
        let apply_local = self.should_apply_local_dsp();
        self.atmos_player
            .set_endpoint(self.selected_device_id.clone(), apply_local);
        // Mark dirty for debounced save; tray daemon is notified ONLY after `save_now()` commits to disk
        // so it never reloads stale config.json or fights Windows rename locks!
        self.dirty_since = Some(Instant::now());
    }

    fn should_apply_local_dsp(&self) -> bool {
        let attached = self
            .current_device_info()
            .map(|d| d.apo_attached)
            .unwrap_or(false);
        let apo_live = self.is_apo_telemetry_fresh();
        !(attached && apo_live)
    }

    fn open_atmos_file_path(&mut self, path: PathBuf) {
        self.audition.stop();
        let ep = self.selected_device_id.clone();
        let local = self.should_apply_local_dsp();
        match self.atmos_player.open_file(path, ep, local) {
            Ok(probe) => {
                self.page = Page::Atmos;
                self.toast(format!("Loaded {}", probe.file_name));
            }
            Err(err) => {
                self.toast(format!("Could not open file: {err}"));
            }
        }
    }

    fn save_now(&mut self) {
        self.store.last_selected_device_id =
            TunerStore::normalize_device_key(&self.selected_device_id);
        match self.store.save(&self.config_path) {
            Ok(()) => {
                self.config_mtime = std::fs::metadata(&self.config_path)
                    .and_then(|m| m.modified())
                    .ok();
                self.dirty_since = None;
                tray::notify_tray_reload();
            }
            Err(err) => {
                log::warn!("Failed to save config (will retry): {err}");
                // Keep dirty_since active so poll_events retries cleanly on the next tick instead of dropping user changes.
                self.dirty_since = Some(Instant::now());
            }
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn refresh_devices(&mut self) {
        self.devices = enumerate_playback_devices();
        self.engine = inspect_engine_status();
        let default_atmos = self
            .hrirs
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("atmos"))
            .map(|h| h.path.to_string_lossy().to_string())
            .unwrap_or_default();
        let default_atmos_dry = self
            .hrirs
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("atmos-"))
            .map(|h| h.path.to_string_lossy().to_string())
            .unwrap_or_default();

        for d in &self.devices {
            let entry = self.store.ensure_device(&d.endpoint_id, &d.friendly_name);
            if entry.auto_hrir_cinema.is_empty() && !default_atmos.is_empty() {
                entry.auto_hrir_cinema = default_atmos.clone();
            }
            if entry.auto_hrir_performance.is_empty() && !default_atmos_dry.is_empty() {
                entry.auto_hrir_performance = default_atmos_dry.clone();
            }
        }
        if self.store.follow_default_device {
            if let Some(def) = self.devices.iter().find(|d| d.is_default) {
                if !def.endpoint_id.eq_ignore_ascii_case(&self.selected_device_id) {
                    self.selected_device_id = def.endpoint_id.clone();
                }
            }
        }
        // Re-open shared memory if ProgramData\Tuner was just created by elevated installer
        if self.shm.is_none() || self.engine.is_ready() {
            if let Ok(new_shm) = SharedMemory::open_default() {
                self.shm = Some(new_shm);
            }
        }
        self.publish_all_devices_to_ipc();
    }

    fn toggle_audition(&mut self) {
        if self.audition.is_playing() {
            self.audition.stop();
        } else {
            self.atmos_player.stop();
            let attached = self.current_device_info().map(|d| d.apo_attached).unwrap_or(false);
            let apo_live = self.is_apo_telemetry_fresh();
            // If APO isn't live yet on this device, apply TunerDspEngine locally so every slider works immediately!
            let local_dsp = !(attached && apo_live);
            self.audition.start(self.selected_device_id.clone(), local_dsp);
        }
    }

    fn is_apo_telemetry_fresh(&self) -> bool {
        if let Some(ref shm) = self.shm {
            let tel = shm.read_telemetry_for_endpoint(&self.selected_device_id);
            let now = now_millis();
            tel.last_heartbeat_ms > 0 && now.saturating_sub(tel.last_heartbeat_ms) < 2500
        } else {
            false
        }
    }

    fn switch_system_output(&mut self, endpoint_id: String) {
        let target_name = self
            .devices
            .iter()
            .find(|d| d.endpoint_id.eq_ignore_ascii_case(&endpoint_id))
            .map(|d| d.friendly_name.clone())
            .unwrap_or_else(|| "Output".into());
        let already_default = self
            .devices
            .iter()
            .find(|d| d.endpoint_id.eq_ignore_ascii_case(&endpoint_id))
            .map(|d| d.is_default)
            .unwrap_or(false);

        if !already_default {
            if let Err(err) = set_default_playback_device(&endpoint_id) {
                self.toast(format!("Couldn't switch Windows output: {err}"));
            } else {
                self.toast(format!("Now playing on {target_name}"));
            }
        }
        self.selected_device_id = endpoint_id;
        self.refresh_devices();
        self.publish_active_device();
        self.save_now();
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.save_now();
        tray::ensure_tray_daemon_running();
        // If Atmos Studio or Audition is actively streaming audio inside the GUI, hide window instead of killing audio.
        if self.atmos_player.is_playing() || self.audition.is_playing() {
            self.hidden_to_tray = true;
            chrome::hide_main_window();
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            // Normal daily use: exit the OpenGL GUI completely so NVIDIA's ~85 MB driver unloads!
            // The pure-Win32 tray daemon (~5–8 MB) + 480 KB APO keep running seamlessly.
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn quit_app(&mut self, ctx: &egui::Context) {
        self.audition.stop();
        self.atmos_player.stop();
        self.save_now();
        tray::notify_tray_quit();
        self.allow_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        if tray::take_force_quit_signal() {
            self.audition.stop();
            self.atmos_player.stop();
            self.save_now();
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // Track live Windows master volume for ISO 226 Fletcher-Munson Dynamic Loudness
        if self.last_volume_poll.elapsed() >= Duration::from_millis(400) {
            self.last_volume_poll = Instant::now();
            let vol = get_endpoint_master_volume(&self.selected_device_id);
            if (vol - self.endpoint_volume).abs() > 0.01 {
                self.endpoint_volume = vol;
                if let Some(active) = self.active_device() {
                    let pod = DspParamsPod::from_device_with_volume(active, vol);
                    if let Some(ref shm) = self.shm {
                        shm.publish_device(&active.endpoint_id, &pod);
                        shm.publish_default(&active.endpoint_id, &pod);
                    }
                    self.audition.update_params(pod);
                    self.atmos_player.update_dsp_params(pod);
                }
            }
        }

        // Sync changes made from the dark tray menu or global hotkeys while GUI is open
        if self.dirty_since.is_none() && self.last_config_poll.elapsed() >= Duration::from_millis(350) {
            self.last_config_poll = Instant::now();
            if let Ok(mtime) = std::fs::metadata(&self.config_path).and_then(|m| m.modified()) {
                if self.config_mtime.map(|prev| mtime > prev).unwrap_or(true) {
                    if let Ok(Some(reloaded)) = TunerStore::try_load(&self.config_path) {
                        self.config_mtime = Some(mtime);
                        self.store = reloaded;
                        self.publish_all_devices_to_ipc();
                    }
                }
            }
        }

        if let Some(rx) = &self.setup_rx {
            if let Ok((res, success_msg)) = rx.try_recv() {
                self.setup_rx = None;
                self.refresh_devices();
                chrome::show_and_focus_main_window();
                match res {
                    Ok(()) if !self.engine.dll_outdated => self.toast(success_msg),
                    Ok(()) => {
                        let detail = std::fs::read_to_string(
                            crate::apo_installer::program_data_dir().join("last_setup_error.txt"),
                        )
                        .unwrap_or_else(|_| "Audio engine DLL is still in use — try again".into());
                        self.toast(format!("Engine update incomplete: {}", detail.trim()));
                    }
                    Err(err) => self.toast(format!("Setup cancelled or failed: {err}")),
                }
            }
        }

        while let Ok(ev) = self.device_rx.try_recv() {
            match ev {
                DeviceEvent::DevicesChanged => {
                    self.refresh_devices();
                }
                DeviceEvent::DefaultChanged(new_id) => {
                    self.refresh_devices();
                    if self.store.follow_default_device && !new_id.is_empty() {
                        self.selected_device_id = new_id;
                        if let Some(name) = self.current_device_info().map(|d| d.friendly_name.clone()) {
                            self.toast(format!("Switched profile to {name}"));
                        }
                        self.publish_active_device();
                    }
                }
            }
        }

        if let Some(err) = self.atmos_player.take_error() {
            self.toast(err);
        }

        // Flush debounced disk save after 400 ms of slider quiet
        if let Some(since) = self.dirty_since {
            if since.elapsed() >= Duration::from_millis(400) {
                self.save_now();
            }
        }
    }

    fn pull_live_telemetry(&mut self, dt: f32) {
        let mut tel = ApoTelemetryPod::default();
        if let Some(ref shm) = self.shm {
            let apo_tel = shm.read_telemetry_for_endpoint(&self.selected_device_id);
            if apo_tel.last_heartbeat_ms > 0
                && now_millis().saturating_sub(apo_tel.last_heartbeat_ms) < 1500
            {
                tel = apo_tel;
            }
        }
        if tel.last_heartbeat_ms == 0 && self.atmos_player.is_playing() {
            tel = self.atmos_player.telemetry();
        } else if tel.last_heartbeat_ms == 0 && self.audition.is_playing() {
            tel = self.audition.telemetry();
        }
        // Frame-rate independent smooth decay (identical glide at 60 Hz, 144 Hz, 180 Hz, 240 Hz!)
        if tel.last_heartbeat_ms == 0 {
            let decay = (-dt.clamp(0.001, 0.1) / 0.11).exp();
            self.last_telemetry.peak_l *= decay;
            self.last_telemetry.peak_r *= decay;
            self.last_telemetry.rms_l *= decay;
            self.last_telemetry.rms_r *= decay;
            self.last_telemetry.limiter_gr_db *= decay;
            for b in &mut self.last_telemetry.spectrum {
                *b *= decay;
            }
            self.last_telemetry.last_heartbeat_ms = 0;
        } else {
            self.last_telemetry = tel;
        }
    }

    fn execute_elevated(&mut self, ctx: &egui::Context, args: &[&str], success_msg: &str) {
        if self.setup_rx.is_some() {
            return;
        }
        self.audition.stop();
        self.atmos_player.stop();
        self.save_now();
        let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let msg = success_msg.to_string();
        let (tx, rx) = mpsc::channel();
        self.setup_rx = Some(rx);
        let repaint_ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("tuner-elevated-setup".into())
            .spawn(move || {
                let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
                let res = run_elevated_action(&arg_refs).map_err(|e| format!("{e}"));
                // Let Windows Audio service finish re-enumerating devices after restart
                std::thread::sleep(Duration::from_millis(650));
                let _ = tx.send((res, msg));
                repaint_ctx.request_repaint();
            });
    }
}

impl Drop for TunerApp {
    fn drop(&mut self) {
        if self.dirty_since.is_some() {
            self.save_now();
        }
        self.audition.stop();
        self.atmos_player.stop();
    }
}

impl eframe::App for TunerApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Background GitHub release update check & seamless self-update handoff
        self.updater.tick();
        if self.updater.should_quit() {
            self.quit_app(ctx);
            return;
        }

        // Intercept OS close requests (Alt+F4, taskbar close, or Quit from tray)
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if tray::take_force_quit_signal() || !self.store.minimize_to_tray {
                self.quit_app(ctx);
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
            return;
        }

        self.poll_events(ctx);

        // If another launch restored the Win32 window while hidden, resume painting immediately
        if self.hidden_to_tray && chrome::is_main_window_visible() {
            self.hidden_to_tray = false;
        }

        // Accept drag-and-drop media files anywhere on the Tuner window
        let dropped_path: Option<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .find_map(|f| f.path.clone())
        });
        if let Some(path) = dropped_path {
            self.open_atmos_file_path(path);
        }

        // TUNER_FRAME=<prefix>: F12 or automatic capture saves rendered RGBA PNG for visual inspection.
        if let Some(prefix) = std::env::var_os("TUNER_FRAME") {
            let target_pass = if std::env::var("TUNER_DEMO_VIEW").as_deref() == Ok("atmos") {
                24
            } else {
                4
            };
            let auto_shot = ctx.cumulative_pass_nr() == target_pass
                && std::env::var_os("TUNER_AUTOSHOT").is_some();
            if ctx.input(|i| i.key_pressed(egui::Key::F12)) || auto_shot {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
            let shots: Vec<Arc<ColorImage>> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| {
                        if let egui::Event::Screenshot { image, .. } = e {
                            Some(image.clone())
                        } else {
                            None
                        }
                    })
                    .collect()
            });
            for img in shots {
                static SAVED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let idx = SAVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = format!("{}-{idx:02}.png", prefix.to_string_lossy());
                let raw: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                let _ = image::save_buffer(
                    &path,
                    &raw,
                    img.size[0] as u32,
                    img.size[1] as u32,
                    image::ColorType::Rgba8,
                );
                if std::env::var_os("TUNER_AUTOSHOT_EXIT").is_some() {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if self.hidden_to_tray {
            // Ultra-low CPU & power when idling in system tray
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }

        let dt = ctx.input(|i| i.stable_dt.clamp(0.001, 0.1));
        self.pull_live_telemetry(dt);

        // Smooth 180 Hz+ mouse-wheel interpolation (turns discrete wheel detents into silky full-refresh-rate glide)
        if self.page != Page::Parametric {
            let mut wheel_lines = 0.0_f32;
            ctx.input_mut(|i| {
                i.events.retain(|ev| {
                    if let egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta,
                        modifiers,
                    } = ev
                    {
                        if !modifiers.ctrl && !modifiers.shift && delta.x.abs() < 0.01 {
                            wheel_lines += delta.y;
                            return false;
                        }
                    }
                    true
                });
                if wheel_lines.abs() > 0.001 {
                    self.smooth_scroll_rem = (self.smooth_scroll_rem + wheel_lines * 62.0).clamp(-900.0, 900.0);
                }
                if self.smooth_scroll_rem.abs() > 0.35 {
                    let frac = 1.0 - (-dt * 18.0).exp();
                    let step = self.smooth_scroll_rem * frac;
                    self.smooth_scroll_rem -= step;
                    i.smooth_scroll_delta.y += step;
                } else {
                    self.smooth_scroll_rem = 0.0;
                }
            });
        } else {
            self.smooth_scroll_rem = 0.0;
        }

        let export_active = self
            .atmos_player
            .export_status()
            .map(|e| e.done.is_none())
            .unwrap_or(false);
        let audio_active = self.last_telemetry.last_heartbeat_ms > 0
            || self.audition.is_playing()
            || self.atmos_player.is_playing()
            || export_active
            || self.last_telemetry.peak_l > 0.005;
        let user_animating = self.smooth_scroll_rem.abs() > 0.35
            || ctx.input(|i| {
                i.raw_scroll_delta.length_sq() > 0.01
                    || i.smooth_scroll_delta.length_sq() > 0.01
                    || i.pointer.any_down()
                    || i.pointer.is_moving()
            });
        if audio_active || user_animating || self.setup_rx.is_some() {
            // Uncapped: syncs cleanly to full native monitor refresh rate (e.g. 180 Hz via VSync)
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        // Frameless rounded true-black shell + optional Nyx pixel-art nebula backdrop
        let resize = window_frame(ctx);
        let nyx_on = self.store.appearance.nyx;
        set_on_field(nyx_on);
        if nyx_on {
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            let radius = if maximized { 0.0 } else { WINDOW_RADIUS };
            let painter = ctx.layer_painter(egui::LayerId::background());
            let preset = Preset::from_key(&self.store.appearance.preset);
            self.field.paint(
                ctx,
                &painter,
                ctx.screen_rect(),
                radius,
                0,
                preset,
                dim_for_visibility(self.store.appearance.visibility),
            );
        }

        // Custom frameless title bar (X minimizes cleanly to tray when enabled)
        let mut close_clicked = false;
        egui::TopBottomPanel::top("title-bar")
            .exact_height(TITLE_BAR)
            .show_separator_line(false)
            .frame(Frame::none())
            .show(ctx, |ui| {
                close_clicked = title_bar(ui, resize.is_some());
            });
        if close_clicked {
            if self.store.minimize_to_tray {
                self.hide_to_tray(ctx);
            } else {
                self.quit_app(ctx);
            }
            return;
        }

        // Left navigation rail (aligned cleanly to the same 16px left edge as the title-bar brand mark)
        egui::SidePanel::left("nav-rail")
            .exact_width(244.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::none().inner_margin(Margin {
                left: 16.0,
                right: 10.0,
                top: 6.0,
                bottom: 16.0,
            }))
            .show(ctx, |ui| self.navigation_rail(ui));

        // Central content stage
        egui::CentralPanel::default()
            .frame(Frame::none().inner_margin(Margin {
                left: 20.0,
                right: 16.0,
                top: 6.0,
                bottom: 0.0,
            }))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() - SCROLL_GUTTER);
                        centered(ui, 1080.0, |ui| match self.page {
                            Page::Sound => self.render_sound_page(ui),
                            Page::Atmos => self.render_atmos_page(ui),
                            Page::Parametric => self.render_parametric_page(ui),
                            Page::Devices => self.render_devices_page(ui),
                            Page::Settings => self.render_settings_page(ui),
                        });
                        ui.add_space(32.0);
                    });
            });

        self.toast_overlay(ctx);
    }
}

impl TunerApp {
    fn navigation_rail(&mut self, ui: &mut Ui) {
        // Active Audio Device Switcher Pill (aligned with the page header across the top row)
        let (dev_name, dev_meta, is_hp, apo_attached) = match self.current_device_info() {
            Some(d) => (
                d.friendly_name.clone(),
                format!("{:.1} kHz · {} ch", d.sample_rate as f32 / 1000.0, d.channels),
                d.is_headphones,
                d.apo_attached,
            ),
            None => (
                self.active_device()
                    .map(|d| d.display_name.clone())
                    .unwrap_or_else(|| "Default Output".into()),
                "48.0 kHz · 2 ch".into(),
                true,
                false,
            ),
        };
        let apo_live = self.last_telemetry.last_heartbeat_ms > 0
            && !self.audition.is_playing()
            && !self.atmos_player.is_playing();

        let (pill, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter();
        painter.rect_filled(
            pill,
            18.0,
            if self.device_picker_open || resp.hovered() {
                SURFACE2
            } else {
                card_fill()
            },
        );
        let tile = Rect::from_min_size(pos2(pill.left() + 10.0, pill.center().y - 16.0), vec2(32.0, 32.0));
        painter.rect_filled(
            tile,
            10.0,
            if apo_live || apo_attached {
                alpha(EMERALD, 0.14)
            } else {
                SURFACE3
            },
        );
        icon(
            painter,
            tile.shrink(8.0),
            if is_hp { Icon::Headphones } else { Icon::Speaker },
            if apo_live || apo_attached { EMERALD } else { IVORY },
        );
        text_at(
            ui,
            painter,
            pos2(tile.right() + 10.0, pill.center().y - 2.0),
            Align2::LEFT_BOTTOM,
            &dev_name,
            medium(13.0),
            IVORY,
            pill.width() - 62.0,
        );
        let status_dot_col = if apo_live {
            EMERALD
        } else if apo_attached {
            ACCENT
        } else {
            TERTIARY
        };
        let dot_pos = pos2(tile.right() + 13.0, pill.center().y + 10.0);
        painter.circle_filled(dot_pos, 3.0, status_dot_col);
        text_at(
            ui,
            painter,
            pos2(dot_pos.x + 8.0, pill.center().y + 10.0),
            Align2::LEFT_CENTER,
            &dev_meta,
            body(11.5),
            SECONDARY,
            pill.width() - 74.0,
        );
        if resp.clicked() {
            self.device_picker_open = !self.device_picker_open;
        }

        // Inline Device Switcher Drawer (expands cleanly under pill!)
        if self.device_picker_open && !self.devices.is_empty() {
            ui.add_space(6.0);
            Frame::none()
                .fill(card_fill_nested())
                .rounding(Rounding::same(16.0))
                .inner_margin(Margin::same(6.0))
                .show(ui, |ui| {
                    let mut picked: Option<String> = None;
                    for d in &self.devices {
                        let sel = d.endpoint_id.eq_ignore_ascii_case(&self.selected_device_id);
                        let (r, dr) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
                        let dr = dr.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if sel {
                            ui.painter().rect_filled(r, 10.0, SURFACE3);
                        } else if dr.hovered() {
                            ui.painter().rect_filled(r, 10.0, alpha(SURFACE3, 0.6));
                        }
                        text_at(
                            ui,
                            ui.painter(),
                            pos2(r.left() + 10.0, r.center().y),
                            Align2::LEFT_CENTER,
                            &d.friendly_name,
                            if sel { medium(12.2) } else { body(12.2) },
                            if sel { IVORY } else { SECONDARY },
                            r.width() - 28.0,
                        );
                        if d.is_default {
                            ui.painter()
                                .circle_filled(pos2(r.right() - 10.0, r.center().y), 3.5, EMERALD);
                        } else if d.apo_attached {
                            ui.painter()
                                .circle_filled(pos2(r.right() - 10.0, r.center().y), 2.5, alpha(ACCENT, 0.7));
                        }
                        if dr.clicked() {
                            picked = Some(d.endpoint_id.clone());
                        }
                    }
                    if let Some(id) = picked {
                        self.device_picker_open = false;
                        self.switch_system_output(id);
                    }
                });
        }

        ui.add_space(18.0);

        // Main Nav Items
        for page in Page::ALL {
            let selected = self.page == page;
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let painter = ui.painter();
            if selected {
                painter.rect_filled(rect, R_CONTROL, SURFACE2);
            } else if resp.hovered() {
                painter.rect_filled(rect, R_CONTROL, card_fill());
            }
            let glyph = Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(17.0, 17.0));
            icon(
                painter,
                glyph,
                page.icon(),
                if selected {
                    IVORY
                } else if resp.hovered() {
                    SECONDARY
                } else {
                    TERTIARY
                },
            );
            text_at(
                ui,
                painter,
                pos2(rect.left() + 44.0, rect.center().y),
                Align2::LEFT_CENTER,
                page.title(),
                if selected { medium(14.0) } else { body(14.0) },
                if selected { IVORY } else { SECONDARY },
                rect.width() - 56.0,
            );
            if resp.clicked() {
                self.page = page;
            }
            ui.add_space(2.0);
        }

        // Bottom Rail: Update Checker Row (Money/Playd style) + Audio Engine Status + Live Meters
        let atmos_live = self.atmos_player.is_playing();
        let unattached = self
            .devices
            .iter()
            .any(|d| !d.is_hands_free && !d.apo_attached);
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            self.update_row(ui);
            ui.add_space(6.0);

            let (status_txt, status_col) = if self.setup_rx.is_some() {
                ("Enabling engine...", ACCENT)
            } else if self.engine.dll_outdated {
                ("Update audio engine", AMBER)
            } else if apo_live {
                ("Engine processing live", EMERALD)
            } else if atmos_live {
                ("Atmos Studio live", Color32::from_rgb(0xA7, 0x8B, 0xFA))
            } else if self.engine.is_ready() && apo_attached {
                ("Engine ready", EMERALD)
            } else if self.engine.is_ready() && unattached {
                ("Enable new outputs", AMBER)
            } else {
                ("Enable audio engine", AMBER)
            };
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let painter = ui.painter();
            painter.rect_filled(
                rect,
                R_CONTROL,
                if resp.hovered() { SURFACE2 } else { card_fill() },
            );
            painter.circle_filled(pos2(rect.left() + 16.0, rect.center().y), 3.5, status_col);
            text_at(
                ui,
                painter,
                pos2(rect.left() + 28.0, rect.center().y),
                Align2::LEFT_CENTER,
                status_txt,
                body(12.2),
                SECONDARY,
                rect.width() - 36.0,
            );
            if resp.clicked() {
                if !self.engine.is_ready() || unattached {
                    let ctx = ui.ctx().clone();
                    self.execute_elevated(
                        &ctx,
                        &["--install-engine"],
                        "Tuner audio engine enabled on all outputs",
                    );
                } else {
                    self.page = Page::Devices;
                }
            }

            ui.add_space(8.0);

            // Compact Live L/R Level & Limiter Meter Card
            let meter_h = if self.last_telemetry.limiter_gr_db < -0.2 { 64.0 } else { 48.0 };
            let (meter_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), meter_h), Sense::hover());
            ui.painter().rect_filled(meter_rect, 16.0, card_fill());
            let inner_meter = meter_rect.shrink2(vec2(12.0, 10.0));
            let to_meter = |amp: f32| -> f32 {
                if amp <= 1e-5 {
                    0.0
                } else {
                    let db = 20.0 * amp.log10();
                    ((db + 54.0) / 54.0).clamp(0.0, 1.0)
                }
            };
            let l_frac = to_meter(self.last_telemetry.peak_l);
            let r_frac = to_meter(self.last_telemetry.peak_r);
            let gr = self.last_telemetry.limiter_gr_db;
            for (idx, (lbl, frac)) in [("L", l_frac), ("R", r_frac)].into_iter().enumerate() {
                let cy = inner_meter.top() + 6.0 + idx as f32 * 16.0;
                text_at(
                    ui,
                    ui.painter(),
                    pos2(inner_meter.left(), cy),
                    Align2::LEFT_CENTER,
                    lbl,
                    medium(10.5),
                    TERTIARY,
                    14.0,
                );
                let bar = Rect::from_min_max(
                    pos2(inner_meter.left() + 16.0, cy - 2.5),
                    pos2(inner_meter.right(), cy + 2.5),
                );
                let col = if frac > 0.92 {
                    CORAL
                } else if frac > 0.78 {
                    AMBER
                } else {
                    ACCENT
                };
                level_bar(ui.painter(), bar, frac, col);
            }
            if gr < -0.2 {
                text_at(
                    ui,
                    ui.painter(),
                    pos2(inner_meter.left(), inner_meter.bottom() - 2.0),
                    Align2::LEFT_BOTTOM,
                    format!("Limiter {:.1} dB", gr),
                    body(10.5),
                    AMBER,
                    inner_meter.width(),
                );
            }
        });
    }

    /// Sidebar footer update checker (matching Money Desktop & Playd):
    /// checks `LeoMarlowe/Tuner` releases, downloads & verifies SHA-256 on click, restarts seamlessly.
    fn update_row(&mut self, ui: &mut Ui) {
        let phase = self.updater.phase();
        let version = crate::updater::current_version();
        let (text, color, action, progress): (String, Color32, Option<Icon>, Option<f32>) = match &phase {
            UpdatePhase::Idle => (format!("Tuner {version}"), TERTIARY, Some(Icon::Refresh), None),
            UpdatePhase::Checking { quiet: true } => (format!("Tuner {version}"), TERTIARY, None, None),
            UpdatePhase::Checking { quiet: false } => ("Checking for updates".into(), SECONDARY, None, None),
            UpdatePhase::UpToDate { at } if at.elapsed() < Duration::from_secs(6) => {
                ("Up to date".into(), EMERALD, Some(Icon::Check), None)
            }
            UpdatePhase::UpToDate { .. } => (format!("Tuner {version}"), TERTIARY, Some(Icon::Refresh), None),
            UpdatePhase::Available(offer) => (
                format!("Tuner {} is out", offer.version),
                IVORY,
                Some(Icon::Download),
                None,
            ),
            UpdatePhase::Downloading { offer, percent } => (
                format!("Downloading {}, {percent}%", offer.version),
                SECONDARY,
                None,
                Some(*percent as f32 / 100.0),
            ),
            UpdatePhase::Ready { offer, .. } => (
                format!("Restart for {}", offer.version),
                IVORY,
                Some(Icon::Refresh),
                None,
            ),
            UpdatePhase::Restarting => ("Restarting".into(), SECONDARY, None, None),
            UpdatePhase::Failed { message, .. } => (message.clone(), AMBER, Some(Icon::Refresh), None),
        };

        let (rect, row_resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
        let busy = action.is_none();
        let row_resp = if busy {
            row_resp
        } else {
            row_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        };
        let ready = matches!(phase, UpdatePhase::Ready { .. } | UpdatePhase::Available(_));
        let hovered = row_resp.hovered() && !busy;
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            R_CONTROL,
            if ready || hovered {
                SURFACE2
            } else {
                card_fill()
            },
        );
        if let Some(frac) = progress {
            let bar = Rect::from_min_max(
                pos2(rect.left() + 10.0, rect.bottom() - 5.0),
                pos2(rect.right() - 10.0, rect.bottom() - 2.5),
            );
            level_bar(painter, bar, frac, ACCENT);
        }
        text_at(
            ui,
            painter,
            pos2(rect.left() + 14.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            if ready { medium(12.2) } else { body(12.0) },
            color,
            rect.width() - 52.0,
        );
        if let Some(glyph) = action {
            let btn_center = pos2(rect.right() - 19.0, rect.center().y);
            let filled = matches!(phase, UpdatePhase::Ready { .. });
            painter.circle_filled(
                btn_center,
                12.5,
                if filled {
                    IVORY
                } else if hovered {
                    SURFACE3
                } else {
                    SURFACE2
                },
            );
            let tint = if filled {
                Color32::from_rgb(0x10, 0x10, 0x12)
            } else if ready {
                IVORY
            } else if matches!(glyph, Icon::Check) {
                EMERALD
            } else {
                SECONDARY
            };
            icon(
                painter,
                Rect::from_center_size(btn_center, vec2(12.5, 12.5)),
                glyph,
                tint,
            );
        }
        if row_resp.clicked() && !busy {
            match phase {
                UpdatePhase::Available(_) => self.updater.download_or_open(),
                UpdatePhase::Ready { .. } => self.updater.restart(),
                UpdatePhase::Failed { retry: Some(_), .. } => self.updater.download_or_open(),
                _ => self.updater.check(false),
            }
        }
        if matches!(
            phase,
            UpdatePhase::Checking { .. } | UpdatePhase::Downloading { .. } | UpdatePhase::Restarting
        ) || matches!(phase, UpdatePhase::UpToDate { at } if at.elapsed() < Duration::from_secs(7))
        {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    fn render_sound_page(&mut self, ui: &mut Ui) {
        let subtitle = match self.current_device_info() {
            Some(d) => format!(
                "{} · {:.1} kHz · {} ch · saved separately for this device",
                d.friendly_name,
                d.sample_rate as f32 / 1000.0,
                d.channels
            ),
            None => "Saved separately per audio output device".into(),
        };
        let telemetry = self.last_telemetry;
        let hrirs = self.hrirs.clone();
        let aud_playing = self.audition.is_playing();
        let orbit = self.audition.orbit_angle();
        let mut stage_view = self.stage_view;

        let vol = self.endpoint_volume;
        let dev = self.active_device_mut();
        let ev = show_sound_page(
            ui,
            dev,
            &subtitle,
            vol,
            &telemetry,
            &hrirs,
            &mut stage_view,
            aud_playing,
            orbit,
        );
        self.stage_view = stage_view;
        if ev.changed {
            self.publish_active_device();
            if ev.save_immediately {
                self.save_now();
            }
        }
        if ev.toggle_audition {
            self.toggle_audition();
        }
        if let Some(msg) = ev.toast {
            self.toast(msg);
        }
    }

    fn render_atmos_page(&mut self, ui: &mut Ui) {
        let hrir_path = self.atmos_player.render_config().hrir_path.clone();
        let has_hrir = !hrir_path.is_empty() && std::path::Path::new(&hrir_path).exists();
        let hrir_name = std::path::Path::new(&hrir_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("atmos.wav")
            .to_string();
        let dev_name = self
            .current_device_info()
            .map(|d| d.friendly_name.clone())
            .or_else(|| self.active_device().map(|d| d.display_name.clone()))
            .unwrap_or_else(|| "Default Output".into());

        let actions = show_atmos_page(
            ui,
            &mut self.atmos_ui,
            &self.atmos_player,
            &self.hrirs,
            has_hrir,
            &hrir_name,
            &dev_name,
        );

        for act in actions {
            match act {
                AtmosPageAction::OpenFileDialog => {
                    if let Some(path) = pick_atmos_media_file() {
                        self.open_atmos_file_path(path);
                    }
                }
                AtmosPageAction::OpenSofaDialog => {
                    if let Some(path) = pick_open_text_file(
                        "Load Custom 3D HRTF (.sofa)",
                        "SOFA 3D HRTF (*.sofa)",
                        "*.sofa",
                    ) {
                        let mut cfg = self.atmos_player.render_config().clone();
                        cfg.sofa_path = path.to_string_lossy().to_string();
                        cfg.engine = tuner_core::atmos::scene::AtmosSpatialEngine::CustomSofa;
                        self.atmos_player.update_render_config(cfg);
                        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("SOFA");
                        self.toast(format!("Loaded custom 3D HRTF: {name}"));
                    }
                }
                AtmosPageAction::TogglePlayPause => {
                    self.audition.stop();
                    let ep = self.selected_device_id.clone();
                    let local = self.should_apply_local_dsp();
                    self.atmos_player.toggle_play_pause(ep, local);
                }
                AtmosPageAction::StartDemo(scene) => {
                    self.audition.stop();
                    let ep = self.selected_device_id.clone();
                    let local = self.should_apply_local_dsp();
                    self.atmos_player.start_demo(scene, ep, local);
                }
                AtmosPageAction::SetDemoScene(scene) => {
                    self.atmos_player.set_demo_scene(scene);
                }
                AtmosPageAction::Seek(secs) => {
                    self.atmos_player.seek(secs);
                }
                AtmosPageAction::SwitchTrack(idx) => {
                    self.atmos_player.switch_track(idx);
                }
                AtmosPageAction::UpdateRenderConfig(cfg) => {
                    self.atmos_player.update_render_config(cfg);
                }
                AtmosPageAction::StartExport(format) => {
                    if let Some(probe) = self.atmos_player.probe() {
                        let stem = probe
                            .path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("atmos");
                        let def_name = format!("{stem}_binaural.{}", format.extension());
                        if let Some(out_path) =
                            pick_export_save_path(&def_name, format.extension(), format.label())
                        {
                            let dsp = if self.atmos_player.render_config().apply_device_dsp {
                                self.active_device().map(DspParamsPod::from_device)
                            } else {
                                None
                            };
                            if let Err(err) = self.atmos_player.start_export(out_path, format, dsp) {
                                self.toast(err);
                            }
                        }
                    }
                }
                AtmosPageAction::CancelExport => {
                    self.atmos_player.cancel_export();
                }
                AtmosPageAction::ClearExport => {
                    self.atmos_player.clear_finished_export();
                }
                AtmosPageAction::RevealFile(path) => {
                    let arg = format!("/select,{}", path.display());
                    let _ = std::process::Command::new("explorer").arg(arg).spawn();
                }
            }
        }
    }

    fn render_parametric_page(&mut self, ui: &mut Ui) {
        let mut import_text = std::mem::take(&mut self.import_text);
        let mut show_import = self.show_import;
        let dev = self.active_device_mut();
        let ev = show_parametric_page(ui, dev, &mut import_text, &mut show_import);
        self.import_text = import_text;
        self.show_import = show_import;
        if ev.load_txt_dialog {
            if let Some(path) = pick_open_text_file(
                "Load AutoEQ / Equalizer APO Profile",
                "AutoEQ / Equalizer APO (*.txt)",
                "*.txt",
            ) {
                match std::fs::read_to_string(&path) {
                    Ok(content) => {
                        let (preamp, bands, graphic) = tuner_core::profile::parse_autoeq_text(&content);
                        if bands.is_empty() && graphic.is_none() && preamp.is_none() {
                            self.toast("No valid Preamp, Filter, or GraphicEQ lines in file");
                        } else {
                            let dev = self.active_device_mut();
                            if let Some(p) = preamp {
                                dev.parametric_preamp_db = p;
                            }
                            if !bands.is_empty() {
                                let count = bands.len();
                                dev.parametric_bands = bands;
                                dev.parametric_preset_name = path
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("Imported AutoEQ")
                                    .to_string();
                                dev.parametric_enabled = true;
                                let name = dev.display_name.clone();
                                self.toast(format!("Saved {count} parametric filters for {name}"));
                            } else if let Some(g) = graphic {
                                let prof = dev.active_profile_mut();
                                prof.graphic_bands = g;
                                prof.graphic_eq_enabled = true;
                                self.toast("Loaded GraphicEQ curve from file");
                            }
                            self.publish_active_device();
                            self.save_now();
                        }
                    }
                    Err(err) => self.toast(format!("Could not read file: {err}")),
                }
            }
        }
        if ev.export_txt_dialog {
            if let Some(active) = self.active_device() {
                let txt = tuner_core::profile::format_autoeq_text(
                    active.parametric_preamp_db,
                    &active.parametric_bands,
                );
                let safe_name: String = active
                    .display_name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .take(28)
                    .collect();
                let default_file = format!("{safe_name}_Parametric_EQ.txt");
                if let Some(path) =
                    pick_export_save_path(&default_file, "txt", "Equalizer APO / AutoEQ (*.txt)")
                {
                    match std::fs::write(&path, txt) {
                        Ok(()) => self.toast("Exported Equalizer APO .txt profile"),
                        Err(err) => self.toast(format!("Export failed: {err}")),
                    }
                }
            }
        }
        if ev.changed {
            self.publish_active_device();
            if ev.toast.is_some() {
                self.save_now();
            }
        }
        if let Some(msg) = ev.toast {
            self.toast(msg);
        }
    }

    fn render_devices_page(&mut self, ui: &mut Ui) {
        let setup_busy = self.setup_rx.is_some();
        let actions = show_devices_page(
            ui,
            &self.devices,
            &self.selected_device_id,
            &self.store,
            &self.engine,
            setup_busy,
            &self.audition,
        );
        let ctx = ui.ctx().clone();
        for act in actions {
            match act {
                DevicePageAction::SwitchSystemOutput(id) => {
                    self.switch_system_output(id);
                }
                DevicePageAction::RefreshDevices => {
                    self.refresh_devices();
                    self.toast("Audio devices refreshed");
                }
                DevicePageAction::InstallEngine | DevicePageAction::AttachAllDevices => {
                    self.execute_elevated(
                        &ctx,
                        &["--install-engine"],
                        "Tuner audio engine enabled on all outputs",
                    );
                }
                DevicePageAction::CopyActiveProfileTo(target_id) => {
                    if let Some(src) = self.active_device().cloned() {
                        let slot = src.active_slot;
                        let prof = src.active_profile().clone();
                        let target_name = self
                            .devices
                            .iter()
                            .find(|d| d.endpoint_id == target_id)
                            .map(|d| d.friendly_name.clone())
                            .unwrap_or_else(|| "Device".into());
                        let dst = self.store.ensure_device(&target_id, &target_name);
                        dst.active_slot = slot;
                        dst.profiles[slot as usize] = prof;
                        self.publish_all_devices_to_ipc();
                        self.save_now();
                        self.toast(format!("Copied {} profile to {target_name}", slot.title()));
                    }
                }
                DevicePageAction::ToggleAudition => self.toggle_audition(),
                DevicePageAction::SetAuditionSignal(sig) => {
                    self.audition.set_signal(sig);
                    if !self.audition.is_playing() {
                        self.toggle_audition();
                    }
                }
            }
        }
    }

    fn render_settings_page(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let actions = show_settings_page(
            ui,
            &mut self.store,
            &self.engine,
            &mut self.field,
            self.autostart_actual,
        );
        for act in actions {
            match act {
                SettingsAction::ToggleAutostart(on) => match set_autostart(on) {
                    Ok(()) => {
                        self.autostart_actual = is_autostart_enabled();
                    }
                    Err(err) => self.toast(format!("Startup update failed: {err}")),
                },
                SettingsAction::ToggleHotkeys(on) => {
                    self.save_now();
                    self.toast(if on {
                        "Global shortcuts enabled (Ctrl+Alt+T / Ctrl+Alt+P)"
                    } else {
                        "Global shortcuts disabled"
                    });
                }
                SettingsAction::ExportConfig => {
                    if let Some(path) =
                        pick_export_save_path("tuner_profiles.json", "json", "Tuner Backup (*.json)")
                    {
                        match self.store.save(&path) {
                            Ok(()) => self.toast("Exported all device profiles to JSON"),
                            Err(err) => self.toast(format!("Export failed: {err}")),
                        }
                    }
                }
                SettingsAction::ImportConfig => {
                    if let Some(path) = pick_open_text_file(
                        "Import Tuner Profiles Backup",
                        "Tuner Backup (*.json)",
                        "*.json",
                    ) {
                        match std::fs::read_to_string(&path)
                            .map_err(|e| format!("{e}"))
                            .and_then(|s| serde_json::from_str::<TunerStore>(&s).map_err(|e| format!("{e}")))
                        {
                            Ok(imported) => {
                                for (k, v) in imported.devices {
                                    self.store.devices.insert(k, v);
                                }
                                self.publish_all_devices_to_ipc();
                                self.save_now();
                                self.toast("Imported saved device profiles");
                            }
                            Err(err) => self.toast(format!("Invalid backup JSON: {err}")),
                        }
                    }
                }
                SettingsAction::InstallEngine => {
                    self.execute_elevated(
                        &ctx,
                        &["--install-engine"],
                        "Tuner audio engine enabled on all outputs",
                    );
                }
                SettingsAction::UninstallEngine => {
                    self.execute_elevated(
                        &ctx,
                        &["--uninstall-engine"],
                        "Audio engine removed and devices restored",
                    );
                }
                SettingsAction::SaveStore => self.save_now(),
                SettingsAction::OpenDataFolder => {
                    if let Some(dir) = self.config_path.parent() {
                        let _ = std::process::Command::new("explorer").arg(dir).spawn();
                    }
                }
            }
        }
    }

    fn toast_overlay(&mut self, ctx: &egui::Context) {
        let Some((msg, started)) = &self.toast else {
            return;
        };
        let elapsed = started.elapsed().as_secs_f32();
        if elapsed > 3.0 {
            self.toast = None;
            return;
        }
        let fade = (elapsed / 0.16).min(1.0).min((3.0 - elapsed) / 0.35).clamp(0.0, 1.0);
        let text = msg.clone();
        egui::Area::new(egui::Id::new("tuner-toast"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0 - 8.0 * fade))
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_opacity(fade);
                Frame::none()
                    .fill(SURFACE3)
                    .rounding(Rounding::same(22.0))
                    .inner_margin(Margin::symmetric(20.0, 11.0))
                    .shadow(eframe::epaint::Shadow {
                        offset: vec2(0.0, 8.0),
                        blur: 28.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(170),
                    })
                    .show(ui, |ui| {
                        ui.label(RichText::new(text).font(medium(13.2)).color(IVORY));
                    });
            });
        ctx.request_repaint();
    }
}

// MARK: - Frameless Rounded Shell & Custom Title Bar (faithful to Money & Playd)

fn window_frame(ctx: &egui::Context) -> Option<egui::ResizeDirection> {
    use egui::ResizeDirection::*;
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    let radius = if maximized { 0.0 } else { WINDOW_RADIUS };
    painter.rect_filled(screen, radius, CANVAS);
    if maximized {
        return None;
    }
    let pos = ctx.input(|i| i.pointer.hover_pos())?;
    let (left, right) = (
        pos.x - screen.left() < RESIZE_EDGE,
        screen.right() - pos.x < RESIZE_EDGE,
    );
    let (top, bottom) = (
        pos.y - screen.top() < RESIZE_EDGE,
        screen.bottom() - pos.y < RESIZE_EDGE,
    );
    let direction = match (left, right, top, bottom) {
        (true, _, true, _) => NorthWest,
        (_, true, true, _) => NorthEast,
        (true, _, _, true) => SouthWest,
        (_, true, _, true) => SouthEast,
        (true, _, _, _) => West,
        (_, true, _, _) => East,
        (_, _, true, _) => North,
        (_, _, _, true) => South,
        _ => return None,
    };
    ctx.set_cursor_icon(match direction {
        North | South => egui::CursorIcon::ResizeVertical,
        East | West => egui::CursorIcon::ResizeHorizontal,
        NorthWest | SouthEast => egui::CursorIcon::ResizeNwSe,
        NorthEast | SouthWest => egui::CursorIcon::ResizeNeSw,
    });
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
    }
    Some(direction)
}

fn title_bar(ui: &mut Ui, resizing: bool) -> bool {
    let mut close_clicked = false;
    let rect = ui.max_rect();
    let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
    let drag = ui.interact(rect, egui::Id::new("tuner-title-drag"), Sense::click_and_drag());
    if drag.double_clicked() {
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started_by(egui::PointerButton::Primary) && !resizing {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }

    // Integrated brand mark + wordmark in the top-left chrome (aligned to 16px sidebar edge & window controls)
    let cy = rect.center().y + 2.0;
    let mark = Rect::from_min_size(pos2(rect.left() + 16.0, cy - 13.0), vec2(26.0, 26.0));
    brand_mark(ui.painter(), mark);
    text_at(
        ui,
        ui.painter(),
        pos2(mark.right() + 9.0, cy),
        Align2::LEFT_CENTER,
        "Tuner",
        display(16.5),
        IVORY,
        140.0,
    );

    let size = 28.0;
    let gap = 8.0;
    let y = cy;
    let mut x = rect.right() - 14.0 - size * 0.5;
    for control in ["close", "maximize", "minimize"] {
        let btn = Rect::from_center_size(pos2(x, y), vec2(size, size));
        let resp = ui
            .interact(btn, egui::Id::new(("win-ctrl", control)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let hovered = resp.hovered();
        let painter = ui.painter();
        let close = control == "close";
        if hovered {
            painter.circle_filled(btn.center(), size * 0.5, if close { CORAL } else { SURFACE3 });
        }
        let ink = Stroke::new(
            1.3_f32,
            if hovered && close {
                Color32::WHITE
            } else if hovered {
                IVORY
            } else {
                SECONDARY
            },
        );
        let c = btn.center();
        let s = 4.3;
        match control {
            "close" => {
                painter.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], ink);
                painter.line_segment([pos2(c.x + s, c.y - s), pos2(c.x - s, c.y + s)], ink);
            }
            "maximize" if maximized => {
                painter.rect_stroke(Rect::from_center_size(pos2(c.x - 1.5, c.y + 1.5), vec2(7.5, 7.5)), 2.0, ink);
                painter.line_segment([pos2(c.x - 1.0, c.y - 4.5), pos2(c.x + 4.5, c.y - 4.5)], ink);
                painter.line_segment([pos2(c.x + 4.5, c.y - 4.5), pos2(c.x + 4.5, c.y + 1.0)], ink);
            }
            "maximize" => {
                painter.rect_stroke(Rect::from_center_size(c, vec2(8.8, 8.8)), 2.5, ink);
            }
            _ => {
                painter.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], ink);
            }
        }
        if resp.clicked() {
            match control {
                "close" => close_clicked = true,
                "maximize" => ui
                    .ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized)),
                _ => ui
                    .ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
            }
        }
        x -= size + gap;
    }
    close_clicked
}

fn centered(ui: &mut Ui, max: f32, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    if width <= max {
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui);
        });
        return;
    }
    ui.horizontal_top(|ui| {
        ui.add_space((width - max) * 0.5 - ui.spacing().item_spacing.x);
        ui.vertical(|ui| {
            ui.set_width(max);
            add(ui);
        });
    });
}
