//! Maximum-Fidelity Full-Sphere 3D Object-Based Binaural HRTF Engine for Dolby Atmos.
//!
//! Supports 4 audiophile spatial rendering engines:
//! 1. **Neumann KU100 (`SADIE II D1`) Full-Sphere 3D HRIR Convolution** (Default — maximum sound quality):
//!    Real studio-measured 256-tap anechoic dummy-head impulse responses resolved continuously
//!    across the entire 3D sphere (azimuth -180°..+180°, elevation -60°..+90° zenith) with
//!    64-sample cosine crossfading during object motion and 64-bit `f64` FIR accumulation.
//! 2. **Dolby Atmos 14-ch HeSuVi HRIR + Neumann KU100 3D Height/Objects**:
//!    Measured 14-channel cinema HRIR (`atmos.wav`) for horizontal 7.0 beds paired with real
//!    Neumann KU100 3D HRIRs for ceiling height channels (`Tfl/Tfr/Tbl/Tbr`) and dynamic objects.
//! 3. **Custom `.sofa` 3D HRTF**:
//!    Loads any standard `SimpleFreeFieldHRIR` `.sofa` file (NetCDF CDF-1 or HDF5) with automatic
//!    16-lobe `f64` sinc sample-rate conversion!
//! 4. **Zero-Latency Analytic 3D Spherical HRTF**:
//!    Pure mathematical Woodworth ITD + head-shadow + Shaw/Blauert elevation pinna cues.
//!
//! All modes preserve sub-bass coherence via an `f64` 120 Hz LFE low-pass and protect wireless
//! headphones (Bluetooth AAC/SBC/LDAC) with a 4x oversampled intersample true-peak mastering limiter (-1.0 dBTP).

use super::scene::{
    AtmosRenderConfig, AtmosSpatialEngine, BED_C, BED_COUNT_7_1_4, BED_L, BED_LB, BED_LFE, BED_LS,
    BED_POSITIONS_7_1_4, BED_R, BED_RB, BED_RS, BED_TBL, BED_TBR, BED_TFL, BED_TFR,
};
use crate::dsp::biquad::{BiquadCoeffs, FilterKind, MultiBiquad};
use crate::dsp::dynamics::LookaheadLimiter;
use crate::dsp::hrtf::{LoadedHrir, PartitionedHrirConvolver};
use openjoc_render::{CartesianPosition, HrirBank};
use openjoc_sofa::{
    load_builtin_hrir_f32, load_simple_free_field_hrir, resample_loaded_hrir_bank, resolve_hrir,
    BuiltinHrtf, ListenerOrientationHrirBank, SofaLoadLimits,
};
use std::path::Path;
use std::sync::{Arc, OnceLock};

const MAX_DYNAMIC_OBJECTS: usize = 32;
const HEAD_RADIUS_M: f32 = 0.0875;
const SPEED_OF_SOUND_MS: f32 = 343.0;
const FIR_RING_LEN: usize = 512;
const FIR_RING_MASK: usize = FIR_RING_LEN - 1;
const CROSSFADE_SAMPLES: usize = 64;

/// Lazily initialized process-wide Neumann KU100 (SADIE II D1) 3D HRIR bank (48 kHz, 256 taps).
static KU100_BANK: OnceLock<Option<Arc<ListenerOrientationHrirBank>>> = OnceLock::new();

fn global_ku100_bank() -> Option<Arc<ListenerOrientationHrirBank>> {
    KU100_BANK
        .get_or_init(|| {
            load_builtin_hrir_f32(BuiltinHrtf::SadieD1Ku100)
                .ok()
                .map(|loaded| Arc::new(ListenerOrientationHrirBank::new(Arc::new(loaded.bank))))
        })
        .clone()
}

/// Active measured 3D spherical HRTF bank (built-in Neumann KU100 or custom `.sofa`).
enum SphericalHrtfBank {
    Ku100 {
        bank: Arc<ListenerOrientationHrirBank>,
        target_sr: u32,
    },
    CustomSofa {
        bank: HrirBank,
    },
}

impl SphericalHrtfBank {
    fn resolve_taps(&self, x: f32, y: f32, z: f32) -> Option<(Vec<f32>, Vec<f32>)> {
        let len = (x * x + y * y + z * z).sqrt();
        let (nx, ny, nz) = if len > 1e-4 {
            (x as f64 / len as f64, y as f64 / len as f64, z as f64 / len as f64)
        } else {
            (0.0, 1.0, 0.0)
        };
        // Both Tuner DAMF room coordinates and openjoc-sofa use:
        // x: -1 left .. +1 right, y: +1 front .. -1 back, z: -1 floor .. +1 ceiling.
        let pos = CartesianPosition::new(nx, ny, nz);

        match self {
            SphericalHrtfBank::Ku100 { bank, target_sr } => {
                let resolved = bank
                    .resolve(pos)
                    .or_else(|_| bank.resolve(CartesianPosition::new(nx, ny, nz.clamp(-0.6, 0.99))))
                    .ok()?;
                let pair = &resolved.pair;
                let l64 = pair.left_taps();
                let r64 = pair.right_taps();
                if *target_sr == 48_000 || *target_sr == 0 {
                    Some((
                        l64.iter().take(FIR_RING_LEN).map(|&v| v as f32).collect(),
                        r64.iter().take(FIR_RING_LEN).map(|&v| v as f32).collect(),
                    ))
                } else {
                    Some((
                        sinc_resample_taps(l64, 48_000.0, *target_sr as f64, FIR_RING_LEN),
                        sinc_resample_taps(r64, 48_000.0, *target_sr as f64, FIR_RING_LEN),
                    ))
                }
            }
            SphericalHrtfBank::CustomSofa { bank } => {
                let resolved = resolve_hrir(bank, pos).ok()?;
                let pair = &resolved.pair;
                Some((
                    pair.left_taps().iter().take(FIR_RING_LEN).map(|&v| v as f32).collect(),
                    pair.right_taps().iter().take(FIR_RING_LEN).map(|&v| v as f32).collect(),
                ))
            }
        }
    }
}

/// High-precision 12-lobe Hann-windowed `f64` sinc resampler for 256-tap HRIR pairs
/// when the stream rate differs from 48 kHz (e.g. 44.1 kHz or 96 kHz).
fn sinc_resample_taps(src: &[f64], src_sr: f64, dst_sr: f64, max_len: usize) -> Vec<f32> {
    let ratio = src_sr / dst_sr.max(8000.0);
    let out_len = ((src.len() as f64) / ratio).round().max(1.0) as usize;
    let out_len = out_len.min(max_len);
    let cutoff = (dst_sr / src_sr).min(1.0);
    let lobes = 12.0_f64;
    let radius = lobes / cutoff;
    let half_w = radius.ceil() as isize;
    let src_len = src.len() as isize;
    let mut dst = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let center = (i as f64) * ratio;
        let base = center.floor() as isize;
        let mut acc = 0.0_f64;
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
            wsum += w;
            if k >= 0 && k < src_len {
                acc += src[k as usize] * w;
            }
        }
        if wsum.abs() > 1e-12 {
            acc /= wsum;
        }
        dst.push((acc * ratio) as f32);
    }
    dst
}

/// High-precision 256-tap measured 3D HRIR convolver with 64-sample cosine crossfading
/// for click-free moving Atmos object trajectories and `f64` dot-product accumulation.
struct MeasuredFirSource {
    ring: [f32; FIR_RING_LEN],
    write_pos: usize,
    cur_l: Vec<f32>,
    cur_r: Vec<f32>,
    prev_l: Vec<f32>,
    prev_r: Vec<f32>,
    fade_rem: usize,
    last_dir: [f32; 3],
    gain: f32,
    target_gain: f32,
    height_trim: SmoothBiquad,
    last_height_boost: f32,
    silent_count: usize,
    has_kernel: bool,
}

impl MeasuredFirSource {
    fn new() -> Self {
        Self {
            ring: [0.0; FIR_RING_LEN],
            write_pos: 0,
            cur_l: Vec::new(),
            cur_r: Vec::new(),
            prev_l: Vec::new(),
            prev_r: Vec::new(),
            fade_rem: 0,
            last_dir: [0.0, 0.0, 0.0],
            gain: 1.0,
            target_gain: 1.0,
            height_trim: SmoothBiquad::new(),
            last_height_boost: 0.0,
            silent_count: FIR_RING_LEN,
            has_kernel: false,
        }
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write_pos = 0;
        self.fade_rem = 0;
        self.height_trim.reset();
        self.silent_count = FIR_RING_LEN;
    }

    fn clear_kernel(&mut self) {
        self.has_kernel = false;
        self.last_dir = [0.0, 0.0, 0.0];
    }

    fn update_pose(
        &mut self,
        bank: &SphericalHrtfBank,
        x: f32,
        y: f32,
        z: f32,
        gain: f32,
        height_emphasis: f32,
        sample_rate: f32,
    ) {
        let dist = (x * x + y * y + z * z).sqrt().max(0.18);
        let dir = [x / dist, y / dist, z / dist];
        // Gentle inverse-distance room attenuation (clamped so near objects stay natural)
        let dist_atten = (1.0 / (0.76 + 0.24 * dist)).clamp(0.68, 1.12);
        self.target_gain = gain * dist_atten;

        // Re-resolve measured HRIR only when direction changed by > ~2.5 degrees (cos < 0.9990)
        let dot = dir[0] * self.last_dir[0] + dir[1] * self.last_dir[1] + dir[2] * self.last_dir[2];
        if !self.has_kernel || dot < 0.9990 {
            if let Some((new_l, new_r)) = bank.resolve_taps(dir[0], dir[1], dir[2]) {
                if self.has_kernel {
                    std::mem::swap(&mut self.prev_l, &mut self.cur_l);
                    std::mem::swap(&mut self.prev_r, &mut self.cur_r);
                    self.cur_l = new_l;
                    self.cur_r = new_r;
                    self.fade_rem = CROSSFADE_SAMPLES;
                } else {
                    self.cur_l = new_l;
                    self.cur_r = new_r;
                    self.gain = self.target_gain;
                    self.fade_rem = 0;
                    self.has_kernel = true;
                }
                self.last_dir = dir;
            }
        }

        // At height_emphasis == 1.0 (default), leave studio-measured KU100 HRIR 100% pure & uncolored!
        // Only engage optional gentle Blauert overhead trim when user explicitly boosts/cuts height emphasis.
        let el_up = dir[2].max(0.0);
        let boost_db = ((height_emphasis - 1.0) * 6.0 * el_up).clamp(-4.5, 4.5);
        if (boost_db - self.last_height_boost).abs() > 0.08 {
            self.last_height_boost = boost_db;
            let c = if boost_db.abs() < 0.08 {
                BiquadCoeffs::identity()
            } else {
                BiquadCoeffs::design(
                    FilterKind::Peaking,
                    (8000.0_f32).min(sample_rate * 0.42),
                    1.5,
                    boost_db,
                    sample_rate,
                )
            };
            self.height_trim.set_target(c, false);
        }
    }

    #[inline]
    fn process_sample(&mut self, sample: f32) -> (f32, f32) {
        if !self.has_kernel {
            return (0.0, 0.0);
        }
        // Smooth gain slew
        self.gain += (self.target_gain - self.gain) * 0.04;
        let scaled = self.height_trim.process(sample * self.gain);

        if scaled.abs() < 1e-9 {
            if self.silent_count >= FIR_RING_LEN {
                return (0.0, 0.0);
            }
            self.silent_count += 1;
        } else {
            self.silent_count = 0;
        }

        self.ring[self.write_pos] = scaled;
        let cur_idx = self.write_pos;
        self.write_pos = (self.write_pos + 1) & FIR_RING_MASK;

        let (l_cur, r_cur) = convolve_ring_f64(&self.ring, cur_idx, &self.cur_l, &self.cur_r);

        if self.fade_rem > 0 && !self.prev_l.is_empty() {
            let (l_prev, r_prev) = convolve_ring_f64(&self.ring, cur_idx, &self.prev_l, &self.prev_r);
            let t = 1.0 - (self.fade_rem as f64 / CROSSFADE_SAMPLES as f64);
            // Smooth raised-cosine crossfade
            let w_cur = 0.5 * (1.0 - (std::f64::consts::PI * t).cos());
            let w_prev = 1.0 - w_cur;
            self.fade_rem -= 1;
            ((l_cur * w_cur + l_prev * w_prev) as f32, (r_cur * w_cur + r_prev * w_prev) as f32)
        } else {
            (l_cur as f32, r_cur as f32)
        }
    }
}

/// Fast split-ring `f64`-accumulated stereo FIR dot product (auto-vectorizes cleanly to AVX2/SSE2).
#[inline]
fn convolve_ring_f64(ring: &[f32; FIR_RING_LEN], head: usize, tl: &[f32], tr: &[f32]) -> (f64, f64) {
    let n = tl.len().min(tr.len()).min(FIR_RING_LEN);
    let mut acc_l = 0.0_f64;
    let mut acc_r = 0.0_f64;
    // Walk backwards from `head`: split into at most two contiguous slices (no modulo in inner loop!)
    let first_len = (head + 1).min(n);
    for k in 0..first_len {
        let x = ring[head - k] as f64;
        acc_l += x * (tl[k] as f64);
        acc_r += x * (tr[k] as f64);
    }
    if first_len < n {
        let rem = n - first_len;
        let base_ring = FIR_RING_LEN - 1;
        for j in 0..rem {
            let k = first_len + j;
            let x = ring[base_ring - j] as f64;
            acc_l += x * (tl[k] as f64);
            acc_r += x * (tr[k] as f64);
        }
    }
    (acc_l, acc_r)
}

#[derive(Clone)]
struct FracDelay {
    buf: Vec<f32>,
    write: usize,
    mask: usize,
}

impl FracDelay {
    fn new(min_len: usize) -> Self {
        let len = min_len.next_power_of_two().max(64);
        Self {
            buf: vec![0.0; len],
            write: 0,
            mask: len - 1,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write = 0;
    }

    #[inline]
    fn push(&mut self, sample: f32) {
        self.buf[self.write] = sample;
        self.write = (self.write + 1) & self.mask;
    }

    #[inline]
    fn read_frac(&self, delay_samples: f32) -> f32 {
        let d = delay_samples.clamp(0.0, (self.mask - 2) as f32);
        let d_int = d as usize;
        let frac = d - d_int as f32;
        let idx0 = self.write.wrapping_sub(1 + d_int) & self.mask;
        let idx1 = idx0.wrapping_sub(1) & self.mask;
        let s0 = self.buf[idx0];
        let s1 = self.buf[idx1];
        s0 + (s1 - s0) * frac
    }
}

/// Full 64-bit `f64` single-channel DF-II Transposed biquad with per-sample smooth coefficient slewing.
#[derive(Clone)]
struct SmoothBiquad {
    cur: BiquadCoeffs,
    target: BiquadCoeffs,
    z1: f64,
    z2: f64,
    active: bool,
}

impl SmoothBiquad {
    fn new() -> Self {
        Self {
            cur: BiquadCoeffs::identity(),
            target: BiquadCoeffs::identity(),
            z1: 0.0,
            z2: 0.0,
            active: false,
        }
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set_target(&mut self, target: BiquadCoeffs, immediate: bool) {
        self.target = target;
        if immediate {
            self.cur = target;
            self.active = !target.is_identity();
        } else if !target.is_identity() {
            self.active = true;
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        if !self.active {
            return x;
        }
        const S: f64 = 0.04;
        self.cur.b0 += (self.target.b0 - self.cur.b0) * S;
        self.cur.b1 += (self.target.b1 - self.cur.b1) * S;
        self.cur.b2 += (self.target.b2 - self.cur.b2) * S;
        self.cur.a1 += (self.target.a1 - self.cur.a1) * S;
        self.cur.a2 += (self.target.a2 - self.cur.a2) * S;

        let x64 = x as f64;
        let c = self.cur;
        let y = c.b0 * x64 + self.z1;
        let mut nz1 = c.b1 * x64 - c.a1 * y + self.z2;
        let mut nz2 = c.b2 * x64 - c.a2 * y;
        if nz1.abs() < 1e-30 {
            nz1 = 0.0;
        }
        if nz2.abs() < 1e-30 {
            nz2 = 0.0;
        }
        self.z1 = nz1;
        self.z2 = nz2;
        y as f32
    }
}

/// Zero-latency Analytic 3D Spherical HRTF spatializer (used when `Analytic3D` engine is chosen).
struct AnalyticSpatializer {
    sample_rate: f32,
    delay: FracDelay,
    head_shadow_l: SmoothBiquad,
    head_shadow_r: SmoothBiquad,
    pinna_notch: SmoothBiquad,
    elev_presence: SmoothBiquad,
    front_back: SmoothBiquad,
    x: f32,
    y: f32,
    z: f32,
    gain: f32,
    delay_l: f32,
    delay_r: f32,
    gain_l: f32,
    gain_r: f32,
    last_filter_az: f32,
    last_filter_el: f32,
    last_height_emph: f32,
    initialized: bool,
}

impl AnalyticSpatializer {
    fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000.0),
            delay: FracDelay::new(256),
            head_shadow_l: SmoothBiquad::new(),
            head_shadow_r: SmoothBiquad::new(),
            pinna_notch: SmoothBiquad::new(),
            elev_presence: SmoothBiquad::new(),
            front_back: SmoothBiquad::new(),
            x: 0.0,
            y: 1.0,
            z: 0.0,
            gain: 1.0,
            delay_l: 0.0,
            delay_r: 0.0,
            gain_l: 0.707,
            gain_r: 0.707,
            last_filter_az: 99.0,
            last_filter_el: 99.0,
            last_height_emph: -1.0,
            initialized: false,
        }
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.head_shadow_l.reset();
        self.head_shadow_r.reset();
        self.pinna_notch.reset();
        self.elev_presence.reset();
        self.front_back.reset();
        self.initialized = false;
    }

    fn set_position(
        &mut self,
        target_x: f32,
        target_y: f32,
        target_z: f32,
        target_gain: f32,
        spread: f32,
        height_emphasis: f32,
    ) {
        let first_init = !self.initialized;
        if first_init {
            self.x = target_x;
            self.y = target_y;
            self.z = target_z;
            self.gain = target_gain;
            self.initialized = true;
        } else {
            let alpha = 0.35;
            self.x += (target_x - self.x) * alpha;
            self.y += (target_y - self.y) * alpha;
            self.z += (target_z - self.z) * alpha;
            self.gain += (target_gain - self.gain) * 0.45;
        }

        let horiz = self.x.hypot(self.y);
        let dist = horiz.hypot(self.z).max(0.18);
        let az = self.x.atan2(self.y);
        let el = (self.z / dist).clamp(-1.0, 1.0).asin();

        let sin_az = az.sin();
        let cos_el = el.cos().clamp(0.0, 1.0);
        let spread_tight = 1.0 - spread.clamp(0.0, 1.0) * 0.55;

        let abs_az = az.abs().min(std::f32::consts::FRAC_PI_2);
        let itd_sec = (HEAD_RADIUS_M / SPEED_OF_SOUND_MS)
            * (abs_az.sin() + abs_az)
            * cos_el
            * spread_tight;
        let itd_samples = (itd_sec * self.sample_rate).clamp(0.0, 48.0);
        if sin_az >= 0.0 {
            self.delay_l = itd_samples;
            self.delay_r = 0.0;
        } else {
            self.delay_l = 0.0;
            self.delay_r = itd_samples;
        }

        let lat = (sin_az * cos_el * spread_tight).clamp(-1.0, 1.0);
        let dist_atten = (1.0 / (0.68 + 0.32 * dist)).clamp(0.62, 1.15);
        let ild_l = ((1.0 - lat * 0.58) * 0.5).clamp(0.12, 1.0).sqrt();
        let ild_r = ((1.0 + lat * 0.58) * 0.5).clamp(0.12, 1.0).sqrt();
        self.gain_l = self.gain * dist_atten * ild_l;
        self.gain_r = self.gain * dist_atten * ild_r;

        if first_init
            || (az - self.last_filter_az).abs() > 0.045
            || (el - self.last_filter_el).abs() > 0.045
            || (height_emphasis - self.last_height_emph).abs() > 0.03
        {
            self.last_filter_az = az;
            self.last_filter_el = el;
            self.last_height_emph = height_emphasis;

            let sr = self.sample_rate;
            let he = height_emphasis.clamp(0.0, 1.5);
            let shadow_amt = (sin_az.abs() * cos_el * spread_tight).clamp(0.0, 1.0);
            let shadow_c = BiquadCoeffs::design(FilterKind::HighShelf, 1450.0, 0.707, -10.5 * shadow_amt, sr);
            let flat_c = BiquadCoeffs::identity();
            if sin_az >= 0.0 {
                self.head_shadow_l.set_target(shadow_c, first_init);
                self.head_shadow_r.set_target(flat_c, first_init);
            } else {
                self.head_shadow_l.set_target(flat_c, first_init);
                self.head_shadow_r.set_target(shadow_c, first_init);
            }

            let el_norm = (el / std::f32::consts::FRAC_PI_2).clamp(-1.0, 1.0);
            let notch_freq = (7200.0 + el_norm * 3200.0).clamp(4800.0, (sr * 0.44).min(12500.0));
            let notch_db = if el_norm > 0.05 {
                -(2.2 + el_norm * 4.2) * he
            } else if el_norm < -0.1 {
                -2.8 * (-el_norm) * he
            } else {
                -0.8 * he
            };
            self.pinna_notch.set_target(
                BiquadCoeffs::design(FilterKind::Peaking, notch_freq, 3.2, notch_db, sr),
                first_init,
            );

            let up_amt = el_norm.max(0.0);
            self.elev_presence.set_target(
                BiquadCoeffs::design(
                    FilterKind::Peaking,
                    (7800.0 + up_amt * 600.0).min(sr * 0.42),
                    1.6,
                    up_amt * 4.2 * he,
                    sr,
                ),
                first_init,
            );

            let rear_amt = (-az.cos()).max(0.0) * cos_el;
            self.front_back.set_target(
                BiquadCoeffs::design(FilterKind::Peaking, 4100.0, 1.15, -3.8 * rear_amt, sr),
                first_init,
            );
        }
    }

    #[inline]
    fn process_sample(&mut self, sample: f32) -> (f32, f32) {
        if sample.abs() < 1e-9 && !self.initialized {
            return (0.0, 0.0);
        }
        let mut s = self.pinna_notch.process(sample);
        s = self.elev_presence.process(s);
        s = self.front_back.process(s);

        self.delay.push(s);
        let raw_l = self.delay.read_frac(self.delay_l);
        let raw_r = self.delay.read_frac(self.delay_r);

        let l = self.head_shadow_l.process(raw_l) * self.gain_l;
        let r = self.head_shadow_r.process(raw_r) * self.gain_r;
        (l, r)
    }
}

/// Complete Studio-Grade Pure-Rust 3D Dolby Atmos Binaural Renderer.
pub struct AtmosBinauralRenderer {
    sample_rate: f32,
    config: AtmosRenderConfig,
    /// Active full-sphere measured HRTF bank (Neumann KU100 SADIE II D1 or Custom `.sofa`).
    spherical_bank: Option<SphericalHrtfBank>,
    loaded_sofa_path: String,
    /// Measured 256-tap 3D FIR convolvers for all 12 bed channels + up to 32 moving 3D objects.
    measured_beds: Vec<MeasuredFirSource>,
    measured_objects: Vec<MeasuredFirSource>,
    /// Analytic fallback spatializers (used when `Analytic3D` is selected).
    analytic_beds: Vec<AnalyticSpatializer>,
    analytic_objects: Vec<AnalyticSpatializer>,
    /// Optional 14-channel measured HeSuVi HRIR convolver for horizontal 7.0 bed channels.
    hrir_convolver: PartitionedHrirConvolver,
    loaded_hrir_path: String,
    /// Phase-coherent 64-bit `f64` LFE 120 Hz low-pass.
    lfe_lp: MultiBiquad,
    /// 4-tap decorrelated cinema room early reflections network.
    early_l: FracDelay,
    early_r: FracDelay,
    refl_damp_l: MultiBiquad,
    refl_damp_r: MultiBiquad,
    /// Transparent 4x oversampled true-peak mastering limiter (-1.0 dBTP, zero soft-clip coloring!).
    limiter: LookaheadLimiter,
    output_gain_lin: f32,
}

impl AtmosBinauralRenderer {
    pub fn new(sample_rate: f32, config: AtmosRenderConfig) -> Self {
        let sr = sample_rate.max(8000.0);
        let analytic_beds: Vec<AnalyticSpatializer> = (0..BED_COUNT_7_1_4)
            .map(|_| AnalyticSpatializer::new(sr))
            .collect();
        let analytic_objects = (0..MAX_DYNAMIC_OBJECTS)
            .map(|_| AnalyticSpatializer::new(sr))
            .collect();
        let measured_beds: Vec<MeasuredFirSource> =
            (0..BED_COUNT_7_1_4).map(|_| MeasuredFirSource::new()).collect();
        let measured_objects: Vec<MeasuredFirSource> =
            (0..MAX_DYNAMIC_OBJECTS).map(|_| MeasuredFirSource::new()).collect();

        let mut lfe_lp = MultiBiquad::new();
        lfe_lp.set_immediate(BiquadCoeffs::design(FilterKind::LowPass, 120.0, 0.707, 0.0, sr));
        let mut refl_damp_l = MultiBiquad::new();
        let mut refl_damp_r = MultiBiquad::new();
        let damp = BiquadCoeffs::design(FilterKind::LowPass, 4400.0, 0.707, 0.0, sr);
        refl_damp_l.set_immediate(damp);
        refl_damp_r.set_immediate(damp);

        let mut renderer = Self {
            sample_rate: sr,
            config: config.clone(),
            spherical_bank: None,
            loaded_sofa_path: String::new(),
            measured_beds,
            measured_objects,
            analytic_beds,
            analytic_objects,
            hrir_convolver: PartitionedHrirConvolver::new(),
            loaded_hrir_path: String::new(),
            lfe_lp,
            early_l: FracDelay::new(4096),
            early_r: FracDelay::new(4096),
            refl_damp_l,
            refl_damp_r,
            limiter: LookaheadLimiter::new(sr),
            output_gain_lin: 10.0_f32.powf(config.output_gain_db / 20.0),
        };
        renderer.sync_engines(&config);
        renderer.init_bed_poses();
        renderer
    }

    fn init_bed_poses(&mut self) {
        let he = self.config.height_emphasis;
        let sr = self.sample_rate;
        for i in 0..BED_COUNT_7_1_4 {
            let [x, y, z] = BED_POSITIONS_7_1_4[i];
            self.analytic_beds[i].set_position(x, y, z, 1.0, 0.0, he);
            if let Some(ref bank) = self.spherical_bank {
                if i != BED_LFE {
                    self.measured_beds[i].update_pose(bank, x, y, z, 1.0, he, sr);
                }
            }
        }
    }

    pub fn update_config(&mut self, config: &AtmosRenderConfig) {
        let height_changed = (config.height_emphasis - self.config.height_emphasis).abs() > 0.01;
        let engine_changed = config.engine != self.config.engine
            || config.hrir_path != self.config.hrir_path
            || config.sofa_path != self.config.sofa_path;
        self.config = config.clone();
        self.output_gain_lin = 10.0_f32.powf(config.output_gain_db.clamp(-18.0, 12.0) / 20.0);
        if engine_changed {
            self.sync_engines(config);
            self.init_bed_poses();
        } else if height_changed {
            self.init_bed_poses();
        }
    }

    fn sync_engines(&mut self, config: &AtmosRenderConfig) {
        let sr_u32 = self.sample_rate.round() as u32;

        // 1. Spherical 3D HRTF Bank (Neumann KU100 or Custom .sofa)
        match config.engine {
            AtmosSpatialEngine::CustomSofa if !config.sofa_path.is_empty() => {
                if self.loaded_sofa_path != config.sofa_path
                    || !matches!(self.spherical_bank, Some(SphericalHrtfBank::CustomSofa { .. }))
                {
                    let limits = SofaLoadLimits::default();
                    let loaded = load_simple_free_field_hrir(Path::new(&config.sofa_path), limits)
                        .and_then(|bank| resample_loaded_hrir_bank(bank, sr_u32, limits));
                    match loaded {
                        Ok(sofa) => {
                            self.loaded_sofa_path = config.sofa_path.clone();
                            self.spherical_bank = Some(SphericalHrtfBank::CustomSofa { bank: sofa.bank });
                            for m in &mut self.measured_beds {
                                m.clear_kernel();
                            }
                            for m in &mut self.measured_objects {
                                m.clear_kernel();
                            }
                        }
                        Err(err) => {
                            log::warn!("Custom SOFA load failed ({err}), falling back to Neumann KU100");
                            self.loaded_sofa_path.clear();
                            self.spherical_bank = global_ku100_bank()
                                .map(|bank| SphericalHrtfBank::Ku100 { bank, target_sr: sr_u32 });
                        }
                    }
                }
            }
            AtmosSpatialEngine::NeumannKu100
            | AtmosSpatialEngine::AtmosHrirPlusKu100
            | AtmosSpatialEngine::CustomSofa => {
                if !matches!(self.spherical_bank, Some(SphericalHrtfBank::Ku100 { .. })) {
                    self.loaded_sofa_path.clear();
                    self.spherical_bank = global_ku100_bank()
                        .map(|bank| SphericalHrtfBank::Ku100 { bank, target_sr: sr_u32 });
                    for m in &mut self.measured_beds {
                        m.clear_kernel();
                    }
                    for m in &mut self.measured_objects {
                        m.clear_kernel();
                    }
                }
            }
            AtmosSpatialEngine::Analytic3D => {
                self.spherical_bank = None;
                self.loaded_sofa_path.clear();
            }
        }

        // 2. Optional 14-channel HeSuVi horizontal cinema HRIR (atmos.wav)
        if config.engine == AtmosSpatialEngine::AtmosHrirPlusKu100 && !config.hrir_path.is_empty() {
            if config.hrir_path != self.loaded_hrir_path || !self.hrir_convolver.has_hrir() {
                match LoadedHrir::load_wav(Path::new(&config.hrir_path), self.sample_rate) {
                    Ok(loaded) => {
                        self.loaded_hrir_path = config.hrir_path.clone();
                        self.hrir_convolver.set_hrir(Some(std::sync::Arc::new(loaded)));
                    }
                    Err(_) => {
                        self.loaded_hrir_path.clear();
                        self.hrir_convolver.set_hrir(None);
                    }
                }
            }
        } else if self.hrir_convolver.has_hrir() {
            self.hrir_convolver.set_hrir(None);
            self.loaded_hrir_path.clear();
        }
    }

    pub fn has_measured_hrir(&self) -> bool {
        self.hrir_convolver.has_hrir()
    }

    pub fn has_spherical_hrtf(&self) -> bool {
        self.spherical_bank.is_some()
    }

    pub fn reset(&mut self) {
        for sp in &mut self.analytic_beds {
            sp.reset();
        }
        for sp in &mut self.analytic_objects {
            sp.reset();
        }
        for m in &mut self.measured_beds {
            m.reset();
        }
        for m in &mut self.measured_objects {
            m.reset();
        }
        self.init_bed_poses();
        self.hrir_convolver.reset();
        self.lfe_lp.reset();
        self.early_l.reset();
        self.early_r.reset();
        self.refl_damp_l.reset();
        self.refl_damp_r.reset();
        self.limiter.reset();
    }

    /// Update a dynamic 3D Atmos object's target pose before rendering a frame/block.
    #[inline]
    pub fn set_object_pose(
        &mut self,
        obj_slot: usize,
        x: f32,
        y: f32,
        z: f32,
        gain: f32,
        spread: f32,
    ) {
        if let Some(ref bank) = self.spherical_bank {
            if let Some(m) = self.measured_objects.get_mut(obj_slot) {
                m.update_pose(bank, x, y, z, gain, self.config.height_emphasis, self.sample_rate);
            }
        } else if let Some(sp) = self.analytic_objects.get_mut(obj_slot) {
            sp.set_position(x, y, z, gain, spread, self.config.height_emphasis);
        }
    }

    /// Render ONE sample of 7.1.4 bed + `dynamic_samples` into transparent binaural stereo `(left, right)`.
    #[inline]
    pub fn render_sample(
        &mut self,
        bed: &[f32; BED_COUNT_7_1_4],
        dynamic_samples: &[f32],
    ) -> (f32, f32) {
        let mut out_l = 0.0_f64;
        let mut out_r = 0.0_f64;

        let use_spherical = self.spherical_bank.is_some();
        let use_hesuvi_horiz = self.config.engine == AtmosSpatialEngine::AtmosHrirPlusKu100
            && self.hrir_convolver.has_hrir();

        // 1. Horizontal 7.0 bed
        if use_hesuvi_horiz {
            let spk7 = [
                bed[BED_L],
                bed[BED_R],
                bed[BED_C],
                bed[BED_LS],
                bed[BED_RS],
                bed[BED_LB],
                bed[BED_RB],
            ];
            let (hl, hr) = self.hrir_convolver.process_frame(spk7);
            out_l += hl as f64;
            out_r += hr as f64;
        } else if use_spherical {
            for &ch in &[BED_L, BED_R, BED_C, BED_LS, BED_RS, BED_LB, BED_RB] {
                let (sl, sr) = self.measured_beds[ch].process_sample(bed[ch]);
                out_l += sl as f64;
                out_r += sr as f64;
            }
        } else {
            for &ch in &[BED_L, BED_R, BED_C, BED_LS, BED_RS, BED_LB, BED_RB] {
                let s = bed[ch];
                if s.abs() > 1e-9 {
                    let (sl, sr) = self.analytic_beds[ch].process_sample(s);
                    out_l += sl as f64;
                    out_r += sr as f64;
                }
            }
        }

        // 2. 4 Overhead Ceiling Height Bed Channels (Tfl, Tfr, Tbl, Tbr)
        if use_spherical {
            for &ch in &[BED_TFL, BED_TFR, BED_TBL, BED_TBR] {
                let (sl, sr) = self.measured_beds[ch].process_sample(bed[ch]);
                out_l += sl as f64;
                out_r += sr as f64;
            }
        } else {
            for &ch in &[BED_TFL, BED_TFR, BED_TBL, BED_TBR] {
                let s = bed[ch];
                if s.abs() > 1e-9 {
                    let (sl, sr) = self.analytic_beds[ch].process_sample(s);
                    out_l += sl as f64;
                    out_r += sr as f64;
                }
            }
        }

        // 3. Dynamic 3D Dolby Atmos Audio Objects
        let n_obj = dynamic_samples.len().min(MAX_DYNAMIC_OBJECTS);
        if use_spherical {
            for i in 0..n_obj {
                let (ol, or) = self.measured_objects[i].process_sample(dynamic_samples[i]);
                out_l += ol as f64;
                out_r += or as f64;
            }
        } else {
            for i in 0..n_obj {
                let (ol, or) = self.analytic_objects[i].process_sample(dynamic_samples[i]);
                out_l += ol as f64;
                out_r += or as f64;
            }
        }

        let mut fl = out_l as f32;
        let mut fr = out_r as f32;

        // 4. Optional subtle cinema room early reflections (scaled down when cinema HRIR is already wet)
        let refl_scale = if use_hesuvi_horiz {
            self.config.room_reflections * 0.25
        } else {
            self.config.room_reflections
        };
        if refl_scale > 0.005 {
            self.early_l.push(fl);
            self.early_r.push(fr);
            let sr_ms = self.sample_rate * 0.001;
            let tap_l = 0.42 * self.early_l.read_frac(11.3 * sr_ms)
                + 0.30 * self.early_r.read_frac(17.7 * sr_ms)
                + 0.20 * self.early_l.read_frac(26.4 * sr_ms)
                + 0.14 * self.early_r.read_frac(37.1 * sr_ms);
            let tap_r = 0.42 * self.early_r.read_frac(12.1 * sr_ms)
                + 0.30 * self.early_l.read_frac(18.9 * sr_ms)
                + 0.20 * self.early_r.read_frac(27.8 * sr_ms)
                + 0.14 * self.early_l.read_frac(38.5 * sr_ms);
            let damp_l = self.refl_damp_l.process_sample(0, tap_l);
            let damp_r = self.refl_damp_r.process_sample(0, tap_r);
            let amt = refl_scale.clamp(0.0, 1.0) * 0.17;
            fl += damp_l * amt;
            fr += damp_r * amt;
        }

        // 5. Phase-coherent 64-bit `f64` LFE sub-bass addition (120 Hz LPF, equal-power dual-mono)
        let lfe = self.lfe_lp.process_sample(0, bed[BED_LFE]) * 0.72;
        fl = (fl + lfe) * self.output_gain_lin;
        fr = (fr + lfe) * self.output_gain_lin;

        // 6. Transparent 4x Oversampled Intersample True-Peak Mastering Limiter (-1.0 dBTP)
        let mut pair = [
            if fl.is_finite() { fl } else { 0.0 },
            if fr.is_finite() { fl } else { 0.0 },
        ];
        pair[1] = if fr.is_finite() { fr } else { 0.0 };
        self.limiter.process_interleaved(&mut pair, 2, true);
        (pair[0], pair[1])
    }
}

#[cfg(test)]
mod generator {
    use super::*;

    /// Reproducible studio HRIR generator: extracts exact ITU-R BS.775 7.1 virtual speaker positions
    /// from SADIE II D1 (Neumann KU100) and SADIE II D2 (KEMAR) into 14-channel HeSuVi-layout
    /// 48 kHz IEEE-float WAV files (~14.4 KB each) for zero-external-file system-wide APO convolution.
    #[test]
    #[ignore]
    fn generate_baked_studio_hrirs() {
        // ITU-R BS.775 7.1 speaker positions in Tuner DAMF coordinates (x: -1 L..+1 R, y: +1 F..-1 B, z: 0)
        // Order: 0=L (-30°), 1=R (+30°), 2=C (0°), 3=SL (-90°), 4=SR (+90°), 5=RL (-135°), 6=RR (+135°)
        let positions: [(f64, f64, f64); 7] = [
            (-0.5, 0.866_025_4, 0.0),          // L  (-30°)
            (0.5, 0.866_025_4, 0.0),           // R  (+30°)
            (0.0, 1.0, 0.0),                   // C  (0°)
            (-1.0, 0.0, 0.0),                  // SL (-90°)
            (1.0, 0.0, 0.0),                   // SR (+90°)
            (-0.707_106_78, -0.707_106_78, 0.0), // RL (-135°)
            (0.707_106_78, -0.707_106_78, 0.0),  // RR (+135°)
        ];
        // Exact HeSuVi 14-channel layout mapping: (left_ear_ch, right_ear_ch) per speaker
        const HESUVI_MAP: [(usize, usize); 7] = [
            (0, 1),   // L
            (8, 7),   // R
            (6, 13),  // C
            (2, 3),   // SL
            (10, 9),  // SR
            (4, 5),   // RL
            (12, 11), // RR
        ];

        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("dsp");
        for (builtin, filename) in [
            (BuiltinHrtf::SadieD1Ku100, "ku100_71_48k.wav"),
            (BuiltinHrtf::SadieD2Kemar, "kemar_71_48k.wav"),
        ] {
            let loaded = load_builtin_hrir_f32(builtin).expect("load builtin HRTF");
            let bank = ListenerOrientationHrirBank::new(Arc::new(loaded.bank));
            let mut ch_taps: Vec<Vec<f32>> = vec![Vec::new(); 14];
            let mut max_len = 0usize;

            for (spk, &(x, y, z)) in positions.iter().enumerate() {
                let res = bank
                    .resolve(CartesianPosition::new(x, y, z))
                    .expect("resolve 7.1 speaker HRIR");
                let l: Vec<f32> = res.pair.left_taps().iter().map(|&v| v as f32).collect();
                let r: Vec<f32> = res.pair.right_taps().iter().map(|&v| v as f32).collect();
                max_len = max_len.max(l.len()).max(r.len());
                let (ch_l, ch_r) = HESUVI_MAP[spk];
                ch_taps[ch_l] = l;
                ch_taps[ch_r] = r;
            }
            for ch in &mut ch_taps {
                ch.resize(max_len, 0.0);
            }

            // Normalize diffuse stereo loudness so L+R+C+SL+SR+RL+RR stereo-upmixed playback matches dry 0 dB!
            // Compute average total energy across L & R ipsilateral + contralateral front-left speaker (DC-10kHz proxy)
            let front_l_energy: f64 = ch_taps[0].iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>()
                + ch_taps[1].iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
            let front_r_energy: f64 = ch_taps[7].iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>()
                + ch_taps[8].iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
            let avg_rms = (0.5 * (front_l_energy + front_r_energy)).sqrt().max(1e-6);
            // Target speaker pair RMS = 0.72 so stereo-upmixed 7.1 matches 0 dB dry loudness cleanly
            let scale = (0.72 / avg_rms) as f32;
            for ch in &mut ch_taps {
                for s in ch.iter_mut() {
                    *s *= scale;
                }
            }

            // Write standard 14-channel 48 kHz 32-bit IEEE float RIFF WAVE
            let data_bytes = (max_len * 14 * 4) as u32;
            let mut wav = Vec::with_capacity(44 + data_bytes as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE_FLOAT
            wav.extend_from_slice(&14u16.to_le_bytes());
            wav.extend_from_slice(&48000u32.to_le_bytes());
            wav.extend_from_slice(&(48000u32 * 14 * 4).to_le_bytes());
            wav.extend_from_slice(&(14u16 * 4).to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_bytes.to_le_bytes());
            for f in 0..max_len {
                for ch in 0..14 {
                    wav.extend_from_slice(&ch_taps[ch][f].to_le_bytes());
                }
            }

            let out_path = out_dir.join(filename);
            std::fs::write(&out_path, &wav).expect("write baked HRIR wav");
            println!(
                "Generated {} ({} bytes, {} taps/ch, avg_rms={:.4}, scale={:.4})",
                out_path.display(),
                wav.len(),
                max_len,
                avg_rms,
                scale
            );
        }
    }
}
