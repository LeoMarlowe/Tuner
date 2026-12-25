//! Flagship Binaural Spatial Audio, Studio HRIR Convolution, Hadamard FDN Room, and Natural Crossfeed Engine:
//! 1. **Built-in Studio-Measured Neumann KU100 (`SADIE II D1`) & KEMAR (`SADIE II D2`) 14-Channel HRIRs**
//!    baked directly into `tuner-core` (~14.4 KB each, ZERO external files required!) with 16-lobe `f64`
//!    sinc sample-rate conversion and 64-partition FFT convolution + Cavern 120 Hz bass-preservation crossover.
//! 2. **4-Channel Hadamard Feedback Delay Network (FDN) Studio Room** with prime-number delay lengths,
//!    unitary orthogonal diffusion, `f64` wall absorption damping, and 180 Hz bass cleanup (zero metallic ringing).
//! 3. **Zero-Latency Analytic Binaural HRTF** fallback + external 14-channel HeSuVi `.wav` HRIR support.
//! 4. **Natural Audiophile Headphone Crossfeed** (Meier/Bauer 260 us ITD + 700 Hz head-shadow filter with
//!    complementary flat-response compensation) for fatigue-free stereo music imaging.

use super::biquad::{BiquadCoeffs, FilterKind, MultiBiquad};
use super::fft::{Complex, FftPlan};
use crate::ipc::HRIR_PATH_CAP;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

const BLOCK_SIZE: usize = 256;
const FFT_SIZE: usize = BLOCK_SIZE * 2;
const MAX_PARTITIONS: usize = 64; // Up to 16,384 samples (~341 ms at 48 kHz)

/// Baked-in studio-measured 14-channel 7.1 Neumann KU100 (SADIE II D1, 48 kHz, 256 taps/ch, ~14.4 KB).
const BAKED_KU100_WAV: &[u8] = include_bytes!("ku100_71_48k.wav");
/// Baked-in studio-measured 14-channel 7.1 KEMAR (SADIE II D2, 48 kHz, 256 taps/ch, ~14.4 KB).
const BAKED_KEMAR_WAV: &[u8] = include_bytes!("kemar_71_48k.wav");

/// Small fixed-size delay line with linear interpolation for fractional ITD, crossfeed & FDN room lines.
#[derive(Clone)]
struct DelayLine {
    buf: Vec<f32>,
    write: usize,
    mask: usize,
}

impl DelayLine {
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

/// 2nd-order Butterworth bass-preservation crossover (~120 Hz),
/// keeping sub-bass phase-coherent and punchy around binaural HRIR convolution.
#[derive(Clone)]
struct BassSplit {
    lp_l: MultiBiquad,
    lp_r: MultiBiquad,
    hp_l: MultiBiquad,
    hp_r: MultiBiquad,
}

impl BassSplit {
    fn new(sample_rate: f32, freq: f32) -> Self {
        let mut s = Self {
            lp_l: MultiBiquad::new(),
            lp_r: MultiBiquad::new(),
            hp_l: MultiBiquad::new(),
            hp_r: MultiBiquad::new(),
        };
        s.configure(sample_rate, freq);
        s
    }

    fn configure(&mut self, sample_rate: f32, freq: f32) {
        let lp = BiquadCoeffs::design(FilterKind::LowPass, freq, 0.7071, 0.0, sample_rate);
        let hp = BiquadCoeffs::design(FilterKind::HighPass, freq, 0.7071, 0.0, sample_rate);
        self.lp_l.set_immediate(lp);
        self.lp_r.set_immediate(lp);
        self.hp_l.set_immediate(hp);
        self.hp_r.set_immediate(hp);
    }

    fn reset(&mut self) {
        self.lp_l.reset();
        self.lp_r.reset();
        self.hp_l.reset();
        self.hp_r.reset();
    }

    #[inline]
    fn split(&mut self, l: f32, r: f32) -> ((f32, f32), (f32, f32)) {
        let low_l = self.lp_l.process_sample(0, l);
        let low_r = self.lp_r.process_sample(0, r);
        let hi_l = self.hp_l.process_sample(0, l);
        let hi_r = self.hp_r.process_sample(0, r);
        ((low_l, low_r), (hi_l, hi_r))
    }
}

/// 4-Channel Orthogonal Hadamard Feedback Delay Network (FDN) Studio Room.
/// Replaces metallic 4-tap comb reverb with smooth, diffuse, non-ringing studio/cinema acoustics:
/// - 4 mutually-prime delay lines (11.1 ms, 17.3 ms, 23.9 ms, 31.7 ms) scaled by `room_size`
/// - Unitary 4x4 Hadamard feedback mixing matrix (`H4 * 0.5`)
/// - 180 Hz input HPF (keeps bass tight and never boomy) + 4.4 kHz `f64` wall-absorption LPF per line
struct StudioRoomFdn {
    sample_rate: f32,
    lines: [DelayLine; 4],
    damp: [MultiBiquad; 4],
    in_hp: MultiBiquad,
}

impl StudioRoomFdn {
    fn new(sample_rate: f32) -> Self {
        let mut fdn = Self {
            sample_rate: sample_rate.max(8000.0),
            lines: [
                DelayLine::new(8192),
                DelayLine::new(8192),
                DelayLine::new(16384),
                DelayLine::new(16384),
            ],
            damp: std::array::from_fn(|_| MultiBiquad::new()),
            in_hp: MultiBiquad::new(),
        };
        fdn.configure(sample_rate);
        fdn
    }

    fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
        let lp = BiquadCoeffs::design(FilterKind::LowPass, 4400.0, 0.7071, 0.0, self.sample_rate);
        for d in &mut self.damp {
            d.set_immediate(lp);
        }
        self.in_hp.set_immediate(BiquadCoeffs::design(
            FilterKind::HighPass,
            180.0,
            0.7071,
            0.0,
            self.sample_rate,
        ));
    }

    fn reset(&mut self) {
        for l in &mut self.lines {
            l.reset();
        }
        for d in &mut self.damp {
            d.reset();
        }
        self.in_hp.reset();
    }

    #[inline]
    fn process_stereo(&mut self, in_l: f32, in_r: f32, room_size: f32, wet_scale: f32) -> (f32, f32) {
        let rs = room_size.clamp(0.0, 1.0);
        if rs < 0.015 || wet_scale < 1e-4 {
            return (0.0, 0.0);
        }
        let ms = self.sample_rate * 0.001;
        let len_scale = 0.62 + rs * 0.88;
        let d0 = self.lines[0].read_frac(11.1 * ms * len_scale);
        let d1 = self.lines[1].read_frac(17.3 * ms * len_scale);
        let d2 = self.lines[2].read_frac(23.9 * ms * len_scale);
        let d3 = self.lines[3].read_frac(31.7 * ms * len_scale);

        // Apply wall-absorption low-pass damping in f64
        let f0 = self.damp[0].process_sample(0, d0);
        let f1 = self.damp[1].process_sample(0, d1);
        let f2 = self.damp[2].process_sample(0, d2);
        let f3 = self.damp[3].process_sample(0, d3);

        // Unitary 4x4 Hadamard orthogonal mixing matrix (guaranteed stable, zero metallic flutter)
        let fb = 0.10 + rs * 0.30; // 0.10 (tight studio) .. 0.40 (cinema dome)
        let h0 = 0.5 * (f0 + f1 + f2 + f3) * fb;
        let h1 = 0.5 * (f0 - f1 + f2 - f3) * fb;
        let h2 = 0.5 * (f0 + f1 - f2 - f3) * fb;
        let h3 = 0.5 * (f0 - f1 - f2 + f3) * fb;

        // Clean bass-free stereo injection
        let x_l = self.in_hp.process_sample(0, in_l);
        let x_r = self.in_hp.process_sample(1, in_r);
        let mid = 0.5 * (x_l + x_r);
        let side = 0.5 * (x_l - x_r);

        self.lines[0].push(x_l * 0.70 + h0);
        self.lines[1].push(x_r * 0.70 + h1);
        self.lines[2].push(mid * 0.65 + h2);
        self.lines[3].push(side * 0.65 + h3);

        // Decorrelated stereo tap-out (L gets +d0 - d2 + d3, R gets +d1 + d2 - d3)
        let gain = rs * 0.145 * wet_scale;
        let out_l = (d0 * 0.50 + d2 * 0.30 + d3 * 0.25 + d1 * 0.15) * gain;
        let out_r = (d1 * 0.50 + d2 * 0.30 - d3 * 0.25 + d0 * 0.15) * gain;
        (out_l, out_r)
    }
}

/// Natural Audiophile Headphone Crossfeed (Meier / Bauer Acoustic Nearfield Model).
/// Places hard-panned stereo music naturally in front of your forehead like studio monitors —
/// zero reverb, zero tonal coloration, dramatically lower listening fatigue on headphones.
pub struct HeadphoneCrossfeed {
    sample_rate: f32,
    delay_l: DelayLine,
    delay_r: DelayLine,
    lp_l_to_r: MultiBiquad,
    lp_r_to_l: MultiBiquad,
    comp_shelf: MultiBiquad,
    last_amount: f32,
    active_mix: f32,
}

impl HeadphoneCrossfeed {
    pub fn new(sample_rate: f32) -> Self {
        let mut cf = Self {
            sample_rate: sample_rate.max(8000.0),
            delay_l: DelayLine::new(128),
            delay_r: DelayLine::new(128),
            lp_l_to_r: MultiBiquad::new(),
            lp_r_to_l: MultiBiquad::new(),
            comp_shelf: MultiBiquad::new(),
            last_amount: -1.0,
            active_mix: 0.0,
        };
        cf.configure(sample_rate);
        cf
    }

    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
        // Acoustic head-shadow low-pass at 700 Hz (Q = 0.65 gentle Butterworth slope)
        let lp = BiquadCoeffs::design(FilterKind::LowPass, 700.0, 0.65, 0.0, self.sample_rate);
        self.lp_l_to_r.set_immediate(lp);
        self.lp_r_to_l.set_immediate(lp);
        self.last_amount = -1.0;
    }

    pub fn reset(&mut self) {
        self.delay_l.reset();
        self.delay_r.reset();
        self.lp_l_to_r.reset();
        self.lp_r_to_l.reset();
        self.comp_shelf.reset();
        self.active_mix = 0.0;
    }

    pub fn process_interleaved(
        &mut self,
        buf: &mut [f32],
        channels: usize,
        enabled: bool,
        amount: f32,
    ) {
        if channels < 2 || buf.is_empty() {
            return;
        }
        let amt = if enabled { amount.clamp(0.0, 1.0) } else { 0.0 };
        let target_mix = if amt > 0.005 { 1.0_f32 } else { 0.0_f32 };
        if target_mix == 0.0 && self.active_mix <= 1e-4 {
            self.active_mix = 0.0;
            return;
        }

        if (amt - self.last_amount).abs() > 0.005 {
            self.last_amount = amt;
            // Subtle high-shelf lift preserves exact neutral loudness above 700 Hz where crossfeed rolls off
            let comp = BiquadCoeffs::design(
                FilterKind::HighShelf,
                700.0,
                0.7071,
                0.85 * amt,
                self.sample_rate,
            );
            self.comp_shelf.set_target(comp);
        }

        let itd_samples = 0.00026 * self.sample_rate; // 260 us natural +-30 deg studio monitor ITD
        let xfeed_gain = 0.34 * amt;
        let direct_norm = 1.0 / (1.0 + xfeed_gain * 0.45);
        let step = 1.0 / (0.015 * self.sample_rate).max(1.0);

        for frame in buf.chunks_exact_mut(channels) {
            if (target_mix - self.active_mix).abs() > step {
                self.active_mix += (target_mix - self.active_mix).signum() * step;
            } else {
                self.active_mix = target_mix;
            }
            let wet = self.active_mix;
            let dry = 1.0 - wet;

            let l_in = frame[0];
            let r_in = frame[1];
            self.delay_l.push(l_in);
            self.delay_r.push(r_in);

            let r_to_l = self.lp_r_to_l.process_sample(0, self.delay_r.read_frac(itd_samples));
            let l_to_r = self.lp_l_to_r.process_sample(0, self.delay_l.read_frac(itd_samples));

            let l_dir = self.comp_shelf.process_sample(0, l_in);
            let r_dir = self.comp_shelf.process_sample(1, r_in);

            let out_l = (l_dir + r_to_l * xfeed_gain) * direct_norm;
            let out_r = (r_dir + l_to_r * xfeed_gain) * direct_norm;

            frame[0] = l_in * dry + out_l * wet;
            frame[1] = r_in * dry + out_r * wet;
        }
    }
}

/// Pre-parsed 14-channel HeSuVi / Studio HRIR impulse responses (7 virtual speakers x 2 ears).
/// Channel layout matches HeSuVi's exact 14-channel order:
/// 0: L->L,  1: L->R,   2: SL->L, 3: SL->R, 4: RL->L, 5: RL->R, 6: C->L,
/// 7: R->R,  8: R->L,   9: SR->R, 10: SR->L, 11: RR->R, 12: RR->L, 13: C->R
#[derive(Clone)]
pub struct LoadedHrir {
    pub path: String,
    pub sample_rate: u32,
    pub num_partitions: usize,
    /// `true` for baked studio anechoic HRIRs (KU100 / KEMAR) so FDN room acoustics apply at full fidelity.
    pub is_anechoic: bool,
    /// `ir_spectra[partition][speaker_idx][ear_idx][bin]`
    /// Speaker order: 0=L, 1=R, 2=C, 3=SL, 4=SR, 5=RL, 6=RR. Ear: 0=Left, 1=Right.
    pub ir_spectra: Vec<[[Vec<Complex>; 2]; 7]>,
}

impl LoadedHrir {
    /// Load a baked-in studio dummy-head 14-channel HRIR (Neumann KU100 or KEMAR) with zero disk I/O!
    pub fn load_baked_ku100(target_sample_rate: f32) -> Result<Self, String> {
        Self::load_wav_bytes("__ku100__", BAKED_KU100_WAV, target_sample_rate, true)
    }

    pub fn load_baked_kemar(target_sample_rate: f32) -> Result<Self, String> {
        Self::load_wav_bytes("__kemar__", BAKED_KEMAR_WAV, target_sample_rate, true)
    }

    /// Load a 14-channel IEEE-float or 16/24-bit PCM HeSuVi `.wav` HRIR file from disk.
    pub fn load_wav(path: &Path, target_sample_rate: f32) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("read error: {e}"))?;
        let name = path.to_string_lossy().into_owned();
        let is_dry = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.ends_with('-'))
            .unwrap_or(false);
        Self::load_wav_bytes(&name, &bytes, target_sample_rate, is_dry)
    }

    pub fn load_wav_bytes(
        label: &str,
        bytes: &[u8],
        target_sample_rate: f32,
        is_anechoic: bool,
    ) -> Result<Self, String> {
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err("Not a valid RIFF WAVE file".into());
        }

        let mut offset = 12usize;
        let mut audio_format = 0u16;
        let mut num_channels = 0u16;
        let mut sample_rate = 48000u32;
        let mut bits_per_sample = 0u16;
        let mut data_slice: Option<&[u8]> = None;

        while offset + 8 <= bytes.len() {
            let chunk_id = &bytes[offset..offset + 4];
            let chunk_size =
                u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            let payload_start = offset + 8;
            let payload_end = (payload_start + chunk_size).min(bytes.len());
            if chunk_id == b"fmt " && chunk_size >= 16 {
                audio_format = u16::from_le_bytes([bytes[payload_start], bytes[payload_start + 1]]);
                num_channels =
                    u16::from_le_bytes([bytes[payload_start + 2], bytes[payload_start + 3]]);
                sample_rate = u32::from_le_bytes(
                    bytes[payload_start + 4..payload_start + 8].try_into().unwrap(),
                );
                bits_per_sample =
                    u16::from_le_bytes([bytes[payload_start + 14], bytes[payload_start + 15]]);
                if audio_format == 0xFFFE && chunk_size >= 40 {
                    audio_format =
                        u16::from_le_bytes([bytes[payload_start + 24], bytes[payload_start + 25]]);
                }
            } else if chunk_id == b"data" {
                data_slice = Some(&bytes[payload_start..payload_end]);
            }
            offset = payload_start + chunk_size + (chunk_size & 1);
        }

        let raw = data_slice.ok_or_else(|| "Missing WAV data chunk".to_string())?;
        if num_channels != 14 {
            return Err(format!(
                "Expected 14-channel HeSuVi HRIR WAV, got {num_channels} channels"
            ));
        }

        let bytes_per_sample = (bits_per_sample / 8) as usize;
        if bytes_per_sample == 0 {
            return Err("Invalid bits per sample".into());
        }
        let frame_stride = bytes_per_sample * 14;
        let num_frames = raw.len() / frame_stride;
        if num_frames == 0 {
            return Err("Empty HRIR WAV".into());
        }

        let mut ch_data: Vec<Vec<f32>> = (0..14).map(|_| Vec::with_capacity(num_frames)).collect();
        for f in 0..num_frames {
            let base = f * frame_stride;
            for ch in 0..14 {
                let p = base + ch * bytes_per_sample;
                let s = match (audio_format, bits_per_sample) {
                    (3, 32) => f32::from_le_bytes(raw[p..p + 4].try_into().unwrap()),
                    (1, 16) => i16::from_le_bytes([raw[p], raw[p + 1]]) as f32 / 32768.0,
                    (1, 24) => {
                        let v = (raw[p] as i32)
                            | ((raw[p + 1] as i32) << 8)
                            | ((raw[p + 2] as i8 as i32) << 16);
                        v as f32 / 8388608.0
                    }
                    (1, 32) => i32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as f32 / 2147483648.0,
                    _ => {
                        return Err(format!(
                            "Unsupported WAV format={audio_format}, bits={bits_per_sample}"
                        ))
                    }
                };
                ch_data[ch].push(if s.is_finite() { s } else { 0.0 });
            }
        }

        // 16-lobe Hann-windowed f64 Sinc FIR resampler if endpoint rate != HRIR rate
        let target_sr = target_sample_rate.max(8000.0) as f64;
        let src_sr = sample_rate as f64;
        let ratio = src_sr / target_sr;
        let resampled: Vec<Vec<f32>> = if (ratio - 1.0).abs() > 0.002 {
            let out_len = ((num_frames as f64) / ratio).round().max(1.0) as usize;
            let cutoff = (target_sr / src_sr).min(1.0);
            let lobes = 16.0_f64;
            let radius = lobes / cutoff;
            let half_w = radius.ceil() as isize;
            let fir_scale = ratio;
            ch_data
                .into_iter()
                .map(|src| {
                    let mut dst = Vec::with_capacity(out_len);
                    let src_len = src.len() as isize;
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
                                acc += (src[k as usize] as f64) * w;
                            }
                        }
                        if wsum.abs() > 1e-12 {
                            acc /= wsum;
                        }
                        dst.push((acc * fir_scale) as f32);
                    }
                    dst
                })
                .collect()
        } else {
            ch_data
        };

        let ir_len = resampled[0].len().min(MAX_PARTITIONS * BLOCK_SIZE);
        let num_partitions = ir_len.div_ceil(BLOCK_SIZE).clamp(1, MAX_PARTITIONS);
        let plan = FftPlan::new(FFT_SIZE);

        const HESUVI_MAP: [(usize, usize); 7] = [
            (0, 1),   // L
            (8, 7),   // R
            (6, 13),  // C
            (2, 3),   // SL
            (10, 9),  // SR
            (4, 5),   // RL
            (12, 11), // RR
        ];

        let mut ir_spectra: Vec<[[Vec<Complex>; 2]; 7]> = Vec::with_capacity(num_partitions);
        let mut fft_buf = vec![Complex::zero(); FFT_SIZE];

        for p in 0..num_partitions {
            let start = p * BLOCK_SIZE;
            let end = (start + BLOCK_SIZE).min(ir_len);
            let mut part_arr: [[Vec<Complex>; 2]; 7] = Default::default();
            for spk in 0..7 {
                let (ch_l, ch_r) = HESUVI_MAP[spk];
                for (ear, ch_idx) in [ch_l, ch_r].into_iter().enumerate() {
                    fft_buf.fill(Complex::zero());
                    for (k, &s) in resampled[ch_idx][start..end].iter().enumerate() {
                        fft_buf[k] = Complex::new(s, 0.0);
                    }
                    plan.forward(&mut fft_buf);
                    part_arr[spk][ear] = fft_buf.clone();
                }
            }
            ir_spectra.push(part_arr);
        }

        Ok(Self {
            path: label.to_string(),
            sample_rate,
            num_partitions,
            is_anechoic,
            ir_spectra,
        })
    }
}

/// Real-time uniformly partitioned FFT convolver for 7 virtual speakers -> 2 binaural ears.
pub(crate) struct PartitionedHrirConvolver {
    plan: FftPlan,
    hrir: Option<Arc<LoadedHrir>>,
    in_buf: [[f32; BLOCK_SIZE]; 7],
    prev_in: [[f32; BLOCK_SIZE]; 7],
    fdl: Vec<Vec<Vec<Complex>>>,
    fdl_head: usize,
    fft_scratch: Vec<Complex>,
    acc_l: Vec<Complex>,
    acc_r: Vec<Complex>,
    out_l: [f32; BLOCK_SIZE],
    out_r: [f32; BLOCK_SIZE],
    pos: usize,
}

impl PartitionedHrirConvolver {
    pub(crate) fn new() -> Self {
        Self {
            plan: FftPlan::new(FFT_SIZE),
            hrir: None,
            in_buf: [[0.0; BLOCK_SIZE]; 7],
            prev_in: [[0.0; BLOCK_SIZE]; 7],
            fdl: (0..7)
                .map(|_| (0..MAX_PARTITIONS).map(|_| vec![Complex::zero(); FFT_SIZE]).collect())
                .collect(),
            fdl_head: 0,
            fft_scratch: vec![Complex::zero(); FFT_SIZE],
            acc_l: vec![Complex::zero(); FFT_SIZE],
            acc_r: vec![Complex::zero(); FFT_SIZE],
            out_l: [0.0; BLOCK_SIZE],
            out_r: [0.0; BLOCK_SIZE],
            pos: 0,
        }
    }

    /// Replace the active HRIR pointer and return the previous `Arc` so the caller can drop it
    /// off the real-time audio thread (0 heap allocations or deallocations!).
    pub(crate) fn swap_hrir(&mut self, hrir: Option<Arc<LoadedHrir>>) -> Option<Arc<LoadedHrir>> {
        let prev = std::mem::replace(&mut self.hrir, hrir);
        self.reset();
        prev
    }

    pub(crate) fn set_hrir(&mut self, hrir: Option<Arc<LoadedHrir>>) {
        let _ = self.swap_hrir(hrir);
    }

    pub(crate) fn has_hrir(&self) -> bool {
        self.hrir.is_some()
    }

    pub(crate) fn is_anechoic_hrir(&self) -> bool {
        self.hrir.as_ref().map(|h| h.is_anechoic).unwrap_or(true)
    }

    pub(crate) fn reset(&mut self) {
        self.in_buf = [[0.0; BLOCK_SIZE]; 7];
        self.prev_in = [[0.0; BLOCK_SIZE]; 7];
        for spk in &mut self.fdl {
            for slot in spk {
                slot.fill(Complex::zero());
            }
        }
        self.fdl_head = 0;
        self.out_l = [0.0; BLOCK_SIZE];
        self.out_r = [0.0; BLOCK_SIZE];
        self.pos = 0;
    }

    #[inline]
    pub(crate) fn process_frame(&mut self, spk_in: [f32; 7]) -> (f32, f32) {
        for s in 0..7 {
            self.in_buf[s][self.pos] = spk_in[s];
        }
        let y = (self.out_l[self.pos], self.out_r[self.pos]);
        self.pos += 1;
        if self.pos >= BLOCK_SIZE {
            self.pos = 0;
            self.convolve_block();
        }
        y
    }

    fn convolve_block(&mut self) {
        let Some(hrir) = &self.hrir else {
            self.out_l.fill(0.0);
            self.out_r.fill(0.0);
            return;
        };

        let n_parts = hrir.num_partitions;
        self.acc_l.fill(Complex::zero());
        self.acc_r.fill(Complex::zero());

        for spk in 0..7 {
            for k in 0..BLOCK_SIZE {
                self.fft_scratch[k] = Complex::new(self.prev_in[spk][k], 0.0);
                self.fft_scratch[k + BLOCK_SIZE] = Complex::new(self.in_buf[spk][k], 0.0);
            }
            self.prev_in[spk] = self.in_buf[spk];
            self.plan.forward(&mut self.fft_scratch);
            self.fdl[spk][self.fdl_head].copy_from_slice(&self.fft_scratch);

            for p in 0..n_parts {
                let slot = (self.fdl_head + MAX_PARTITIONS - p) % MAX_PARTITIONS;
                let x_spec = &self.fdl[spk][slot];
                let hl = &hrir.ir_spectra[p][spk][0];
                let hr = &hrir.ir_spectra[p][spk][1];
                for bin in 0..FFT_SIZE {
                    let x = x_spec[bin];
                    let yl = x.mul(hl[bin]);
                    let yr = x.mul(hr[bin]);
                    self.acc_l[bin].re += yl.re;
                    self.acc_l[bin].im += yl.im;
                    self.acc_r[bin].re += yr.re;
                    self.acc_r[bin].im += yr.im;
                }
            }
        }

        self.fdl_head = (self.fdl_head + 1) % MAX_PARTITIONS;

        self.plan.inverse(&mut self.acc_l);
        self.plan.inverse(&mut self.acc_r);

        for k in 0..BLOCK_SIZE {
            self.out_l[k] = self.acc_l[k + BLOCK_SIZE].re;
            self.out_r[k] = self.acc_r[k + BLOCK_SIZE].re;
        }
    }
}

enum HrirWorkerCmd {
    LoadWav {
        path_buf: [u8; HRIR_PATH_CAP],
        path_len: usize,
        sample_rate: f32,
    },
    DropOld(Arc<LoadedHrir>),
    Shutdown,
}

struct HrirLoadedMsg {
    path_buf: [u8; HRIR_PATH_CAP],
    path_len: usize,
    sample_rate: f32,
    hrir: Option<Arc<LoadedHrir>>,
}

/// Dedicated off-thread HRIR loader & garbage collector so custom HeSuVi `.wav` disk I/O,
/// 16-lobe sinc resampling, FFT precomputation, and `LoadedHrir` drops NEVER touch the RT audio thread.
/// Cleanly shuts down and joins on `Drop` so `tuner_apo.dll` unloads with zero dangling threads.
struct HrirWorker {
    req_tx: mpsc::SyncSender<HrirWorkerCmd>,
    res_rx: mpsc::Receiver<HrirLoadedMsg>,
    handle: Option<JoinHandle<()>>,
}

impl HrirWorker {
    fn spawn() -> Option<Self> {
        let (req_tx, req_rx) = mpsc::sync_channel::<HrirWorkerCmd>(8);
        let (res_tx, res_rx) = mpsc::sync_channel::<HrirLoadedMsg>(4);
        let handle = std::thread::Builder::new()
            .name("tuner-hrir-loader".into())
            .spawn(move || {
                while let Ok(cmd) = req_rx.recv() {
                    match cmd {
                        HrirWorkerCmd::LoadWav {
                            path_buf,
                            path_len,
                            sample_rate,
                        } => {
                            let len = path_len.min(HRIR_PATH_CAP);
                            let hrir = std::str::from_utf8(&path_buf[..len])
                                .ok()
                                .and_then(|s| LoadedHrir::load_wav(Path::new(s), sample_rate).ok())
                                .map(Arc::new);
                            let _ = res_tx.try_send(HrirLoadedMsg {
                                path_buf,
                                path_len: len,
                                sample_rate,
                                hrir,
                            });
                        }
                        HrirWorkerCmd::DropOld(old) => {
                            drop(old);
                        }
                        HrirWorkerCmd::Shutdown => break,
                    }
                }
            })
            .ok()?;
        Some(Self {
            req_tx,
            res_rx,
            handle: Some(handle),
        })
    }

    #[inline]
    fn request_load(&self, path_buf: [u8; HRIR_PATH_CAP], path_len: usize, sample_rate: f32) {
        let _ = self.req_tx.try_send(HrirWorkerCmd::LoadWav {
            path_buf,
            path_len,
            sample_rate,
        });
    }

    #[inline]
    fn defer_drop(&self, old: Arc<LoadedHrir>) {
        // Only offload if this is the last strong reference (cached KU100/KEMAR have strong_count >= 2
        // and decrementing their refcount does zero heap deallocation).
        if Arc::strong_count(&old) == 1 {
            let _ = self.req_tx.try_send(HrirWorkerCmd::DropOld(old));
        }
    }

    #[inline]
    fn try_recv(&self) -> Option<HrirLoadedMsg> {
        self.res_rx.try_recv().ok()
    }
}

impl Drop for HrirWorker {
    fn drop(&mut self) {
        let _ = self.req_tx.try_send(HrirWorkerCmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Complete Flagship Surround Virtualizer (supports 2ch, 6ch 5.1, and 8ch 7.1 input):
/// Defaults out-of-the-box to studio-measured **Neumann KU100 (SADIE II D1)** 14ch HRIR +
/// **4-Channel Hadamard FDN Studio Room** with zero external files required and strictly
/// zero real-time heap allocations, deallocations, or disk I/O during playback & HRIR switching!
pub struct SurroundVirtualizer {
    sample_rate: f32,
    bass_split: BassSplit,
    // Analytic binaural ear-crossfeed / head-shadow / pinna filters (used when explicit Analytic mode chosen)
    shadow_l_to_r: MultiBiquad,
    shadow_r_to_l: MultiBiquad,
    rear_pinna_l: MultiBiquad,
    rear_pinna_r: MultiBiquad,
    delay_l: DelayLine,
    delay_r: DelayLine,
    delay_center: DelayLine,
    // 4-Channel Orthogonal Hadamard FDN Studio Room
    room_fdn: StudioRoomFdn,
    // Pre-loaded & cached studio HRIRs (built in non-RT `configure()` so RT switching is a 0-alloc Arc swap!)
    baked_ku100: Option<Arc<LoadedHrir>>,
    baked_kemar: Option<Arc<LoadedHrir>>,
    // Partitioned 14-channel measured HRIR convolver (Baked KU100 / Baked KEMAR / External HeSuVi WAV)
    convolver: PartitionedHrirConvolver,
    // Fixed stack buffer for active HRIR path (0 heap allocations on RT path comparison/update!)
    loaded_path_buf: [u8; HRIR_PATH_CAP],
    loaded_path_len: usize,
    // Off-thread worker for external custom HeSuVi `.wav` files & deferred `Arc<LoadedHrir>` drops
    worker: Option<HrirWorker>,
    smooth_mix: f32,
}

impl SurroundVirtualizer {
    pub fn new(sample_rate: f32) -> Self {
        let mut sv = Self {
            sample_rate,
            bass_split: BassSplit::new(sample_rate, 120.0),
            shadow_l_to_r: MultiBiquad::new(),
            shadow_r_to_l: MultiBiquad::new(),
            rear_pinna_l: MultiBiquad::new(),
            rear_pinna_r: MultiBiquad::new(),
            delay_l: DelayLine::new(256),
            delay_r: DelayLine::new(256),
            delay_center: DelayLine::new(1024),
            room_fdn: StudioRoomFdn::new(sample_rate),
            baked_ku100: None,
            baked_kemar: None,
            convolver: PartitionedHrirConvolver::new(),
            loaded_path_buf: [0u8; HRIR_PATH_CAP],
            loaded_path_len: 0,
            worker: HrirWorker::spawn(),
            smooth_mix: 0.0,
        };
        sv.configure(sample_rate);
        sv
    }

    /// Non-RT configuration (runs in `new()` and `LockForProcess`): pre-loads and resamples BOTH
    /// studio-measured HRIRs (`Neumann KU100` & `KEMAR`) so RT switching does zero work or allocation.
    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
        self.bass_split.configure(self.sample_rate, 120.0);
        let shadow =
            BiquadCoeffs::design(FilterKind::HighShelf, 1600.0, 0.707, -7.5, self.sample_rate);
        self.shadow_l_to_r.set_immediate(shadow);
        self.shadow_r_to_l.set_immediate(shadow);
        let rear_pinna =
            BiquadCoeffs::design(FilterKind::Peaking, 7200.0, 1.4, -4.5, self.sample_rate);
        self.rear_pinna_l.set_immediate(rear_pinna);
        self.rear_pinna_r.set_immediate(rear_pinna);
        self.room_fdn.configure(self.sample_rate);

        self.baked_ku100 = LoadedHrir::load_baked_ku100(self.sample_rate).ok().map(Arc::new);
        self.baked_kemar = LoadedHrir::load_baked_kemar(self.sample_rate).ok().map(Arc::new);

        let prev_buf = self.loaded_path_buf;
        let prev_len = self.loaded_path_len;
        let prev_str = std::str::from_utf8(&prev_buf[..prev_len]).unwrap_or("");
        if prev_str == crate::profile::HRIR_ANALYTIC_SENTINEL {
            self.convolver.set_hrir(None);
        } else if prev_str == crate::profile::HRIR_KEMAR_SENTINEL {
            self.convolver.set_hrir(self.baked_kemar.clone());
        } else if prev_str.is_empty() || prev_str == crate::profile::HRIR_KU100_SENTINEL {
            self.convolver.set_hrir(self.baked_ku100.clone());
        } else {
            // Re-load external custom WAV at new sample rate off-thread (keeping KU100 active until ready)
            self.convolver.set_hrir(self.baked_ku100.clone());
            if let Some(ref worker) = self.worker {
                worker.request_load(prev_buf, prev_len, self.sample_rate);
            }
        }
    }

    pub fn reset(&mut self) {
        self.bass_split.reset();
        self.shadow_l_to_r.reset();
        self.shadow_r_to_l.reset();
        self.rear_pinna_l.reset();
        self.rear_pinna_r.reset();
        self.delay_l.reset();
        self.delay_r.reset();
        self.delay_center.reset();
        self.room_fdn.reset();
        self.convolver.reset();
    }

    #[inline]
    fn retire_hrir(&self, old: Option<Arc<LoadedHrir>>) {
        if let Some(arc) = old {
            if let Some(ref worker) = self.worker {
                worker.defer_drop(arc);
            }
        }
    }

    /// Wait-free check for any custom external HeSuVi `.wav` finished by the background worker thread.
    /// Zero heap allocations or deallocations.
    #[inline]
    pub fn poll_loaded_hrir(&mut self) {
        let Some(ref worker) = self.worker else {
            return;
        };
        while let Some(msg) = worker.try_recv() {
            let matches_current = msg.path_len == self.loaded_path_len
                && msg.path_buf[..msg.path_len] == self.loaded_path_buf[..self.loaded_path_len]
                && (msg.sample_rate - self.sample_rate).abs() < 1.0;
            if matches_current {
                let next = msg.hrir.or_else(|| self.baked_ku100.clone());
                let prev = self.convolver.swap_hrir(next);
                self.retire_hrir(prev);
            } else if let Some(stale) = msg.hrir {
                self.retire_hrir(Some(stale));
            }
        }
    }

    /// Strictly zero-allocation, real-time safe HRIR selection:
    /// - `""` or `"__ku100__"` -> Instant 0-alloc pointer swap to pre-cached **Neumann KU100 (`SADIE II D1`)**
    /// - `"__kemar__"` -> Instant 0-alloc pointer swap to pre-cached **KEMAR (`SADIE II D2`)**
    /// - `"__analytic__"` -> Instant 0-alloc switch to zero-latency Analytic HRTF
    /// - Custom file path -> Dispatches non-blocking load to `HrirWorker` (zero disk I/O or alloc on RT thread!)
    pub fn set_hrir_path(&mut self, path: &str) {
        self.poll_loaded_hrir();

        let raw = path.as_bytes();
        let copy_len = raw.len().min(HRIR_PATH_CAP);
        if copy_len == self.loaded_path_len && raw[..copy_len] == self.loaded_path_buf[..copy_len] {
            return;
        }
        self.loaded_path_buf[..copy_len].copy_from_slice(&raw[..copy_len]);
        self.loaded_path_len = copy_len;

        if path == crate::profile::HRIR_ANALYTIC_SENTINEL {
            let prev = self.convolver.swap_hrir(None);
            self.retire_hrir(prev);
            return;
        }
        if path.is_empty() || path == crate::profile::HRIR_KU100_SENTINEL {
            let prev = self.convolver.swap_hrir(self.baked_ku100.clone());
            self.retire_hrir(prev);
            return;
        }
        if path == crate::profile::HRIR_KEMAR_SENTINEL {
            let prev = self.convolver.swap_hrir(self.baked_kemar.clone());
            self.retire_hrir(prev);
            return;
        }

        // External custom HeSuVi `.wav`: dispatch off-thread so RT audio never stalls or allocates!
        if let Some(ref worker) = self.worker {
            worker.request_load(self.loaded_path_buf, copy_len, self.sample_rate);
        }
    }

    /// Non-RT synchronous HRIR load (for offline export and deterministic unit tests).
    pub fn set_hrir_path_blocking(&mut self, path: &str) {
        let raw = path.as_bytes();
        let copy_len = raw.len().min(HRIR_PATH_CAP);
        self.loaded_path_buf[..copy_len].copy_from_slice(&raw[..copy_len]);
        self.loaded_path_len = copy_len;

        if path == crate::profile::HRIR_ANALYTIC_SENTINEL {
            self.convolver.set_hrir(None);
        } else if path.is_empty() || path == crate::profile::HRIR_KU100_SENTINEL {
            self.convolver.set_hrir(self.baked_ku100.clone());
        } else if path == crate::profile::HRIR_KEMAR_SENTINEL {
            self.convolver.set_hrir(self.baked_kemar.clone());
        } else {
            match LoadedHrir::load_wav(Path::new(path), self.sample_rate) {
                Ok(hrir) => self.convolver.set_hrir(Some(Arc::new(hrir))),
                Err(_) => self.convolver.set_hrir(self.baked_ku100.clone()),
            }
        }
    }

    pub fn is_using_measured_hrir(&self) -> bool {
        self.convolver.has_hrir()
    }

    pub fn process_interleaved(
        &mut self,
        buf: &mut [f32],
        channels: usize,
        enabled: bool,
        intensity: f32,
        room_size: f32,
    ) {
        if channels < 2 {
            return;
        }
        // Pick up any async custom HRIR completed by the worker thread (single lock-free try_recv)
        self.poll_loaded_hrir();

        let target_mix = if enabled { intensity.clamp(0.0, 1.0) } else { 0.0 };
        if target_mix < 1e-4 && self.smooth_mix < 1e-4 {
            self.smooth_mix = 0.0;
            return;
        }

        let sr = self.sample_rate;
        let ms = sr * 0.001;
        let itd_front = 0.26 * ms;
        let itd_side = 0.62 * ms;
        let itd_rear = 0.46 * ms;
        let center_echo_d = 7.5 * ms;

        let mix_step = 1.0 / (0.015 * sr).max(1.0);
        let use_hrir = self.convolver.has_hrir();
        // Full FDN room for anechoic studio heads (KU100/KEMAR) & analytic HRTF; gentler 25% for already-wet cinema WAVs
        let fdn_wet_scale = if !use_hrir || self.convolver.is_anechoic_hrir() {
            1.0
        } else {
            0.25
        };

        for frame in buf.chunks_exact_mut(channels) {
            if (target_mix - self.smooth_mix).abs() > mix_step {
                self.smooth_mix += (target_mix - self.smooth_mix).signum() * mix_step;
            } else {
                self.smooth_mix = target_mix;
            }
            let mix = self.smooth_mix;
            if mix < 1e-5 {
                continue;
            }

            let dry_l = frame[0];
            let dry_r = frame[1];

            let (spk, lfe) = if channels >= 8 {
                (
                    [frame[0], frame[1], frame[2], frame[6], frame[7], frame[4], frame[5]],
                    frame[3],
                )
            } else if channels >= 6 {
                (
                    [
                        frame[0],
                        frame[1],
                        frame[2],
                        frame[4] * 0.72,
                        frame[5] * 0.72,
                        frame[4] * 0.55,
                        frame[5] * 0.55,
                    ],
                    frame[3],
                )
            } else {
                let l = frame[0];
                let r = frame[1];
                (
                    [
                        0.56 * l,
                        0.56 * r,
                        0.22 * (l + r),
                        0.45 * l - 0.25 * r,
                        0.45 * r - 0.25 * l,
                        0.30 * l - 0.20 * r,
                        0.30 * r - 0.20 * l,
                    ],
                    0.0,
                )
            };

            let (mut wet_l, mut wet_r) = if use_hrir {
                // Bass-preserved 14-channel measured studio HRIR convolution (Neumann KU100 / KEMAR / HeSuVi)
                if channels < 6 {
                    let ((low_l, low_r), (hi_l, hi_r)) = self.bass_split.split(dry_l, dry_r);
                    let hi_spk = [
                        0.50 * hi_l,
                        0.50 * hi_r,
                        0.19 * (hi_l + hi_r),
                        0.36 * hi_l - 0.21 * hi_r,
                        0.36 * hi_r - 0.21 * hi_l,
                        0.24 * hi_l - 0.16 * hi_r,
                        0.24 * hi_r - 0.16 * hi_l,
                    ];
                    let (conv_l, conv_r) = self.convolver.process_frame(hi_spk);
                    let (rl, rr) = self
                        .room_fdn
                        .process_stereo(conv_l, conv_r, room_size, fdn_wet_scale);
                    (conv_l + rl + low_l, conv_r + rr + low_r)
                } else {
                    let (conv_l, conv_r) = self.convolver.process_frame(spk);
                    let (rl, rr) = self
                        .room_fdn
                        .process_stereo(conv_l, conv_r, room_size, fdn_wet_scale);
                    (conv_l + rl + lfe * 0.58, conv_r + rr + lfe * 0.58)
                }
            } else {
                // Zero-latency Analytic Binaural HRTF Engine + Hadamard FDN Studio Room
                let ((low_l, low_r), (hi_l, hi_r)) = self.bass_split.split(dry_l, dry_r);

                let (fl, fr, fc, sl, sr_ch, rl, rr) = if channels >= 6 {
                    (spk[0], spk[1], spk[2], spk[3], spk[4], spk[5], spk[6])
                } else {
                    (
                        0.58 * hi_l,
                        0.58 * hi_r,
                        0.22 * (hi_l + hi_r),
                        0.46 * hi_l - 0.26 * hi_r,
                        0.46 * hi_r - 0.26 * hi_l,
                        0.28 * hi_l - 0.19 * hi_r,
                        0.28 * hi_r - 0.19 * hi_l,
                    )
                };

                self.delay_center.push(fc);
                let center_echo = self.delay_center.read_frac(center_echo_d) * 0.10;
                let rl_p = self.rear_pinna_l.process_sample(0, rl);
                let rr_p = self.rear_pinna_r.process_sample(0, rr);

                let left_src = fl + sl + rl_p;
                let right_src = fr + sr_ch + rr_p;
                self.delay_l.push(left_src);
                self.delay_r.push(right_src);

                let contra_from_r = self.shadow_r_to_l.process_sample(
                    0,
                    self.delay_r.read_frac(itd_front) * 0.26
                        + self.delay_r.read_frac(itd_side) * 0.16
                        + self.delay_r.read_frac(itd_rear) * 0.12,
                );
                let contra_from_l = self.shadow_l_to_r.process_sample(
                    0,
                    self.delay_l.read_frac(itd_front) * 0.26
                        + self.delay_l.read_frac(itd_side) * 0.16
                        + self.delay_l.read_frac(itd_rear) * 0.12,
                );

                let bin_l =
                    fl * 0.92 + sl * 0.78 + rl_p * 0.65 + fc * 0.707 + center_echo + contra_from_r;
                let bin_r =
                    fr * 0.92 + sr_ch * 0.78 + rr_p * 0.65 + fc * 0.707 + center_echo + contra_from_l;
                let (rm_l, rm_r) = self.room_fdn.process_stereo(bin_l, bin_r, room_size, 1.0);

                if channels >= 6 {
                    (bin_l + rm_l + lfe * 0.5, bin_r + rm_r + lfe * 0.5)
                } else {
                    (bin_l + rm_l + low_l, bin_r + rm_r + low_r)
                }
            };

            if !wet_l.is_finite() {
                wet_l = dry_l;
            }
            if !wet_r.is_finite() {
                wet_r = dry_r;
            }

            if channels >= 6 {
                frame[0] = dry_l * (1.0 - mix) + wet_l * mix;
                frame[1] = dry_r * (1.0 - mix) + wet_r * mix;
                let keep = 1.0 - mix;
                for ch in 2..channels {
                    frame[ch] *= keep;
                }
            } else {
                frame[0] = dry_l * (1.0 - mix) + wet_l * mix;
                frame[1] = dry_r * (1.0 - mix) + wet_r * mix;
            }
        }
    }
}
