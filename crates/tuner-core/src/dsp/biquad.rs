//! Mastering-grade 64-bit IEEE double-precision (`f64`) RBJ Audio EQ Cookbook biquad filters.
//! Both coefficient calculation AND Direct Form II Transposed filter states run natively in `f64`
//! so low-frequency sub-bass shelves (32–105 Hz at 48–192 kHz) have zero quantization floor noise.

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum FilterKind {
    Peaking = 0,
    LowShelf = 1,
    HighShelf = 2,
    LowPass = 3,
    HighPass = 4,
    Notch = 5,
    AllPass = 6,
}

impl FilterKind {
    pub const ALL: [FilterKind; 6] = [
        FilterKind::Peaking,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::Notch,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::LowShelf,
            2 => Self::HighShelf,
            3 => Self::LowPass,
            4 => Self::HighPass,
            5 => Self::Notch,
            6 => Self::AllPass,
            _ => Self::Peaking,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Peaking => "Peaking",
            Self::LowShelf => "Low shelf",
            Self::HighShelf => "High shelf",
            Self::LowPass => "Low pass",
            Self::HighPass => "High pass",
            Self::Notch => "Notch",
            Self::AllPass => "All pass",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Peaking => "PK",
            Self::LowShelf => "LS",
            Self::HighShelf => "HS",
            Self::LowPass => "LP",
            Self::HighPass => "HP",
            Self::Notch => "NO",
            Self::AllPass => "AP",
        }
    }

    pub fn uses_gain(self) -> bool {
        matches!(self, Self::Peaking | Self::LowShelf | Self::HighShelf)
    }
}

/// Normalized 64-bit double-precision biquad coefficients (`a0 = 1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self::identity()
    }
}

impl BiquadCoeffs {
    pub const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    pub fn is_identity(&self) -> bool {
        (self.b0 - 1.0).abs() < 1e-10
            && self.b1.abs() < 1e-10
            && self.b2.abs() < 1e-10
            && self.a1.abs() < 1e-10
            && self.a2.abs() < 1e-10
    }

    /// Design biquad coefficients using RBJ Audio EQ Cookbook formulas in full `f64` precision.
    pub fn design(kind: FilterKind, freq_hz: f32, q: f32, gain_db: f32, sample_rate: f32) -> Self {
        let sr = (sample_rate as f64).max(8000.0);
        let nyquist = sr * 0.495;
        let f0 = (freq_hz as f64).clamp(10.0, nyquist);
        let q = (q as f64).clamp(0.1, 24.0);
        let gain_db = (gain_db as f64).clamp(-30.0, 30.0);

        if kind.uses_gain() && gain_db.abs() < 0.005 {
            return Self::identity();
        }

        let w0 = 2.0 * PI * f0 / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a = 10.0_f64.powf(gain_db / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            FilterKind::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            FilterKind::LowPass => (
                (1.0 - cos_w0) * 0.5,
                1.0 - cos_w0,
                (1.0 - cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos_w0) * 0.5,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::Notch => (
                1.0,
                -2.0 * cos_w0,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::AllPass => (
                1.0 - alpha,
                -2.0 * cos_w0,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
        };

        let inv_a0 = 1.0 / a0;
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        }
    }

    /// Exact magnitude response in dB at `freq_hz`.
    pub fn magnitude_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * (freq_hz as f64) / (sample_rate as f64).max(8000.0);
        let cw = w.cos();
        let sw = w.sin();
        let c2w = (2.0 * w).cos();
        let s2w = (2.0 * w).sin();

        let num_re = self.b0 + self.b1 * cw + self.b2 * c2w;
        let num_im = -(self.b1 * sw + self.b2 * s2w);
        let den_re = 1.0 + self.a1 * cw + self.a2 * c2w;
        let den_im = -(self.a1 * sw + self.a2 * s2w);

        let mag2 = (num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im).max(1e-30);
        (10.0 * mag2.max(1e-12).log10()) as f32
    }
}

/// Full 64-bit `f64` Direct Form II Transposed biquad supporting up to 8 channels with zero heap allocation.
#[derive(Clone, Debug)]
pub struct MultiBiquad {
    coeffs: BiquadCoeffs,
    target: BiquadCoeffs,
    z1: [f64; 8],
    z2: [f64; 8],
    active: bool,
}

impl Default for MultiBiquad {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiBiquad {
    pub const fn new() -> Self {
        Self {
            coeffs: BiquadCoeffs::identity(),
            target: BiquadCoeffs::identity(),
            z1: [0.0; 8],
            z2: [0.0; 8],
            active: false,
        }
    }

    pub fn reset(&mut self) {
        self.z1 = [0.0; 8];
        self.z2 = [0.0; 8];
    }

    pub fn set_target(&mut self, target: BiquadCoeffs) {
        self.target = target;
        if !target.is_identity() {
            self.active = true;
        }
    }

    pub fn set_immediate(&mut self, coeffs: BiquadCoeffs) {
        self.coeffs = coeffs;
        self.target = coeffs;
        self.active = !coeffs.is_identity();
    }

    /// Process a single channel sample in full `f64` internal precision.
    #[inline]
    pub fn process_sample(&mut self, ch: usize, x: f32) -> f32 {
        if !self.active {
            return x;
        }
        let x64 = x as f64;
        let c = &self.coeffs;
        let y = c.b0 * x64 + self.z1[ch];
        let mut nz1 = c.b1 * x64 - c.a1 * y + self.z2[ch];
        let mut nz2 = c.b2 * x64 - c.a2 * y;
        if nz1.abs() < 1e-30 {
            nz1 = 0.0;
        }
        if nz2.abs() < 1e-30 {
            nz2 = 0.0;
        }
        self.z1[ch] = nz1;
        self.z2[ch] = nz2;
        y as f32
    }

    /// Process an interleaved multi-channel buffer in place in `f64` precision with smooth coefficient ramping.
    pub fn process_interleaved(&mut self, buf: &mut [f32], channels: usize) {
        if !self.active || channels == 0 {
            return;
        }
        let ch_count = channels.min(8);
        let frames = buf.len() / channels;
        if frames == 0 {
            return;
        }

        let need_ramp = (self.coeffs.b0 - self.target.b0).abs() > 1e-9
            || (self.coeffs.b1 - self.target.b1).abs() > 1e-9
            || (self.coeffs.b2 - self.target.b2).abs() > 1e-9
            || (self.coeffs.a1 - self.target.a1).abs() > 1e-9
            || (self.coeffs.a2 - self.target.a2).abs() > 1e-9;

        if !need_ramp {
            self.coeffs = self.target;
            if self.coeffs.is_identity() {
                self.active = false;
                self.reset();
                return;
            }
            let c = self.coeffs;
            for frame in buf.chunks_exact_mut(channels) {
                for ch in 0..ch_count {
                    let x = frame[ch] as f64;
                    let y = c.b0 * x + self.z1[ch];
                    let mut nz1 = c.b1 * x - c.a1 * y + self.z2[ch];
                    let mut nz2 = c.b2 * x - c.a2 * y;
                    if nz1.abs() < 1e-30 {
                        nz1 = 0.0;
                    }
                    if nz2.abs() < 1e-30 {
                        nz2 = 0.0;
                    }
                    self.z1[ch] = nz1;
                    self.z2[ch] = nz2;
                    frame[ch] = y as f32;
                }
            }
            return;
        }

        let ramp_len = frames.min(128);
        let inv_n = 1.0 / (ramp_len as f64);
        let db0 = (self.target.b0 - self.coeffs.b0) * inv_n;
        let db1 = (self.target.b1 - self.coeffs.b1) * inv_n;
        let db2 = (self.target.b2 - self.coeffs.b2) * inv_n;
        let da1 = (self.target.a1 - self.coeffs.a1) * inv_n;
        let da2 = (self.target.a2 - self.coeffs.a2) * inv_n;

        for (i, frame) in buf.chunks_exact_mut(channels).enumerate() {
            if i < ramp_len {
                self.coeffs.b0 += db0;
                self.coeffs.b1 += db1;
                self.coeffs.b2 += db2;
                self.coeffs.a1 += da1;
                self.coeffs.a2 += da2;
            } else if i == ramp_len {
                self.coeffs = self.target;
            }
            let c = self.coeffs;
            for ch in 0..ch_count {
                let x = frame[ch] as f64;
                let y = c.b0 * x + self.z1[ch];
                let mut nz1 = c.b1 * x - c.a1 * y + self.z2[ch];
                let mut nz2 = c.b2 * x - c.a2 * y;
                if nz1.abs() < 1e-30 {
                    nz1 = 0.0;
                }
                if nz2.abs() < 1e-30 {
                    nz2 = 0.0;
                }
                self.z1[ch] = nz1;
                self.z2[ch] = nz2;
                frame[ch] = y as f32;
            }
        }
        if frames >= ramp_len {
            self.coeffs = self.target;
            if self.coeffs.is_identity() {
                self.active = false;
                self.reset();
            }
        }
    }
}

/// Musical Q factor for 10-band octave graphic EQ (inspired by FxSound/Dolby Access):
/// gentle boosts use a broader, sweeter Q; stronger cuts/boosts narrow cleanly for control.
pub fn graphic_eq_q(gain_db: f32) -> f32 {
    let base_q = 1.414_f32;
    let abs_g = gain_db.abs();
    if abs_g < 3.0 {
        (0.9 + abs_g * 0.17).min(base_q)
    } else {
        (base_q + (abs_g - 3.0) * 0.045).min(1.85)
    }
}
