//! High-Speed Offline Binaural Atmos Renderer & Exporter.
//!
//! Renders any local Dolby Atmos / surround media track (`.mkv`, `.mp4`, `.m4a`, `.thd`, `.ec3`, `.wav`)
//! directly into:
//! - Pure-Rust 24-bit Stereo Binaural WAV (zero external tools required!)
//! - 24-bit Stereo Binaural FLAC (via ffmpeg pipe)
//! - Remuxed MKV preserving original video, audio & subtitles while adding a new
//!   "Binaural Atmos (Tuner)" headphone track!

use super::container::hide_console;
use super::decoder::AtmosStreamDecoder;
use super::scene::{AtmosRenderConfig, MediaFileProbe};
use crate::dsp::TunerDspEngine;
use crate::ipc::DspParamsPod;
use anyhow::{anyhow, bail, Context, Result};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Wav24,
    Flac24,
    RemuxMkv,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 3] = [Self::Wav24, Self::Flac24, Self::RemuxMkv];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wav24 => "Binaural WAV",
            Self::Flac24 => "Binaural FLAC",
            Self::RemuxMkv => "Add track to MKV",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav24 => "wav",
            Self::Flac24 => "flac",
            Self::RemuxMkv => "mkv",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportProgress {
    pub fraction: f32,
    pub rendered_secs: f64,
    pub duration_secs: Option<f64>,
    pub speed_x: f32,
    pub stage: String,
}

/// Render a probed media track to a binaural stereo output file, optionally applying the
/// user's active device Tuner EQ/DSP chain (`dsp_params`).
pub fn export_binaural_track(
    probe: &MediaFileProbe,
    track_index: usize,
    output_path: &Path,
    format: ExportFormat,
    render_config: AtmosRenderConfig,
    dsp_params: Option<DspParamsPod>,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(ExportProgress),
) -> Result<()> {
    let mut decoder = AtmosStreamDecoder::open_file(probe.clone(), track_index, 0.0, render_config.clone())?;
    let sample_rate = decoder.sample_rate().max(48_000);
    let duration_secs = probe.duration_secs;

    let mut dsp = dsp_params.map(|p| {
        let mut eng = TunerDspEngine::new(sample_rate as f32, 2);
        // Disable double-virtualization in device EQ chain since AtmosBinauralRenderer already binauralized!
        let mut clean = p;
        clean.surround_virtualizer = 0;
        eng.apply_params(&clean);
        eng
    });

    let started = Instant::now();
    let mut total_frames: u64 = 0;
    let mut last_report = Instant::now();

    match format {
        ExportFormat::Wav24 => {
            render_to_wav24(
                &mut decoder,
                &mut dsp,
                output_path,
                sample_rate,
                duration_secs,
                cancel,
                &started,
                &mut total_frames,
                &mut last_report,
                &mut on_progress,
            )?;
        }
        ExportFormat::Flac24 => {
            let mut cmd = Command::new("ffmpeg");
            hide_console(&mut cmd);
            cmd.args([
                "-v",
                "error",
                "-y",
                "-f",
                "f32le",
                "-ar",
                &sample_rate.to_string(),
                "-ac",
                "2",
                "-i",
                "pipe:0",
                "-c:a",
                "flac",
                "-sample_fmt",
                "s32",
                "-compression_level",
                "5",
            ])
            .arg(output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

            let mut child = cmd
                .spawn()
                .context("ffmpeg is required for FLAC export (use Binaural WAV for zero-dependency export)")?;
            let mut stdin = BufWriter::new(
                child
                    .stdin
                    .take()
                    .ok_or_else(|| anyhow!("ffmpeg stdin unavailable"))?,
            );

            stream_binaural_f32(
                &mut decoder,
                &mut dsp,
                sample_rate,
                duration_secs,
                "Encoding 24-bit Binaural FLAC",
                cancel,
                &started,
                &mut total_frames,
                &mut last_report,
                &mut on_progress,
                |samples| {
                    let bytes = f32_slice_to_le_bytes(samples);
                    stdin.write_all(&bytes)?;
                    Ok(())
                },
            )?;
            stdin.flush()?;
            drop(stdin);

            let status = child.wait()?;
            if cancel.load(Ordering::Acquire) {
                let _ = std::fs::remove_file(output_path);
                bail!("Export cancelled");
            }
            if !status.success() {
                bail!("ffmpeg FLAC encoding exited with status {status}");
            }
        }
        ExportFormat::RemuxMkv => {
            // Render binaural audio straight into ffmpeg which remuxes original video/audio/subs
            // (when source is a container like MKV/MP4) + appends a new lossless FLAC Binaural Atmos track!
            let is_container = matches!(probe.container.as_str(), "MKV" | "MP4" | "M4A" | "MOV" | "M2TS" | "TS");
            let mut cmd = Command::new("ffmpeg");
            hide_console(&mut cmd);
            cmd.args(["-v", "error", "-y"]);
            if is_container {
                cmd.arg("-i").arg(&probe.path);
            }
            cmd.args([
                "-f",
                "f32le",
                "-ar",
                &sample_rate.to_string(),
                "-ac",
                "2",
                "-i",
                "pipe:0",
            ]);
            if is_container {
                let new_audio_idx = probe.tracks.len();
                cmd.args([
                    "-map",
                    "0",
                    "-map",
                    "1:a:0",
                    "-c",
                    "copy",
                    &format!("-c:a:{new_audio_idx}"),
                    "flac",
                    "-sample_fmt",
                    "s32",
                    &format!("-metadata:s:a:{new_audio_idx}"),
                    "title=Binaural Atmos (Tuner)",
                    &format!("-disposition:a:{new_audio_idx}"),
                    "default",
                ]);
            } else {
                cmd.args([
                    "-map",
                    "0:a:0",
                    "-c:a",
                    "flac",
                    "-sample_fmt",
                    "s32",
                    "-metadata:s:a:0",
                    "title=Binaural Atmos (Tuner)",
                    "-disposition:a:0",
                    "default",
                ]);
            }
            cmd.arg(output_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());

            let mut child = cmd
                .spawn()
                .context("ffmpeg is required to remux MKV files")?;
            let mut stdin = BufWriter::new(
                child
                    .stdin
                    .take()
                    .ok_or_else(|| anyhow!("ffmpeg stdin unavailable"))?,
            );

            stream_binaural_f32(
                &mut decoder,
                &mut dsp,
                sample_rate,
                duration_secs,
                "Rendering & muxing Binaural Atmos track into MKV",
                cancel,
                &started,
                &mut total_frames,
                &mut last_report,
                &mut on_progress,
                |samples| {
                    let bytes = f32_slice_to_le_bytes(samples);
                    stdin.write_all(&bytes)?;
                    Ok(())
                },
            )?;
            stdin.flush()?;
            drop(stdin);

            let status = child.wait()?;
            if cancel.load(Ordering::Acquire) {
                let _ = std::fs::remove_file(output_path);
                bail!("Export cancelled");
            }
            if !status.success() {
                bail!("ffmpeg MKV remux exited with status {status}");
            }
        }
    }

    let rendered_secs = total_frames as f64 / sample_rate as f64;
    let elapsed = started.elapsed().as_secs_f64().max(0.01);
    on_progress(ExportProgress {
        fraction: 1.0,
        rendered_secs,
        duration_secs: duration_secs.or(Some(rendered_secs)),
        speed_x: (rendered_secs / elapsed) as f32,
        stage: "Done".into(),
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_to_wav24(
    decoder: &mut AtmosStreamDecoder,
    dsp: &mut Option<TunerDspEngine>,
    output_path: &Path,
    sample_rate: u32,
    duration_secs: Option<f64>,
    cancel: &AtomicBool,
    started: &Instant,
    total_frames: &mut u64,
    last_report: &mut Instant,
    on_progress: &mut impl FnMut(ExportProgress),
) -> Result<()> {
    let file = File::create(output_path)
        .with_context(|| format!("Cannot create {}", output_path.display()))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);

    // Reserve standard 44-byte RIFF/WAVE header (updated on close)
    let placeholder = [0u8; 44];
    writer.write_all(&placeholder)?;

    let mut data_bytes: u64 = 0;
    let mut pcm24_buf: Vec<u8> = Vec::with_capacity(4096 * 6);
    // Mastering-grade TPDF (Triangular Probability Density Function) dither PRNG state
    let mut dither_rng: u64 = 0x9E37_79B9_7F4A_7C15;

    stream_binaural_f32(
        decoder,
        dsp,
        sample_rate,
        duration_secs,
        "Rendering 24-bit Binaural WAV (TPDF dither)",
        cancel,
        started,
        total_frames,
        last_report,
        on_progress,
        |samples| {
            pcm24_buf.clear();
            for &s in samples {
                // Triangular PDF dither (±1 LSB at 24-bit) eliminates low-level quantization harmonic distortion!
                dither_rng = dither_rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let r1 = ((dither_rng >> 32) as f64) * (1.0 / 4_294_967_296.0);
                dither_rng = dither_rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let r2 = ((dither_rng >> 32) as f64) * (1.0 / 4_294_967_296.0);
                let tpdf = r1 - r2; // [-1.0, +1.0] triangular PDF

                let scaled = (s as f64 * 8_388_607.0 + tpdf).clamp(-8_388_608.0, 8_388_607.0);
                let v = scaled.round() as i32;
                pcm24_buf.push((v & 0xFF) as u8);
                pcm24_buf.push(((v >> 8) & 0xFF) as u8);
                pcm24_buf.push(((v >> 16) & 0xFF) as u8);
            }
            writer.write_all(&pcm24_buf)?;
            data_bytes += pcm24_buf.len() as u64;
            Ok(())
        },
    )?;

    if cancel.load(Ordering::Acquire) {
        drop(writer);
        let _ = std::fs::remove_file(output_path);
        bail!("Export cancelled");
    }

    writer.flush()?;
    let mut file = writer.into_inner()?;
    file.seek(SeekFrom::Start(0))?;

    let data_u32 = data_bytes.min(u32::MAX as u64 - 36) as u32;
    let riff_size = data_u32 + 36;
    let byte_rate = sample_rate * 2 * 3;
    let block_align: u16 = 2 * 3;

    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    hdr[22..24].copy_from_slice(&2u16.to_le_bytes()); // Stereo
    hdr[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
    hdr[34..36].copy_from_slice(&24u16.to_le_bytes()); // 24-bit
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_u32.to_le_bytes());
    file.write_all(&hdr)?;
    file.flush()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn stream_binaural_f32(
    decoder: &mut AtmosStreamDecoder,
    dsp: &mut Option<TunerDspEngine>,
    sample_rate: u32,
    duration_secs: Option<f64>,
    stage: &str,
    cancel: &AtomicBool,
    started: &Instant,
    total_frames: &mut u64,
    last_report: &mut Instant,
    on_progress: &mut impl FnMut(ExportProgress),
    mut sink: impl FnMut(&[f32]) -> Result<()>,
) -> Result<()> {
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut chunk = decoder.read_stereo_frames(2048)?;
        if !chunk.stereo_interleaved.is_empty() {
            if let Some(eng) = dsp.as_mut() {
                eng.process_interleaved(&mut chunk.stereo_interleaved);
            }
            sink(&chunk.stereo_interleaved)?;
            *total_frames += (chunk.stereo_interleaved.len() / 2) as u64;
        }

        if last_report.elapsed().as_millis() >= 60 {
            let rendered_secs = *total_frames as f64 / sample_rate as f64;
            let elapsed = started.elapsed().as_secs_f64().max(0.01);
            let frac = duration_secs
                .filter(|&d| d > 0.1)
                .map(|d| (rendered_secs / d).clamp(0.0, 0.995) as f32)
                .unwrap_or(0.0);
            on_progress(ExportProgress {
                fraction: frac,
                rendered_secs,
                duration_secs,
                speed_x: (rendered_secs / elapsed) as f32,
                stage: stage.to_string(),
            });
            *last_report = Instant::now();
        }

        if chunk.eof {
            break;
        }
    }
    Ok(())
}

fn f32_slice_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}
