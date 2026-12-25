//! Dolby Access-equivalent profile model, per-device persistence store, AutoEQ / Equalizer APO parser,
//! and HeSuVi HRIR discovery.

use crate::dsp::biquad::FilterKind;
use crate::GRAPHIC_EQ_FREQS;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAX_PARAMETRIC_BANDS: usize = 16;

/// Built-in spatial model sentinels stored in `AudioProfile::hrir_path`.
/// Empty string `""` defaults directly to the baked studio-measured Neumann KU100 HRIR!
pub const HRIR_KU100_SENTINEL: &str = "__ku100__";
pub const HRIR_KEMAR_SENTINEL: &str = "__kemar__";
pub const HRIR_ANALYTIC_SENTINEL: &str = "__analytic__";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ProfileSlot {
    Game = 0,
    Movie = 1,
    Music = 2,
    Voice = 3,
    Custom1 = 4,
    Custom2 = 5,
    Custom3 = 6,
}

impl ProfileSlot {
    pub const ALL: [ProfileSlot; 7] = [
        ProfileSlot::Game,
        ProfileSlot::Movie,
        ProfileSlot::Music,
        ProfileSlot::Voice,
        ProfileSlot::Custom1,
        ProfileSlot::Custom2,
        ProfileSlot::Custom3,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Game,
            1 => Self::Movie,
            2 => Self::Music,
            3 => Self::Voice,
            4 => Self::Custom1,
            5 => Self::Custom2,
            6 => Self::Custom3,
            _ => Self::Game,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Game => "Game",
            Self::Movie => "Movie",
            Self::Music => "Music",
            Self::Voice => "Voice",
            Self::Custom1 => "Custom 1",
            Self::Custom2 => "Custom 2",
            Self::Custom3 => "Custom 3",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Game => "Positional cues and crisp footstep detail",
            Self::Movie => "Wide cinema dome with clear dialogue",
            Self::Music => "Clean, balanced timbre and natural stereo stage",
            Self::Voice => "Focused speech presence with consistent loudness",
            Self::Custom1 | Self::Custom2 | Self::Custom3 => "Manual 10-band equalizer and spatial chain",
        }
    }

    pub fn is_custom(self) -> bool {
        matches!(self, Self::Custom1 | Self::Custom2 | Self::Custom3)
    }

    pub fn supports_performance_mode(self) -> bool {
        self == Self::Game
    }

    pub fn supports_intelligent_eq(self) -> bool {
        !self.is_custom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum IntelligentEqMode {
    Off = 0,
    Balanced = 1,
    Warm = 2,
    Detailed = 3,
}

impl IntelligentEqMode {
    pub const ALL: [IntelligentEqMode; 4] = [
        IntelligentEqMode::Off,
        IntelligentEqMode::Balanced,
        IntelligentEqMode::Warm,
        IntelligentEqMode::Detailed,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Balanced,
            2 => Self::Warm,
            3 => Self::Detailed,
            _ => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Balanced => "Balanced",
            Self::Warm => "Warm",
            Self::Detailed => "Detailed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParametricBand {
    pub enabled: bool,
    pub kind: FilterKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for ParametricBand {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: FilterKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 1.41,
        }
    }
}

fn default_small_speaker_amount() -> f32 {
    0.85
}

fn default_loudness_amount() -> f32 {
    0.65
}

fn default_crossfeed_amount() -> f32 {
    0.35
}

/// Complete settings for a single Dolby Access / Equalizer profile slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioProfile {
    pub name: String,
    pub performance_mode: bool,
    pub intelligent_eq: IntelligentEqMode,
    /// 10-band graphic EQ gains in dB (`-12.0..=12.0`), centered at `GRAPHIC_EQ_FREQS`.
    pub graphic_bands: [f32; 10],
    pub graphic_eq_enabled: bool,
    pub surround_virtualizer: bool,
    /// 0.0..=1.0
    pub surround_intensity: f32,
    /// 0.0..=1.0 (0 = dry Performance Mode, 0.55 = Cinema dome)
    pub surround_room_size: f32,
    /// Spatial model selector (`""` / `"__ku100__"` = Baked Neumann KU100, `"__kemar__"` = Baked KEMAR,
    /// `"__analytic__"` = Zero-latency Analytic HRTF, or custom 14-channel HeSuVi `.wav` path).
    pub hrir_path: String,
    /// Natural Meier/Bauer acoustic headphone crossfeed for stereo music (when Surround Virtualizer is off).
    #[serde(default)]
    pub crossfeed_enabled: bool,
    /// 0.0..=1.0 crossfeed strength.
    #[serde(default = "default_crossfeed_amount")]
    pub crossfeed_amount: f32,
    /// Psychoacoustic boost for cheap/compact PC speakers (excursion guard + virtual harmonic bass + box de-mud + stereo widener).
    #[serde(default)]
    pub small_speaker_boost: bool,
    /// 0.0..=1.0 enhancement strength for Small Speaker Boost.
    #[serde(default = "default_small_speaker_amount")]
    pub small_speaker_amount: f32,
    /// ISO 226 Fletcher-Munson equal-loudness compensation adapting automatically to live Windows volume.
    #[serde(default)]
    pub loudness_compensation: bool,
    /// 0.0..=1.0 loudness compensation depth.
    #[serde(default = "default_loudness_amount")]
    pub loudness_amount: f32,
    pub volume_leveler: bool,
    /// 0.0..=1.0
    pub volume_leveler_amount: f32,
    pub dialogue_enhancer: bool,
    /// 0.0..=1.0
    pub dialogue_amount: f32,
    /// Additional pro equalizer controls
    pub preamp_db: f32,
    /// -1.0 (full left) .. 0.0 (center) .. +1.0 (full right)
    pub balance: f32,
    pub bass_boost_db: f32,
    pub clarity_amount: f32,
    pub limiter_enabled: bool,
    /// Legacy per-profile fields retained with `#[serde(default)]` for seamless migration
    /// to device-level `DeviceConfig::parametric_*`.
    #[serde(default)]
    pub parametric_enabled: bool,
    #[serde(default)]
    pub parametric_bands: Vec<ParametricBand>,
}

impl AudioProfile {
    pub fn factory(slot: ProfileSlot) -> Self {
        let mut base = Self {
            name: slot.title().to_string(),
            performance_mode: false,
            intelligent_eq: IntelligentEqMode::Balanced,
            graphic_bands: [0.0; 10],
            graphic_eq_enabled: true,
            surround_virtualizer: true,
            surround_intensity: 0.72,
            surround_room_size: 0.30,
            hrir_path: String::new(),
            crossfeed_enabled: false,
            crossfeed_amount: 0.35,
            small_speaker_boost: false,
            small_speaker_amount: 0.85,
            loudness_compensation: false,
            loudness_amount: 0.65,
            volume_leveler: false,
            volume_leveler_amount: 0.45,
            dialogue_enhancer: false,
            dialogue_amount: 0.45,
            preamp_db: 0.0,
            balance: 0.0,
            bass_boost_db: 0.0,
            clarity_amount: 0.0,
            limiter_enabled: true,
            parametric_enabled: false,
            parametric_bands: Vec::new(),
        };

        match slot {
            ProfileSlot::Game => {
                // Dolby Access Game default: Performance Mode ON (tight positional HRTF, minimal room reverb, crisp footsteps)
                base.performance_mode = true;
                base.intelligent_eq = IntelligentEqMode::Detailed;
                base.surround_virtualizer = true;
                base.surround_intensity = 0.80;
                base.surround_room_size = 0.06;
                base.volume_leveler = false;
                base.volume_leveler_amount = 0.30;
                base.dialogue_enhancer = false;
                base.dialogue_amount = 0.25;
                base.graphic_bands = [-1.0, 0.0, 0.5, 0.0, 0.0, 1.0, 2.0, 2.5, 1.5, 1.0];
            }
            ProfileSlot::Movie => {
                // Dolby Access Movie: wide cinema surround + moderate room acoustics + warm sub-bass + dialogue clarity
                base.intelligent_eq = IntelligentEqMode::Balanced;
                base.surround_virtualizer = true;
                base.surround_intensity = 0.85;
                base.surround_room_size = 0.52;
                base.volume_leveler = true;
                base.volume_leveler_amount = 0.45;
                base.dialogue_enhancer = true;
                base.dialogue_amount = 0.50;
                base.graphic_bands = [2.5, 2.0, 0.5, -0.5, 0.0, 0.5, 1.5, 1.5, 2.0, 1.5];
            }
            ProfileSlot::Music => {
                // Dolby Access Music: faithful audiophile timbre + natural nearfield studio-monitor crossfeed
                base.intelligent_eq = IntelligentEqMode::Detailed;
                base.surround_virtualizer = false;
                base.surround_intensity = 0.35;
                base.surround_room_size = 0.14;
                base.crossfeed_enabled = true;
                base.crossfeed_amount = 0.35;
                base.volume_leveler = false;
                base.volume_leveler_amount = 0.25;
                base.dialogue_enhancer = false;
                base.dialogue_amount = 0.0;
                base.graphic_bands = [1.5, 1.0, 0.0, -0.5, 0.0, 0.0, 0.5, 1.0, 1.5, 1.0];
            }
            ProfileSlot::Voice => {
                // Dolby Access Voice: crisp podcast/call clarity, strong volume leveler, surround OFF
                base.intelligent_eq = IntelligentEqMode::Off;
                base.surround_virtualizer = false;
                base.surround_intensity = 0.0;
                base.surround_room_size = 0.0;
                base.volume_leveler = true;
                base.volume_leveler_amount = 0.72;
                base.dialogue_enhancer = true;
                base.dialogue_amount = 0.75;
                base.graphic_bands = [-6.0, -4.0, -1.5, 0.5, 1.5, 2.5, 3.5, 2.5, 0.5, -1.0];
            }
            ProfileSlot::Custom1 | ProfileSlot::Custom2 | ProfileSlot::Custom3 => {
                base.intelligent_eq = IntelligentEqMode::Off;
                base.surround_virtualizer = false;
                base.surround_intensity = 0.65;
                base.surround_room_size = 0.28;
                base.volume_leveler = false;
                base.volume_leveler_amount = 0.45;
                base.dialogue_enhancer = false;
                base.dialogue_amount = 0.35;
                base.graphic_bands = [0.0; 10];
            }
        }
        base
    }

    /// Maximize sound quality for cheap generic ~$10 mini PC desktop speakers:
    /// engages psychoacoustic virtual bass + 85 Hz excursion protection + hollow-box de-mud +
    /// missing-tweeter sparkle + bass-safe stereo widening, disables headphone HRTF, and sets
    /// smart loudness & true-peak headroom so tiny 2W amps never clip.
    pub fn apply_budget_speaker_preset(&mut self, slot: ProfileSlot) {
        self.performance_mode = false;
        self.intelligent_eq = if slot.supports_intelligent_eq() {
            IntelligentEqMode::Balanced
        } else {
            IntelligentEqMode::Off
        };
        self.graphic_bands = [0.0; 10];
        self.graphic_eq_enabled = true;
        self.surround_virtualizer = false;
        self.crossfeed_enabled = false;
        self.small_speaker_boost = true;
        self.small_speaker_amount = 0.85;
        self.volume_leveler = true;
        self.volume_leveler_amount = 0.48;
        self.dialogue_enhancer = true;
        self.dialogue_amount = 0.25;
        self.preamp_db = -1.5;
        self.bass_boost_db = 0.0;
        self.clarity_amount = 0.25;
        self.limiter_enabled = true;
    }

    pub fn effective_ieq_curve(mode: IntelligentEqMode, slot: ProfileSlot, performance_mode: bool) -> [f32; 10] {
        if slot == ProfileSlot::Game && performance_mode {
            // Dolby Performance Mode: tight low-end, crisp upper-mid footsteps & spatial directionality
            return [-1.5, -0.5, 0.0, -0.5, 0.5, 1.2, 2.4, 3.0, 2.0, 1.2];
        }
        match mode {
            IntelligentEqMode::Off => [0.0; 10],
            IntelligentEqMode::Balanced => [1.2, 0.8, 0.2, 0.0, 0.0, 0.3, 0.8, 1.0, 0.8, 0.6],
            IntelligentEqMode::Warm => [2.6, 2.2, 1.2, 0.5, 0.2, -0.3, -0.6, -0.8, -1.0, -1.2],
            IntelligentEqMode::Detailed => [0.6, 0.2, -0.4, -0.5, 0.2, 0.8, 1.8, 2.4, 2.8, 2.2],
        }
    }
}

/// Complete saved audio state for ONE physical Windows audio device (stored independently per device!).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceConfig {
    pub endpoint_id: String,
    pub display_name: String,
    pub enabled: bool,
    pub active_slot: ProfileSlot,
    pub profiles: [AudioProfile; 7],
    /// Remember if this device has a preferred automatic HeSuVi HRIR (e.g. atmos.wav / atmos-.wav).
    #[serde(default)]
    pub auto_hrir_cinema: String,
    #[serde(default)]
    pub auto_hrir_performance: String,
    /// Per-device Parametric EQ hardware calibration (e.g. Soundcore Space Q45 AutoEQ).
    /// Saved independently per physical device and applied across all 7 profiles on this device.
    #[serde(default)]
    pub parametric_enabled: bool,
    #[serde(default)]
    pub parametric_preamp_db: f32,
    #[serde(default)]
    pub parametric_preset_name: String,
    #[serde(default)]
    pub parametric_bands: Vec<ParametricBand>,
}

impl DeviceConfig {
    pub fn new(endpoint_id: impl Into<String>, display_name: impl Into<String>) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            display_name: display_name.into(),
            enabled: true,
            active_slot: ProfileSlot::Game,
            profiles: [
                AudioProfile::factory(ProfileSlot::Game),
                AudioProfile::factory(ProfileSlot::Movie),
                AudioProfile::factory(ProfileSlot::Music),
                AudioProfile::factory(ProfileSlot::Voice),
                AudioProfile::factory(ProfileSlot::Custom1),
                AudioProfile::factory(ProfileSlot::Custom2),
                AudioProfile::factory(ProfileSlot::Custom3),
            ],
            auto_hrir_cinema: String::new(),
            auto_hrir_performance: String::new(),
            parametric_enabled: false,
            parametric_preamp_db: 0.0,
            parametric_preset_name: String::new(),
            parametric_bands: Vec::new(),
        }
    }

    /// Promote any legacy per-profile parametric bands from older configs up to device level once,
    /// and infer the preset name if bands match a built-in target.
    pub fn migrate_legacy_parametric(&mut self) {
        if self.parametric_bands.is_empty() {
            let active_idx = self.active_slot as usize;
            let pick_idx = if !self.profiles[active_idx].parametric_bands.is_empty() {
                Some(active_idx)
            } else {
                self.profiles
                    .iter()
                    .position(|p| !p.parametric_bands.is_empty())
            };
            if let Some(idx) = pick_idx {
                self.parametric_enabled = self.profiles[idx].parametric_enabled;
                self.parametric_bands = std::mem::take(&mut self.profiles[idx].parametric_bands);
                if self.profiles[idx].preamp_db < -0.5 {
                    self.parametric_preamp_db = self.profiles[idx].preamp_db;
                    self.profiles[idx].preamp_db = 0.0;
                }
                for p in &mut self.profiles {
                    p.parametric_enabled = false;
                    p.parametric_bands.clear();
                }
            }
        }
        if self.parametric_preset_name.is_empty() && !self.parametric_bands.is_empty() {
            for preset in HEADPHONE_PRESETS {
                let (_, bands, _) = parse_autoeq_text(preset.autoeq_txt);
                if bands == self.parametric_bands {
                    self.parametric_preset_name = preset.name.to_string();
                    break;
                }
            }
        }
    }

    pub fn active_profile(&self) -> &AudioProfile {
        &self.profiles[self.active_slot as usize]
    }

    pub fn active_profile_mut(&mut self) -> &mut AudioProfile {
        &mut self.profiles[self.active_slot as usize]
    }

    pub fn reset_active_profile(&mut self) {
        let slot = self.active_slot;
        self.profiles[slot as usize] = AudioProfile::factory(slot);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppearanceSettings {
    pub nyx: bool,
    pub preset: String,
    pub visibility: f32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            nyx: false,
            preset: "nyx".into(),
            visibility: 0.72,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Top-level persisted application configuration (per-device profiles + app settings).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TunerStore {
    pub version: u32,
    pub start_with_windows: bool,
    pub minimize_to_tray: bool,
    pub follow_default_device: bool,
    #[serde(default = "default_true")]
    pub global_hotkeys: bool,
    pub appearance: AppearanceSettings,
    pub last_selected_device_id: String,
    /// Per-device saved configurations keyed by normalized Windows MMDevice Endpoint ID.
    pub devices: BTreeMap<String, DeviceConfig>,
}

impl Default for TunerStore {
    fn default() -> Self {
        Self {
            version: 1,
            start_with_windows: true,
            minimize_to_tray: true,
            follow_default_device: true,
            global_hotkeys: true,
            appearance: AppearanceSettings::default(),
            last_selected_device_id: String::new(),
            devices: BTreeMap::new(),
        }
    }
}

impl TunerStore {
    /// Normalize a Windows MMDevice endpoint ID for case-insensitive map storage.
    pub fn normalize_device_key(endpoint_id: &str) -> String {
        endpoint_id.trim().to_ascii_lowercase()
    }

    /// Parse `config.json` with Windows sharing-violation retries and `.bak` recovery.
    /// Returns `Ok(None)` only if neither the primary file nor backup exists yet (first run),
    /// and `Err(...)` on transient I/O or parse errors so live reloads NEVER wipe saved profiles to `Game`.
    pub fn try_load(path: &Path) -> anyhow::Result<Option<Self>> {
        let bak = path.with_extension("json.bak");
        if !path.exists() && !bak.exists() {
            return Ok(None);
        }

        let read_with_retry = |p: &Path| -> std::io::Result<String> {
            let mut last_err = None;
            for attempt in 0..8 {
                match std::fs::read_to_string(p) {
                    Ok(s) => return Ok(s),
                    Err(e) => {
                        last_err = Some(e);
                        if attempt < 7 {
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::Other, "failed to read config")
            }))
        };

        let parsed = if path.exists() {
            match read_with_retry(path)
                .map_err(anyhow::Error::from)
                .and_then(|text| serde_json::from_str::<Self>(&text).map_err(anyhow::Error::from))
            {
                Ok(store) => Ok(store),
                Err(primary_err) => {
                    if bak.exists() {
                        read_with_retry(&bak)
                            .map_err(anyhow::Error::from)
                            .and_then(|text| {
                                serde_json::from_str::<Self>(&text).map_err(anyhow::Error::from)
                            })
                            .or(Err(primary_err))
                    } else {
                        Err(primary_err)
                    }
                }
            }
        } else {
            read_with_retry(&bak)
                .map_err(anyhow::Error::from)
                .and_then(|text| serde_json::from_str::<Self>(&text).map_err(anyhow::Error::from))
        };

        let mut store = parsed?;
        store.normalize_loaded();
        Ok(Some(store))
    }

    fn normalize_loaded(&mut self) {
        let mut normalized = BTreeMap::new();
        for (raw_key, mut dev) in std::mem::take(&mut self.devices) {
            dev.migrate_legacy_parametric();
            let key = Self::normalize_device_key(if dev.endpoint_id.is_empty() {
                &raw_key
            } else {
                &dev.endpoint_id
            });
            dev.endpoint_id = key.clone();
            normalized.insert(key, dev);
        }
        self.devices = normalized;
        if !self.last_selected_device_id.is_empty() {
            self.last_selected_device_id =
                Self::normalize_device_key(&self.last_selected_device_id);
        }
    }

    pub fn load(path: &Path) -> Self {
        match Self::try_load(path) {
            Ok(Some(store)) => store,
            Ok(None) | Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let pid = std::process::id();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.{pid}.{seq}.tmp"));
        std::fs::write(&tmp, &json)?;

        // Retry atomic replace on Windows in case the background tray daemon momentarily has config.json open.
        let mut last_err = None;
        for attempt in 0..10 {
            match std::fs::rename(&tmp, path) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 9 {
                        std::thread::sleep(std::time::Duration::from_millis(18));
                    }
                }
            }
        }
        if let Some(err) = last_err {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }

        // Maintain a rolling backup so power cuts or transient crashes can never wipe saved profiles.
        let bak = path.with_extension("json.bak");
        let _ = std::fs::write(&bak, &json);
        Ok(())
    }

    pub fn get_device(&self, endpoint_id: &str) -> Option<&DeviceConfig> {
        let key = Self::normalize_device_key(endpoint_id);
        self.devices
            .get(&key)
            .or_else(|| self.devices.get(endpoint_id))
            .or_else(|| {
                self.devices
                    .values()
                    .find(|d| d.endpoint_id.eq_ignore_ascii_case(endpoint_id))
            })
    }

    pub fn get_device_mut(&mut self, endpoint_id: &str) -> Option<&mut DeviceConfig> {
        let key = Self::normalize_device_key(endpoint_id);
        if self.devices.contains_key(&key) {
            return self.devices.get_mut(&key);
        }
        let found_key = self
            .devices
            .keys()
            .find(|k| k.eq_ignore_ascii_case(endpoint_id))
            .cloned();
        found_key.and_then(|k| self.devices.get_mut(&k))
    }

    pub fn ensure_device(&mut self, endpoint_id: &str, display_name: &str) -> &mut DeviceConfig {
        let key = Self::normalize_device_key(endpoint_id);
        // Migrate any legacy mixed-case key in place
        if !self.devices.contains_key(&key) {
            if let Some(legacy_key) = self
                .devices
                .keys()
                .find(|k| k.eq_ignore_ascii_case(&key))
                .cloned()
            {
                if let Some(mut dev) = self.devices.remove(&legacy_key) {
                    dev.endpoint_id = key.clone();
                    self.devices.insert(key.clone(), dev);
                }
            }
        }

        // If Windows re-enumerated an existing physical headset/speaker under a new GUID,
        // inherit its previously saved profile & parametric calibration by friendly name instead of resetting to Game!
        let is_specific_name = display_name.len() >= 10
            && display_name.contains('(')
            && !display_name.eq_ignore_ascii_case("Default Output");
        if !self.devices.contains_key(&key) && is_specific_name {
            if let Some(prev) = self
                .devices
                .values()
                .find(|d| d.display_name.eq_ignore_ascii_case(display_name))
                .cloned()
            {
                let mut cloned = prev;
                cloned.endpoint_id = key.clone();
                cloned.display_name = display_name.to_string();
                self.devices.insert(key.clone(), cloned);
            }
        }

        let entry = self
            .devices
            .entry(key.clone())
            .or_insert_with(|| DeviceConfig::new(key, display_name));
        if !display_name.is_empty() && entry.display_name != display_name {
            entry.display_name = display_name.to_string();
        }
        entry
    }
}

/// Discovered HRIR `.wav` impulse response (e.g. from HeSuVi or Tuner's `hrir/` folder).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HrirEntry {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub is_dry: bool,
}

/// Discover available 14-channel HeSuVi-compatible `.wav` HRIR files on this Windows machine.
pub fn discover_hrirs(extra_dirs: &[PathBuf]) -> Vec<HrirEntry> {
    let mut dirs: Vec<PathBuf> = extra_dirs.to_vec();
    let hesuvi = PathBuf::from(r"C:\Program Files\EqualizerAPO\config\HeSuVi\hrir");
    if hesuvi.is_dir() {
        dirs.push(hesuvi.clone());
        let more = hesuvi.join("more");
        if more.is_dir() {
            dirs.push(more);
        }
    }

    let mut descriptions: BTreeMap<String, String> = BTreeMap::new();
    for dir in &dirs {
        let csv = dir.join("info.csv");
        if let Ok(text) = std::fs::read_to_string(csv) {
            for line in text.lines() {
                if let Some((stem, desc)) = line.split_once(';') {
                    descriptions.insert(
                        stem.trim().to_ascii_lowercase(),
                        desc.trim().replace("/n", " "),
                    );
                }
            }
        }
    }

    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("wav")) != Some(true) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let key = stem.to_ascii_lowercase();
            if key == "none" || !seen.insert(key.clone()) {
                continue;
            }
            let desc = descriptions
                .get(&key)
                .cloned()
                .unwrap_or_else(|| format!("Custom 14-channel HRIR ({stem})"));
            let is_dry = key.ends_with('-');
            found.push(HrirEntry {
                name: stem.to_string(),
                description: desc,
                path,
                is_dry,
            });
        }
    }

    // Put Dolby Atmos HRIRs first if present, then alphabetical.
    found.sort_by(|a, b| {
        let rank = |name: &str| -> u8 {
            match name.to_ascii_lowercase().as_str() {
                "atmos" => 0,
                "atmos-" => 1,
                "dht" => 2,
                "dht-" => 3,
                "dh+" => 4,
                "dtshx" => 5,
                "sonic" => 6,
                _ => 50,
            }
        };
        rank(&a.name).cmp(&rank(&b.name)).then(a.name.cmp(&b.name))
    });
    found
}

/// Parse AutoEQ / Equalizer APO ParametricEQ `.txt` files:
/// ```text
/// Preamp: -5.4 dB
/// Filter 1: ON PK Fc 105 Hz Gain 3.4 dB Q 0.70
/// Filter 2: ON LSC Fc 105 Hz Gain 2.1 dB Q 0.71
/// ```
/// Also supports `GraphicEQ:` lines (maps nearest frequencies onto the 10 graphic bands).
pub fn parse_autoeq_text(text: &str) -> (Option<f32>, Vec<ParametricBand>, Option<[f32; 10]>) {
    let mut preamp: Option<f32> = None;
    let mut bands: Vec<ParametricBand> = Vec::new();
    let mut graphic: Option<[f32; 10]> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("preamp:") {
            let val_part = line[7..].trim();
            if let Some(num) = val_part.split_whitespace().next().and_then(|s| s.parse::<f32>().ok()) {
                preamp = Some(num.clamp(-20.0, 12.0));
            }
            continue;
        }
        if lower.starts_with("graphiceq:") {
            let pairs: Vec<(f32, f32)> = line[10..]
                .split(';')
                .filter_map(|chunk| {
                    let mut it = chunk.split_whitespace();
                    let f = it.next()?.parse::<f32>().ok()?;
                    let g = it.next()?.parse::<f32>().ok()?;
                    Some((f, g))
                })
                .collect();
            if !pairs.is_empty() {
                let mut g10 = [0.0_f32; 10];
                for (i, &target_f) in GRAPHIC_EQ_FREQS.iter().enumerate() {
                    if let Some(&(_, gain)) = pairs.iter().min_by(|a, b| {
                        (a.0.ln() - target_f.ln())
                            .abs()
                            .partial_cmp(&(b.0.ln() - target_f.ln()).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    }) {
                        g10[i] = gain.clamp(-12.0, 12.0);
                    }
                }
                graphic = Some(g10);
            }
            continue;
        }
        if lower.starts_with("filter") {
            let Some((_, rest)) = line.split_once(':') else {
                continue;
            };
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            if tokens.len() < 4 {
                continue;
            }
            let enabled = !tokens[0].eq_ignore_ascii_case("OFF");
            let mut idx = if tokens[0].eq_ignore_ascii_case("ON") || tokens[0].eq_ignore_ascii_case("OFF") {
                1
            } else {
                0
            };
            if idx >= tokens.len() {
                continue;
            }
            let kind = match tokens[idx].to_ascii_uppercase().as_str() {
                "PK" | "PEQ" => FilterKind::Peaking,
                "LS" | "LSC" => FilterKind::LowShelf,
                "HS" | "HSC" => FilterKind::HighShelf,
                "LP" | "LPQ" => FilterKind::LowPass,
                "HP" | "HPQ" => FilterKind::HighPass,
                "NO" => FilterKind::Notch,
                _ => continue,
            };
            idx += 1;

            let mut freq = 1000.0_f32;
            let mut gain = 0.0_f32;
            let mut q = 1.41_f32;

            while idx < tokens.len() {
                match tokens[idx].to_ascii_uppercase().as_str() {
                    "FC" if idx + 1 < tokens.len() => {
                        if let Ok(v) = tokens[idx + 1].parse::<f32>() {
                            freq = v.clamp(16.0, 22000.0);
                        }
                        idx += 2;
                    }
                    "GAIN" if idx + 1 < tokens.len() => {
                        if let Ok(v) = tokens[idx + 1].parse::<f32>() {
                            gain = v.clamp(-24.0, 24.0);
                        }
                        idx += 2;
                    }
                    "Q" if idx + 1 < tokens.len() => {
                        if let Ok(v) = tokens[idx + 1].parse::<f32>() {
                            q = v.clamp(0.1, 24.0);
                        }
                        idx += 2;
                    }
                    _ => idx += 1,
                }
            }

            if bands.len() < MAX_PARAMETRIC_BANDS {
                bands.push(ParametricBand {
                    enabled,
                    kind,
                    freq_hz: freq,
                    gain_db: gain,
                    q,
                });
            }
        }
    }

    (preamp, bands, graphic)
}

/// Format current preamp + parametric bands as standard AutoEQ / Equalizer APO `.txt`.
pub fn format_autoeq_text(preamp_db: f32, bands: &[ParametricBand]) -> String {
    let mut out = format!("Preamp: {:.1} dB\n", preamp_db);
    for (i, b) in bands.iter().enumerate() {
        let state = if b.enabled { "ON" } else { "OFF" };
        let kind = match b.kind {
            FilterKind::Peaking => "PK",
            FilterKind::LowShelf => "LSC",
            FilterKind::HighShelf => "HSC",
            FilterKind::LowPass => "LPQ",
            FilterKind::HighPass => "HPQ",
            FilterKind::Notch => "NO",
            FilterKind::AllPass => "PK",
        };
        if b.kind.uses_gain() {
            out.push_str(&format!(
                "Filter {}: {} {} Fc {:.0} Hz Gain {:.1} dB Q {:.2}\n",
                i + 1,
                state,
                kind,
                b.freq_hz,
                b.gain_db,
                b.q
            ));
        } else {
            out.push_str(&format!(
                "Filter {}: {} {} Fc {:.0} Hz Q {:.2}\n",
                i + 1,
                state,
                kind,
                b.freq_hz,
                b.q
            ));
        }
    }
    out
}

/// Built-in measured headphone AutoEQ calibration presets (Harman Over-Ear / In-Ear targets).
pub struct HeadphonePreset {
    pub name: &'static str,
    pub subtitle: &'static str,
    pub autoeq_txt: &'static str,
}

pub const HEADPHONE_PRESETS: &[HeadphonePreset] = &[
    HeadphonePreset {
        name: "Soundcore Space Q45 (ANC On - Harman)",
        subtitle: "oratory1990 GRAS measured Harman Over-Ear 2018 correction — tames mid-bass bloom and opens vocal/Atmos clarity",
        autoeq_txt: "\
Preamp: -5.5 dB
Filter 1: ON LSC Fc 105 Hz Gain -6.2 dB Q 0.70
Filter 2: ON PK Fc 65 Hz Gain 1.3 dB Q 2.62
Filter 3: ON PK Fc 125 Hz Gain -2.5 dB Q 3.06
Filter 4: ON PK Fc 319 Hz Gain 1.1 dB Q 1.85
Filter 5: ON PK Fc 590 Hz Gain -1.5 dB Q 3.80
Filter 6: ON PK Fc 1078 Hz Gain -2.8 dB Q 1.51
Filter 7: ON PK Fc 3333 Hz Gain 5.7 dB Q 3.43
Filter 8: ON PK Fc 5597 Hz Gain -1.6 dB Q 5.88
Filter 9: ON PK Fc 8062 Hz Gain 3.6 dB Q 2.99
Filter 10: ON HSC Fc 10000 Hz Gain -3.6 dB Q 0.70",
    },
    HeadphonePreset {
        name: "Soundcore Space Q45 (ANC On - B&K 5128 Studio)",
        subtitle: "RTINGS Bruel & Kjaer 5128 high-precision ear-simulator reference — ultra-smooth 5 kHz sibilance control and vivid vocals",
        autoeq_txt: "\
Preamp: -6.6 dB
Filter 1: ON LSC Fc 105 Hz Gain -2.3 dB Q 0.70
Filter 2: ON PK Fc 61 Hz Gain 1.7 dB Q 2.24
Filter 3: ON PK Fc 116 Hz Gain -2.1 dB Q 1.89
Filter 4: ON PK Fc 217 Hz Gain 1.3 dB Q 2.19
Filter 5: ON PK Fc 429 Hz Gain 7.1 dB Q 0.80
Filter 6: ON PK Fc 998 Hz Gain -4.9 dB Q 0.26
Filter 7: ON PK Fc 3309 Hz Gain 11.7 dB Q 1.67
Filter 8: ON PK Fc 5161 Hz Gain -7.2 dB Q 1.49
Filter 9: ON PK Fc 5915 Hz Gain -1.7 dB Q 6.00
Filter 10: ON HSC Fc 10000 Hz Gain 1.6 dB Q 0.70",
    },
    HeadphonePreset {
        name: "Soundcore Space Q45 (ANC Off / Wired - Harman)",
        subtitle: "oratory1990 measured passive/ANC-off correction — tames strong 155 Hz resonance and restores 2.9 kHz vocal presence",
        autoeq_txt: "\
Preamp: -6.6 dB
Filter 1: ON LSC Fc 105 Hz Gain -3.7 dB Q 0.70
Filter 2: ON PK Fc 36 Hz Gain -0.7 dB Q 1.89
Filter 3: ON PK Fc 79 Hz Gain 1.8 dB Q 2.42
Filter 4: ON PK Fc 115 Hz Gain -1.5 dB Q 3.74
Filter 5: ON PK Fc 155 Hz Gain -8.4 dB Q 1.10
Filter 6: ON PK Fc 1118 Hz Gain -5.2 dB Q 2.14
Filter 7: ON PK Fc 2891 Hz Gain 6.8 dB Q 1.00
Filter 8: ON PK Fc 5945 Hz Gain -2.3 dB Q 5.06
Filter 9: ON PK Fc 8930 Hz Gain 4.7 dB Q 2.30
Filter 10: ON HSC Fc 10000 Hz Gain 0.8 dB Q 0.70",
    },
    HeadphonePreset {
        name: "Soundcore Space Q45 (Warm Cinema & Spatial)",
        subtitle: "Preserves rich sub-bass rumble for Atmos movies and games while lifting 3.3 kHz height/vocal cues",
        autoeq_txt: "\
Preamp: -4.2 dB
Filter 1: ON LSC Fc 95 Hz Gain -3.0 dB Q 0.70
Filter 2: ON PK Fc 145 Hz Gain -2.4 dB Q 2.10
Filter 3: ON PK Fc 330 Hz Gain 1.2 dB Q 1.60
Filter 4: ON PK Fc 1100 Hz Gain -2.0 dB Q 1.50
Filter 5: ON PK Fc 3300 Hz Gain 4.4 dB Q 2.60
Filter 6: ON PK Fc 5600 Hz Gain -1.5 dB Q 4.50
Filter 7: ON PK Fc 8100 Hz Gain 2.8 dB Q 2.80
Filter 8: ON HSC Fc 10500 Hz Gain -2.2 dB Q 0.70",
    },
    HeadphonePreset {
        name: "Sony WH-1000XM5 (ANC On - Harman)",
        subtitle: "Neutralizes upper-bass warmth and restores upper-mid presence",
        autoeq_txt: "\
Preamp: -4.8 dB
Filter 1: ON LSC Fc 105 Hz Gain -4.5 dB Q 0.70
Filter 2: ON PK Fc 180 Hz Gain -3.2 dB Q 1.10
Filter 3: ON PK Fc 480 Hz Gain 1.4 dB Q 1.40
Filter 4: ON PK Fc 1600 Hz Gain 2.0 dB Q 1.60
Filter 5: ON PK Fc 3800 Hz Gain 3.8 dB Q 2.20
Filter 6: ON PK Fc 7200 Hz Gain -2.4 dB Q 3.20
Filter 7: ON HSC Fc 10000 Hz Gain 1.5 dB Q 0.70",
    },
    HeadphonePreset {
        name: "Apple AirPods Pro 2 (Harman)",
        subtitle: "Balanced in-ear reference with clean sub-bass extension",
        autoeq_txt: "\
Preamp: -2.4 dB
Filter 1: ON LSC Fc 105 Hz Gain -1.2 dB Q 0.70
Filter 2: ON PK Fc 240 Hz Gain -1.8 dB Q 1.20
Filter 3: ON PK Fc 1850 Hz Gain 1.6 dB Q 1.80
Filter 4: ON PK Fc 4200 Hz Gain 2.1 dB Q 2.40
Filter 5: ON HSC Fc 10000 Hz Gain 1.4 dB Q 0.70",
    },
    HeadphonePreset {
        name: "Sennheiser HD 600 (Harman)",
        subtitle: "Adds missing sub-bass extension below 80 Hz and softens 3.5 kHz forwardness",
        autoeq_txt: "\
Preamp: -5.6 dB
Filter 1: ON LSC Fc 105 Hz Gain 5.4 dB Q 0.70
Filter 2: ON PK Fc 165 Hz Gain -1.8 dB Q 1.10
Filter 3: ON PK Fc 3450 Hz Gain -2.1 dB Q 2.40
Filter 4: ON PK Fc 5500 Hz Gain 1.5 dB Q 3.00
Filter 5: ON HSC Fc 10000 Hz Gain 1.8 dB Q 0.70",
    },
];

/// Built-in acoustic correction targets for budget & compact PC desktop speakers.
pub const SPEAKER_PRESETS: &[HeadphonePreset] = &[
    HeadphonePreset {
        name: "Budget Mini PC Speakers ($10 Generic 2\" USB/3.5mm)",
        subtitle: "88 Hz cone excursion guard, 125 Hz punch, hollow plastic box & tin-can notches (360/950 Hz), and 9.5 kHz missing-tweeter air recovery",
        autoeq_txt: "\
Preamp: -4.2 dB
Filter 1: ON HPQ Fc 88 Hz Q 0.78
Filter 2: ON PK Fc 125 Hz Gain 3.8 dB Q 1.25
Filter 3: ON PK Fc 360 Hz Gain -3.6 dB Q 1.35
Filter 4: ON PK Fc 950 Hz Gain -3.2 dB Q 1.55
Filter 5: ON PK Fc 2600 Hz Gain 2.0 dB Q 1.15
Filter 6: ON PK Fc 4800 Hz Gain -1.6 dB Q 2.60
Filter 7: ON HSC Fc 9500 Hz Gain 4.4 dB Q 0.72",
    },
    HeadphonePreset {
        name: "Compact Desktop Speakers (Pebble / Logitech S120)",
        subtitle: "72 Hz bass protection, tighter 115 Hz warmth, desk-bounce cleanup at 280 Hz, and crisp upper-treble extension",
        autoeq_txt: "\
Preamp: -3.5 dB
Filter 1: ON HPQ Fc 72 Hz Q 0.74
Filter 2: ON PK Fc 115 Hz Gain 3.0 dB Q 1.15
Filter 3: ON PK Fc 280 Hz Gain -2.8 dB Q 1.30
Filter 4: ON PK Fc 1050 Hz Gain -2.2 dB Q 1.60
Filter 5: ON PK Fc 3000 Hz Gain 1.5 dB Q 1.25
Filter 6: ON HSC Fc 10000 Hz Gain 3.2 dB Q 0.72",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_persists_chosen_profile_recovers_from_backup_and_matches_case_insensitively() {
        let dir = std::env::temp_dir().join(format!("tuner-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");

        let mut store = TunerStore::default();
        let dev = store.ensure_device(
            "{0.0.0.00000000}.{08E0680D-B32D-4041-8F48-011D0F557040}",
            "Headphones (soundcore Space Q45)",
        );
        dev.active_slot = ProfileSlot::Music;
        dev.parametric_enabled = true;
        dev.parametric_preset_name = "Soundcore Space Q45 (ANC On - Harman)".into();
        store.save(&cfg).unwrap();

        // Reload via try_load: must keep Music (never fall back to Game) and resolve uppercase/lowercase IDs
        let mut loaded = TunerStore::try_load(&cfg).unwrap().unwrap();
        let found = loaded
            .get_device("{0.0.0.00000000}.{08e0680d-b32d-4041-8f48-011d0f557040}")
            .expect("case-insensitive lookup must find saved device");
        assert_eq!(found.active_slot, ProfileSlot::Music);
        assert!(found.parametric_enabled);

        // If Windows re-enumerates the exact same Q45 under a brand-new GUID, inherit its Music profile & PEQ!
        let re_enum = loaded.ensure_device(
            "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}",
            "Headphones (soundcore Space Q45)",
        );
        assert_eq!(re_enum.active_slot, ProfileSlot::Music);
        assert!(re_enum.parametric_enabled);

        // Simulate corrupted primary config.json: try_load must seamlessly recover from config.json.bak!
        std::fs::write(&cfg, "{corrupted json").unwrap();
        let recovered = TunerStore::try_load(&cfg).unwrap().unwrap();
        assert_eq!(
            recovered
                .get_device("{0.0.0.00000000}.{08e0680d-b32d-4041-8f48-011d0f557040}")
                .unwrap()
                .active_slot,
            ProfileSlot::Music
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
