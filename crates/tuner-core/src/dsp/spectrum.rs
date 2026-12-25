//! Zero-allocation real-time 32-band logarithmic FFT spectrum analyzer and L/R Peak/RMS meters.

use super::fft::{Complex, FftPlan};
use std::f32::consts::TAU;

pub const SPECTRUM_BANDS: usize = 32;
const ANALYZER_FFT: usize = 512;

pub struct SpectrumAnalyzer {
    plan: FftPlan,
    window: [f32; ANALYZER_FFT],
    ring: [f32; ANALYZER_FFT],
    ring_pos: usize,
    samples_since_fft: usize,
    scratch: [Complex; ANALYZER_FFT],
    band_ranges: [(usize, usize); SPECTRUM_BANDS],
    pub bands: [f32; SPECTRUM_BANDS],
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: f32) -> Self {
        let mut window = [0.0_f32; ANALYZER_FFT];
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (TAU * i as f32 / (ANALYZER_FFT - 1) as f32).cos());
        }
        let mut s = Self {
            plan: FftPlan::new(ANALYZER_FFT),
            window,
            ring: [0.0; ANALYZER_FFT],
            ring_pos: 0,
            samples_since_fft: 0,
            scratch: [Complex::zero(); ANALYZER_FFT],
            band_ranges: [(1, 2); SPECTRUM_BANDS],
            bands: [0.0; SPECTRUM_BANDS],
            peak_l: 0.0,
            peak_r: 0.0,
            rms_l: 0.0,
            rms_r: 0.0,
        };
        s.configure(sample_rate);
        s
    }

    pub fn configure(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        let bin_hz = sr / (ANALYZER_FFT as f32);
        let f_min = 28.0_f32;
        let f_max = (sr * 0.45).min(18500.0);
        let ratio = (f_max / f_min).powf(1.0 / SPECTRUM_BANDS as f32);
        let max_bin = ANALYZER_FFT / 2 - 1;

        for i in 0..SPECTRUM_BANDS {
            let lo_hz = f_min * ratio.powi(i as i32);
            let hi_hz = f_min * ratio.powi((i + 1) as i32);
            let b0 = ((lo_hz / bin_hz).floor() as usize).clamp(1, max_bin);
            let b1 = ((hi_hz / bin_hz).ceil() as usize).clamp(b0 + 1, max_bin + 1);
            self.band_ranges[i] = (b0, b1);
        }
    }

    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.bands.fill(0.0);
        self.ring_pos = 0;
        self.samples_since_fft = 0;
        self.peak_l = 0.0;
        self.peak_r = 0.0;
        self.rms_l = 0.0;
        self.rms_r = 0.0;
    }

    /// Analyze an interleaved block in-place with zero heap allocations.
    pub fn push_interleaved(&mut self, buf: &[f32], channels: usize) {
        if channels == 0 || buf.is_empty() {
            return;
        }
        let frames = buf.len() / channels;
        if frames == 0 {
            return;
        }

        let mut pl = 0.0_f32;
        let mut pr = 0.0_f32;
        let mut sl = 0.0_f32;
        let mut sr = 0.0_f32;

        for frame in buf.chunks_exact(channels) {
            let l = frame[0];
            let r = if channels >= 2 { frame[1] } else { l };
            let al = l.abs();
            let ar = r.abs();
            if al > pl {
                pl = al;
            }
            if ar > pr {
                pr = ar;
            }
            sl += l * l;
            sr += r * r;

            self.ring[self.ring_pos] = (l + r) * 0.5;
            self.ring_pos = (self.ring_pos + 1) & (ANALYZER_FFT - 1);
            self.samples_since_fft += 1;
        }

        let inv = 1.0 / (frames as f32);
        let cur_rms_l = (sl * inv).sqrt();
        let cur_rms_r = (sr * inv).sqrt();

        // Smooth meter ballistics
        self.peak_l = if pl > self.peak_l { pl } else { self.peak_l * 0.84 + pl * 0.16 };
        self.peak_r = if pr > self.peak_r { pr } else { self.peak_r * 0.84 + pr * 0.16 };
        self.rms_l = self.rms_l * 0.72 + cur_rms_l * 0.28;
        self.rms_r = self.rms_r * 0.72 + cur_rms_r * 0.28;

        // Run FFT every 256 samples (~5.3 ms at 48 kHz)
        if self.samples_since_fft >= 256 {
            self.samples_since_fft = 0;
            self.compute_fft();
        }
    }

    fn compute_fft(&mut self) {
        let mask = ANALYZER_FFT - 1;
        for i in 0..ANALYZER_FFT {
            let idx = (self.ring_pos + i) & mask;
            self.scratch[i] = Complex::new(self.ring[idx] * self.window[i], 0.0);
        }
        self.plan.forward(&mut self.scratch);

        let norm = 2.0 / (ANALYZER_FFT as f32);
        for band in 0..SPECTRUM_BANDS {
            let (b0, b1) = self.band_ranges[band];
            let mut max_mag = 0.0_f32;
            for bin in b0..b1 {
                let mag = self.scratch[bin].norm_sq().sqrt() * norm;
                if mag > max_mag {
                    max_mag = mag;
                }
            }
            // Convert magnitude to perceptual 0..1 bar height (-68 dBFS .. -2 dBFS)
            let db = if max_mag > 1e-6 { 20.0 * max_mag.log10() } else { -120.0 };
            // Gentle tilt (+0.12 dB/band) so pink-like music looks visually balanced
            let tilted_db = db + (band as f32) * 0.18;
            let norm_height = ((tilted_db + 66.0) / 64.0).clamp(0.0, 1.0);
            let prev = self.bands[band];
            self.bands[band] = if norm_height > prev {
                prev * 0.35 + norm_height * 0.65
            } else {
                prev * 0.82 + norm_height * 0.18
            };
        }
    }
}
