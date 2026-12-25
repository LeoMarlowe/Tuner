//! Universal Local Atmos & Surround Media Container Inspector & Demuxer.
//!
//! Pure-Rust native support for:
//! - Matroska (`.mkv`, `.mka`, `.webm`) via `matroska-demuxer` (extracts raw TrueHD Atmos & E-AC-3 JOC!)
//! - Raw Dolby TrueHD Atmos (`.thd`, `.mlp`)
//! - Raw Dolby Digital Plus / E-AC-3 JOC Atmos (`.ec3`, `.eac3`)
//! - Multichannel WAV (`.wav`) up to 7.1.4 (16/24/32-bit PCM & 32-bit IEEE float)
//!
//! Seamless `ffmpeg` / `ffprobe` bridge (when available on PATH, with `CREATE_NO_WINDOW`) for:
//! - MP4 / M4A / MOV / M2TS / TS (stream-copies raw TrueHD or E-AC-3 JOC directly into our pure-Rust
//!   Atmos decoders, and decodes any other surround codec like DTS:X, DTS-HD MA, AC-3, FLAC, Opus!)

use super::scene::{AtmosCodecKind, AudioTrackInfo, MediaFileProbe};
use anyhow::{anyhow, bail, Context, Result};
use matroska_demuxer::{MatroskaFile, TrackType};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
pub(crate) fn hide_console(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub(crate) fn hide_console(cmd: &mut Command) -> &mut Command {
    cmd
}

/// Returns true if `ffmpeg` is available on PATH.
pub fn has_ffmpeg() -> bool {
    let mut cmd = Command::new("ffmpeg");
    hide_console(&mut cmd);
    cmd.arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Inspect any local media file and return all discoverable audio tracks.
pub fn probe_media_file(path: &Path) -> Result<MediaFileProbe> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Peek magic bytes first
    let mut f = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut magic = [0u8; 16];
    let n = f.read(&mut magic)?;
    let head = &magic[..n];

    // 1. Matroska / WebM (EBML magic 0x1A 0x45 0xDF 0xA3)
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
        || matches!(ext.as_str(), "mkv" | "mka" | "webm")
    {
        if let Ok(probe) = probe_matroska(path, &file_name) {
            return Ok(probe);
        }
    }

    // 2. RIFF WAVE
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return probe_wav(path, &file_name);
    }

    // 3. Raw Dolby TrueHD (`.thd`, `.mlp`, or FBA/FBB major sync `0xF8726FBA/BB` in first 64 bytes)
    if matches!(ext.as_str(), "thd" | "mlp") || looks_like_raw_truehd(path) {
        return probe_raw_truehd(path, &file_name);
    }

    // 4. Raw E-AC-3 / AC-3 (`0x0B 0x77` sync word)
    if head.starts_with(&[0x0B, 0x77]) || matches!(ext.as_str(), "ec3" | "eac3") {
        return probe_raw_eac3(path, &file_name);
    }

    // 5. MP4 / M4A / MOV / M2TS / TS / FLAC / DTS / Opus / anything else -> ffprobe
    probe_via_ffprobe(path, &file_name, &ext)
}

fn looks_like_raw_truehd(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 4096];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    buf[..n]
        .windows(4)
        .any(|w| w == [0xF8, 0x72, 0x6F, 0xBA] || w == [0xF8, 0x72, 0x6F, 0xBB])
}

fn probe_matroska(path: &Path, file_name: &str) -> Result<MediaFileProbe> {
    let file = BufReader::new(File::open(path)?);
    let mkv = MatroskaFile::open(file).map_err(|e| anyhow!("Matroska parse error: {e}"))?;

    let scale_ns = mkv.info().timestamp_scale().get() as f64;
    let duration_secs = mkv.info().duration().map(|d| (d * scale_ns) / 1e9);

    let mut tracks = Vec::new();
    let mut audio_idx = 0usize;

    for t in mkv.tracks() {
        if t.track_type() != TrackType::Audio {
            continue;
        }
        let codec_id = t.codec_id().to_string();
        let sr = t
            .audio()
            .map(|a| a.output_sampling_frequency().unwrap_or(a.sampling_frequency()) as u32)
            .unwrap_or(48_000);
        let ch = t
            .audio()
            .map(|a| a.channels().get() as usize)
            .unwrap_or(2);
        let title = t.name().unwrap_or("").trim().to_string();
        let lang = t
            .language_bcp47()
            .or_else(|| t.language())
            .unwrap_or("")
            .trim()
            .to_string();

        let title_lower = title.to_ascii_lowercase();
        let codec_kind = match codec_id.as_str() {
            "A_TRUEHD" => {
                if title_lower.contains("atmos") || ch >= 8 {
                    AtmosCodecKind::TrueHdAtmos
                } else {
                    AtmosCodecKind::TrueHd
                }
            }
            "A_EAC3" => {
                if title_lower.contains("atmos") || title_lower.contains("joc") {
                    AtmosCodecKind::Eac3JocAtmos
                } else {
                    // We will probe first AU on open; assume JOC candidate if 6ch+
                    if ch >= 6 {
                        AtmosCodecKind::Eac3JocAtmos
                    } else {
                        AtmosCodecKind::Eac3
                    }
                }
            }
            "A_AC3" => AtmosCodecKind::Ac3,
            c if c.starts_with("A_PCM") => AtmosCodecKind::MultichannelPcm,
            _ => AtmosCodecKind::FfmpegSurround,
        };

        tracks.push(AudioTrackInfo {
            track_id: t.track_number().get(),
            audio_index: audio_idx,
            codec_id,
            codec_kind,
            title,
            language: lang,
            sample_rate: sr,
            channels: ch,
            is_default: t.flag_default(),
        });
        audio_idx += 1;
    }

    if tracks.is_empty() {
        bail!("No audio tracks found in Matroska file");
    }

    // Prefer TrueHD Atmos > E-AC-3 JOC Atmos > Default track > Highest channel count
    let default_track_index = pick_best_track(&tracks);

    Ok(MediaFileProbe {
        path: path.to_path_buf(),
        file_name: file_name.to_string(),
        container: "MKV".into(),
        duration_secs,
        tracks,
        default_track_index,
    })
}

fn probe_raw_truehd(path: &Path, file_name: &str) -> Result<MediaFileProbe> {
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 256 * 1024];
    let n = f.read(&mut buf)?;
    buf.truncate(n);

    // Quick pure-Rust truehd header inspection!
    let mut sample_rate = 48_000u32;
    let mut channels = 8usize;
    let mut is_atmos = false;

    let mut dec = truehd::process::stream::StreamDecoder::default();
    if let Ok(frames) = dec.push_bytes(&buf) {
        if let Some(frame) = frames.into_iter().next() {
            if let Some(pres) = frame.presentations.iter().last() {
                sample_rate = pres.decoded.sampling_frequency.max(48_000);
                channels = pres.decoded.channel_count.max(2);
                if !pres.decoded.oamd.is_empty() || pres.presentation == 3 {
                    is_atmos = true;
                }
            }
        }
    }

    let track = AudioTrackInfo {
        track_id: 0,
        audio_index: 0,
        codec_id: "A_TRUEHD".into(),
        codec_kind: if is_atmos {
            AtmosCodecKind::TrueHdAtmos
        } else {
            AtmosCodecKind::TrueHd
        },
        title: if is_atmos {
            "Dolby TrueHD Atmos".into()
        } else {
            "Dolby TrueHD".into()
        },
        language: String::new(),
        sample_rate,
        channels,
        is_default: true,
    };

    Ok(MediaFileProbe {
        path: path.to_path_buf(),
        file_name: file_name.to_string(),
        container: "TrueHD".into(),
        duration_secs: None,
        tracks: vec![track],
        default_track_index: 0,
    })
}

fn probe_raw_eac3(path: &Path, file_name: &str) -> Result<MediaFileProbe> {
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut buf)?;
    buf.truncate(n);

    let mut sample_rate = 48_000u32;
    let mut is_joc = false;

    if let Ok(frames) = openjoc_eac3::index_syncframes(&buf) {
        if let Ok(units) = openjoc_eac3::group_access_units(&frames) {
            if let Some(&unit) = units.first() {
                sample_rate = unit.sample_rate;
                if let Ok(Some(_)) = openjoc_eac3::parse_joc_access_unit(&buf, &frames, unit) {
                    is_joc = true;
                }
            }
        }
    }

    let track = AudioTrackInfo {
        track_id: 0,
        audio_index: 0,
        codec_id: "A_EAC3".into(),
        codec_kind: if is_joc {
            AtmosCodecKind::Eac3JocAtmos
        } else {
            AtmosCodecKind::Eac3
        },
        title: if is_joc {
            "Dolby Digital Plus Atmos (JOC)".into()
        } else {
            "Dolby Digital Plus".into()
        },
        language: String::new(),
        sample_rate,
        channels: if is_joc { 12 } else { 6 },
        is_default: true,
    };

    Ok(MediaFileProbe {
        path: path.to_path_buf(),
        file_name: file_name.to_string(),
        container: "E-AC-3".into(),
        duration_secs: None,
        tracks: vec![track],
        default_track_index: 0,
    })
}

/// Parsed WAV metadata for zero-dependency multichannel WAV reading.
#[derive(Clone, Debug)]
pub struct WavHeader {
    pub audio_format: u16,
    pub channels: usize,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub data_offset: u64,
    pub data_len: u64,
    pub total_frames: u64,
}

pub fn parse_wav_header(path: &Path) -> Result<WavHeader> {
    let mut f = File::open(path)?;
    let mut riff = [0u8; 12];
    f.read_exact(&mut riff)?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        bail!("Not a RIFF WAVE file");
    }

    let mut audio_format = 0u16;
    let mut channels = 0usize;
    let mut sample_rate = 48_000u32;
    let mut bits_per_sample = 0u16;
    let mut data_offset = 0u64;
    let mut data_len = 0u64;

    loop {
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        let id = &hdr[0..4];
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let payload_pos = f.stream_position()?;

        if id == b"fmt " && size >= 16 {
            let mut fmt_buf = vec![0u8; (size as usize).min(64)];
            f.read_exact(&mut fmt_buf)?;
            audio_format = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]) as usize;
            sample_rate = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
            if audio_format == 0xFFFE && fmt_buf.len() >= 26 {
                audio_format = u16::from_le_bytes([fmt_buf[24], fmt_buf[25]]);
            }
        } else if id == b"data" {
            data_offset = payload_pos;
            data_len = size;
            break;
        }

        let next = payload_pos + size + (size & 1);
        f.seek(SeekFrom::Start(next))?;
    }

    if data_len == 0 || channels == 0 || bits_per_sample == 0 {
        bail!("Incomplete WAV header");
    }
    let frame_bytes = (bits_per_sample as u64 / 8) * channels as u64;
    let total_frames = if frame_bytes > 0 {
        data_len / frame_bytes
    } else {
        0
    };

    Ok(WavHeader {
        audio_format,
        channels,
        sample_rate,
        bits_per_sample,
        data_offset,
        data_len,
        total_frames,
    })
}

fn probe_wav(path: &Path, file_name: &str) -> Result<MediaFileProbe> {
    let hdr = parse_wav_header(path)?;
    let duration_secs = if hdr.sample_rate > 0 {
        Some(hdr.total_frames as f64 / hdr.sample_rate as f64)
    } else {
        None
    };

    let track = AudioTrackInfo {
        track_id: 0,
        audio_index: 0,
        codec_id: "A_PCM".into(),
        codec_kind: AtmosCodecKind::MultichannelPcm,
        title: format!("{}-bit PCM", hdr.bits_per_sample),
        language: String::new(),
        sample_rate: hdr.sample_rate,
        channels: hdr.channels,
        is_default: true,
    };

    Ok(MediaFileProbe {
        path: path.to_path_buf(),
        file_name: file_name.to_string(),
        container: "WAV".into(),
        duration_secs,
        tracks: vec![track],
        default_track_index: 0,
    })
}

fn probe_via_ffprobe(path: &Path, file_name: &str, ext: &str) -> Result<MediaFileProbe> {
    let mut cmd = Command::new("ffprobe");
    hide_console(&mut cmd);
    let output = cmd
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=index,codec_name,profile,sample_rate,channels:stream_tags=language,title",
            "-select_streams",
            "a",
            "-of",
            "json",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("ffprobe is required to inspect this container format (install ffmpeg or use .mkv/.thd/.ec3/.wav)")?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("Could not inspect {}: {}", file_name, err.trim());
    }

    let val: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let duration_secs = val
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|s| s.parse::<f64>().ok());

    let mut tracks = Vec::new();
    if let Some(streams) = val.get("streams").and_then(|s| s.as_array()) {
        for (audio_idx, s) in streams.iter().enumerate() {
            let idx = s.get("index").and_then(|v| v.as_u64()).unwrap_or(audio_idx as u64);
            let codec_name = s
                .get("codec_name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_ascii_lowercase();
            let profile = s
                .get("profile")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let sr = s
                .get("sample_rate")
                .and_then(|v| v.as_str())
                .and_then(|x| x.parse::<u32>().ok())
                .unwrap_or(48_000);
            let ch = s.get("channels").and_then(|v| v.as_u64()).unwrap_or(2) as usize;
            let title = s
                .get("tags")
                .and_then(|t| t.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let language = s
                .get("tags")
                .and_then(|t| t.get("language"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let codec_kind = match codec_name.as_str() {
                "truehd" => {
                    if profile.contains("atmos") || title.to_ascii_lowercase().contains("atmos") || ch >= 8 {
                        AtmosCodecKind::TrueHdAtmos
                    } else {
                        AtmosCodecKind::TrueHd
                    }
                }
                "eac3" => {
                    if profile.contains("atmos")
                        || profile.contains("joc")
                        || title.to_ascii_lowercase().contains("atmos")
                        || ch >= 6
                    {
                        AtmosCodecKind::Eac3JocAtmos
                    } else {
                        AtmosCodecKind::Eac3
                    }
                }
                "ac3" => AtmosCodecKind::Ac3,
                c if c.starts_with("pcm_") => AtmosCodecKind::MultichannelPcm,
                _ => AtmosCodecKind::FfmpegSurround,
            };

            tracks.push(AudioTrackInfo {
                track_id: idx,
                audio_index: audio_idx,
                codec_id: codec_name,
                codec_kind,
                title,
                language,
                sample_rate: sr,
                channels: ch,
                is_default: audio_idx == 0,
            });
        }
    }

    if tracks.is_empty() {
        bail!("No audio tracks found in {file_name}");
    }

    let default_track_index = pick_best_track(&tracks);
    let container = if ext.is_empty() {
        "Media".into()
    } else {
        ext.to_ascii_uppercase()
    };

    Ok(MediaFileProbe {
        path: path.to_path_buf(),
        file_name: file_name.to_string(),
        container,
        duration_secs,
        tracks,
        default_track_index,
    })
}

fn pick_best_track(tracks: &[AudioTrackInfo]) -> usize {
    tracks
        .iter()
        .enumerate()
        .max_by_key(|(_, t)| {
            let codec_score: usize = match t.codec_kind {
                AtmosCodecKind::TrueHdAtmos => 500,
                AtmosCodecKind::Eac3JocAtmos => 400,
                AtmosCodecKind::TrueHd => 300,
                AtmosCodecKind::Eac3 => 200,
                AtmosCodecKind::MultichannelPcm => 150,
                AtmosCodecKind::Ac3 => 100,
                AtmosCodecKind::FfmpegSurround => 80,
                AtmosCodecKind::SyntheticDemo => 0,
            };
            let def_bonus = if t.is_default { 10 } else { 0 };
            codec_score + t.channels.min(16) + def_bonus
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}
