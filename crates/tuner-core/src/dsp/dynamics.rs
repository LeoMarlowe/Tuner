//! Dynamics, Loudness, Dialogue Enhancement, Clarity Exciter, and True-Peak Look-Ahead Limiter.
//! All processors are 100% zero-allocation in the real-time audio callback.

use super::biquad::{BiquadCoeffs, FilterKind, MultiBiquad};

/// Dolby Access-inspired Dialogue Enhancer:
/// Isolates the vocal formant band (1.1 kHz – 3.8 kHz), tracks speech energy relative to
/// full-band program loudness, and dynamically lifts dialogue clarity (plus center-channel
/// presence on 5.1/7.1 or mid-channel emphasis on stereo) without exaggerating sibilance.
pub struct DialogueEnhancer {
    sample_rate: f32,
    vocal_bp_l: MultiBiquad,
    vocal_bp_r: MultiBiquad,
    presence_shelf: MultiBiquad,
    rumble_hp: MultiBiquad,
    vocal_env: f32,
    total_env: f32,
}

impl DialogueEnhancer {
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sample_rate,
            vocal_bp_l: MultiBiquad::new(),
            vocal_bp_r: MultiBiquad::new(),
            presence_shelf: MultiBiquad::new(),
            rumble_hp: MultiBiquad::new(),
            vocal_env: 0.0,
            total_env: 0.0,
        };
        s.configure(sample_rate);
        s
    }

    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
        // Sidechain vocal detector: HighPass 900 Hz + LowPass 3800 Hz (implemented as gentle peaking band)
        let bp = BiquadCoeffs::design(FilterKind::HighPass, 950.0, 0.707, 0.0, self.sample_rate);
        let lp = BiquadCoeffs::design(FilterKind::LowPass, 3800.0, 0.707, 0.0, self.sample_rate);
        self.vocal_bp_l.set_immediate(bp);
        self.vocal_bp_r.set_immediate(lp);
        self.rumble_hp.set_immediate(BiquadCoeffs::design(
            FilterKind::HighPass,
            80.0,
            0.707,
            0.0,
            self.sample_rate,
        ));
    }

    pub fn reset(&mut self) {
        self.vocal_bp_l.reset();
        self.vocal_bp_r.reset();
        self.presence_shelf.reset();
        self.rumble_hp.reset();
        self.vocal_env = 0.0;
        self.total_env = 0.0;
    }

    /// `amount`: 0.0..=1.0 (0 = off, 1.0 = maximum dialogue clarity).
    /// `voice_mode`: when true (Voice profile), also engages gentle 80 Hz rumble cleanup.
    pub fn process_interleaved(
        &mut self,
        buf: &mut [f32],
        channels: usize,
        amount: f32,
        voice_mode: bool,
    ) {
        let amount = amount.clamp(0.0, 1.0);
        if amount < 0.005 && !voice_mode {
            return;
        }
        if voice_mode {
            self.rumble_hp.process_interleaved(buf, channels);
        }
        if amount < 0.005 {
            return;
        }

        // Measure speech-band dominance over this block for adaptive boost (prevents harshness on bright cymbals).
        let frames = buf.len() / channels.max(1);
        if frames == 0 {
            return;
        }
        let mut vocal_sum = 0.0_f32;
        let mut total_sum = 0.0_f32;
        for frame in buf.chunks_exact(channels) {
            let mono = if channels >= 6 {
                // Prioritize center channel when surround is present
                frame[2] * 0.7 + (frame[0] + frame[1]) * 0.15
            } else if channels >= 2 {
                (frame[0] + frame[1]) * 0.5
            } else {
                frame[0]
            };
            let v1 = self.vocal_bp_l.process_sample(0, mono);
            let v2 = self.vocal_bp_r.process_sample(0, v1);
            vocal_sum += v2 * v2;
            total_sum += mono * mono;
        }
        let inv = 1.0 / (frames as f32);
        let vocal_rms = (vocal_sum * inv).sqrt();
        let total_rms = (total_sum * inv).sqrt();

        // Smooth envelopes
        self.vocal_env = self.vocal_env * 0.82 + vocal_rms * 0.18;
        self.total_env = self.total_env * 0.82 + total_rms * 0.18;

        // Speech ratio boosts up to +6.5 dB centered at 2.3 kHz when speech energy is active.
        let ratio = if self.total_env > 1e-4 {
            (self.vocal_env / self.total_env).clamp(0.25, 1.0)
        } else {
            0.5
        };
        let boost_db = amount * (3.0 + 3.5 * ratio);
        let coeffs = BiquadCoeffs::design(FilterKind::Peaking, 2300.0, 0.85, boost_db, self.sample_rate);
        self.presence_shelf.set_target(coeffs);
        self.presence_shelf.process_interleaved(buf, channels);

        // Subtle mid/center focus lift for dialogue intelligibility
        if channels >= 6 {
            let center_gain = 1.0 + amount * 0.35;
            for frame in buf.chunks_exact_mut(channels) {
                frame[2] *= center_gain;
            }
        } else if channels >= 2 {
            let mid_boost = 1.0 + amount * 0.14;
            for frame in buf.chunks_exact_mut(channels) {
                let mid = (frame[0] + frame[1]) * 0.5;
                let side = (frame[0] - frame[1]) * 0.5;
                frame[0] = mid * mid_boost + side;
                frame[1] = mid * mid_boost - side;
            }
        }
    }
}

/// High-frequency Harmonic Clarity Exciter (inspired by FxSound's Fidelity stage & Dolby's Detailed IEQ):
/// Gently saturates frequencies above 1.8 kHz and blends subtle harmonic sparkle back in.
pub struct ClarityExciter {
    hp: MultiBiquad,
}

impl ClarityExciter {
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            hp: MultiBiquad::new(),
        };
        s.configure(sample_rate);
        s
    }

    pub fn configure(&mut self, sample_rate: f32) {
        self.hp.set_immediate(BiquadCoeffs::design(
            FilterKind::HighPass,
            1800.0,
            0.707,
            0.0,
            sample_rate,
        ));
    }

    pub fn reset(&mut self) {
        self.hp.reset();
    }

    pub fn process_interleaved(&mut self, buf: &mut [f32], channels: usize, amount: f32) {
        let amount = amount.clamp(0.0, 1.0);
        if amount < 0.005 || channels == 0 {
            return;
        }
        let ch_count = channels.min(8);
        let drive = 1.0 + amount * 2.2;
        let blend = amount * 0.18;
        for frame in buf.chunks_exact_mut(channels) {
            for ch in 0..ch_count {
                let x = frame[ch];
                let hi = self.hp.process_sample(ch, x);
                let sat = (hi * drive).tanh() / drive;
                frame[ch] = x + (sat - hi) * blend;
            }
        }
    }
}

/// Dolby Access / FxSound-grade Volume Leveler (Dual-Time-Constant AGC + Silence Gate):
/// Keeps quiet dialogue/footsteps audible and tames jarring explosions without pumping silence.
pub struct VolumeLeveler {
    sample_rate: f32,
    rms_sq: f32,
    gain_db: f32,
    quiet_seconds: f32,
}

impl VolumeLeveler {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000.0),
            rms_sq: 0.0,
            gain_db: 0.0,
            quiet_seconds: 0.0,
        }
    }

    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
    }

    pub fn reset(&mut self) {
        self.rms_sq = 0.0;
        self.gain_db = 0.0;
        self.quiet_seconds = 0.0;
    }

    /// `amount`: 0.0..=1.0 (0 = off, 0.5 = balanced Dolby Leveler, 1.0 = strong night/voice leveling).
    pub fn process_interleaved(&mut self, buf: &mut [f32], channels: usize, amount: f32) {
        let amount = amount.clamp(0.0, 1.0);
        if amount < 0.005 || channels == 0 {
            self.gain_db *= 0.95;
            return;
        }

        let frames = buf.len() / channels;
        if frames == 0 {
            return;
        }

        let mut energy = 0.0_f32;
        let mut peak = 0.0_f32;
        for &s in buf.iter() {
            energy += s * s;
            let a = s.abs();
            if a > peak {
                peak = a;
            }
        }
        let block_rms_sq = energy / (buf.len() as f32);
        let dt = (frames as f32) / self.sample_rate;

        // Smooth RMS power tracker (~180 ms window)
        let alpha = 1.0 - (-dt / 0.18).exp();
        self.rms_sq += (block_rms_sq - self.rms_sq) * alpha;
        let rms = self.rms_sq.sqrt();
        let rms_db = if rms > 1e-6 { 20.0 * rms.log10() } else { -120.0 };
        let peak_db = if peak > 1e-6 { 20.0 * peak.log10() } else { -120.0 };

        // Target loudness scales from -18 dBFS (gentle) to -11 dBFS (strong)
        let target_db = -18.5 + amount * 7.5;
        let silence_gate_db = -50.0;

        let desired_gain_db = if peak_db < silence_gate_db {
            // Silence: reset quiet hold timer & gently relax back to 0 dB so noise floor never rises
            self.quiet_seconds = 0.0;
            0.0
        } else {
            if rms_db < -28.0 {
                self.quiet_seconds = (self.quiet_seconds + dt).min(12.0);
            } else {
                self.quiet_seconds = (self.quiet_seconds - dt * 2.0).max(0.0);
            }
            // Normal max boost up to +9 dB; sustained quiet dialogue (> 5 s) can lift gently up to +14 dB
            let sustained_extra = ((self.quiet_seconds - 4.0) / 4.0).clamp(0.0, 1.0) * 5.0 * amount;
            let max_boost = 9.0 * amount + sustained_extra;
            let max_cut = -18.0;
            let diff = target_db - rms_db;
            // Apply soft compression ratio (don't crush micro-dynamics completely)
            let ratio_scale = 0.45 + 0.35 * amount;
            (diff * ratio_scale).clamp(max_cut, max_boost)
        };

        // Fast downward attack (~55 ms) to catch explosions; slow smooth upward release (~650 ms)
        let tau = if desired_gain_db < self.gain_db { 0.055 } else { 0.65 };
        let step_coeff = 1.0 - (-dt / tau).exp();
        let start_gain = 10.0_f32.powf(self.gain_db / 20.0);
        self.gain_db += (desired_gain_db - self.gain_db) * step_coeff;
        let end_gain = 10.0_f32.powf(self.gain_db / 20.0);

        // Ramp linearly across the block for zero zipper artifacts
        let inv_frames = 1.0 / (frames as f32);
        let mut g = start_gain;
        let dg = (end_gain - start_gain) * inv_frames;
        for frame in buf.chunks_exact_mut(channels) {
            for s in frame.iter_mut() {
                *s *= g;
            }
            g += dg;
        }
    }
}

/// Mastering-grade 4x Oversampled Intersample True-Peak Look-Ahead Limiter (-1.0 dBTP ceiling).
/// Catches intersample true peaks before Bluetooth AAC/SBC/LDAC encoders or the Windows DAC clip,
/// using a 1.5 ms sliding peak-hold look-ahead window for zero transient distortion or bass pumping.
pub struct LookaheadLimiter {
    delay_buf: Vec<[f32; 8]>,
    peak_ring: Vec<f32>,
    /// Last 3 input samples per channel for 4x cubic Catmull-Rom intersample true-peak detection.
    hist: [[f32; 3]; 8],
    delay_len: usize,
    write_pos: usize,
    envelope: f32,
    attack_coeff: f32,
    release_coeff: f32,
    ceiling: f32,
    pub last_gr_db: f32,
}

impl LookaheadLimiter {
    pub fn new(sample_rate: f32) -> Self {
        let mut lim = Self {
            delay_buf: Vec::new(),
            peak_ring: Vec::new(),
            hist: [[0.0; 3]; 8],
            delay_len: 72,
            write_pos: 0,
            envelope: 1.0,
            attack_coeff: 0.1,
            release_coeff: 0.999,
            ceiling: 0.891_250_9, // -1.0 dBTP (Apple Digital Masters / Bluetooth codec-safe ceiling)
            last_gr_db: 0.0,
        };
        lim.configure(sample_rate);
        lim
    }

    pub fn configure(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        // 1.5 ms look-ahead (72 samples at 48 kHz) — transparent brickwall limiting with negligible latency
        self.delay_len = ((sr * 0.0015).round() as usize).clamp(16, 384);
        self.delay_buf.resize(self.delay_len, [0.0; 8]);
        self.delay_buf.fill([0.0; 8]);
        self.peak_ring.resize(self.delay_len, 0.0);
        self.peak_ring.fill(0.0);
        self.hist = [[0.0; 3]; 8];
        self.write_pos = 0;
        self.envelope = 1.0;
        // Smooth linear-leaning attack covering the 1.5 ms look-ahead ramp
        self.attack_coeff = 1.0 - (-3.5 / (self.delay_len as f32).max(1.0)).exp();
        // Musical 85 ms smooth release
        self.release_coeff = (-1.0 / (0.085 * sr)).exp();
        self.last_gr_db = 0.0;
    }

    pub fn reset(&mut self) {
        self.delay_buf.fill([0.0; 8]);
        self.peak_ring.fill(0.0);
        self.hist = [[0.0; 3]; 8];
        self.write_pos = 0;
        self.envelope = 1.0;
        self.last_gr_db = 0.0;
    }

    pub fn latency_samples(&self) -> usize {
        self.delay_len
    }

    /// 4x Catmull-Rom cubic intersample true-peak estimator between `y1` and `y2`
    /// given four consecutive samples `(y0, y1, y2, y3)`.
    #[inline]
    fn true_peak_4x(y0: f32, y1: f32, y2: f32, y3: f32) -> f32 {
        let mut p = y1.abs().max(y2.abs());
        let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
        let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let a2 = -0.5 * y0 + 0.5 * y2;
        let a3 = y1;
        // Evaluate at fractional sub-sample phases 0.25, 0.50, 0.75
        for t in [0.25_f32, 0.50, 0.75] {
            let v = (((a0 * t + a1) * t + a2) * t + a3).abs();
            if v > p {
                p = v;
            }
        }
        p
    }

    pub fn process_interleaved(&mut self, buf: &mut [f32], channels: usize, enabled: bool) {
        if channels == 0 || !enabled {
            self.last_gr_db = 0.0;
            return;
        }
        let ch_count = channels.min(8);
        let mut min_gain = 1.0_f32;

        for frame in buf.chunks_exact_mut(channels) {
            // 1. Estimate 4x intersample true-peak across all channels
            let mut sample_tp = 0.0_f32;
            for ch in 0..ch_count {
                let x = frame[ch];
                let tp = Self::true_peak_4x(self.hist[ch][0], self.hist[ch][1], self.hist[ch][2], x);
                self.hist[ch][0] = self.hist[ch][1];
                self.hist[ch][1] = self.hist[ch][2];
                self.hist[ch][2] = x;
                if tp > sample_tp {
                    sample_tp = tp;
                }
            }

            // 2. Push into sliding look-ahead peak ring and find window maximum
            self.peak_ring[self.write_pos] = sample_tp;
            let mut window_peak = 0.0_f32;
            for &pk in &self.peak_ring {
                if pk > window_peak {
                    window_peak = pk;
                }
            }

            let target_gain = if window_peak > self.ceiling {
                self.ceiling / window_peak
            } else {
                1.0
            };

            // 3. Smooth gain envelope (fast transparent attack over look-ahead, smooth release)
            if target_gain < self.envelope {
                self.envelope += (target_gain - self.envelope) * self.attack_coeff;
            } else {
                self.envelope = target_gain + (self.envelope - target_gain) * self.release_coeff;
            }

            // Read delayed frame & push incoming frame
            let delayed = self.delay_buf[self.write_pos];
            let mut incoming = [0.0_f32; 8];
            for ch in 0..ch_count {
                incoming[ch] = frame[ch];
            }
            self.delay_buf[self.write_pos] = incoming;
            self.write_pos += 1;
            if self.write_pos >= self.delay_len {
                self.write_pos = 0;
            }

            // Guarantee delayed frame never exceeds ceiling even on instantaneous step impulses
            let mut delayed_pk = 0.0_f32;
            for ch in 0..ch_count {
                let a = delayed[ch].abs();
                if a > delayed_pk {
                    delayed_pk = a;
                }
            }
            if delayed_pk * self.envelope > self.ceiling && delayed_pk > 1e-9 {
                self.envelope = self.ceiling / delayed_pk;
            }

            let g = self.envelope.clamp(0.01, 1.0);
            if g < min_gain {
                min_gain = g;
            }

            for ch in 0..ch_count {
                frame[ch] = (delayed[ch] * g).clamp(-0.99, 0.99);
            }
        }

        self.last_gr_db = if min_gain < 0.999 {
            20.0 * min_gain.log10()
        } else {
            0.0
        };
    }
}
