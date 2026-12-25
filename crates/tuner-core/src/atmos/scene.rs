//! Unified 3D Dolby Atmos Scene & Stream Metadata models.
//!
//! Coordinates use the standard Dolby Atmos / DAMF room-cube convention:
//! - `x`: -1.0 (left wall) .. +1.0 (right wall)
//! - `y`: +1.0 (front screen) .. -1.0 (rear wall)
//! - `z`:  0.0 (ear level) .. +1.0 (ceiling), -1.0 (floor)

use std::path::PathBuf;

/// Canonical 7.1.4 Dolby Atmos theater bed channel indices.
pub const BED_L: usize = 0;
pub const BED_R: usize = 1;
pub const BED_C: usize = 2;
pub const BED_LFE: usize = 3;
pub const BED_LS: usize = 4;
pub const BED_RS: usize = 5;
pub const BED_LB: usize = 6;
pub const BED_RB: usize = 7;
pub const BED_TFL: usize = 8;
pub const BED_TFR: usize = 9;
pub const BED_TBL: usize = 10;
pub const BED_TBR: usize = 11;
pub const BED_COUNT_7_1_4: usize = 12;

/// Short labels for the 12 canonical 7.1.4 Dolby Atmos speakers.
pub const BED_LABELS_7_1_4: [&str; BED_COUNT_7_1_4] = [
    "L", "R", "C", "LFE", "Ls", "Rs", "Lb", "Rb", "Tfl", "Tfr", "Tbl", "Tbr",
];

/// Exact 3D room-cube coordinates `[x, y, z]` for the 7.1.4 bed speakers.
/// Matches Dolby Atmos / DAMF room geometry (`x`: -1..+1, `y`: +1 front..-1 back, `z`: 0..+1).
pub const BED_POSITIONS_7_1_4: [[f32; 3]; BED_COUNT_7_1_4] = [
    [-0.85, 0.92, 0.0],   // L
    [0.85, 0.92, 0.0],    // R
    [0.0, 1.0, 0.0],      // C
    [-0.55, 0.92, -0.35], // LFE (visual floor position only; rendered dual-mono sub)
    [-1.0, 0.0, 0.0],     // Ls (side left)
    [1.0, 0.0, 0.0],      // Rs (side right)
    [-0.78, -0.92, 0.0],  // Lb (rear left)
    [0.78, -0.92, 0.0],   // Rb (rear right)
    [-0.62, 0.55, 0.95],  // Tfl (top front left)
    [0.62, 0.55, 0.95],   // Tfr (top front right)
    [-0.62, -0.55, 0.95], // Tbl (top rear left)
    [0.62, -0.55, 0.95],  // Tbr (top rear right)
];

/// Decoded codec family for a local audio track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtmosCodecKind {
    TrueHdAtmos,
    TrueHd,
    Eac3JocAtmos,
    Eac3,
    Ac3,
    MultichannelPcm,
    FfmpegSurround,
    SyntheticDemo,
}

impl AtmosCodecKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::TrueHdAtmos => "Dolby TrueHD Atmos",
            Self::TrueHd => "Dolby TrueHD",
            Self::Eac3JocAtmos => "Dolby Digital Plus Atmos",
            Self::Eac3 => "Dolby Digital Plus",
            Self::Ac3 => "Dolby Digital",
            Self::MultichannelPcm => "Multichannel PCM",
            Self::FfmpegSurround => "Surround Audio",
            Self::SyntheticDemo => "3D Atmos Demo",
        }
    }

    pub fn is_object_atmos(self) -> bool {
        matches!(
            self,
            Self::TrueHdAtmos | Self::Eac3JocAtmos | Self::SyntheticDemo
        )
    }
}

/// One discoverable audio track inside a local file (`.mkv`, `.mp4`, `.m4a`, `.thd`, `.ec3`, `.wav`, etc.).
#[derive(Clone, Debug)]
pub struct AudioTrackInfo {
    /// Track index inside container (Matroska track number, FFmpeg stream index, or 0 for raw files).
    pub track_id: u64,
    /// Zero-based audio stream index (used by FFmpeg `-map 0:a:<idx>`).
    pub audio_index: usize,
    pub codec_id: String,
    pub codec_kind: AtmosCodecKind,
    pub title: String,
    pub language: String,
    pub sample_rate: u32,
    pub channels: usize,
    pub is_default: bool,
}

impl AudioTrackInfo {
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if !self.title.is_empty() {
            parts.push(self.title.clone());
        } else {
            parts.push(self.codec_kind.display_name().to_string());
        }
        if !self.language.is_empty() && self.language != "und" {
            parts.push(self.language.to_uppercase());
        }
        if self.channels > 0 {
            let ch_str = match self.channels {
                1 => "1.0".into(),
                2 => "2.0".into(),
                6 => "5.1".into(),
                8 => "7.1".into(),
                10 => "7.1.2".into(),
                12 => "7.1.4".into(),
                16 => "Atmos 16ch".into(),
                n => format!("{n} ch"),
            };
            parts.push(ch_str);
        }
        parts.join(" - ")
    }
}

/// Inspected media file metadata returned immediately on file open/drop.
#[derive(Clone, Debug)]
pub struct MediaFileProbe {
    pub path: PathBuf,
    pub file_name: String,
    pub container: String,
    pub duration_secs: Option<f64>,
    pub tracks: Vec<AudioTrackInfo>,
    pub default_track_index: usize,
}

/// Live stream metadata reported by the active decoder.
#[derive(Clone, Debug)]
pub struct AtmosStreamInfo {
    pub title: String,
    pub codec: AtmosCodecKind,
    pub sample_rate: u32,
    pub bed_channels: usize,
    pub dynamic_object_count: usize,
    pub total_channels: usize,
    pub duration_secs: Option<f64>,
    pub detail_line: String,
}

impl Default for AtmosStreamInfo {
    fn default() -> Self {
        Self {
            title: "Ready to decode".into(),
            codec: AtmosCodecKind::SyntheticDemo,
            sample_rate: 48_000,
            bed_channels: 12,
            dynamic_object_count: 0,
            total_channels: 12,
            duration_secs: None,
            detail_line: "Drop a local Atmos file or launch the 3D Demo".into(),
        }
    }
}

/// One live 3D Dolby Atmos audio object for the isometric room visualizer.
#[derive(Clone, Copy, Debug)]
pub struct AtmosObjectState {
    pub id: u16,
    /// Room-cube X: -1.0 (left) .. +1.0 (right).
    pub x: f32,
    /// Room-cube Y: +1.0 (front) .. -1.0 (back).
    pub y: f32,
    /// Room-cube Z: 0.0 (ear level) .. +1.0 (ceiling), -1.0 (floor).
    pub z: f32,
    /// Object spread/size in [0.0, 1.0].
    pub size: f32,
    /// Live smoothed RMS amplitude in [0.0, 1.0].
    pub level: f32,
    pub active: bool,
}

/// Thread-safe snapshot pushed from the Atmos audio thread to the 60 FPS UI visualizer.
#[derive(Clone, Debug)]
pub struct AtmosSceneSnapshot {
    pub info: AtmosStreamInfo,
    /// Live smoothed RMS levels for all 12 canonical 7.1.4 bed speakers (`[0.0..1.0]`).
    pub bed_levels: [f32; BED_COUNT_7_1_4],
    /// Live active dynamic 3D objects with room-cube coordinates and amplitude.
    pub objects: Vec<AtmosObjectState>,
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    pub is_playing: bool,
    pub peak_elevation: f32,
}

impl Default for AtmosSceneSnapshot {
    fn default() -> Self {
        Self {
            info: AtmosStreamInfo::default(),
            bed_levels: [0.0; BED_COUNT_7_1_4],
            objects: Vec::new(),
            position_secs: 0.0,
            duration_secs: None,
            is_playing: false,
            peak_elevation: 0.0,
        }
    }
}

/// Built-in interactive 3D Dolby Atmos showcase scenes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DemoScene {
    OverheadFlyby = 0,
    CeilingRain = 1,
    OrbitalDome = 2,
    SpeakerWalk714 = 3,
}

impl DemoScene {
    pub const ALL: [DemoScene; 4] = [
        Self::OverheadFlyby,
        Self::CeilingRain,
        Self::OrbitalDome,
        Self::SpeakerWalk714,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::CeilingRain,
            2 => Self::OrbitalDome,
            3 => Self::SpeakerWalk714,
            _ => Self::OverheadFlyby,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::OverheadFlyby => "Overhead Flyby",
            Self::CeilingRain => "Ceiling Rain",
            Self::OrbitalDome => "Orbital Dome",
            Self::SpeakerWalk714 => "7.1.4 Walk",
        }
    }
}

/// Binaural HRTF rendering engine used by Atmos Studio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtmosSpatialEngine {
    /// Anechoic studio-measured Neumann KU100 (SADIE II D1) full-sphere 3D HRIR convolution
    /// for all 7.1.4 bed channels and dynamic 3D Atmos objects (maximum sound quality!).
    NeumannKu100,
    /// Measured 14-channel HeSuVi cinema HRIR (e.g. atmos.wav) for horizontal 7.0 beds
    /// paired with Neumann KU100 3D HRIRs for ceiling height channels & moving 3D objects.
    AtmosHrirPlusKu100,
    /// User-loaded custom `.sofa` SimpleFreeFieldHRIR 3D HRTF file.
    CustomSofa,
    /// Lightweight analytic spherical 3D HRTF (zero external impulse coloration).
    Analytic3D,
}

/// Real-time spatial rendering parameters controllable live from the Atmos Studio UI.
#[derive(Clone, Debug)]
pub struct AtmosRenderConfig {
    /// Selected 3D binaural spatial engine (defaults to studio-measured Neumann KU100 3D HRTF).
    pub engine: AtmosSpatialEngine,
    /// Legacy convenience flag kept synced with `engine == AtmosHrirPlusKu100`.
    pub use_measured_hrir: bool,
    /// Optional path to a 14-channel HeSuVi HRIR `.wav` file (e.g. `atmos.wav`).
    pub hrir_path: String,
    /// Optional path to a user-loaded custom `.sofa` 3D HRTF file.
    pub sofa_path: String,
    /// Ceiling height pinna emphasis (`0.0..=1.5`, default `1.0` = pure studio-measured KU100 reference).
    pub height_emphasis: f32,
    /// Cinema room early reflections amount (`0.0..=1.0`, default `0.22` for crisp studio externalization).
    pub room_reflections: f32,
    /// Chain the active device's Tuner EQ, Intelligent EQ, Dialogue Enhancer & Limiter after binauralization.
    pub apply_device_dsp: bool,
    /// Output master gain trim in dB (`-12.0..=+6.0`, default `0.0`).
    pub output_gain_db: f32,
}

impl Default for AtmosRenderConfig {
    fn default() -> Self {
        Self {
            engine: AtmosSpatialEngine::NeumannKu100,
            use_measured_hrir: false,
            hrir_path: String::new(),
            sofa_path: String::new(),
            height_emphasis: 1.0,
            room_reflections: 0.22,
            apply_device_dsp: true,
            output_gain_db: 0.0,
        }
    }
}

/// Convert TS 103 420 / OpenJOC normalized coordinates (`x`: 0..1 L->R, `y`: 0..1 front->back, `z`: -1..1)
/// into our DAMF room cube (`x`: -1..+1, `y`: +1 front..-1 back, `z`: -1..+1).
#[inline]
pub fn ts103420_to_damf(x: f64, y: f64, z: f64) -> [f32; 3] {
    [
        ((x.clamp(0.0, 1.0) * 2.0) - 1.0) as f32,
        (1.0 - (y.clamp(0.0, 1.0) * 2.0)) as f32,
        z.clamp(-1.0, 1.0) as f32,
    ]
}
