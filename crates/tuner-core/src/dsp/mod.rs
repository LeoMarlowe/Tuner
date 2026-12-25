//! Complete real-time Tuner DSP Engine:
//! Preamp -> Parametric EQ (up to 16 bands) -> 10-band Graphic EQ -> Intelligent EQ + Clarity Exciter ->
//! Bass Boost -> Dialogue Enhancer -> Surround Virtualizer (Analytic HRTF / 14ch HeSuVi HRIR Convolver) ->
//! Volume Leveler -> L/R Balance -> Look-ahead True-Peak Limiter -> 32-band Live FFT Spectrum Analyzer.

pub mod biquad;
pub mod dynamics;
pub mod fft;
pub mod hrtf;
pub mod speaker;
pub mod spectrum;

use self::biquad::{graphic_eq_q, BiquadCoeffs, FilterKind, MultiBiquad};
use self::dynamics::{
    fletcher_munson_response_db, ClarityExciter, DialogueEnhancer, FletcherMunsonLoudness,
    LookaheadLimiter, VolumeLeveler,
};
use self::hrtf::{HeadphoneCrossfeed, SurroundVirtualizer};
use self::speaker::{speaker_enhancer_response_db, SmallSpeakerEnhancer};
use self::spectrum::SpectrumAnalyzer;
use crate::ipc::{ApoTelemetryPod, DspParamsPod};
use crate::profile::{AudioProfile, IntelligentEqMode, ProfileSlot, MAX_PARAMETRIC_BANDS};
use crate::GRAPHIC_EQ_FREQS;

pub struct TunerDspEngine {
    sample_rate: f32,
    channels: usize,
    params: DspParamsPod,
    graphic_filters: [MultiBiquad; 10],
    ieq_filters: [MultiBiquad; 10],
    parametric_filters: [MultiBiquad; MAX_PARAMETRIC_BANDS],
    bass_boost_filter: MultiBiquad,
    clarity: ClarityExciter,
    dialogue: DialogueEnhancer,
    loudness: FletcherMunsonLoudness,
    virtualizer: SurroundVirtualizer,
    crossfeed: HeadphoneCrossfeed,
    small_speaker: SmallSpeakerEnhancer,
    leveler: VolumeLeveler,
    limiter: LookaheadLimiter,
    spectrum: SpectrumAnalyzer,
    /// Smooth master bypass crossfade (0.0 = bypassed, 1.0 = active) for click-free toggling.
    active_mix: f32,
    /// Pre-allocated dry copy buffer for clickless bypass crossfade (never reallocates in RT loop!).
    dry_scratch: Vec<f32>,
    frames_processed: u64,
}

impl TunerDspEngine {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let sr = sample_rate.max(8000.0);
        let ch = channels.clamp(1, 8);
        let mut engine = Self {
            sample_rate: sr,
            channels: ch,
            params: DspParamsPod::default(),
            graphic_filters: std::array::from_fn(|_| MultiBiquad::new()),
            ieq_filters: std::array::from_fn(|_| MultiBiquad::new()),
            parametric_filters: std::array::from_fn(|_| MultiBiquad::new()),
            bass_boost_filter: MultiBiquad::new(),
            clarity: ClarityExciter::new(sr),
            dialogue: DialogueEnhancer::new(sr),
            loudness: FletcherMunsonLoudness::new(sr),
            virtualizer: SurroundVirtualizer::new(sr),
            crossfeed: HeadphoneCrossfeed::new(sr),
            small_speaker: SmallSpeakerEnhancer::new(sr),
            leveler: VolumeLeveler::new(sr),
            limiter: LookaheadLimiter::new(sr),
            spectrum: SpectrumAnalyzer::new(sr),
            active_mix: 1.0,
            dry_scratch: vec![0.0; 4096 * ch],
            frames_processed: 0,
        };
        let default_params = engine.params;
        engine.apply_params(&default_params);
        engine
    }

    pub fn configure(&mut self, sample_rate: f32, channels: usize) {
        let sr = sample_rate.max(8000.0);
        let ch = channels.clamp(1, 8);
        self.sample_rate = sr;
        self.channels = ch;
        self.clarity.configure(sr);
        self.dialogue.configure(sr);
        self.loudness.configure(sr);
        self.virtualizer.configure(sr);
        self.crossfeed.configure(sr);
        self.small_speaker.configure(sr);
        self.leveler.configure(sr);
        self.limiter.configure(sr);
        self.spectrum.configure(sr);
        if self.dry_scratch.len() < 4096 * ch {
            self.dry_scratch.resize(4096 * ch, 0.0);
        }
        let p = self.params;
        self.apply_params(&p);
    }

    pub fn reset(&mut self) {
        for f in &mut self.graphic_filters {
            f.reset();
        }
        for f in &mut self.ieq_filters {
            f.reset();
        }
        for f in &mut self.parametric_filters {
            f.reset();
        }
        self.bass_boost_filter.reset();
        self.clarity.reset();
        self.dialogue.reset();
        self.loudness.reset();
        self.virtualizer.reset();
        self.crossfeed.reset();
        self.small_speaker.reset();
        self.leveler.reset();
        self.limiter.reset();
        self.spectrum.reset();
    }

    pub fn latency_samples(&self) -> usize {
        if self.params.master_enabled == 0 {
            0
        } else if self.params.limiter_enabled != 0 {
            self.limiter.latency_samples()
        } else {
            0
        }
    }

    /// Update DSP targets from a POD parameter snapshot. Strictly zero-allocation & real-time safe:
    /// baked KU100/KEMAR/Analytic switches are instant `Arc` swaps; custom external `.wav` paths load off-thread!
    pub fn apply_params(&mut self, params: &DspParamsPod) {
        self.apply_params_inner(params, false);
    }

    /// Non-RT synchronous parameter apply (blocks on external custom `.wav` HRIR load for offline export/tests).
    pub fn apply_params_sync(&mut self, params: &DspParamsPod) {
        self.apply_params_inner(params, true);
    }

    fn apply_params_inner(&mut self, params: &DspParamsPod, blocking_hrir: bool) {
        self.params = *params;
        let sr = self.sample_rate;
        let slot = params.slot();
        let perf = params.performance_mode != 0 && slot == ProfileSlot::Game;

        // 10-band Graphic EQ
        let g_on = params.graphic_eq_enabled != 0 && !perf;
        for i in 0..10 {
            let gain = if g_on {
                params.graphic_bands[i].clamp(-12.0, 12.0)
            } else {
                0.0
            };
            let coeffs = if gain.abs() < 0.02 {
                BiquadCoeffs::identity()
            } else {
                let kind = match i {
                    0 => FilterKind::LowShelf,
                    9 => FilterKind::HighShelf,
                    _ => FilterKind::Peaking,
                };
                let q = if i == 0 || i == 9 { 0.72 } else { graphic_eq_q(gain) };
                BiquadCoeffs::design(kind, GRAPHIC_EQ_FREQS[i], q, gain, sr)
            };
            self.graphic_filters[i].set_target(coeffs);
        }

        // Intelligent EQ (Dolby Access Balanced / Warm / Detailed / Game Performance Mode)
        let ieq_curve = AudioProfile::effective_ieq_curve(params.intelligent_eq_mode(), slot, perf);
        for i in 0..10 {
            let gain = ieq_curve[i];
            let coeffs = if gain.abs() < 0.02 {
                BiquadCoeffs::identity()
            } else {
                let kind = match i {
                    0 => FilterKind::LowShelf,
                    9 => FilterKind::HighShelf,
                    _ => FilterKind::Peaking,
                };
                let q = if i == 0 || i == 9 { 0.70 } else { 1.15 };
                BiquadCoeffs::design(kind, GRAPHIC_EQ_FREQS[i], q, gain, sr)
            };
            self.ieq_filters[i].set_target(coeffs);
        }

        // Parametric EQ (up to 16 bands)
        let p_on = params.parametric_enabled != 0;
        let p_count = (params.parametric_count as usize).min(MAX_PARAMETRIC_BANDS);
        for i in 0..MAX_PARAMETRIC_BANDS {
            let coeffs = if p_on && i < p_count && params.parametric_bands[i].enabled != 0 {
                let b = &params.parametric_bands[i];
                BiquadCoeffs::design(FilterKind::from_u8(b.kind), b.freq_hz, b.q, b.gain_db, sr)
            } else {
                BiquadCoeffs::identity()
            };
            self.parametric_filters[i].set_target(coeffs);
        }

        // Bass boost (FxSound-style 88 Hz warm punch filter)
        let bass_c = if params.bass_boost_db.abs() < 0.05 {
            BiquadCoeffs::identity()
        } else {
            BiquadCoeffs::design(FilterKind::Peaking, 88.0, 1.35, params.bass_boost_db.clamp(0.0, 12.0), sr)
        };
        self.bass_boost_filter.set_target(bass_c);

        // Built-in studio HRIRs (KU100/KEMAR) swap instantaneously with 0 allocs; custom WAV loads off-thread!
        if params.surround_virtualizer != 0 {
            if blocking_hrir {
                self.virtualizer.set_hrir_path_blocking(params.hrir_path_str());
            } else {
                self.virtualizer.set_hrir_path(params.hrir_path_str());
            }
        }
    }

    /// Process an interleaved 32-bit float audio buffer in-place. Strictly zero heap allocations!
    pub fn process_interleaved(&mut self, buf: &mut [f32]) {
        let ch = self.channels;
        if ch == 0 || buf.is_empty() {
            return;
        }
        let max_chunk_samples = self.dry_scratch.len() - (self.dry_scratch.len() % ch);
        if max_chunk_samples > 0 && buf.len() > max_chunk_samples {
            let mut off = 0;
            while off < buf.len() {
                let end = (off + max_chunk_samples).min(buf.len());
                self.process_interleaved(&mut buf[off..end]);
                off = end;
            }
            return;
        }
        let frames = buf.len() / ch;
        if frames == 0 {
            return;
        }
        self.frames_processed = self.frames_processed.wrapping_add(frames as u64);

        let target_active = if self.params.master_enabled != 0 { 1.0_f32 } else { 0.0_f32 };

        // Fast bit-transparent bypass path when fully turned off!
        if target_active == 0.0 && self.active_mix <= 1e-4 {
            self.active_mix = 0.0;
            self.limiter.last_gr_db = 0.0;
            self.spectrum.push_interleaved(buf, ch);
            return;
        }

        let need_crossfade = (target_active - self.active_mix).abs() > 1e-4;
        let dry_len = buf.len().min(self.dry_scratch.len());
        if need_crossfade {
            self.dry_scratch[..dry_len].copy_from_slice(&buf[..dry_len]);
        }

        // 1. Preamp gain
        let preamp_db = self.params.preamp_db.clamp(-20.0, 12.0);
        if preamp_db.abs() > 0.01 {
            let g = 10.0_f32.powf(preamp_db / 20.0);
            for s in buf.iter_mut() {
                *s *= g;
            }
        }

        // 2. Parametric EQ (headphone correction / AutoEQ)
        if self.params.parametric_enabled != 0 {
            for f in &mut self.parametric_filters {
                f.process_interleaved(buf, ch);
            }
        }

        // 3. 10-band Graphic EQ
        for f in &mut self.graphic_filters {
            f.process_interleaved(buf, ch);
        }

        // 4. Intelligent EQ + Subtle Harmonic Clarity
        for f in &mut self.ieq_filters {
            f.process_interleaved(buf, ch);
        }
        self.bass_boost_filter.process_interleaved(buf, ch);

        let extra_clarity = match self.params.intelligent_eq_mode() {
            IntelligentEqMode::Detailed => 0.25,
            _ => 0.0,
        };
        let clarity_amt = (self.params.clarity_amount + extra_clarity).clamp(0.0, 1.0);
        if clarity_amt > 0.005 {
            self.clarity.process_interleaved(buf, ch, clarity_amt);
        }

        // 5. Dialogue Enhancer (plus Voice mode 80 Hz rumble cleanup)
        let slot = self.params.slot();
        let voice_mode = slot == ProfileSlot::Voice;
        let dlg_amt = if self.params.dialogue_enhancer != 0 {
            self.params.dialogue_amount
        } else {
            0.0
        };
        if dlg_amt > 0.005 || voice_mode {
            self.dialogue.process_interleaved(buf, ch, dlg_amt, voice_mode);
        }

        // 5b. ISO 226 Fletcher-Munson Dynamic Loudness (adapts to live Windows endpoint volume)
        self.loudness.process_interleaved(
            buf,
            ch,
            self.params.loudness_compensation != 0,
            self.params.loudness_amount,
            self.params.endpoint_volume,
        );

        // 6. Spatial Stage: Small Speaker Boost OR Studio-Measured Surround Virtualizer (KU100/KEMAR + Hadamard FDN)
        //    OR Natural Audiophile Headphone Crossfeed (for stereo Music).
        let small_spk_on = self.params.small_speaker_boost != 0;
        self.small_speaker.process_interleaved(
            buf,
            ch,
            small_spk_on,
            self.params.small_speaker_amount,
        );

        let perf = self.params.performance_mode != 0 && slot == ProfileSlot::Game;
        let room_size = if perf {
            0.04 // Dolby Performance Mode: ultra-tight anechoic positional cues
        } else {
            self.params.surround_room_size
        };
        let sv_on = self.params.surround_virtualizer != 0 && !small_spk_on;
        self.virtualizer.process_interleaved(
            buf,
            ch,
            sv_on,
            self.params.surround_intensity,
            room_size,
        );

        let cf_on = self.params.crossfeed_enabled != 0 && !sv_on && !small_spk_on;
        self.crossfeed
            .process_interleaved(buf, ch, cf_on, self.params.crossfeed_amount);

        // 7. Volume Leveler (Dual-stage RMS loudness smoothing + silence gate)
        let lvl_amt = if self.params.volume_leveler != 0 {
            self.params.volume_leveler_amount
        } else {
            0.0
        };
        self.leveler.process_interleaved(buf, ch, lvl_amt);

        // 8. Left / Right Channel Balance (attenuates opposite side, never boosts above 0 dB)
        let bal = self.params.balance.clamp(-1.0, 1.0);
        if bal.abs() > 0.002 && ch >= 2 {
            let gain_l = if bal > 0.0 { 1.0 - bal } else { 1.0 };
            let gain_r = if bal < 0.0 { 1.0 + bal } else { 1.0 };
            for frame in buf.chunks_exact_mut(ch) {
                frame[0] *= gain_l;
                frame[1] *= gain_r;
            }
        }

        // 9. Look-ahead ITU-R BS.1770-4 4x Polyphase FIR True-Peak Limiter (-1.0 dBTP ceiling)
        self.limiter
            .process_interleaved(buf, ch, self.params.limiter_enabled != 0);

        // Sanitize NaN/Inf defensively so we NEVER corrupt the Windows audio graph!
        for s in buf.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }

        // Smooth bypass crossfade if transitioning on/off
        if need_crossfade {
            let step = 1.0 / (0.015 * self.sample_rate).max(1.0);
            for (f_idx, frame) in buf.chunks_exact_mut(ch).enumerate() {
                if (target_active - self.active_mix).abs() > step {
                    self.active_mix += (target_active - self.active_mix).signum() * step;
                } else {
                    self.active_mix = target_active;
                }
                let wet = self.active_mix;
                let dry = 1.0 - wet;
                let base = f_idx * ch;
                if base + ch <= dry_len {
                    for c in 0..ch {
                        frame[c] = self.dry_scratch[base + c] * dry + frame[c] * wet;
                    }
                }
            }
        }

        // 10. Real-time 32-band FFT Spectrum & Peak/RMS Telemetry
        self.spectrum.push_interleaved(buf, ch);
    }

    pub fn telemetry(&self, timestamp_ms: u64) -> ApoTelemetryPod {
        ApoTelemetryPod {
            peak_l: self.spectrum.peak_l,
            peak_r: self.spectrum.peak_r,
            rms_l: self.spectrum.rms_l,
            rms_r: self.spectrum.rms_r,
            limiter_gr_db: self.limiter.last_gr_db,
            sample_rate: self.sample_rate.round() as u32,
            channels: self.channels as u32,
            using_measured_hrir: u32::from(self.virtualizer.is_using_measured_hrir()),
            frames_processed: self.frames_processed,
            last_heartbeat_ms: timestamp_ms,
            spectrum: self.spectrum.bands,
        }
    }
}

/// Compute the exact combined EQ transfer function (in dB) at `freq_hz` for UI plotting:
/// includes Graphic EQ + Intelligent EQ / Performance Mode + Bass Boost + Dialogue curve
/// + ISO 226 Fletcher-Munson Loudness + Small Speaker Boost + per-device Parametric EQ calibration.
pub fn combined_response_db(
    slot: ProfileSlot,
    profile: &AudioProfile,
    device_parametric: Option<&[crate::profile::ParametricBand]>,
    endpoint_volume: f32,
    freq_hz: f32,
    sample_rate: f32,
) -> f32 {
    let sr = sample_rate.max(8000.0);
    let mut total_db = 0.0_f32;
    let perf = profile.performance_mode && slot == ProfileSlot::Game;

    if profile.graphic_eq_enabled && !perf {
        for i in 0..10 {
            let gain = profile.graphic_bands[i].clamp(-12.0, 12.0);
            if gain.abs() >= 0.02 {
                let kind = match i {
                    0 => FilterKind::LowShelf,
                    9 => FilterKind::HighShelf,
                    _ => FilterKind::Peaking,
                };
                let q = if i == 0 || i == 9 { 0.72 } else { graphic_eq_q(gain) };
                total_db += BiquadCoeffs::design(kind, GRAPHIC_EQ_FREQS[i], q, gain, sr)
                    .magnitude_db(freq_hz, sr);
            }
        }
    }

    let ieq = AudioProfile::effective_ieq_curve(profile.intelligent_eq, slot, perf);
    for i in 0..10 {
        let gain = ieq[i];
        if gain.abs() >= 0.02 {
            let kind = match i {
                0 => FilterKind::LowShelf,
                9 => FilterKind::HighShelf,
                _ => FilterKind::Peaking,
            };
            let q = if i == 0 || i == 9 { 0.70 } else { 1.15 };
            total_db += BiquadCoeffs::design(kind, GRAPHIC_EQ_FREQS[i], q, gain, sr)
                .magnitude_db(freq_hz, sr);
        }
    }

    if profile.bass_boost_db.abs() >= 0.05 {
        total_db += BiquadCoeffs::design(FilterKind::Peaking, 88.0, 1.35, profile.bass_boost_db, sr)
            .magnitude_db(freq_hz, sr);
    }

    if profile.dialogue_enhancer && profile.dialogue_amount > 0.005 {
        let boost_db = profile.dialogue_amount * 4.8;
        total_db += BiquadCoeffs::design(FilterKind::Peaking, 2300.0, 0.85, boost_db, sr)
            .magnitude_db(freq_hz, sr);
    }

    if slot == ProfileSlot::Voice {
        total_db += BiquadCoeffs::design(FilterKind::HighPass, 80.0, 0.707, 0.0, sr)
            .magnitude_db(freq_hz, sr);
    }

    if profile.small_speaker_boost {
        total_db += speaker_enhancer_response_db(profile.small_speaker_amount, freq_hz, sr);
    }

    if profile.loudness_compensation {
        total_db += fletcher_munson_response_db(profile.loudness_amount, endpoint_volume, freq_hz, sr);
    }

    if let Some(bands) = device_parametric {
        for b in bands {
            if b.enabled {
                total_db += BiquadCoeffs::design(b.kind, b.freq_hz, b.q, b.gain_db, sr)
                    .magnitude_db(freq_hz, sr);
            }
        }
    }

    total_db
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{parse_autoeq_text, DeviceConfig};
    use std::f32::consts::TAU;

    fn sine_rms(samples: &[f32]) -> f32 {
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len() as f32).sqrt()
    }

    #[test]
    fn biquad_peaking_boost_matches_target_db() {
        let sr = 48000.0;
        let c = BiquadCoeffs::design(FilterKind::Peaking, 1000.0, 1.414, 6.0, sr);
        let mag = c.magnitude_db(1000.0, sr);
        assert!((mag - 6.0).abs() < 0.05, "expected +6 dB, got {mag}");
        assert!(c.magnitude_db(50.0, sr).abs() < 0.2);
    }

    #[test]
    fn dsp_engine_graphic_eq_boosts_1khz_and_limits_peaks() {
        let sr = 48000.0;
        let mut engine = TunerDspEngine::new(sr, 2);
        let mut dev = DeviceConfig::new("test-dev", "Test Headphones");
        dev.active_slot = ProfileSlot::Custom1;
        dev.active_profile_mut().graphic_bands[5] = 6.0; // 1 kHz +6 dB
        dev.active_profile_mut().limiter_enabled = true;
        engine.apply_params(&DspParamsPod::from_device(&dev));

        // Feed 0.25 amplitude 1 kHz sine (well below limiter)
        let frames = 4096;
        let mut buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let v = 0.2 * (TAU * 1000.0 * i as f32 / sr).sin();
            buf[i * 2] = v;
            buf[i * 2 + 1] = v;
        }
        let in_rms = sine_rms(&buf[frames..]);
        engine.process_interleaved(&mut buf);
        let out_rms = sine_rms(&buf[frames..]);
        let gain_db = 20.0 * (out_rms / in_rms).log10();
        assert!((gain_db - 6.0).abs() < 0.6, "expected ~+6 dB boost at 1 kHz, got {gain_db:.2} dB");

        // Now overdrive with +12 dB preamp on 0.9 amplitude sine and verify zero clipping below -1.0 dBTP!
        dev.active_profile_mut().preamp_db = 12.0;
        engine.apply_params(&DspParamsPod::from_device(&dev));
        for i in 0..frames {
            let v = 0.9 * (TAU * 440.0 * i as f32 / sr).sin();
            buf[i * 2] = v;
            buf[i * 2 + 1] = v;
        }
        engine.process_interleaved(&mut buf);
        let max_peak = buf.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(max_peak <= 0.90, "4x true-peak limiter failed to hold -1.0 dBTP ceiling: {max_peak}");
        assert!(buf.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn polyphase_true_peak_limiter_catches_12khz_45deg_and_plus3dbtp_intersample_peaks() {
        let sr = 48000.0;
        let mut lim = LookaheadLimiter::new(sr);

        // Independent 16x windowed-sinc true-peak evaluator (ground-truth DAC reconstruction)
        let eval_true_peak_16x = |mono: &[f32]| -> f32 {
            let mut max_tp = 0.0_f32;
            let radius = 16isize;
            let n = mono.len() as isize;
            for i in radius..(n - radius) {
                for sub in 0..16 {
                    let frac = (sub as f64) / 16.0;
                    let mut acc = 0.0_f64;
                    let mut wsum = 0.0_f64;
                    for k in -radius..=radius {
                        let d = frac - (k as f64);
                        let sinc = if d.abs() < 1e-12 {
                            1.0
                        } else {
                            let a = std::f64::consts::PI * d;
                            a.sin() / a
                        };
                        let win = 0.5 * (1.0 + (std::f64::consts::PI * d / (radius as f64 + 1.0)).cos());
                        let w = sinc * win;
                        wsum += w;
                        acc += (mono[(i + k) as usize] as f64) * w;
                    }
                    let v = (acc / wsum).abs() as f32;
                    if v > max_tp {
                        max_tp = v;
                    }
                }
            }
            max_tp
        };

        // Case 1: Full-scale 12 kHz @ 48 kHz with 45° phase offset (samples = ±0.7071, true peak = 1.0000 = 0.0 dBTP!)
        // Previously bypassed Catmull-Rom (which read 0.884 < 0.891); polyphase FIR MUST catch & hold <= -1.0 dBTP!
        let frames = 2048;
        let mut buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let s = (std::f64::consts::FRAC_PI_2 * (i as f64) + std::f64::consts::FRAC_PI_4).sin() as f32;
            buf[i * 2] = s;
            buf[i * 2 + 1] = s;
        }
        lim.process_interleaved(&mut buf, 2, true);
        let steady_l: Vec<f32> = buf.chunks_exact(2).skip(512).map(|f| f[0]).collect();
        let tp_12k = eval_true_peak_16x(&steady_l);
        assert!(
            tp_12k <= 0.896,
            "12 kHz 45° tone exceeded -1.0 dBTP ceiling! Measured true peak = {tp_12k:.5} ({:+.2} dBTP)",
            20.0 * tp_12k.log10()
        );
        assert!(
            lim.last_gr_db < -0.9,
            "expected ~-1.0 dB gain reduction on 0 dBTP 12 kHz 45° tone, got {:.2} dB",
            lim.last_gr_db
        );

        // Case 2: Worst-case [+1, +1, -1, -1] intersample burst (+3.01 dBTP = 1.4142)
        lim.reset();
        let mut burst = vec![0.0_f32; frames * 2];
        let pattern = [1.0_f32, 1.0, -1.0, -1.0];
        for i in 0..frames {
            let s = pattern[i & 3];
            burst[i * 2] = s;
            burst[i * 2 + 1] = s;
        }
        lim.process_interleaved(&mut burst, 2, true);
        let burst_l: Vec<f32> = burst.chunks_exact(2).skip(512).map(|f| f[0]).collect();
        let tp_burst = eval_true_peak_16x(&burst_l);
        assert!(
            tp_burst <= 0.897,
            "[+1,+1,-1,-1] +3 dBTP burst exceeded -1.0 dBTP ceiling! Measured true peak = {tp_burst:.5} ({:+.2} dBTP)",
            20.0 * tp_burst.log10()
        );

        // Case 3: Normal -3 dBFS 1 kHz sine passes completely untouched (0.0 dB GR)
        lim.reset();
        let mut clean = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let s = 0.707 * (TAU * 1000.0 * i as f32 / sr).sin();
            clean[i * 2] = s;
            clean[i * 2 + 1] = s;
        }
        lim.process_interleaved(&mut clean, 2, true);
        assert!(
            lim.last_gr_db.abs() < 0.01,
            "expected 0 dB GR on -3 dBFS sine, got {:.2} dB",
            lim.last_gr_db
        );
    }

    #[test]
    fn bypass_is_bit_transparent() {
        let sr = 48000.0;
        let mut engine = TunerDspEngine::new(sr, 2);
        let mut dev = DeviceConfig::new("test-dev", "Test");
        dev.enabled = false;
        engine.apply_params(&DspParamsPod::from_device(&dev));

        // Flush crossfade
        let mut warmup = vec![0.0_f32; 2048 * 2];
        engine.process_interleaved(&mut warmup);

        let original: Vec<f32> = (0..512).map(|i| ((i as f32) * 0.03).sin() * 0.5).collect();
        let mut buf = original.clone();
        engine.process_interleaved(&mut buf);
        assert_eq!(buf, original);
    }

    #[test]
    fn surround_virtualizer_processes_7_1_and_stereo_cleanly() {
        let sr = 48000.0;
        let mut engine = TunerDspEngine::new(sr, 8);
        let mut dev = DeviceConfig::new("dev-71", "Surround");
        dev.active_slot = ProfileSlot::Movie;
        engine.apply_params(&DspParamsPod::from_device(&dev));

        let mut buf = vec![0.0_f32; 1024 * 8];
        for i in 0..1024 {
            // Put audio only in rear-left channel (index 4)
            buf[i * 8 + 4] = 0.4 * (TAU * 800.0 * i as f32 / sr).sin();
        }
        engine.process_interleaved(&mut buf);
        // Should virtualize cleanly into stereo L/R with higher energy in Left ear!
        let mut l_energy = 0.0_f32;
        let mut r_energy = 0.0_f32;
        for f in buf.chunks_exact(8).skip(128) {
            l_energy += f[0] * f[0];
            r_energy += f[1] * f[1];
        }
        assert!(l_energy > 0.1, "rear-left signal was not virtualized into Left ear");
        assert!(l_energy > r_energy, "rear-left signal should be stronger in Left ear than Right ear");
    }

    #[test]
    fn autoeq_parser_imports_preamp_and_filters() {
        let sample = "\
Preamp: -4.8 dB
Filter 1: ON LSC Fc 105 Hz Gain 3.5 dB Q 0.70
Filter 2: ON PK Fc 2400 Hz Gain -2.1 dB Q 2.10
Filter 3: OFF PK Fc 8000 Hz Gain 4.0 dB Q 1.50
";
        let (preamp, bands, _) = parse_autoeq_text(sample);
        assert_eq!(preamp, Some(-4.8));
        assert_eq!(bands.len(), 3);
        assert_eq!(bands[0].kind, FilterKind::LowShelf);
        assert!(bands[0].enabled);
        assert!(!bands[2].enabled);
        assert!((bands[1].freq_hz - 2400.0).abs() < 0.01);
    }

    #[test]
    fn ipc_roundtrip_per_device_slots() {
        let tmp = std::env::temp_dir().join(format!("tuner_ipc_test_{}.bin", std::process::id()));
        let shm = crate::ipc::SharedMemory::open_at(&tmp).expect("open shm");

        let mut dev_a = DeviceConfig::new("{0.0.0.00000000}.{aaaa-1111}", "Headphones A");
        dev_a.active_slot = ProfileSlot::Custom1;
        dev_a.active_profile_mut().graphic_bands[0] = 5.5;

        let mut dev_b = DeviceConfig::new("{0.0.0.00000000}.{bbbb-2222}", "Speakers B");
        dev_b.active_slot = ProfileSlot::Voice;
        dev_b.active_profile_mut().graphic_bands[0] = -4.0;

        let slot_a = shm.publish_device(&dev_a.endpoint_id, &DspParamsPod::from_device(&dev_a));
        let slot_b = shm.publish_device(&dev_b.endpoint_id, &DspParamsPod::from_device(&dev_b));
        assert_ne!(slot_a, slot_b);

        let resolved_a = shm.resolve_slot_for_endpoint("{aaaa-1111}");
        let resolved_b = shm.resolve_slot_for_endpoint("{bbbb-2222}");
        assert_eq!(resolved_a, slot_a);
        assert_eq!(resolved_b, slot_b);

        let read_a = shm.read_params(resolved_a).unwrap();
        let read_b = shm.read_params(resolved_b).unwrap();
        assert!((read_a.graphic_bands[0] - 5.5).abs() < 1e-4);
        assert!((read_b.graphic_bands[0] + 4.0).abs() < 1e-4);

        drop(shm);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn real_hesuvi_atmos_hrir_partitioned_convolution() {
        let atmos = std::path::Path::new(r"C:\Program Files\EqualizerAPO\config\HeSuVi\hrir\atmos.wav");
        if !atmos.is_file() {
            return;
        }
        let sr = 48000.0;
        let mut engine = TunerDspEngine::new(sr, 2);
        let mut dev = DeviceConfig::new("dev-atmos", "Soundcore Q45");
        dev.active_slot = ProfileSlot::Movie;
        dev.active_profile_mut().hrir_path = atmos.to_string_lossy().to_string();
        engine.apply_params_sync(&DspParamsPod::from_device(&dev));
        assert!(engine.virtualizer.is_using_measured_hrir());

        // Process 0.1s (10 x 480-frame blocks) and verify latency-free finite output & fast runtime
        let start = std::time::Instant::now();
        let mut total_energy = 0.0_f32;
        for blk in 0..10 {
            let mut buf = vec![0.0_f32; 480 * 2];
            for i in 0..480 {
                let t = (blk * 480 + i) as f32 / sr;
                buf[i * 2] = 0.3 * (TAU * 520.0 * t).sin();
                buf[i * 2 + 1] = 0.15 * (TAU * 780.0 * t).sin();
            }
            engine.process_interleaved(&mut buf);
            assert!(buf.iter().all(|s| s.is_finite()));
            total_energy += buf.iter().map(|s| s * s).sum::<f32>();
        }
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(total_energy > 1.0, "expected audible convolved output, got {total_energy}");
        // 100 ms of audio must convolve way faster than real time!
        assert!(elapsed_ms < 80.0, "HRIR convolution too slow: {elapsed_ms:.2} ms for 100 ms audio");
    }

    #[test]
    fn headphone_presets_and_autoeq_roundtrip_and_hrir_sentinel() {
        use crate::profile::{
            format_autoeq_text, parse_autoeq_text, HEADPHONE_PRESETS, HRIR_ANALYTIC_SENTINEL,
        };

        // 1. Every built-in headphone preset (including Soundcore Space Q45) parses & round-trips cleanly
        assert!(HEADPHONE_PRESETS.len() >= 5);
        for preset in HEADPHONE_PRESETS {
            let (preamp, bands, _) = parse_autoeq_text(preset.autoeq_txt);
            assert!(preamp.is_some(), "{} missing preamp", preset.name);
            assert!(bands.len() >= 5, "{} has too few bands", preset.name);

            let formatted = format_autoeq_text(preamp.unwrap(), &bands);
            let (p2, b2, _) = parse_autoeq_text(&formatted);
            assert_eq!(p2, preamp, "{} preamp mismatch after export/import", preset.name);
            assert_eq!(b2.len(), bands.len(), "{} band count mismatch after export/import", preset.name);

            // Process real audio through per-device Q45 calibration + Surround Virtualizer and verify stability
            let mut dev = DeviceConfig::new("q45", "soundcore Space Q45");
            dev.active_slot = ProfileSlot::Movie;
            dev.parametric_preamp_db = preamp.unwrap();
            dev.parametric_bands = bands;
            dev.parametric_enabled = true;
            // Verify per-device Parametric EQ persists identically when switching profiles (Movie -> Music -> Game)!
            let pod_movie = DspParamsPod::from_device(&dev);
            dev.active_slot = ProfileSlot::Music;
            let pod_music = DspParamsPod::from_device(&dev);
            assert_eq!(pod_movie.parametric_enabled, 1);
            assert_eq!(pod_music.parametric_enabled, 1);
            assert_eq!(pod_movie.parametric_count, pod_music.parametric_count);
            assert!((pod_music.preamp_db - preamp.unwrap()).abs() < 1e-4);

            let mut eng = TunerDspEngine::new(48000.0, 2);
            eng.apply_params(&pod_movie);
            let mut buf = vec![0.0_f32; 1024 * 2];
            for i in 0..1024 {
                let s = 0.25 * (TAU * 440.0 * i as f32 / 48000.0).sin();
                buf[i * 2] = s;
                buf[i * 2 + 1] = s;
            }
            eng.process_interleaved(&mut buf);
            assert!(buf.iter().all(|v| v.is_finite()), "{} produced non-finite output", preset.name);
        }

        // 2. Verify baked Neumann KU100 default, KEMAR sentinel, and Analytic sentinel resolution
        use crate::profile::{HRIR_KEMAR_SENTINEL, HRIR_KU100_SENTINEL};
        let mut dev = DeviceConfig::new("q45", "soundcore Space Q45");
        dev.active_slot = ProfileSlot::Movie;
        dev.active_profile_mut().hrir_path.clear();
        assert_eq!(DspParamsPod::from_device(&dev).hrir_path_str(), HRIR_KU100_SENTINEL);

        dev.active_profile_mut().hrir_path = HRIR_KEMAR_SENTINEL.into();
        assert_eq!(DspParamsPod::from_device(&dev).hrir_path_str(), HRIR_KEMAR_SENTINEL);

        dev.active_profile_mut().hrir_path = HRIR_ANALYTIC_SENTINEL.into();
        assert_eq!(DspParamsPod::from_device(&dev).hrir_path_str(), HRIR_ANALYTIC_SENTINEL);
    }

    #[test]
    fn flagship_ku100_kemar_fdn_multiband_leveler_fletcher_munson_and_crossfeed() {
        use crate::profile::{HRIR_KEMAR_SENTINEL, HRIR_KU100_SENTINEL};
        let sr = 48000.0;

        // 1. Baked Neumann KU100 & KEMAR 14ch HRIRs load natively with ZERO external files + Hadamard FDN room!
        for sentinel in [HRIR_KU100_SENTINEL, HRIR_KEMAR_SENTINEL] {
            let mut eng = TunerDspEngine::new(sr, 8);
            let mut dev = DeviceConfig::new("q45", "soundcore Space Q45");
            dev.active_slot = ProfileSlot::Movie;
            dev.active_profile_mut().hrir_path = sentinel.into();
            dev.active_profile_mut().surround_room_size = 0.55;
            eng.apply_params(&DspParamsPod::from_device(&dev));
            assert!(eng.virtualizer.is_using_measured_hrir(), "{sentinel} failed to activate");

            // Feed rear-left 7.1 signal -> should localize clearly louder in Left ear than Right ear!
            let mut buf = vec![0.0_f32; 2048 * 8];
            for i in 0..2048 {
                buf[i * 8 + 4] = 0.4 * (TAU * 900.0 * i as f32 / sr).sin();
            }
            eng.process_interleaved(&mut buf);
            assert!(buf.iter().all(|s| s.is_finite()));
            let mut l_e = 0.0_f32;
            let mut r_e = 0.0_f32;
            for f in buf.chunks_exact(8).skip(512) {
                l_e += f[0] * f[0];
                r_e += f[1] * f[1];
            }
            assert!(l_e > r_e * 1.15, "{sentinel} did not localize rear-left to left ear: L={l_e:.3} R={r_e:.3}");
        }

        // 2. ISO 226 Fletcher-Munson loudness: 0 dB at 90% volume, strong warm sub-bass & air at 22% night volume
        let loud_50_highvol = fletcher_munson_response_db(1.0, 0.90, 50.0, sr);
        let loud_50_night = fletcher_munson_response_db(1.0, 0.22, 50.0, sr);
        let loud_12k_night = fletcher_munson_response_db(1.0, 0.22, 12000.0, sr);
        assert!(loud_50_highvol.abs() < 0.01, "expected 0 dB at 90% vol, got {loud_50_highvol}");
        assert!(loud_50_night > 4.0, "expected >4 dB 50 Hz night loudness boost, got {loud_50_night}");
        assert!(loud_12k_night > 1.8, "expected >1.8 dB 12 kHz night air boost, got {loud_12k_night}");

        // 3. Natural Headphone Crossfeed: hard-panned Left 300 Hz tone bleeds gently into Right ear
        let mut cf_eng = TunerDspEngine::new(sr, 2);
        let mut cf_dev = DeviceConfig::new("q45", "soundcore Space Q45");
        cf_dev.active_slot = ProfileSlot::Custom1;
        cf_dev.active_profile_mut().surround_virtualizer = false;
        cf_dev.active_profile_mut().crossfeed_enabled = true;
        cf_dev.active_profile_mut().crossfeed_amount = 0.8;
        cf_eng.apply_params(&DspParamsPod::from_device(&cf_dev));
        let mut cf_buf = vec![0.0_f32; 2048 * 2];
        for i in 0..2048 {
            cf_buf[i * 2] = 0.4 * (TAU * 300.0 * i as f32 / sr).sin();
            cf_buf[i * 2 + 1] = 0.0;
        }
        cf_eng.process_interleaved(&mut cf_buf);
        let r_bleed: f32 = cf_buf.chunks_exact(2).skip(512).map(|f| f[1] * f[1]).sum();
        assert!(r_bleed > 1.0, "crossfeed failed to feed low-freq L signal into R ear: {r_bleed}");

        // 4. 3-Band Multiband Volume Leveler: runs cleanly & stabilizes without pumping silence
        let mut lvl_eng = TunerDspEngine::new(sr, 2);
        let mut lvl_dev = DeviceConfig::new("q45", "soundcore Space Q45");
        lvl_dev.active_slot = ProfileSlot::Custom1;
        lvl_dev.active_profile_mut().volume_leveler = true;
        lvl_dev.active_profile_mut().volume_leveler_amount = 0.75;
        lvl_eng.apply_params(&DspParamsPod::from_device(&lvl_dev));
        let mut lvl_buf = vec![0.0_f32; 4096 * 2];
        for i in 0..4096 {
            let s = 0.65 * (TAU * 60.0 * i as f32 / sr).sin() + 0.08 * (TAU * 1200.0 * i as f32 / sr).sin();
            lvl_buf[i * 2] = s;
            lvl_buf[i * 2 + 1] = s;
        }
        lvl_eng.process_interleaved(&mut lvl_buf);
        assert!(lvl_buf.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn small_speaker_enhancer_protects_cones_synthesizes_virtual_bass_and_widens_stage() {
        use crate::profile::SPEAKER_PRESETS;
        let sr = 48000.0;

        // Helper: measure narrow-band DFT amplitude at target_hz on steady-state second half of stereo L channel
        let measure_tone_amp = |buf: &[f32], target_hz: f32| -> f32 {
            let frames = buf.len() / 2;
            let start = frames / 2;
            let n = (frames - start) as f32;
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for i in start..frames {
                let x = buf[i * 2] as f64;
                let ph = std::f64::consts::TAU * (target_hz as f64) * (i as f64) / (sr as f64);
                re += x * ph.cos();
                im -= x * ph.sin();
            }
            (2.0 * (re * re + im * im).sqrt() / n as f64) as f32
        };

        // 1. Feed a 55 Hz sub-bass tone that a $10 2-inch speaker physically cannot reproduce
        let mut eng = TunerDspEngine::new(sr, 2);
        let mut dev = DeviceConfig::new("budget-spk", "Generic $10 USB Speakers");
        dev.active_slot = ProfileSlot::Custom1;
        dev.active_profile_mut().apply_budget_speaker_preset(ProfileSlot::Custom1);
        // Disable volume leveler & limiter for exact deterministic tone measurement
        dev.active_profile_mut().volume_leveler = false;
        dev.active_profile_mut().dialogue_enhancer = false;
        dev.active_profile_mut().clarity_amount = 0.0;
        dev.active_profile_mut().preamp_db = 0.0;
        dev.active_profile_mut().small_speaker_amount = 1.0;
        eng.apply_params(&DspParamsPod::from_device(&dev));

        let frames = 16384;
        let mut buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let s = 0.4 * (TAU * 55.0 * i as f32 / sr).sin();
            buf[i * 2] = s;
            buf[i * 2 + 1] = s;
        }
        eng.process_interleaved(&mut buf);
        assert!(buf.iter().all(|v| v.is_finite()));

        let amp_55 = measure_tone_amp(&buf, 55.0);
        let amp_110 = measure_tone_amp(&buf, 110.0);
        let amp_880 = measure_tone_amp(&buf, 880.0);
        // Excursion guard cuts unplayable 55 Hz fundamental substantially (< 0.14 vs 0.40 input = >9 dB attenuation)
        assert!(amp_55 < 0.15, "55 Hz fundamental not attenuated by excursion guard: {amp_55:.4}");
        // Psychoacoustic virtual bass generates real audible 110 Hz (2nd harmonic) octave-up punch!
        assert!(amp_110 > 0.025, "110 Hz virtual bass harmonic missing: {amp_110:.4}");
        // High harmonic band-pass keeps midrange/treble completely buzz-free!
        assert!(amp_880 < 0.002, "virtual bass leaked buzz into 880 Hz midrange: {amp_880:.4}");

        // 2. Verify acoustic correction curve: de-mud at 360 Hz, de-honk at 950 Hz, missing-tweeter sparkle at 11 kHz
        let r_35 = speaker_enhancer_response_db(1.0, 35.0, sr);
        let r_360 = speaker_enhancer_response_db(1.0, 360.0, sr);
        let r_950 = speaker_enhancer_response_db(1.0, 950.0, sr);
        let r_11k = speaker_enhancer_response_db(1.0, 11000.0, sr);
        assert!(r_35 < -22.0, "35 Hz sub-sonic cone guard should cut > 22 dB, got {r_35:.2} dB");
        assert!(r_360 < -2.5, "360 Hz box resonance should be cut, got {r_360:.2} dB");
        assert!(r_950 < -2.0, "950 Hz nasal honk should be cut, got {r_950:.2} dB");
        assert!(r_11k > 3.0, "11 kHz tweeter air shelf should boost > 3 dB, got {r_11k:.2} dB");

        // 3. Verify all built-in SPEAKER_PRESETS parse cleanly and run stably
        assert!(SPEAKER_PRESETS.len() >= 2);
        for preset in SPEAKER_PRESETS {
            let (preamp, bands, _) = parse_autoeq_text(preset.autoeq_txt);
            assert!(preamp.is_some(), "{} missing preamp", preset.name);
            assert!(bands.len() >= 6, "{} has too few bands", preset.name);
        }
    }
}
