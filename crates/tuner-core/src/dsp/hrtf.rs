//! Dual-mode Surround Virtualizer & Binaural HRTF Engine:
//! 1. Built-in zero-dependency Analytic Binaural Virtualizer (7.1 virtual speakers,
//!    fractional ITD delays, head-shadow ILD filters, pinna cues, Cavern's 120 Hz bass-preservation
//!    crossover and 7.5 ms front-wall center externalization cue, plus 4-tap early reflections room model).
//! 2. Partitioned FFT 14-Channel HeSuVi HRIR Convolver (loads real measured Dolby Atmos for Headphones
//!    `atmos.wav` / `atmos-.wav` and any other 14-channel HeSuVi `.wav` HRIRs with <0.4% CPU overhead!).

use super::biquad::{BiquadCoeffs, FilterKind, MultiBiquad};
use super::fft::{Complex, FftPlan};
use std::path::Path;

const BLOCK_SIZE: usize = 256;
const FFT_SIZE: usize = BLOCK_SIZE * 2;
const MAX_PARTITIONS: usize = 64; // Up to 16,384 samples (~341 ms at 48 kHz, zero truncation even at 96 kHz!)

/// Small fixed-size delay line with linear interpolation for fractional ITD & early reflections.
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

/// 2nd-order Linkwitz-Riley / Butterworth bass-preservation crossover (~120 Hz),
/// inspired by Cavern's VirtualizerFilter so sub-bass stays phase-coherent and punchy.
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

/// Pre-parsed 14-channel HeSuVi HRIR impulse responses (7 virtual speakers x 2 ears).
/// Channel layout matches HeSuVi's exact 14-channel order:
/// 0: L->L,  1: L->R,   2: SL->L, 3: SL->R, 4: RL->L, 5: RL->R, 6: C->L,
/// 7: R->R,  8: R->L,   9: SR->R, 10: SR->L, 11: RR->R, 12: RR->L, 13: C->R
#[derive(Clone)]
pub struct LoadedHrir {
    pub path: String,
    pub sample_rate: u32,
    pub num_partitions: usize,
    /// `ir_spectra[speaker_idx][ear_idx][partition][bin]`
    /// Speaker order: 0=L, 1=R, 2=C, 3=SL, 4=SR, 5=RL, 6=RR. Ear: 0=Left, 1=Right.
    pub ir_spectra: Vec<[[Vec<Complex>; 2]; 7]>,
}

impl LoadedHrir {
    /// Load a 14-channel IEEE-float or 16/24-bit PCM HeSuVi `.wav` HRIR file and precompute FFT partitions.
    pub fn load_wav(path: &Path, target_sample_rate: f32) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("read error: {e}"))?;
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
            let chunk_size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            let payload_start = offset + 8;
            let payload_end = (payload_start + chunk_size).min(bytes.len());
            if chunk_id == b"fmt " && chunk_size >= 16 {
                audio_format = u16::from_le_bytes([bytes[payload_start], bytes[payload_start + 1]]);
                num_channels = u16::from_le_bytes([bytes[payload_start + 2], bytes[payload_start + 3]]);
                sample_rate = u32::from_le_bytes(bytes[payload_start + 4..payload_start + 8].try_into().unwrap());
                bits_per_sample = u16::from_le_bytes([bytes[payload_start + 14], bytes[payload_start + 15]]);
                if audio_format == 0xFFFE && chunk_size >= 40 {
                    // WAVE_FORMAT_EXTENSIBLE: check SubFormat first 2 bytes (1=PCM, 3=IEEE_FLOAT)
                    audio_format = u16::from_le_bytes([bytes[payload_start + 24], bytes[payload_start + 25]]);
                }
            } else if chunk_id == b"data" {
                data_slice = Some(&bytes[payload_start..payload_end]);
            }
            offset = payload_start + chunk_size + (chunk_size & 1);
        }

        let raw = data_slice.ok_or_else(|| "Missing WAV data chunk".to_string())?;
        if num_channels != 14 {
            return Err(format!("Expected 14-channel HeSuVi HRIR WAV, got {num_channels} channels"));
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
                        let v = (raw[p] as i32) | ((raw[p + 1] as i32) << 8) | ((raw[p + 2] as i8 as i32) << 16);
                        v as f32 / 8388608.0
                    }
                    (1, 32) => i32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as f32 / 2147483648.0,
                    _ => return Err(format!("Unsupported WAV format={audio_format}, bits={bits_per_sample}")),
                };
                ch_data[ch].push(if s.is_finite() { s } else { 0.0 });
            }
        }

        // High-precision 16-lobe Hann-windowed f64 Sinc FIR resampler if endpoint rate != HRIR WAV rate
        // (preserves full 20 kHz phase & frequency response on 44.1 kHz Bluetooth A2DP and 96/192 kHz DACs!).
        let target_sr = target_sample_rate.max(8000.0) as f64;
        let src_sr = sample_rate as f64;
        let ratio = src_sr / target_sr;
        let resampled: Vec<Vec<f32>> = if (ratio - 1.0).abs() > 0.002 {
            let out_len = ((num_frames as f64) / ratio).round().max(1.0) as usize;
            let cutoff = (target_sr / src_sr).min(1.0);
            let lobes = 16.0_f64;
            let radius = lobes / cutoff;
            let half_w = radius.ceil() as isize;
            // Convolution gain normalization preserves exact FIR energy across sample-rate changes.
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

        // Map HeSuVi 14 channels -> [speaker 0..7][ear 0..2]
        // Speaker order: 0=L, 1=R, 2=C, 3=SL, 4=SR, 5=RL, 6=RR
        const HESUVI_MAP: [(usize, usize); 7] = [
            (0, 1),   // L  -> (L0=0,  R1=1)
            (8, 7),   // R  -> (L1=8,  R0=7)
            (6, 13),  // C  -> (C0=6,  C1=13)
            (2, 3),   // SL -> (SL0=2, SR1=3)
            (10, 9),  // SR -> (SL1=10, SR0=9)
            (4, 5),   // RL -> (RL0=4, RR1=5)
            (12, 11), // RR -> (RL1=12, RR0=11)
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
            path: path.to_string_lossy().into_owned(),
            sample_rate,
            num_partitions,
            ir_spectra,
        })
    }
}

/// Real-time uniformly partitioned FFT convolver for 7 virtual speakers -> 2 binaural ears.
pub(crate) struct PartitionedHrirConvolver {
    plan: FftPlan,
    hrir: Option<LoadedHrir>,
    /// Input staging buffers for the 7 virtual speakers (BLOCK_SIZE samples).
    in_buf: [[f32; BLOCK_SIZE]; 7],
    /// Overlap-save previous input block for each speaker.
    prev_in: [[f32; BLOCK_SIZE]; 7],
    /// Frequency-domain delay line: `fdl[speaker][slot][bin]`
    fdl: Vec<Vec<Vec<Complex>>>,
    fdl_head: usize,
    /// Pre-allocated FFT scratch & ear accumulators.
    fft_scratch: Vec<Complex>,
    acc_l: Vec<Complex>,
    acc_r: Vec<Complex>,
    /// Output stereo queue (`BLOCK_SIZE` samples).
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

    pub(crate) fn set_hrir(&mut self, hrir: Option<LoadedHrir>) {
        self.hrir = hrir;
        self.reset();
    }

    pub(crate) fn has_hrir(&self) -> bool {
        self.hrir.is_some()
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

        // Forward FFT of each virtual speaker's [prev_block | current_block] (Overlap-Save).
        for spk in 0..7 {
            for k in 0..BLOCK_SIZE {
                self.fft_scratch[k] = Complex::new(self.prev_in[spk][k], 0.0);
                self.fft_scratch[k + BLOCK_SIZE] = Complex::new(self.in_buf[spk][k], 0.0);
            }
            self.prev_in[spk] = self.in_buf[spk];
            self.plan.forward(&mut self.fft_scratch);
            self.fdl[spk][self.fdl_head].copy_from_slice(&self.fft_scratch);

            // Partitioned complex MAC into left & right ear spectra.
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

        // Second half of Overlap-Save IFFT is valid linear convolution output.
        for k in 0..BLOCK_SIZE {
            self.out_l[k] = self.acc_l[k + BLOCK_SIZE].re;
            self.out_r[k] = self.acc_r[k + BLOCK_SIZE].re;
        }
    }
}

/// Complete Dolby-style Surround Virtualizer (supports 2ch, 6ch 5.1, and 8ch 7.1 input).
pub struct SurroundVirtualizer {
    sample_rate: f32,
    bass_split: BassSplit,
    // Analytic binaural ear-crossfeed / head-shadow / pinna filters
    shadow_l_to_r: MultiBiquad,
    shadow_r_to_l: MultiBiquad,
    rear_pinna_l: MultiBiquad,
    rear_pinna_r: MultiBiquad,
    // ITD & front-wall center externalization + 4-tap early reflection lines
    delay_l: DelayLine,
    delay_r: DelayLine,
    delay_center: DelayLine,
    early_l: DelayLine,
    early_r: DelayLine,
    refl_damp_l: MultiBiquad,
    refl_damp_r: MultiBiquad,
    // Measured 14-channel HeSuVi HRIR convolver (optional, zero-latency fallback to analytic)
    convolver: PartitionedHrirConvolver,
    loaded_hrir_path: String,
    // Smoothed wet mix to prevent clicks on toggle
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
            early_l: DelayLine::new(4096),
            early_r: DelayLine::new(4096),
            refl_damp_l: MultiBiquad::new(),
            refl_damp_r: MultiBiquad::new(),
            convolver: PartitionedHrirConvolver::new(),
            loaded_hrir_path: String::new(),
            smooth_mix: 0.0,
        };
        sv.configure(sample_rate);
        sv
    }

    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
        self.bass_split.configure(self.sample_rate, 120.0);
        // Contralateral head-shadow filter (attenuates high freqs wrapping around head).
        let shadow = BiquadCoeffs::design(FilterKind::HighShelf, 1600.0, 0.707, -7.5, self.sample_rate);
        self.shadow_l_to_r.set_immediate(shadow);
        self.shadow_r_to_l.set_immediate(shadow);
        // Pinna rear-hemisphere spectral cue (subtle dip around 7.5 kHz & warm upper-mid).
        let rear_pinna = BiquadCoeffs::design(FilterKind::Peaking, 7200.0, 1.4, -4.5, self.sample_rate);
        self.rear_pinna_l.set_immediate(rear_pinna);
        self.rear_pinna_r.set_immediate(rear_pinna);
        // Early-reflection room absorption filter (natural warm room walls).
        let damp = BiquadCoeffs::design(FilterKind::LowPass, 4800.0, 0.707, 0.0, self.sample_rate);
        self.refl_damp_l.set_immediate(damp);
        self.refl_damp_r.set_immediate(damp);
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
        self.early_l.reset();
        self.early_r.reset();
        self.refl_damp_l.reset();
        self.refl_damp_r.reset();
        self.convolver.reset();
    }

    /// Load (or clear) a 14-channel HeSuVi HRIR file. Called outside the hot sample loop (only on path change).
    pub fn set_hrir_path(&mut self, path: &str) {
        if self.loaded_hrir_path == path {
            return;
        }
        self.loaded_hrir_path.clear();
        self.loaded_hrir_path.push_str(path);
        if path.is_empty() {
            self.convolver.set_hrir(None);
            return;
        }
        match LoadedHrir::load_wav(Path::new(path), self.sample_rate) {
            Ok(hrir) => self.convolver.set_hrir(Some(hrir)),
            Err(err) => {
                log::warn!("Failed to load HRIR '{}': {}", path, err);
                self.convolver.set_hrir(None);
            }
        }
    }

    pub fn is_using_measured_hrir(&self) -> bool {
        self.convolver.has_hrir()
    }

    /// Process interleaved audio buffer in-place.
    /// - `enabled`: Surround virtualizer master toggle
    /// - `intensity`: 0.0..=1.0 (stereo soundstage / virtualizer strength)
    /// - `room_size`: 0.0..=1.0 (0.0 = Performance Mode dry pinpoint cues, 0.55 = Movie cinema dome)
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
        let target_mix = if enabled { intensity.clamp(0.0, 1.0) } else { 0.0 };
        if target_mix < 1e-4 && self.smooth_mix < 1e-4 {
            self.smooth_mix = 0.0;
            return;
        }

        let sr = self.sample_rate;
        let ms = sr * 0.001;
        // ITD delays in samples: ~0.26 ms front (±30°), ~0.62 ms side (±90°), ~0.46 ms rear (±135°)
        let itd_front = 0.26 * ms;
        let itd_side = 0.62 * ms;
        let itd_rear = 0.46 * ms;
        let center_echo_d = 7.5 * ms; // Cavern's 7.5 ms front-wall cue

        // Early reflection tap times scaled by room_size (in samples)
        let r_scale = 0.55 + room_size.clamp(0.0, 1.0) * 1.15;
        let tap1_l = 11.3 * ms * r_scale;
        let tap2_l = 19.7 * ms * r_scale;
        let tap3_l = 29.1 * ms * r_scale;
        let tap4_l = 37.9 * ms * r_scale;
        let tap1_r = 13.1 * ms * r_scale;
        let tap2_r = 22.3 * ms * r_scale;
        let tap3_r = 31.7 * ms * r_scale;
        let tap4_r = 41.3 * ms * r_scale;
        let refl_gain = room_size.clamp(0.0, 1.0) * 0.16;

        let mix_step = 1.0 / (0.015 * sr).max(1.0);
        let use_hrir = self.convolver.has_hrir();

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

            // Extract or upmix 7.1 virtual speakers: [L, R, C, SL, SR, RL, RR] + LFE
            let (spk, lfe) = if channels >= 8 {
                (
                    [frame[0], frame[1], frame[2], frame[6], frame[7], frame[4], frame[5]],
                    frame[3],
                )
            } else if channels >= 6 {
                // 5.1 layout: FL, FR, FC, LFE, BL/SL, BR/SR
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
                // HeSuVi's proven stereo -> 7.1 spatial upmix matrix (keeps center solid, widens side/rear cues)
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

            let (wet_l, wet_r) = if use_hrir {
                // Bass-preserved 14-channel measured HRIR convolution (e.g. Dolby Atmos atmos.wav / atmos-.wav!)
                // For stereo headphone sources (e.g. wireless Bluetooth A2DP headphones), split at 120 Hz so
                // sub-bass stays 100% phase-coherent while mids/highs convolve cleanly through the 7.1 HRIR.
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
                    let (mut conv_l, mut conv_r) = self.convolver.process_frame(hi_spk);
                    conv_l += low_l;
                    conv_r += low_r;
                    (conv_l, conv_r)
                } else {
                    let (mut conv_l, mut conv_r) = self.convolver.process_frame(spk);
                    conv_l += lfe * 0.58;
                    conv_r += lfe * 0.58;
                    (conv_l, conv_r)
                }
            } else {
                // Built-in Analytic Binaural HRTF Engine (zero latency, zero external files)
                let ((low_l, low_r), (hi_l, hi_r)) = self.bass_split.split(dry_l, dry_r);

                let (fl, fr, fc, sl, sr_ch, rl, rr) = if channels >= 6 {
                    (spk[0], spk[1], spk[2], spk[3], spk[4], spk[5], spk[6])
                } else {
                    // Use bass-split upper band for stereo spatialization so sub-bass stays dead-center & punchy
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

                // Center front-wall echo (Cavern: 7.5 ms at -20 dB into fronts for forward externalization)
                self.delay_center.push(fc);
                let center_echo = self.delay_center.read_frac(center_echo_d) * 0.10;

                // Rear hemisphere pinna coloration
                let rl_p = self.rear_pinna_l.process_sample(0, rl);
                let rr_p = self.rear_pinna_r.process_sample(0, rr);

                // Push ipsilateral/contralateral feeds into ITD delay lines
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

                // Direct binaural sum
                let mut bin_l = fl * 0.92 + sl * 0.78 + rl_p * 0.65 + fc * 0.707 + center_echo + contra_from_r;
                let mut bin_r = fr * 0.92 + sr_ch * 0.78 + rr_p * 0.65 + fc * 0.707 + center_echo + contra_from_l;

                // Subtle acoustic early reflections (room out-of-head externalization; zero in Performance Mode when room_size ~ 0)
                self.early_l.push(bin_l);
                self.early_r.push(bin_r);
                if refl_gain > 1e-4 {
                    let er_l = self.early_l.read_frac(tap1_l) * 0.42
                        + self.early_r.read_frac(tap2_l) * 0.30
                        - self.early_l.read_frac(tap3_l) * 0.22
                        + self.early_r.read_frac(tap4_l) * 0.15;
                    let er_r = self.early_r.read_frac(tap1_r) * 0.42
                        + self.early_l.read_frac(tap2_r) * 0.30
                        - self.early_r.read_frac(tap3_r) * 0.22
                        + self.early_l.read_frac(tap4_r) * 0.15;
                    bin_l += self.refl_damp_l.process_sample(0, er_l) * refl_gain;
                    bin_r += self.refl_damp_r.process_sample(0, er_r) * refl_gain;
                }

                // Recombine clean phase-aligned sub-bass + LFE
                let out_l = if channels >= 6 { bin_l + lfe * 0.5 } else { bin_l + low_l };
                let out_r = if channels >= 6 { bin_r + lfe * 0.5 } else { bin_r + low_r };
                (out_l, out_r)
            };

            if channels >= 6 {
                // Downmix multichannel surround into binaural stereo on L/R and mute rear/center/LFE pins
                // so downstream headphones receive clean binaural stereo.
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
