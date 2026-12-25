//! Psychoacoustic Small / Budget PC Speaker Enhancer (`SmallSpeakerEnhancer`).
//!
//! Engineered specifically to extract maximum clean loudness, perceived bass depth,
//! vocal clarity, and desktop stereo width from cheap tiny 2"-2.5" plastic PC speakers
//! (e.g. $10 generic USB / 3.5mm desktop speakers) without distorting or bottoming out the cones:
//!
//! 1. **Psychoacoustic Virtual Bass ("Missing Fundamental" Harmonic Synthesizer)**:
//!    Extracts unplayable 32–95 Hz sub-bass BEFORE excursion filtering, tracks its envelope,
//!    synthesizes pure band-limited 2nd & 3rd harmonics (95–250 Hz — right inside a 2" driver's
//!    physical sweet spot), and blends them seamlessly back in so the brain hears deep bass.
//! 2. **24 dB/oct Linkwitz-Riley Sub-Sonic Excursion Guard**:
//!    Removes wasted sub-85 Hz energy from the tiny voice coil, preventing cone rattle/buzz
//!    and unlocking +6 dB of clean headroom on cheap 2W amplifiers.
//! 3. **6-Band 64-bit (`f64`) Enclosure & Single-Cone Acoustic Correction**:
//!    - +3.5 dB @ 125 Hz (Q 1.25): tight upper-bass punch the driver can physically reproduce
//!    - -3.4 dB @ 360 Hz (Q 1.35): removes hollow thin-plastic box boominess / mud
//!    - -3.0 dB @ 950 Hz (Q 1.55): removes nasal "tin-can / megaphone" midrange honk
//!    - +1.8 dB @ 2.6 kHz (Q 1.15): restores vocal presence & intelligibility
//!    - -1.6 dB @ 4.8 kHz (Q 2.60): tames harsh cheap paper-cone breakup fatigue
//!    - +4.2 dB @ 9.2 kHz (HighShelf, Q 0.72): recovers sparkle missing from tweeterless cones
//! 4. **Bass-Safe Desktop Stereo Widener**:
//!    Keeps frequencies below 220 Hz tight/centered for dual-driver acoustic coupling while
//!    gently widening Mid-Side stereo separation above 220 Hz without headphone HRTF comb-filtering.
//!
//! 100% zero-allocation in the real-time audio callback; all filter math runs in `f64`.

use super::biquad::{BiquadCoeffs, FilterKind, MultiBiquad};

/// Exact acoustic EQ specs (freq_hz, q, max_gain_db_at_100pct, kind) shared between the real-time
/// DSP processor and the UI frequency-response visualizer.
pub const SPEAKER_EQ_BANDS: [(f32, f32, f32, FilterKind); 6] = [
    (125.0, 1.25, 3.5, FilterKind::Peaking),   // Tight upper-bass punch
    (360.0, 1.35, -3.4, FilterKind::Peaking),  // De-mud hollow plastic enclosure
    (950.0, 1.55, -3.0, FilterKind::Peaking),  // De-honk tin-can nasal peak
    (2600.0, 1.15, 1.8, FilterKind::Peaking),  // Vocal & instrument clarity
    (4800.0, 2.60, -1.6, FilterKind::Peaking), // Tame cheap paper-cone harshness
    (9200.0, 0.72, 4.2, FilterKind::HighShelf), // Missing-tweeter treble air recovery
];

/// Compute the smooth excursion-guard Linkwitz-Riley 4th-order high-pass cutoff for `amount` (0..=1).
#[inline]
pub fn excursion_cutoff_hz(amount: f32) -> f32 {
    let a = amount.clamp(0.0, 1.0);
    // Scales smoothly from 42 Hz (subtle) up to 85 Hz (full protection for tiny $10 2" cones)
    42.0 + a * 43.0
}

/// Evaluate the deterministic frequency response (dB) of `SmallSpeakerEnhancer`'s linear stages
/// (excursion guard HPF + 6-band box/cone acoustic correction) for live UI curve plotting.
pub fn speaker_enhancer_response_db(amount: f32, freq_hz: f32, sample_rate: f32) -> f32 {
    let a = amount.clamp(0.0, 1.0);
    if a < 0.005 {
        return 0.0;
    }
    let sr = sample_rate.max(8000.0);
    let hp_fc = excursion_cutoff_hz(a);
    let hp = BiquadCoeffs::design(FilterKind::HighPass, hp_fc, 0.7071, 0.0, sr);
    // 2 cascaded 2nd-order Butterworth HPFs = 24 dB/oct Linkwitz-Riley (2x dB magnitude)
    let mut db = 2.0 * hp.magnitude_db(freq_hz, sr);

    for &(fc, q, max_gain, kind) in &SPEAKER_EQ_BANDS {
        let g = max_gain * a;
        if g.abs() >= 0.02 {
            db += BiquadCoeffs::design(kind, fc, q, g, sr).magnitude_db(freq_hz, sr);
        }
    }
    db
}

pub struct SmallSpeakerEnhancer {
    sample_rate: f32,
    last_amount: f32,
    active_mix: f32,

    // Stage 1: Psychoacoustic Virtual Bass (mono sidechain -> 32..95 Hz BP -> harmonics -> 95..250 Hz BP)
    sub_hp: MultiBiquad,
    sub_lp1: MultiBiquad,
    sub_lp2: MultiBiquad,
    harm_hp1: MultiBiquad,
    harm_hp2: MultiBiquad,
    harm_lp1: MultiBiquad,
    harm_lp2: MultiBiquad,
    sub_env: f64,
    env_attack: f64,
    env_release: f64,

    // Stage 2: 24 dB/oct Linkwitz-Riley Sub-Sonic Excursion Guard (2x Butterworth HPF)
    guard_hp1: MultiBiquad,
    guard_hp2: MultiBiquad,

    // Stage 3: 6-Band Enclosure & Single-Cone Acoustic Correction
    eq_filters: [MultiBiquad; 6],

    // Stage 4: Bass-Safe Desktop Stereo Widener (220 Hz side-channel HPF)
    side_hp: MultiBiquad,
}

impl SmallSpeakerEnhancer {
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sample_rate: sample_rate.max(8000.0),
            last_amount: -1.0,
            active_mix: 0.0,
            sub_hp: MultiBiquad::new(),
            sub_lp1: MultiBiquad::new(),
            sub_lp2: MultiBiquad::new(),
            harm_hp1: MultiBiquad::new(),
            harm_hp2: MultiBiquad::new(),
            harm_lp1: MultiBiquad::new(),
            harm_lp2: MultiBiquad::new(),
            sub_env: 0.0,
            env_attack: 0.01,
            env_release: 0.001,
            guard_hp1: MultiBiquad::new(),
            guard_hp2: MultiBiquad::new(),
            eq_filters: std::array::from_fn(|_| MultiBiquad::new()),
            side_hp: MultiBiquad::new(),
        };
        s.configure(sample_rate);
        s
    }

    pub fn configure(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        self.sample_rate = sr;
        let sr64 = sr as f64;

        // Envelope follower time constants for virtual bass normalization (3 ms attack, 65 ms release)
        self.env_attack = 1.0 - (-1.0 / (0.003 * sr64)).exp();
        self.env_release = 1.0 - (-1.0 / (0.065 * sr64)).exp();

        // Virtual bass extraction: 32 Hz .. 95 Hz (4th-order LPF for steep separation)
        self.sub_hp
            .set_immediate(BiquadCoeffs::design(FilterKind::HighPass, 32.0, 0.7071, 0.0, sr));
        let sub_lp = BiquadCoeffs::design(FilterKind::LowPass, 95.0, 0.7071, 0.0, sr);
        self.sub_lp1.set_immediate(sub_lp);
        self.sub_lp2.set_immediate(sub_lp);

        // Harmonic cleanup band-pass: 95 Hz (24 dB/oct HPF kills envelope DC & sub-bass) .. 250 Hz (24 dB/oct LPF kills buzz)
        let h_hp = BiquadCoeffs::design(FilterKind::HighPass, 95.0, 0.7071, 0.0, sr);
        let h_lp = BiquadCoeffs::design(FilterKind::LowPass, 250.0, 0.7071, 0.0, sr);
        self.harm_hp1.set_immediate(h_hp);
        self.harm_hp2.set_immediate(h_hp);
        self.harm_lp1.set_immediate(h_lp);
        self.harm_lp2.set_immediate(h_lp);

        // Desktop stereo widener crossover: keep < 220 Hz mono-focused, widen > 220 Hz
        self.side_hp
            .set_immediate(BiquadCoeffs::design(FilterKind::HighPass, 220.0, 0.7071, 0.0, sr));

        self.last_amount = -1.0;
        self.update_amount_filters(0.85, true);
    }

    pub fn reset(&mut self) {
        self.sub_hp.reset();
        self.sub_lp1.reset();
        self.sub_lp2.reset();
        self.harm_hp1.reset();
        self.harm_hp2.reset();
        self.harm_lp1.reset();
        self.harm_lp2.reset();
        self.sub_env = 0.0;
        self.guard_hp1.reset();
        self.guard_hp2.reset();
        for f in &mut self.eq_filters {
            f.reset();
        }
        self.side_hp.reset();
        self.active_mix = 0.0;
    }

    fn update_amount_filters(&mut self, amount: f32, immediate: bool) {
        let a = amount.clamp(0.0, 1.0);
        if !immediate && (a - self.last_amount).abs() < 0.005 {
            return;
        }
        self.last_amount = a;
        let sr = self.sample_rate;

        let hp_fc = excursion_cutoff_hz(a);
        let guard_c = BiquadCoeffs::design(FilterKind::HighPass, hp_fc, 0.7071, 0.0, sr);
        if immediate {
            self.guard_hp1.set_immediate(guard_c);
            self.guard_hp2.set_immediate(guard_c);
        } else {
            self.guard_hp1.set_target(guard_c);
            self.guard_hp2.set_target(guard_c);
        }

        for (i, &(fc, q, max_gain, kind)) in SPEAKER_EQ_BANDS.iter().enumerate() {
            let g = max_gain * a;
            let c = if g.abs() < 0.02 {
                BiquadCoeffs::identity()
            } else {
                BiquadCoeffs::design(kind, fc, q, g, sr)
            };
            if immediate {
                self.eq_filters[i].set_immediate(c);
            } else {
                self.eq_filters[i].set_target(c);
            }
        }
    }

    /// Process an interleaved float buffer in-place. Zero heap allocations.
    pub fn process_interleaved(
        &mut self,
        buf: &mut [f32],
        channels: usize,
        enabled: bool,
        amount: f32,
    ) {
        if channels == 0 || buf.is_empty() {
            return;
        }
        let amount = amount.clamp(0.0, 1.0);
        let target_mix = if enabled && amount > 0.005 { 1.0_f32 } else { 0.0_f32 };

        if target_mix == 0.0 && self.active_mix <= 1e-4 {
            self.active_mix = 0.0;
            return;
        }

        self.update_amount_filters(if enabled { amount } else { self.last_amount.max(0.0) }, false);

        let ch_count = channels.min(8);
        let mix_step = 1.0 / (0.015 * self.sample_rate).max(1.0);
        let vbass_gain = (0.58 * amount) as f64;
        let side_boost = 1.0 + 0.38 * amount;
        let bass_mono_tighten = 1.0 - 0.28 * amount;
        let mid_comp = 1.0 - 0.04 * amount;

        for frame in buf.chunks_exact_mut(channels) {
            if (target_mix - self.active_mix).abs() > mix_step {
                self.active_mix += (target_mix - self.active_mix).signum() * mix_step;
            } else {
                self.active_mix = target_mix;
            }
            let wet = self.active_mix;
            let dry = 1.0 - wet;

            // Save dry frame for click-free on/off transition
            let mut dry_frame = [0.0_f32; 8];
            for c in 0..ch_count {
                dry_frame[c] = frame[c];
            }

            // 1. Tap mono sub-bass BEFORE excursion guard and synthesize psychoacoustic harmonics
            let mono_in = if ch_count >= 2 {
                0.5 * (frame[0] + frame[1])
            } else {
                frame[0]
            };
            let s0 = self.sub_hp.process_sample(0, mono_in);
            let s1 = self.sub_lp1.process_sample(0, s0);
            let sub = self.sub_lp2.process_sample(0, s1) as f64;

            let abs_sub = sub.abs();
            let env_coeff = if abs_sub > self.sub_env {
                self.env_attack
            } else {
                self.env_release
            };
            self.sub_env += (abs_sub - self.sub_env) * env_coeff;

            let harm_out = if self.sub_env > 1e-5 {
                let norm = (sub / self.sub_env.max(0.025)).clamp(-1.5, 1.5);
                // Pure 2nd harmonic (octave up: cos(2wt)) + gentle 3rd harmonic for missing-fundamental lock
                let h2 = norm * norm - 0.5;
                let h3 = (norm * 1.35).tanh() - norm * 0.72;
                // Soft compression keeps bass full on quiet music without overloading tiny cones on explosions
                let comp_env = self.sub_env / (1.0 + 1.8 * self.sub_env);
                let raw_harm = ((0.74 * h2 + 0.26 * h3) * comp_env * vbass_gain) as f32;
                let hh1 = self.harm_hp1.process_sample(0, raw_harm);
                let hh2 = self.harm_hp2.process_sample(0, hh1);
                let hl1 = self.harm_lp1.process_sample(0, hh2);
                self.harm_lp2.process_sample(0, hl1)
            } else {
                // Keep filters drained cleanly to zero during silence
                let hh1 = self.harm_hp1.process_sample(0, 0.0);
                let hh2 = self.harm_hp2.process_sample(0, hh1);
                let hl1 = self.harm_lp1.process_sample(0, hh2);
                self.harm_lp2.process_sample(0, hl1)
            };

            // 2. Apply 24 dB/oct Sub-Sonic Excursion Guard + mix synthesized upper-bass harmonics
            for c in 0..ch_count {
                let g1 = self.guard_hp1.process_sample(c, frame[c]);
                let g2 = self.guard_hp2.process_sample(c, g1);
                // Add synthesized harmonics to front L/R (or mono ch 0)
                let add_h = if c < 2 { harm_out } else { 0.0 };
                let mut y = g2 + add_h;

                // 3. Apply 6-band plastic-box & missing-tweeter acoustic correction
                for f in &mut self.eq_filters {
                    y = f.process_sample(c, y);
                }
                frame[c] = y;
            }

            // 4. Bass-safe desktop stereo widening (keeps < 220 Hz tight mono, widens > 220 Hz)
            if ch_count >= 2 {
                let l = frame[0];
                let r = frame[1];
                let mid = 0.5 * (l + r) * mid_comp;
                let side = 0.5 * (l - r);
                let side_hi = self.side_hp.process_sample(0, side);
                let side_lo = side - side_hi;
                let wide_side = side_lo * bass_mono_tighten + side_hi * side_boost;
                frame[0] = mid + wide_side;
                frame[1] = mid - wide_side;
            }

            // Clickless wet/dry blend when toggling on/off
            if dry > 1e-4 {
                for c in 0..ch_count {
                    frame[c] = dry_frame[c] * dry + frame[c] * wet;
                }
            }
        }
    }
}
