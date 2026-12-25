//! Unified Streaming Dolby Atmos & Surround Audio Decoder.
//!
//! Backends:
//! 1. `TrueHdAtmos` — Pure-Rust `truehd 0.9` + `oamd` (full 16ch beds + dynamic 3D objects!)
//! 2. `Eac3JocAtmos` — Pure-Rust `openjoc-api 0.22` (full 7.1.4 JOC reconstruction + live 3D objects!)
//! 3. `WavPcm` — Pure-Rust multichannel WAV up to 7.1.4
//! 4. `FfmpegPcm` — Universal surround fallback (DTS:X, DTS-HD MA, AC-3, non-JOC E-AC-3, FLAC, Opus)
//! 5. `SyntheticDemo` — Built-in 4-scene 3D Dolby Atmos interactive showcase

use super::container::{hide_console, parse_wav_header, WavHeader};
use super::scene::{
    ts103420_to_damf, AtmosCodecKind, AtmosObjectState, AtmosRenderConfig, AtmosSceneSnapshot,
    AtmosStreamInfo, AudioTrackInfo, DemoScene, MediaFileProbe, BED_C, BED_COUNT_7_1_4, BED_L,
    BED_LB, BED_LFE, BED_LS, BED_POSITIONS_7_1_4, BED_R, BED_RB, BED_RS, BED_TBL, BED_TBR, BED_TFL,
    BED_TFR,
};
use super::spatial3d::AtmosBinauralRenderer;
use anyhow::{anyhow, bail, Context, Result};
use matroska_demuxer::{Frame as MkvFrame, MatroskaFile};
use oamd::{SpeakerLabels, GAIN_MINUS_INFINITY};
use openjoc_api::{
    DrcPolicy, OpenJocConfig, OpenJocPacket, OpenJocSession, OpenJocStatus, RenderMode,
    ValidationProfile,
};
use openjoc_container::RawEac3AccessUnitReader;
use openjoc_eac3::{group_access_units, index_syncframes, GENERAL_MAX_ACCESS_UNIT_BYTES};
use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use truehd::process::stream::StreamDecoder as TrueHdStreamDecoder;
use truehd::structs::channel::ChannelLabel;

/// A rendered chunk of binaural stereo audio plus updated 3D scene snapshot.
pub struct RenderedStereoChunk {
    /// Interleaved stereo f32 samples `[L0, R0, L1, R1, ...]`.
    pub stereo_interleaved: Vec<f32>,
    pub sample_rate: u32,
    pub position_secs: f64,
    pub eof: bool,
}

/// Byte/packet provider feeding elementary TrueHD or E-AC-3 streams.
enum ByteSource {
    RawFile {
        reader: BufReader<File>,
    },
    Matroska {
        mkv: MatroskaFile<BufReader<File>>,
        track_id: u64,
        timestamp_scale_ns: f64,
        frame: MkvFrame,
        last_ts_secs: f64,
    },
    FfmpegCopy {
        child: Child,
        stdout: BufReader<ChildStdout>,
        start_offset_secs: f64,
    },
}

impl Drop for ByteSource {
    fn drop(&mut self) {
        if let ByteSource::FfmpegCopy { child, .. } = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl ByteSource {
    fn next_chunk(&mut self, out: &mut Vec<u8>) -> Result<bool> {
        out.clear();
        match self {
            ByteSource::RawFile { reader, .. } => {
                out.resize(16 * 1024, 0);
                let n = reader.read(out)?;
                out.truncate(n);
                Ok(n > 0)
            }
            ByteSource::Matroska {
                mkv,
                track_id,
                timestamp_scale_ns,
                frame,
                last_ts_secs,
            } => {
                while mkv
                    .next_frame(frame)
                    .map_err(|e| anyhow!("MKV demux error: {e}"))?
                {
                    if frame.track == *track_id && !frame.data.is_empty() {
                        *last_ts_secs = (frame.timestamp as f64 * *timestamp_scale_ns) / 1e9;
                        out.extend_from_slice(&frame.data);
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            ByteSource::FfmpegCopy { stdout, .. } => {
                out.resize(16 * 1024, 0);
                let n = stdout.read(out)?;
                out.truncate(n);
                Ok(n > 0)
            }
        }
    }

    fn container_time_secs(&self) -> Option<f64> {
        match self {
            ByteSource::Matroska { last_ts_secs, .. } => Some(*last_ts_secs),
            ByteSource::FfmpegCopy {
                start_offset_secs, ..
            } => Some(*start_offset_secs),
            ByteSource::RawFile { .. } => None,
        }
    }
}

/// Adapter exposing a `ByteSource` as `std::io::Read` for `RawEac3AccessUnitReader`.
struct ByteSourceReader {
    src: ByteSource,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl ByteSourceReader {
    fn new(src: ByteSource) -> Self {
        Self {
            src,
            buf: Vec::with_capacity(16 * 1024),
            pos: 0,
            eof: false,
        }
    }
}

impl Read for ByteSourceReader {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.buf.len() {
            if self.eof {
                return Ok(0);
            }
            self.pos = 0;
            match self.src.next_chunk(&mut self.buf) {
                Ok(true) => {}
                Ok(false) => {
                    self.eof = true;
                    return Ok(0);
                }
                Err(e) => return Err(std::io::Error::new(std::io::ErrorKind::Other, e)),
            }
        }
        let avail = self.buf.len() - self.pos;
        let n = avail.min(dst.len());
        dst[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn spawn_ffmpeg_copy(path: &Path, audio_index: usize, fmt: &str, seek_secs: f64) -> Result<ByteSource> {
    let mut cmd = Command::new("ffmpeg");
    hide_console(&mut cmd);
    cmd.args(["-v", "error"]);
    if seek_secs > 0.05 {
        cmd.args(["-ss", &format!("{seek_secs:.3}")]);
    }
    cmd.arg("-i")
        .arg(path)
        .args(["-map", &format!("0:a:{audio_index}"), "-c:a", "copy", "-f", fmt, "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().context("Failed to launch ffmpeg for demuxing")?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("ffmpeg stdout unavailable"))?;
    Ok(ByteSource::FfmpegCopy {
        child,
        stdout: BufReader::new(stdout),
        start_offset_secs: seek_secs.max(0.0),
    })
}

fn open_elementary_source(
    probe: &MediaFileProbe,
    track: &AudioTrackInfo,
    ffmpeg_fmt: &str,
    seek_secs: f64,
) -> Result<ByteSource> {
    match probe.container.as_str() {
        "MKV" => {
            let file = BufReader::new(File::open(&probe.path)?);
            let mut mkv =
                MatroskaFile::open(file).map_err(|e| anyhow!("Matroska open error: {e}"))?;
            let scale_ns = mkv.info().timestamp_scale().get() as f64;
            if seek_secs > 0.05 {
                let target_ts = ((seek_secs * 1e9) / scale_ns).round().max(0.0) as u64;
                let _ = mkv.seek(target_ts);
            }
            Ok(ByteSource::Matroska {
                mkv,
                track_id: track.track_id,
                timestamp_scale_ns: scale_ns,
                frame: MkvFrame::default(),
                last_ts_secs: seek_secs.max(0.0),
            })
        }
        "TrueHD" | "E-AC-3" => {
            let mut f = File::open(&probe.path)?;
            let file_len = f.metadata()?.len();
            if seek_secs > 0.05 {
                if let Some(dur) = probe.duration_secs {
                    if dur > 0.1 {
                        let frac = (seek_secs / dur).clamp(0.0, 0.98);
                        let byte_off = ((file_len as f64) * frac) as u64;
                        let _ = f.seek(SeekFrom::Start(byte_off));
                    }
                }
            }
            Ok(ByteSource::RawFile {
                reader: BufReader::new(f),
            })
        }
        _ => spawn_ffmpeg_copy(&probe.path, track.audio_index, ffmpeg_fmt, seek_secs),
    }
}

/// Active decoded TrueHD Atmos state.
struct TrueHdBackend {
    src: ByteSource,
    decoder: TrueHdStreamDecoder,
    chunk_buf: Vec<u8>,
    sample_rate: u32,
    samples_rendered: u64,
    start_offset_secs: f64,
    last_bed_channels: Vec<Option<usize>>,
    last_dyn_count: usize,
    last_objects: Vec<AtmosObjectState>,
    has_seen_oamd: bool,
    eof: bool,
}

impl TrueHdBackend {
    fn open(probe: &MediaFileProbe, track: &AudioTrackInfo, seek_secs: f64) -> Result<Self> {
        let src = open_elementary_source(probe, track, "truehd", seek_secs)?;
        Ok(Self {
            src,
            decoder: TrueHdStreamDecoder::default(),
            chunk_buf: Vec::with_capacity(16 * 1024),
            sample_rate: track.sample_rate.max(48_000),
            samples_rendered: 0,
            start_offset_secs: seek_secs.max(0.0),
            last_bed_channels: Vec::new(),
            last_dyn_count: 0,
            last_objects: Vec::new(),
            has_seen_oamd: false,
            eof: false,
        })
    }

    fn decode_next_into(
        &mut self,
        renderer: &mut AtmosBinauralRenderer,
        stereo_out: &mut Vec<f32>,
        bed_energy: &mut [f32; BED_COUNT_7_1_4],
    ) -> Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let mut produced = false;
        let mut dyn_buf = [0.0_f32; 32];

        for _ in 0..16 {
            if !self.src.next_chunk(&mut self.chunk_buf)? {
                self.eof = true;
                break;
            }
            let frames = match self.decoder.push_bytes(&self.chunk_buf) {
                Ok(f) => f,
                Err(_) => {
                    // Resync cleanly on damaged/mid-seek packets
                    self.decoder.reset();
                    continue;
                }
            };

            for frame in frames {
                // Take the highest available presentation (3 = 16ch Atmos, else 8ch/6ch/2ch)
                let Some(pres) = frame.presentations.iter().last() else {
                    continue;
                };
                let au = pres.decoded;
                if au.is_duplicate || au.sample_length == 0 {
                    continue;
                }
                if au.sampling_frequency > 0 {
                    self.sample_rate = au.sampling_frequency;
                }

                // Honor Blu-ray seamless-branch timeline gaps (same timing rule as `truehdd`)
                if au.gap_before > 0 {
                    let gap_frames = au.gap_before.min(4800);
                    let silent_bed = [0.0_f32; BED_COUNT_7_1_4];
                    for _ in 0..gap_frames {
                        let (l, r) = renderer.render_sample(&silent_bed, &[]);
                        stereo_out.push(l);
                        stereo_out.push(r);
                    }
                    self.samples_rendered += gap_frames as u64;
                }

                // Update OAMD spatial metadata whenever present in this access unit
                if let Some(oamd) = au.oamd.last() {
                    self.has_seen_oamd = true;
                    let mut bed_map = Vec::new();
                    for assign in &oamd.program_assignment.bed_assignment {
                        for spk_idx in assign.to_index_vec() {
                            bed_map.push(SpeakerLabels::from_u8(spk_idx as u8).and_then(speaker_label_to_bed));
                        }
                    }
                    let beds_or_isf = oamd.program_assignment.beds_or_isf_count();
                    while bed_map.len() < beds_or_isf {
                        bed_map.push(None);
                    }
                    self.last_bed_channels = bed_map;

                    let damf = oamd.get_damf_pos();
                    let mut active_objs = Vec::new();
                    let dyn_total = au.channel_count.saturating_sub(beds_or_isf);
                    self.last_dyn_count = dyn_total;

                    for dyn_i in 0..dyn_total.min(32) {
                        let oamd_obj_idx = beds_or_isf + dyn_i;
                        let pos = damf
                            .get(oamd_obj_idx)
                            .and_then(|v| v.first())
                            .copied()
                            .unwrap_or([0.0, 1.0, 0.0]);
                        let (active, gain_lin, size) = oamd
                            .object_element
                            .as_ref()
                            .and_then(|oe| oe.object_data.get(oamd_obj_idx))
                            .and_then(|blocks| blocks.first())
                            .map(|blk| {
                                let g_db = blk.object_basic_info.object_gain;
                                let is_act = !blk.b_object_not_active && g_db != GAIN_MINUS_INFINITY;
                                let g = if is_act {
                                    10.0_f32.powf((g_db as f32).clamp(-60.0, 15.0) / 20.0)
                                } else {
                                    0.0
                                };
                                let sz = blk.object_render_info.object_size[0] as f32;
                                (is_act, g, sz.clamp(0.0, 1.0))
                            })
                            .unwrap_or((true, 1.0, 0.0));

                        let x = pos[0] as f32;
                        let y = pos[1] as f32;
                        let z = pos[2] as f32;
                        renderer.set_object_pose(dyn_i, x, y, z, gain_lin, size);
                        active_objs.push(AtmosObjectState {
                            id: (dyn_i + 1) as u16,
                            x,
                            y,
                            z,
                            size,
                            level: 0.0,
                            active,
                        });
                    }
                    self.last_objects = active_objs;
                } else if !self.has_seen_oamd {
                    // Pure bed TrueHD (no Atmos OAMD) -> map from ChannelLabel
                    self.last_bed_channels = au
                        .channel_labels
                        .iter()
                        .map(|lbl| channel_label_to_bed(*lbl))
                        .collect();
                    self.last_dyn_count = 0;
                    self.last_objects.clear();
                }

                // Render every PCM sample in this Access Unit!
                const SCALE_24BIT: f32 = 1.0 / 8_388_608.0;
                let bed_n = self.last_bed_channels.len().min(au.channel_count);
                let dyn_n = self.last_dyn_count.min(au.channel_count.saturating_sub(bed_n)).min(32);
                let mut obj_sq = [0.0_f32; 32];

                for s_idx in 0..au.sample_length {
                    let row = &au.pcm_data[s_idx];
                    let mut bed = [0.0_f32; BED_COUNT_7_1_4];
                    for ch in 0..bed_n {
                        if let Some(dst_bed) = self.last_bed_channels[ch] {
                            let v = row[ch] as f32 * SCALE_24BIT;
                            bed[dst_bed] += v;
                            bed_energy[dst_bed] = bed_energy[dst_bed].max(v.abs());
                        }
                    }
                    for d in 0..dyn_n {
                        let v = row[bed_n + d] as f32 * SCALE_24BIT;
                        dyn_buf[d] = v;
                        obj_sq[d] += v * v;
                    }
                    let (l, r) = renderer.render_sample(&bed, &dyn_buf[..dyn_n]);
                    stereo_out.push(l);
                    stereo_out.push(r);
                }

                let inv_n = 1.0 / (au.sample_length.max(1) as f32);
                for (d, obj) in self.last_objects.iter_mut().enumerate().take(dyn_n) {
                    let rms = (obj_sq[d] * inv_n).sqrt();
                    obj.level = (rms * 3.8).clamp(0.0, 1.0);
                }

                self.samples_rendered += au.sample_length as u64;
                produced = true;
            }

            if produced && stereo_out.len() >= 1024 {
                break;
            }
        }
        Ok(produced)
    }

    fn position_secs(&self) -> f64 {
        if let Some(ts) = self.src.container_time_secs() {
            if ts > 0.0 && matches!(self.src, ByteSource::Matroska { .. }) {
                return ts;
            }
        }
        self.start_offset_secs + self.samples_rendered as f64 / self.sample_rate.max(1) as f64
    }
}

/// Active decoded E-AC-3 JOC Atmos state (`openjoc-api 0.22`).
struct Eac3JocBackend {
    au_reader: RawEac3AccessUnitReader<ByteSourceReader>,
    session: OpenJocSession,
    sample_rate: u32,
    samples_rendered: u64,
    start_offset_secs: f64,
    total_objects: usize,
    live_objects: Vec<AtmosObjectState>,
    eof: bool,
}

impl Eac3JocBackend {
    fn open(probe: &MediaFileProbe, track: &AudioTrackInfo, seek_secs: f64) -> Result<Self> {
        let src = open_elementary_source(probe, track, "eac3", seek_secs)?;
        let reader = ByteSourceReader::new(src);
        let mut au_reader = RawEac3AccessUnitReader::new(reader, GENERAL_MAX_ACCESS_UNIT_BYTES);

        let mut cfg = OpenJocConfig::default();
        cfg.render_mode = RenderMode::Speaker;
        cfg.speaker_layout = "7.1.4".to_string();
        cfg.drc = DrcPolicy::Disabled;
        cfg.validation_profile = ValidationProfile::Auto;

        let mut session = OpenJocSession::new(cfg).map_err(|e| anyhow!("OpenJOC init error: {e}"))?;
        session.enable_object_positions();

        // Probe first AU right away so non-JOC plain E-AC-3 cleanly falls back to FFmpeg!
        let first_au = au_reader
            .next_access_unit()
            .map_err(|e| anyhow!("E-AC-3 AU read error: {e}"))?
            .ok_or_else(|| anyhow!("Empty E-AC-3 stream"))?;

        // Verify JOC presence before accepting
        let frames = index_syncframes(&first_au.bytes).map_err(|e| anyhow!("{e}"))?;
        let units = group_access_units(&frames).map_err(|e| anyhow!("{e}"))?;
        if let Some(&u) = units.first() {
            if openjoc_eac3::parse_joc_access_unit(&first_au.bytes, &frames, u)
                .map_err(|e| anyhow!("{e}"))?
                .is_none()
            {
                bail!("No JOC Atmos metadata in E-AC-3 stream");
            }
        }

        let _ = session
            .push_packet(OpenJocPacket {
                data: &first_au.bytes,
                pts_samples: None,
                discontinuity: false,
                preroll: false,
            })
            .map_err(|e| anyhow!("OpenJOC push error: {e}"))?;

        let sr = session.output_info().sample_rate.unwrap_or(track.sample_rate.max(48_000));
        let obj_cnt = session.diagnostics().oamd_total_object_count().unwrap_or(16) as usize;

        Ok(Self {
            au_reader,
            session,
            sample_rate: sr,
            samples_rendered: 0,
            start_offset_secs: seek_secs.max(0.0),
            total_objects: obj_cnt,
            live_objects: Vec::new(),
            eof: false,
        })
    }

    fn decode_next_into(
        &mut self,
        renderer: &mut AtmosBinauralRenderer,
        stereo_out: &mut Vec<f32>,
        bed_energy: &mut [f32; BED_COUNT_7_1_4],
    ) -> Result<bool> {
        let mut produced = false;

        // First drain any pending frames in session queue
        while let Some(frame) = self.session.receive_frame() {
            self.render_openjoc_frame(&frame, renderer, stereo_out, bed_energy);
            produced = true;
        }
        self.pull_object_positions(bed_energy);

        if produced && stereo_out.len() >= 1024 {
            return Ok(true);
        }
        if self.eof {
            return Ok(produced);
        }

        for _ in 0..4 {
            match self.au_reader.next_access_unit() {
                Ok(Some(au)) => {
                    let status = self
                        .session
                        .push_packet(OpenJocPacket {
                            data: &au.bytes,
                            pts_samples: None,
                            discontinuity: false,
                            preroll: false,
                        })
                        .map_err(|e| anyhow!("OpenJOC decode error: {e}"))?;
                    if matches!(status, OpenJocStatus::FrameAvailable | OpenJocStatus::OutputPending) {
                        while let Some(frame) = self.session.receive_frame() {
                            self.render_openjoc_frame(&frame, renderer, stereo_out, bed_energy);
                            produced = true;
                        }
                    }
                    self.pull_object_positions(bed_energy);
                    if produced {
                        break;
                    }
                }
                Ok(None) => {
                    self.eof = true;
                    let _ = self.session.drain();
                    while let Some(frame) = self.session.receive_frame() {
                        self.render_openjoc_frame(&frame, renderer, stereo_out, bed_energy);
                        produced = true;
                    }
                    break;
                }
                Err(_) => {
                    self.eof = true;
                    break;
                }
            }
        }
        Ok(produced)
    }

    fn render_openjoc_frame(
        &mut self,
        frame: &openjoc_api::OpenJocPcmFrame,
        renderer: &mut AtmosBinauralRenderer,
        stereo_out: &mut Vec<f32>,
        bed_energy: &mut [f32; BED_COUNT_7_1_4],
    ) {
        self.sample_rate = frame.sample_rate.max(48_000);
        if let Some(cnt) = self.session.diagnostics().oamd_total_object_count() {
            self.total_objects = cnt as usize;
        }
        let ch = frame.channel_count.max(1);
        // OpenJOC canonical 7.1.4 order: [FL, FR, FC, LFE, Lb, Rb, Ls, Rs, TFL, TFR, TBL, TBR]
        // Our BED order:                  [L,  R,  C,  LFE, Ls, Rs, Lb, Rb, Tfl, Tfr, Tbl, Tbr]
        for s in frame.interleaved_f32.chunks_exact(ch) {
            let mut bed = [0.0_f32; BED_COUNT_7_1_4];
            if ch >= 12 {
                bed[BED_L] = s[0];
                bed[BED_R] = s[1];
                bed[BED_C] = s[2];
                bed[BED_LFE] = s[3];
                bed[BED_LB] = s[4];
                bed[BED_RB] = s[5];
                bed[BED_LS] = s[6];
                bed[BED_RS] = s[7];
                bed[BED_TFL] = s[8];
                bed[BED_TFR] = s[9];
                bed[BED_TBL] = s[10];
                bed[BED_TBR] = s[11];
            } else {
                map_generic_channels_to_bed(s, &mut bed);
            }
            for i in 0..BED_COUNT_7_1_4 {
                bed_energy[i] = bed_energy[i].max(bed[i].abs());
            }
            let (l, r) = renderer.render_sample(&bed, &[]);
            stereo_out.push(l);
            stereo_out.push(r);
        }
        self.samples_rendered += frame.sample_count as u64;
    }

    fn pull_object_positions(&mut self, bed_energy: &[f32; BED_COUNT_7_1_4]) {
        let updates = self.session.take_object_positions();
        if updates.is_empty() {
            return;
        }
        let avg_bed = bed_energy.iter().sum::<f32>() / 12.0;
        for u in updates {
            let [x, y, z] = ts103420_to_damf(u.x, u.y, u.z);
            let lvl = if u.active {
                (0.28 + avg_bed * 1.4).clamp(0.18, 1.0)
            } else {
                0.0
            };
            if let Some(existing) = self.live_objects.iter_mut().find(|o| o.id == u.object_index) {
                existing.x = x;
                existing.y = y;
                existing.z = z;
                existing.active = u.active;
                existing.level = lvl;
            } else if self.live_objects.len() < 32 {
                self.live_objects.push(AtmosObjectState {
                    id: u.object_index,
                    x,
                    y,
                    z,
                    size: 0.1,
                    level: lvl,
                    active: u.active,
                });
            }
        }
    }

    fn position_secs(&self) -> f64 {
        self.start_offset_secs + self.samples_rendered as f64 / self.sample_rate.max(1) as f64
    }
}

/// Pure-Rust multichannel WAV decoder (2ch .. 12ch 7.1.4).
struct WavBackend {
    reader: BufReader<File>,
    header: WavHeader,
    frames_read: u64,
    raw_buf: Vec<u8>,
}

impl WavBackend {
    fn open(path: &Path, seek_secs: f64) -> Result<Self> {
        let header = parse_wav_header(path)?;
        let mut f = File::open(path)?;
        let frame_bytes = (header.bits_per_sample as u64 / 8) * header.channels as u64;
        let seek_frames = ((seek_secs.max(0.0) * header.sample_rate as f64) as u64)
            .min(header.total_frames);
        f.seek(SeekFrom::Start(header.data_offset + seek_frames * frame_bytes))?;
        Ok(Self {
            reader: BufReader::new(f),
            header,
            frames_read: seek_frames,
            raw_buf: Vec::new(),
        })
    }

    fn decode_next_into(
        &mut self,
        renderer: &mut AtmosBinauralRenderer,
        stereo_out: &mut Vec<f32>,
        bed_energy: &mut [f32; BED_COUNT_7_1_4],
    ) -> Result<bool> {
        let remaining = self.header.total_frames.saturating_sub(self.frames_read);
        if remaining == 0 {
            return Ok(false);
        }
        let batch = remaining.min(1024) as usize;
        let bps = (self.header.bits_per_sample / 8) as usize;
        let ch = self.header.channels;
        let stride = bps * ch;
        let need_bytes = batch * stride;
        self.raw_buf.resize(need_bytes, 0);
        let n = self.reader.read(&mut self.raw_buf)?;
        let got_frames = n / stride;
        if got_frames == 0 {
            return Ok(false);
        }

        let mut ch_samples = vec![0.0_f32; ch];
        for f in 0..got_frames {
            let base = f * stride;
            for c in 0..ch {
                let p = base + c * bps;
                let s = match (self.header.audio_format, self.header.bits_per_sample) {
                    (3, 32) => f32::from_le_bytes(self.raw_buf[p..p + 4].try_into().unwrap()),
                    (1, 16) => {
                        i16::from_le_bytes([self.raw_buf[p], self.raw_buf[p + 1]]) as f32 / 32768.0
                    }
                    (1, 24) => {
                        let v = (self.raw_buf[p] as i32)
                            | ((self.raw_buf[p + 1] as i32) << 8)
                            | ((self.raw_buf[p + 2] as i8 as i32) << 16);
                        v as f32 / 8_388_608.0
                    }
                    (1, 32) => {
                        i32::from_le_bytes(self.raw_buf[p..p + 4].try_into().unwrap()) as f32
                            / 2_147_483_648.0
                    }
                    _ => 0.0,
                };
                ch_samples[c] = if s.is_finite() { s } else { 0.0 };
            }
            let mut bed = [0.0_f32; BED_COUNT_7_1_4];
            map_generic_channels_to_bed(&ch_samples, &mut bed);
            for i in 0..BED_COUNT_7_1_4 {
                bed_energy[i] = bed_energy[i].max(bed[i].abs());
            }
            let (l, r) = renderer.render_sample(&bed, &[]);
            stereo_out.push(l);
            stereo_out.push(r);
        }

        self.frames_read += got_frames as u64;
        Ok(true)
    }

    fn position_secs(&self) -> f64 {
        self.frames_read as f64 / self.header.sample_rate.max(1) as f64
    }
}

/// Universal FFmpeg multichannel PCM fallback (DTS:X, DTS-HD MA, AC-3, plain E-AC-3, FLAC, Opus, MP3).
struct FfmpegPcmBackend {
    child: Child,
    stdout: BufReader<ChildStdout>,
    channels: usize,
    sample_rate: u32,
    frames_read: u64,
    start_offset_secs: f64,
    raw_buf: Vec<u8>,
}

impl Drop for FfmpegPcmBackend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl FfmpegPcmBackend {
    fn open(path: &Path, track: &AudioTrackInfo, seek_secs: f64) -> Result<Self> {
        let ch = track.channels.clamp(1, 8);
        let sr = track.sample_rate.max(48_000);
        let mut cmd = Command::new("ffmpeg");
        hide_console(&mut cmd);
        cmd.args(["-v", "error"]);
        if seek_secs > 0.05 {
            cmd.args(["-ss", &format!("{seek_secs:.3}")]);
        }
        cmd.arg("-i")
            .arg(path)
            .args([
                "-map",
                &format!("0:a:{}", track.audio_index),
                "-ac",
                &ch.to_string(),
                "-ar",
                &sr.to_string(),
                "-f",
                "f32le",
                "-acodec",
                "pcm_f32le",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .context("ffmpeg is required to decode this audio codec")?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("ffmpeg stdout missing"))?;

        Ok(Self {
            child,
            stdout: BufReader::new(stdout),
            channels: ch,
            sample_rate: sr,
            frames_read: 0,
            start_offset_secs: seek_secs.max(0.0),
            raw_buf: Vec::new(),
        })
    }

    fn decode_next_into(
        &mut self,
        renderer: &mut AtmosBinauralRenderer,
        stereo_out: &mut Vec<f32>,
        bed_energy: &mut [f32; BED_COUNT_7_1_4],
    ) -> Result<bool> {
        let stride = self.channels * 4;
        let need = 1024 * stride;
        self.raw_buf.resize(need, 0);
        let mut filled = 0usize;
        while filled < need {
            let n = self.stdout.read(&mut self.raw_buf[filled..need])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let frames = filled / stride;
        if frames == 0 {
            return Ok(false);
        }

        let mut ch_samples = vec![0.0_f32; self.channels];
        for f in 0..frames {
            let base = f * stride;
            for c in 0..self.channels {
                let p = base + c * 4;
                let s = f32::from_le_bytes(self.raw_buf[p..p + 4].try_into().unwrap());
                ch_samples[c] = if s.is_finite() { s } else { 0.0 };
            }
            let mut bed = [0.0_f32; BED_COUNT_7_1_4];
            map_generic_channels_to_bed(&ch_samples, &mut bed);
            for i in 0..BED_COUNT_7_1_4 {
                bed_energy[i] = bed_energy[i].max(bed[i].abs());
            }
            let (l, r) = renderer.render_sample(&bed, &[]);
            stereo_out.push(l);
            stereo_out.push(r);
        }

        self.frames_read += frames as u64;
        Ok(true)
    }

    fn position_secs(&self) -> f64 {
        self.start_offset_secs + self.frames_read as f64 / self.sample_rate.max(1) as f64
    }
}

/// Built-in 4-Scene 3D Dolby Atmos Showcase Synthesizer (7.1.4 bed + live moving 3D objects!).
struct SyntheticDemoBackend {
    scene: DemoScene,
    sample_rate: u32,
    t_sec: f64,
    rng: u32,
    pink: [f32; 5],
    objects: Vec<AtmosObjectState>,
}

impl SyntheticDemoBackend {
    fn new(scene: DemoScene, sample_rate: u32) -> Self {
        Self {
            scene,
            sample_rate: sample_rate.max(48_000),
            t_sec: 0.0,
            rng: 0xC0DE_BEEF,
            pink: [0.0; 5],
            objects: Vec::with_capacity(8),
        }
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let w = ((self.rng >> 9) as f32 / (1u32 << 22) as f32) - 1.0;
        self.pink[0] = 0.996 * self.pink[0] + w * 0.055;
        self.pink[1] = 0.985 * self.pink[1] + w * 0.085;
        self.pink[2] = 0.950 * self.pink[2] + w * 0.140;
        self.pink[3] = 0.850 * self.pink[3] + w * 0.250;
        (self.pink[0] + self.pink[1] + self.pink[2] + self.pink[3] + w * 0.12) * 0.35
    }

    fn render_block(
        &mut self,
        frames: usize,
        renderer: &mut AtmosBinauralRenderer,
        stereo_out: &mut Vec<f32>,
        bed_energy: &mut [f32; BED_COUNT_7_1_4],
    ) {
        let dt = 1.0 / self.sample_rate as f64;
        let t0 = self.t_sec as f32;
        self.objects.clear();

        // Pre-compute dynamic object poses at block rate (smooth 3D motion!)
        let obj_count: usize;
        match self.scene {
            DemoScene::OverheadFlyby => {
                obj_count = 3;
                // Object 1: Overhead jet/ship arc sweeping rear-left floor -> high ceiling -> front-right!
                let cyc = (t0 * 0.14).fract();
                let x1 = -0.95 + cyc * 1.90;
                let y1 = -0.95 + cyc * 1.90;
                let z1 = (cyc * PI).sin().powf(0.85) * 0.98;
                renderer.set_object_pose(0, x1, y1, z1, 1.0, 0.08);
                self.objects.push(AtmosObjectState {
                    id: 1,
                    x: x1,
                    y: y1,
                    z: z1,
                    size: 0.12,
                    level: 0.72 + 0.25 * z1,
                    active: true,
                });

                // Object 2: High-altitude harmonic beacon circling the ceiling!
                let a2 = t0 * 0.85;
                let x2 = a2.sin() * 0.78;
                let y2 = a2.cos() * 0.78;
                let z2 = 0.86 + 0.12 * (t0 * 1.4).sin();
                renderer.set_object_pose(1, x2, y2, z2, 0.88, 0.05);
                self.objects.push(AtmosObjectState {
                    id: 2,
                    x: x2,
                    y: y2,
                    z: z2,
                    size: 0.08,
                    level: 0.65,
                    active: true,
                });

                // Object 3: Counter-orbiting mid-height chime
                let a3 = -t0 * 0.52 + 1.8;
                let x3 = a3.sin() * 0.88;
                let y3 = a3.cos() * 0.88;
                let z3 = 0.25 + 0.35 * (t0 * 0.9).sin().abs();
                renderer.set_object_pose(2, x3, y3, z3, 0.75, 0.10);
                self.objects.push(AtmosObjectState {
                    id: 3,
                    x: x3,
                    y: y3,
                    z: z3,
                    size: 0.10,
                    level: 0.55,
                    active: true,
                });
            }
            DemoScene::CeilingRain => {
                obj_count = 6;
                // 6 distinct droplets pinging across the ceiling dome + rolling thunder
                let drop_coords: [[f32; 3]; 6] = [
                    [-0.65, 0.60, 0.96],
                    [0.65, 0.55, 0.98],
                    [-0.82, -0.35, 0.88],
                    [0.78, -0.45, 0.92],
                    [0.0, 0.20, 1.0],
                    [-0.25, -0.78, 0.80],
                ];
                for (i, &[bx, by, bz]) in drop_coords.iter().enumerate() {
                    let drift = (t0 * (0.3 + i as f32 * 0.09) + i as f32).sin() * 0.14;
                    let x = (bx + drift).clamp(-0.98, 0.98);
                    let y = (by + drift * 0.6).clamp(-0.98, 0.98);
                    let z = bz;
                    let rate = 1.15 + i as f32 * 0.27;
                    let env = (-(t0 * rate + i as f32 * 0.31).fract() * 8.0).exp();
                    renderer.set_object_pose(i, x, y, z, 0.95, 0.04);
                    self.objects.push(AtmosObjectState {
                        id: (i + 1) as u16,
                        x,
                        y,
                        z,
                        size: 0.06,
                        level: (0.18 + env * 0.82).clamp(0.0, 1.0),
                        active: true,
                    });
                }
            }
            DemoScene::OrbitalDome => {
                obj_count = 5;
                for i in 0..obj_count {
                    let phase = i as f32 * (TAU / obj_count as f32);
                    let ang = t0 * (0.55 + 0.08 * i as f32) + phase;
                    let elev_wave = ((t0 * 0.38 + phase).sin() * 0.5 + 0.5).powf(0.8);
                    let radius = 0.88 - elev_wave * 0.35;
                    let x = ang.sin() * radius;
                    let y = ang.cos() * radius;
                    let z = elev_wave * 0.96;
                    renderer.set_object_pose(i, x, y, z, 0.85, 0.08);
                    self.objects.push(AtmosObjectState {
                        id: (i + 1) as u16,
                        x,
                        y,
                        z,
                        size: 0.09,
                        level: 0.45 + 0.45 * ((t0 * 1.8 + phase).sin() * 0.5 + 0.5),
                        active: true,
                    });
                }
            }
            DemoScene::SpeakerWalk714 => {
                obj_count = 1;
                // Step cleanly around all 11 full-range 7.1.4 speakers (1.1 s per speaker)
                let order = [
                    BED_L, BED_C, BED_R, BED_RS, BED_RB, BED_LB, BED_LS, BED_TFL, BED_TFR, BED_TBR,
                    BED_TBL,
                ];
                let step = ((t0 / 1.1) as usize) % order.len();
                let spk = order[step];
                let [x, y, z] = BED_POSITIONS_7_1_4[spk];
                renderer.set_object_pose(0, x, y, z, 1.0, 0.02);
                self.objects.push(AtmosObjectState {
                    id: (spk + 1) as u16,
                    x,
                    y,
                    z,
                    size: 0.05,
                    level: 0.92,
                    active: true,
                });
            }
        }

        let mut dyn_samples = [0.0_f32; 8];
        for _ in 0..frames {
            let t = self.t_sec as f32;
            let mut bed = [0.0_f32; BED_COUNT_7_1_4];
            dyn_samples.fill(0.0);

            match self.scene {
                DemoScene::OverheadFlyby => {
                    let cyc = (t * 0.14).fract();
                    let swell = (cyc * PI).sin();
                    let doppler = 1.0 + 0.28 * (0.5 - cyc);
                    let noise = self.next_noise();
                    // Jet/wind turbine + resonant shimmer flying overhead
                    dyn_samples[0] = (noise * 0.65
                        + (t * 110.0 * doppler * TAU).sin() * 0.18
                        + (t * 220.0 * doppler * TAU).sin() * 0.12)
                        * swell
                        * 0.38;

                    // Ceiling crystal pulse
                    let p2 = (t * 2.2).fract();
                    let e2 = (-p2 * 7.5).exp() * (p2 * 60.0).min(1.0);
                    dyn_samples[1] = ((t * 587.33 * TAU).sin() * 0.45
                        + (t * 1174.66 * TAU).sin() * 0.25
                        + (t * 2349.32 * TAU).sin() * 0.15)
                        * e2
                        * 0.26;

                    // Counter-orbiting warm marimba
                    let p3 = (t * 1.45 + 0.5).fract();
                    let e3 = (-p3 * 6.5).exp() * (p3 * 50.0).min(1.0);
                    dyn_samples[2] = ((t * 329.63 * TAU).sin() * 0.55
                        + (t * 659.25 * TAU).sin() * 0.25)
                        * e3
                        * 0.24;

                    // Warm cinematic front bed + subtle sub-bass floor
                    let pad = ((t * 130.81 * TAU).sin() * 0.25 + (t * 196.0 * TAU).sin() * 0.18) * 0.12;
                    bed[BED_L] = pad;
                    bed[BED_R] = pad;
                    bed[BED_LFE] = (t * 48.0 * TAU).sin() * swell * 0.16;
                }
                DemoScene::CeilingRain => {
                    let freqs = [880.0_f32, 1046.5, 1318.5, 1567.98, 1760.0, 2093.0];
                    for i in 0..6 {
                        let rate = 1.15 + i as f32 * 0.27;
                        let p = (t * rate + i as f32 * 0.31).fract();
                        let env = (-p * 11.0).exp() * (p * 90.0).min(1.0);
                        let f = freqs[i] * (1.0 + 0.08 * (-p * 18.0).exp());
                        dyn_samples[i] = ((t * f * TAU).sin() * 0.65
                            + (t * f * 2.01 * TAU).sin() * 0.22)
                            * env
                            * 0.22;
                    }
                    // Gentle overhead rain air + distant rear thunder swell
                    let rain_air = self.next_noise() * 0.09;
                    bed[BED_TFL] = rain_air;
                    bed[BED_TFR] = -rain_air * 0.85;
                    bed[BED_TBL] = rain_air * 0.7;
                    bed[BED_TBR] = -rain_air * 0.7;
                    let thunder_env = ((t * 0.22).sin().max(0.0)).powf(3.0);
                    let rumble = self.next_noise() * 0.35 + (t * 42.0 * TAU).sin() * 0.25;
                    bed[BED_LB] = rumble * thunder_env * 0.25;
                    bed[BED_RB] = rumble * thunder_env * 0.22;
                    bed[BED_LFE] = (t * 44.0 * TAU).sin() * thunder_env * 0.26;
                }
                DemoScene::OrbitalDome => {
                    let chord = [261.63_f32, 329.63, 392.0, 493.88, 587.33];
                    for i in 0..5 {
                        let phase = i as f32 * 0.85;
                        let swell = 0.45 + 0.55 * ((t * 0.9 + phase).sin() * 0.5 + 0.5);
                        let f = chord[i];
                        dyn_samples[i] = ((t * f * TAU).sin() * 0.55
                            + (t * f * 2.0 * TAU).sin() * 0.22
                            + (t * f * 3.0 * TAU).sin() * 0.08)
                            * swell
                            * 0.16;
                    }
                    bed[BED_LFE] = (t * 65.41 * TAU).sin() * 0.10;
                }
                DemoScene::SpeakerWalk714 => {
                    let order = [
                        BED_L, BED_C, BED_R, BED_RS, BED_RB, BED_LB, BED_LS, BED_TFL, BED_TFR,
                        BED_TBR, BED_TBL,
                    ];
                    let step = ((t / 1.1) as usize) % order.len();
                    let local = (t % 1.1) / 1.1;
                    // Double-tap acoustic pulse with crisp wideband click + pitched ping
                    let tap1 = (-local * 14.0).exp() * (local * 90.0).min(1.0);
                    let tap2 = if local > 0.35 {
                        let l2 = local - 0.35;
                        (-l2 * 14.0).exp() * (l2 * 90.0).min(1.0)
                    } else {
                        0.0
                    };
                    let env = (tap1 + tap2 * 0.75).min(1.0);
                    let is_height = step >= 7;
                    let base_f = if is_height { 659.25 } else { 392.0 };
                    let ping = ((t * base_f * TAU).sin() * 0.45
                        + (t * base_f * 2.0 * TAU).sin() * 0.25
                        + (t * base_f * 4.0 * TAU).sin() * 0.12
                        + self.next_noise() * 0.22)
                        * env
                        * 0.34;
                    let spk = order[step];
                    bed[spk] = ping;
                    dyn_samples[0] = ping * 0.35; // gentle mirror so height pinna & HRIR both shine
                }
            }

            for i in 0..BED_COUNT_7_1_4 {
                bed_energy[i] = bed_energy[i].max(bed[i].abs());
            }
            let (l, r) = renderer.render_sample(&bed, &dyn_samples[..obj_count]);
            stereo_out.push(l);
            stereo_out.push(r);
            self.t_sec += dt;
        }
    }
}

enum DecoderBackend {
    TrueHd(TrueHdBackend),
    Eac3Joc(Eac3JocBackend),
    Wav(WavBackend),
    FfmpegPcm(FfmpegPcmBackend),
    SyntheticDemo(SyntheticDemoBackend),
}

/// High-level streaming Atmos decoder + 3D binaural renderer used by BOTH live playback AND offline export.
pub struct AtmosStreamDecoder {
    backend: DecoderBackend,
    renderer: AtmosBinauralRenderer,
    info: AtmosStreamInfo,
    probe: Option<MediaFileProbe>,
    track_index: usize,
    sample_rate: u32,
    pending_stereo: VecDeque<f32>,
    smoothed_bed: [f32; BED_COUNT_7_1_4],
    live_objects: Vec<AtmosObjectState>,
    eof: bool,
}

impl AtmosStreamDecoder {
    /// Launch the built-in zero-file 3D Dolby Atmos Demo.
    pub fn open_demo(scene: DemoScene, sample_rate: u32, config: AtmosRenderConfig) -> Self {
        let sr = sample_rate.max(48_000);
        let renderer = AtmosBinauralRenderer::new(sr as f32, config);
        let info = AtmosStreamInfo {
            title: format!("3D Atmos Demo - {}", scene.title()),
            codec: AtmosCodecKind::SyntheticDemo,
            sample_rate: sr,
            bed_channels: 12,
            dynamic_object_count: 6,
            total_channels: 16,
            duration_secs: None,
            detail_line: format!(
                "Interactive 7.1.4 bed + dynamic 3D objects at {:.1} kHz",
                sr as f32 / 1000.0
            ),
        };
        Self {
            backend: DecoderBackend::SyntheticDemo(SyntheticDemoBackend::new(scene, sr)),
            renderer,
            info,
            probe: None,
            track_index: 0,
            sample_rate: sr,
            pending_stereo: VecDeque::with_capacity(8192),
            smoothed_bed: [0.0; BED_COUNT_7_1_4],
            live_objects: Vec::new(),
            eof: false,
        }
    }

    /// Open any probed local file & audio track at `seek_secs` using the best native pure-Rust decoder.
    pub fn open_file(
        probe: MediaFileProbe,
        track_index: usize,
        seek_secs: f64,
        config: AtmosRenderConfig,
    ) -> Result<Self> {
        let track = probe
            .tracks
            .get(track_index)
            .ok_or_else(|| anyhow!("Track index {track_index} out of bounds"))?
            .clone();

        let sr = track.sample_rate.max(48_000);
        let renderer = AtmosBinauralRenderer::new(sr as f32, config);

        let (backend, actual_codec, actual_sr) = match track.codec_kind {
            AtmosCodecKind::TrueHdAtmos | AtmosCodecKind::TrueHd => {
                let b = TrueHdBackend::open(&probe, &track, seek_secs)?;
                let b_sr = b.sample_rate;
                (DecoderBackend::TrueHd(b), track.codec_kind, b_sr)
            }
            AtmosCodecKind::Eac3JocAtmos => {
                // Attempt pure-Rust OpenJOC first; if stream is non-JOC E-AC-3, smoothly fall back!
                match Eac3JocBackend::open(&probe, &track, seek_secs) {
                    Ok(b) => {
                        let b_sr = b.sample_rate;
                        (DecoderBackend::Eac3Joc(b), AtmosCodecKind::Eac3JocAtmos, b_sr)
                    }
                    Err(_) => {
                        let fb = FfmpegPcmBackend::open(&probe.path, &track, seek_secs)?;
                        let fb_sr = fb.sample_rate;
                        (DecoderBackend::FfmpegPcm(fb), AtmosCodecKind::Eac3, fb_sr)
                    }
                }
            }
            AtmosCodecKind::MultichannelPcm if probe.container == "WAV" => {
                let b = WavBackend::open(&probe.path, seek_secs)?;
                let b_sr = b.header.sample_rate;
                (DecoderBackend::Wav(b), AtmosCodecKind::MultichannelPcm, b_sr)
            }
            _ => {
                let fb = FfmpegPcmBackend::open(&probe.path, &track, seek_secs)?;
                let fb_sr = fb.sample_rate;
                (DecoderBackend::FfmpegPcm(fb), track.codec_kind, fb_sr)
            }
        };

        let detail_line = format!(
            "{} · {} · {:.1} kHz",
            actual_codec.display_name(),
            track.label(),
            actual_sr as f32 / 1000.0
        );

        let info = AtmosStreamInfo {
            title: probe.file_name.clone(),
            codec: actual_codec,
            sample_rate: actual_sr,
            bed_channels: track.channels.min(12),
            dynamic_object_count: if actual_codec.is_object_atmos() { 16 } else { 0 },
            total_channels: track.channels,
            duration_secs: probe.duration_secs,
            detail_line,
        };

        Ok(Self {
            backend,
            renderer,
            info,
            probe: Some(probe),
            track_index,
            sample_rate: actual_sr,
            pending_stereo: VecDeque::with_capacity(8192),
            smoothed_bed: [0.0; BED_COUNT_7_1_4],
            live_objects: Vec::new(),
            eof: false,
        })
    }

    pub fn set_demo_scene(&mut self, scene: DemoScene) {
        if let DecoderBackend::SyntheticDemo(ref mut demo) = self.backend {
            if demo.scene != scene {
                demo.scene = scene;
                self.info.title = format!("3D Atmos Demo - {}", scene.title());
                self.renderer.reset();
            }
        }
    }

    pub fn update_render_config(&mut self, config: &AtmosRenderConfig) {
        self.renderer.update_config(config);
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn stream_info(&self) -> AtmosStreamInfo {
        self.info.clone()
    }

    pub fn source_path(&self) -> Option<&PathBuf> {
        self.probe.as_ref().map(|p| &p.path)
    }

    pub fn track_index(&self) -> usize {
        self.track_index
    }

    /// Pull `requested_frames` binaural stereo frames (`requested_frames * 2` f32 values).
    pub fn read_stereo_frames(&mut self, requested_frames: usize) -> Result<RenderedStereoChunk> {
        let need_samples = requested_frames * 2;
        let mut scratch = Vec::with_capacity(need_samples);
        let mut block_bed = [0.0_f32; BED_COUNT_7_1_4];

        while self.pending_stereo.len() < need_samples && !self.eof {
            scratch.clear();
            let got = match &mut self.backend {
                DecoderBackend::TrueHd(b) => {
                    let ok = b.decode_next_into(&mut self.renderer, &mut scratch, &mut block_bed)?;
                    self.sample_rate = b.sample_rate;
                    self.live_objects = b.last_objects.clone();
                    if b.has_seen_oamd {
                        self.info.codec = AtmosCodecKind::TrueHdAtmos;
                        self.info.dynamic_object_count = b.last_dyn_count;
                        self.info.bed_channels = b.last_bed_channels.len();
                        self.info.detail_line = format!(
                            "Dolby TrueHD Atmos · {} Bed + {} Dynamic Objects · {:.1} kHz",
                            b.last_bed_channels.len(),
                            b.last_dyn_count,
                            b.sample_rate as f32 / 1000.0
                        );
                    }
                    ok
                }
                DecoderBackend::Eac3Joc(b) => {
                    let ok = b.decode_next_into(&mut self.renderer, &mut scratch, &mut block_bed)?;
                    self.sample_rate = b.sample_rate;
                    self.live_objects = b.live_objects.clone();
                    self.info.dynamic_object_count = b.live_objects.len().max(b.total_objects);
                    self.info.detail_line = format!(
                        "Dolby Digital Plus Atmos (JOC) · 7.1.4 + {} Objects · {:.1} kHz",
                        self.info.dynamic_object_count,
                        b.sample_rate as f32 / 1000.0
                    );
                    ok
                }
                DecoderBackend::Wav(b) => {
                    let ok = b.decode_next_into(&mut self.renderer, &mut scratch, &mut block_bed)?;
                    self.live_objects.clear();
                    ok
                }
                DecoderBackend::FfmpegPcm(b) => {
                    let ok = b.decode_next_into(&mut self.renderer, &mut scratch, &mut block_bed)?;
                    self.live_objects.clear();
                    ok
                }
                DecoderBackend::SyntheticDemo(d) => {
                    d.render_block(requested_frames.max(256), &mut self.renderer, &mut scratch, &mut block_bed);
                    self.live_objects = d.objects.clone();
                    self.info.dynamic_object_count = d.objects.len();
                    true
                }
            };

            if !got {
                self.eof = true;
                break;
            }
            self.pending_stereo.extend(scratch.iter().copied());
        }

        // Smooth 7.1.4 bed meter levels for silky 60 FPS room animation
        for i in 0..BED_COUNT_7_1_4 {
            let target = (block_bed[i] * 2.4).clamp(0.0, 1.0);
            if target > self.smoothed_bed[i] {
                self.smoothed_bed[i] = self.smoothed_bed[i] * 0.35 + target * 0.65;
            } else {
                self.smoothed_bed[i] *= 0.84;
            }
        }

        let take_n = need_samples.min(self.pending_stereo.len());
        let mut out = Vec::with_capacity(take_n);
        for _ in 0..take_n {
            if let Some(v) = self.pending_stereo.pop_front() {
                out.push(v);
            }
        }

        Ok(RenderedStereoChunk {
            stereo_interleaved: out,
            sample_rate: self.sample_rate,
            position_secs: self.position_secs(),
            eof: self.eof && self.pending_stereo.is_empty(),
        })
    }

    pub fn position_secs(&self) -> f64 {
        match &self.backend {
            DecoderBackend::TrueHd(b) => b.position_secs(),
            DecoderBackend::Eac3Joc(b) => b.position_secs(),
            DecoderBackend::Wav(b) => b.position_secs(),
            DecoderBackend::FfmpegPcm(b) => b.position_secs(),
            DecoderBackend::SyntheticDemo(d) => d.t_sec,
        }
    }

    /// Snapshot live 3D scene state (7.1.4 bed speaker energies + active 3D dynamic objects) for the UI.
    pub fn snapshot(&self, is_playing: bool) -> AtmosSceneSnapshot {
        let peak_el = self
            .live_objects
            .iter()
            .filter(|o| o.active)
            .map(|o| o.z.max(0.0))
            .fold(0.0_f32, f32::max);
        AtmosSceneSnapshot {
            info: self.info.clone(),
            bed_levels: self.smoothed_bed,
            objects: self.live_objects.clone(),
            position_secs: self.position_secs(),
            duration_secs: self.info.duration_secs,
            is_playing,
            peak_elevation: peak_el,
        }
    }
}

fn speaker_label_to_bed(lbl: SpeakerLabels) -> Option<usize> {
    match lbl {
        SpeakerLabels::L | SpeakerLabels::Lw => Some(BED_L),
        SpeakerLabels::R | SpeakerLabels::Rw => Some(BED_R),
        SpeakerLabels::C => Some(BED_C),
        SpeakerLabels::LFE | SpeakerLabels::LFE2 => Some(BED_LFE),
        SpeakerLabels::Lss => Some(BED_LS),
        SpeakerLabels::Rss => Some(BED_RS),
        SpeakerLabels::Lrs => Some(BED_LB),
        SpeakerLabels::Rrs => Some(BED_RB),
        SpeakerLabels::Lfh | SpeakerLabels::Lts => Some(BED_TFL),
        SpeakerLabels::Rfh | SpeakerLabels::Rts => Some(BED_TFR),
        SpeakerLabels::Lrh => Some(BED_TBL),
        SpeakerLabels::Rrh => Some(BED_TBR),
    }
}

fn channel_label_to_bed(lbl: ChannelLabel) -> Option<usize> {
    match lbl {
        ChannelLabel::L | ChannelLabel::Lw | ChannelLabel::Lsc => Some(BED_L),
        ChannelLabel::R | ChannelLabel::Rw | ChannelLabel::Rsc => Some(BED_R),
        ChannelLabel::C | ChannelLabel::Cb => Some(BED_C),
        ChannelLabel::LFE | ChannelLabel::LFE2 => Some(BED_LFE),
        ChannelLabel::Ls | ChannelLabel::Lsd => Some(BED_LS),
        ChannelLabel::Rs | ChannelLabel::Rsd => Some(BED_RS),
        ChannelLabel::Lb => Some(BED_LB),
        ChannelLabel::Rb => Some(BED_RB),
        ChannelLabel::Tfl | ChannelLabel::Tsl | ChannelLabel::Tfc | ChannelLabel::Tc => Some(BED_TFL),
        ChannelLabel::Tfr | ChannelLabel::Tsr => Some(BED_TFR),
        ChannelLabel::Tbl => Some(BED_TBL),
        ChannelLabel::Tbr => Some(BED_TBR),
    }
}

/// Map standard WAVE / FFmpeg channel layouts (1..=12 ch) into canonical 7.1.4 bed slots.
fn map_generic_channels_to_bed(samples: &[f32], bed: &mut [f32; BED_COUNT_7_1_4]) {
    match samples.len() {
        0 => {}
        1 => {
            bed[BED_C] = samples[0];
        }
        2 => {
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
        }
        3 => {
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_C] = samples[2];
        }
        4 => {
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_LS] = samples[2];
            bed[BED_RS] = samples[3];
        }
        5 => {
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_C] = samples[2];
            bed[BED_LS] = samples[3];
            bed[BED_RS] = samples[4];
        }
        6 => {
            // Standard 5.1: L, R, C, LFE, Ls, Rs
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_C] = samples[2];
            bed[BED_LFE] = samples[3];
            bed[BED_LS] = samples[4];
            bed[BED_RS] = samples[5];
        }
        7 | 8 => {
            // Standard 7.1 WAV/FFmpeg: L, R, C, LFE, Lb, Rb, Ls, Rs
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_C] = samples[2];
            bed[BED_LFE] = samples[3];
            bed[BED_LB] = samples[4];
            bed[BED_RB] = samples[5];
            bed[BED_LS] = samples.get(6).copied().unwrap_or(0.0);
            bed[BED_RS] = samples.get(7).copied().unwrap_or(0.0);
        }
        9 | 10 => {
            // 7.1.2: L, R, C, LFE, Lb, Rb, Ls, Rs, Tfl, Tfr
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_C] = samples[2];
            bed[BED_LFE] = samples[3];
            bed[BED_LB] = samples[4];
            bed[BED_RB] = samples[5];
            bed[BED_LS] = samples[6];
            bed[BED_RS] = samples[7];
            bed[BED_TFL] = samples[8];
            bed[BED_TFR] = samples.get(9).copied().unwrap_or(0.0);
        }
        _ => {
            // 7.1.4+: L, R, C, LFE, Lb, Rb, Ls, Rs, Tfl, Tfr, Tbl, Tbr
            bed[BED_L] = samples[0];
            bed[BED_R] = samples[1];
            bed[BED_C] = samples[2];
            bed[BED_LFE] = samples[3];
            bed[BED_LB] = samples[4];
            bed[BED_RB] = samples[5];
            bed[BED_LS] = samples[6];
            bed[BED_RS] = samples[7];
            bed[BED_TFL] = samples[8];
            bed[BED_TFR] = samples[9];
            bed[BED_TBL] = samples[10];
            bed[BED_TBR] = samples[11];
        }
    }
}
