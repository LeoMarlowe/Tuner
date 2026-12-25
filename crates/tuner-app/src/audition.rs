//! Built-in real-time WASAPI Spatial & Acoustic Audition Bench.
//! Lets the user immediately audition EQ curves, Surround Virtualizer (3D orbiting acoustic beacon!),
//! Dialogue Enhancer (vocal formant sweep), and Volume Leveler directly through `TunerDspEngine`
//! even before attaching the Windows APO, while feeding live 32-band FFT spectrum telemetry to the UI!

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tuner_core::dsp::TunerDspEngine;
use tuner_core::ipc::{now_millis, ApoTelemetryPod, DspParamsPod};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AuditionSignal {
    SpatialOrbit = 0,
    WarmChord = 1,
    PinkNoise = 2,
    VoiceCadence = 3,
}

impl AuditionSignal {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::WarmChord,
            2 => Self::PinkNoise,
            3 => Self::VoiceCadence,
            _ => Self::SpatialOrbit,
        }
    }
}

pub struct AuditionBench {
    playing: Arc<AtomicBool>,
    signal: Arc<AtomicU8>,
    params: Arc<Mutex<DspParamsPod>>,
    telemetry: Arc<Mutex<ApoTelemetryPod>>,
    orbit_angle_rad: Arc<Mutex<f32>>,
}

impl AuditionBench {
    pub fn new(initial: DspParamsPod) -> Self {
        Self {
            playing: Arc::new(AtomicBool::new(false)),
            signal: Arc::new(AtomicU8::new(AuditionSignal::SpatialOrbit as u8)),
            params: Arc::new(Mutex::new(initial)),
            telemetry: Arc::new(Mutex::new(ApoTelemetryPod::default())),
            orbit_angle_rad: Arc::new(Mutex::new(0.0)),
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub fn signal(&self) -> AuditionSignal {
        AuditionSignal::from_u8(self.signal.load(Ordering::Acquire))
    }

    pub fn set_signal(&self, sig: AuditionSignal) {
        self.signal.store(sig as u8, Ordering::Release);
    }

    pub fn update_params(&self, p: DspParamsPod) {
        if let Ok(mut g) = self.params.lock() {
            *g = p;
        }
    }

    pub fn telemetry(&self) -> ApoTelemetryPod {
        self.telemetry.lock().map(|t| *t).unwrap_or_default()
    }

    pub fn orbit_angle(&self) -> f32 {
        self.orbit_angle_rad.lock().map(|a| *a).unwrap_or(0.0)
    }

    pub fn stop(&self) {
        self.playing.store(false, Ordering::Release);
    }

    #[cfg(windows)]
    pub fn start(&self, endpoint_id: String, apply_local_dsp: bool) {
        if self.playing.swap(true, Ordering::AcqRel) {
            return;
        }
        let playing = self.playing.clone();
        let signal = self.signal.clone();
        let params = self.params.clone();
        let telemetry = self.telemetry.clone();
        let orbit_angle = self.orbit_angle_rad.clone();

        let _ = std::thread::Builder::new()
            .name("tuner-audition".into())
            .spawn(move || {
                if let Err(err) = run_wasapi_audition(
                    &endpoint_id,
                    apply_local_dsp,
                    &playing,
                    &signal,
                    &params,
                    &telemetry,
                    &orbit_angle,
                ) {
                    log::warn!("Audition playback stopped: {err}");
                }
                playing.store(false, Ordering::Release);
            });
    }

    #[cfg(not(windows))]
    pub fn start(&self, _endpoint_id: String, _apply_local_dsp: bool) {}
}

#[cfg(windows)]
fn run_wasapi_audition(
    endpoint_id: &str,
    apply_local_dsp: bool,
    playing: &AtomicBool,
    signal: &AtomicU8,
    params: &Mutex<DspParamsPod>,
    telemetry: &Mutex<ApoTelemetryPod>,
    orbit_angle: &Mutex<f32>,
) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = if endpoint_id.is_empty() {
            enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            let wide: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();
            enumerator
                .GetDevice(PCWSTR(wide.as_ptr()))
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(eRender, eConsole))?
        };

        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let fmt_ptr = client.GetMixFormat()?;
        let sr = (*fmt_ptr).nSamplesPerSec as f32;
        let ch = ((*fmt_ptr).nChannels as usize).clamp(1, 8);

        // 40 ms shared-mode buffer
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            0,
            400_000,
            0,
            fmt_ptr,
            None,
        )?;
        CoTaskMemFree(Some(fmt_ptr as *const core::ffi::c_void));

        let buffer_frames = client.GetBufferSize()? as usize;
        let render: IAudioRenderClient = client.GetService()?;
        client.Start()?;

        let mut dsp = TunerDspEngine::new(sr, ch);
        let mut t_sec = 0.0_f64;
        let dt = 1.0 / sr as f64;
        // Paul Kellet pink noise state + simple LCG PRNG
        let mut rng: u32 = 0x1234_5678;
        let mut pink = [0.0_f32; 7];
        let mut scratch = vec![0.0_f32; buffer_frames * ch];

        while playing.load(Ordering::Acquire) {
            let padding = client.GetCurrentPadding()? as usize;
            let avail = buffer_frames.saturating_sub(padding);
            if avail < 64 {
                std::thread::sleep(std::time::Duration::from_millis(6));
                continue;
            }

            let frames = avail.min(buffer_frames);
            let total = frames * ch;
            scratch[..total].fill(0.0);

            let sig = AuditionSignal::from_u8(signal.load(Ordering::Relaxed));

            for f in 0..frames {
                let t = t_sec as f32;
                let base = f * ch;
                match sig {
                    AuditionSignal::SpatialOrbit => {
                        // Smooth 360° orbiting acoustic pulse (warm harmonic marimba + subtle airy ping)
                        let az = (t * 0.65) % TAU;
                        let pulse_phase = (t * 2.5).fract();
                        let env = (-pulse_phase * 7.0).exp() * (pulse_phase * 50.0).min(1.0);
                        let tone = ((t * 330.0 * TAU).sin() * 0.55
                            + (t * 660.0 * TAU).sin() * 0.25
                            + (t * 990.0 * TAU).sin() * 0.12
                            + (t * 1650.0 * TAU).sin() * 0.08)
                            * env
                            * 0.34;
                        let pan = az.sin(); // -1 left .. +1 right
                        let depth = 0.72 + 0.28 * az.cos();
                        let gain_l = ((1.0 - pan) * 0.5).sqrt() * depth;
                        let gain_r = ((1.0 + pan) * 0.5).sqrt() * depth;
                        scratch[base] = tone * gain_l;
                        if ch >= 2 {
                            scratch[base + 1] = tone * gain_r;
                        }
                        if ch >= 6 {
                            // Also populate surround channels on 5.1/7.1 devices for true spatial orbiting!
                            let rear_amt = (-az.cos()).max(0.0);
                            scratch[base + 4] = tone * gain_l * rear_amt;
                            scratch[base + 5] = tone * gain_r * rear_amt;
                        }
                    }
                    AuditionSignal::WarmChord => {
                        // Rich studio acoustic pad spanning bass (65 Hz) through shimmering overtones (4 kHz)
                        let swell = 0.75 + 0.25 * (t * 0.4 * TAU).sin();
                        let s = ((t * 65.41 * TAU).sin() * 0.26
                            + (t * 130.81 * TAU).sin() * 0.22
                            + (t * 196.00 * TAU).sin() * 0.18
                            + (t * 261.63 * TAU).sin() * 0.16
                            + (t * 329.63 * TAU).sin() * 0.13
                            + (t * 659.25 * TAU).sin() * 0.08
                            + (t * 1318.5 * TAU).sin() * 0.05
                            + (t * 2637.0 * TAU).sin() * 0.03)
                            * swell
                            * 0.24;
                        let spread = (t * 0.35 * TAU).sin() * 0.12;
                        scratch[base] = s * (1.0 - spread);
                        if ch >= 2 {
                            scratch[base + 1] = s * (1.0 + spread);
                        }
                    }
                    AuditionSignal::PinkNoise => {
                        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        let white = ((rng >> 9) as f32 / (1u32 << 22) as f32) - 1.0;
                        pink[0] = 0.99886 * pink[0] + white * 0.0555179;
                        pink[1] = 0.99332 * pink[1] + white * 0.0750759;
                        pink[2] = 0.96900 * pink[2] + white * 0.1538520;
                        pink[3] = 0.86650 * pink[3] + white * 0.3104856;
                        pink[4] = 0.55000 * pink[4] + white * 0.5329522;
                        pink[5] = -0.7616 * pink[5] - white * 0.0168980;
                        let out = (pink[0] + pink[1] + pink[2] + pink[3] + pink[4] + pink[5] + pink[6] + white * 0.5362) * 0.045;
                        pink[6] = white * 0.115926;
                        scratch[base] = out;
                        if ch >= 2 {
                            scratch[base + 1] = out;
                        }
                    }
                    AuditionSignal::VoiceCadence => {
                        // Synthetic human vocal formants (145 Hz fundamental + 750/1350/2550 Hz formants) with dynamic quiet/loud phrasing
                        let phrase = ((t * 0.7).sin() * 0.5 + 0.5).powf(1.5);
                        let syl = ((t * 3.8).sin().max(0.0)).powf(0.7);
                        let amp = (0.12 + 0.88 * phrase * syl) * 0.25;
                        let s = ((t * 145.0 * TAU).sin() * 0.25
                            + (t * 290.0 * TAU).sin() * 0.20
                            + (t * 740.0 * TAU).sin() * 0.22
                            + (t * 1420.0 * TAU).sin() * 0.20
                            + (t * 2480.0 * TAU).sin() * 0.16
                            + (t * 3400.0 * TAU).sin() * 0.07)
                            * amp;
                        scratch[base] = s;
                        if ch >= 2 {
                            scratch[base + 1] = s;
                        }
                    }
                }
                t_sec += dt;
            }

            if let Ok(mut ang) = orbit_angle.lock() {
                *ang = (t_sec as f32 * 0.65) % TAU;
            }

            // If APO isn't attached on this device yet, process locally so user still hears every slider LIVE!
            if apply_local_dsp {
                if let Ok(p) = params.lock() {
                    dsp.apply_params(&p);
                }
                dsp.process_interleaved(&mut scratch[..total]);
            } else {
                // Still compute local spectrum/peak so audition UI stays responsive.
                let mut bypass = DspParamsPod::default();
                bypass.master_enabled = 0;
                dsp.apply_params(&bypass);
                dsp.process_interleaved(&mut scratch[..total]);
            }

            if let Ok(mut tel) = telemetry.lock() {
                *tel = dsp.telemetry(now_millis());
            }

            let dst_ptr = render.GetBuffer(frames as u32)? as *mut f32;
            core::ptr::copy_nonoverlapping(scratch.as_ptr(), dst_ptr, total);
            render.ReleaseBuffer(frames as u32, 0)?;
        }

        let _ = client.Stop();
    }
    Ok(())
}
