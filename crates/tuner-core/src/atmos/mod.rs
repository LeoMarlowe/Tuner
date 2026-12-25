//! Pure-Rust Local Dolby Atmos Decoding, 3D Spherical Object Binaural HRTF Engine,
//! and High-Speed Offline Binaural Exporter.

pub mod container;
pub mod decoder;
pub mod exporter;
pub mod scene;
pub mod spatial3d;

#[cfg(test)]
mod tests {
    use super::container::{parse_wav_header, probe_media_file};
    use super::decoder::AtmosStreamDecoder;
    use super::exporter::{export_binaural_track, ExportFormat};
    use super::scene::{AtmosRenderConfig, DemoScene, BED_COUNT_7_1_4};
    use super::spatial3d::AtmosBinauralRenderer;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn spatial3d_localizes_left_right_and_overhead_cleanly() {
        let mut renderer = AtmosBinauralRenderer::new(48_000.0, AtmosRenderConfig::default());
        let bed = [0.0_f32; BED_COUNT_7_1_4];

        // Object on far RIGHT (x=+1, y=0.2, z=0) -> right ear must be louder than left ear!
        renderer.set_object_pose(0, 1.0, 0.2, 0.0, 1.0, 0.0);
        let mut energy_l = 0.0_f32;
        let mut energy_r = 0.0_f32;
        for i in 0..1024 {
            let s = ((i as f32 * 0.09).sin() + 0.5 * (i as f32 * 0.45).sin()) * 0.4;
            let (l, r) = renderer.render_sample(&bed, &[s]);
            assert!(l.is_finite() && r.is_finite());
            if i > 128 {
                energy_l += l * l;
                energy_r += r * r;
            }
        }
        assert!(
            energy_r > energy_l * 1.5,
            "Right-panned 3D object should have stronger right ear energy: L={energy_l}, R={energy_r}"
        );

        // Object directly OVERHEAD (x=0, y=0, z=+1) -> balanced L/R ears and finite output!
        renderer.reset();
        renderer.set_object_pose(0, 0.0, 0.0, 1.0, 1.0, 0.0);
        let mut ov_l = 0.0_f32;
        let mut ov_r = 0.0_f32;
        for i in 0..1024 {
            let s = (i as f32 * 0.25).sin() * 0.4;
            let (l, r) = renderer.render_sample(&bed, &[s]);
            assert!(l.is_finite() && r.is_finite());
            if i > 128 {
                ov_l += l * l;
                ov_r += r * r;
            }
        }
        let ratio = (ov_l / ov_r.max(1e-9) - 1.0).abs();
        assert!(ratio < 0.08, "Directly overhead object must have symmetric L/R ears (ratio diff={ratio})");
        assert!(renderer.has_spherical_hrtf(), "Default Atmos renderer must activate real Neumann KU100 3D HRTF");

        // Performance benchmark: 100 ms of 7.1.4 bed + 6 dynamic objects through 256-tap KU100 FIR must run far faster than real time!
        let mut bench_bed = [0.0_f32; BED_COUNT_7_1_4];
        for i in 0..6 {
            renderer.set_object_pose(i, (i as f32 - 2.5) * 0.35, 0.5, 0.75, 0.8, 0.05);
        }
        let started = std::time::Instant::now();
        let dyn_s = [0.12_f32; 6];
        for k in 0..4800 {
            let s = (k as f32 * 0.07).sin() * 0.15;
            bench_bed[0] = s;
            bench_bed[8] = s * 0.6;
            let (l, r) = renderer.render_sample(&bench_bed, &dyn_s);
            assert!(l.is_finite() && r.is_finite());
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(ms < 85.0, "KU100 3D object FIR rendering too slow: {ms:.2} ms for 100 ms audio");
    }

    #[test]
    fn truehd_example_stream_decodes_and_binauralizes_end_to_end() {
        let tmp = std::env::temp_dir().join("tuner_test_example.thd");
        std::fs::write(&tmp, truehd::process::EXAMPLE_DATA).unwrap();

        let probe = probe_media_file(&tmp).expect("must probe raw TrueHD");
        assert_eq!(probe.tracks.len(), 1);

        let mut dec = AtmosStreamDecoder::open_file(probe, 0, 0.0, AtmosRenderConfig::default())
            .expect("must open TrueHD decoder");
        let chunk = dec.read_stereo_frames(256).expect("must decode frames");
        assert!(!chunk.stereo_interleaved.is_empty(), "must produce binaural stereo samples");
        assert!(chunk.stereo_interleaved.iter().all(|v| v.is_finite()));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn demo_scene_and_multichannel_wav_export_roundtrip() {
        // 1. Verify synthetic 3D Atmos demo renders non-silent stereo + active 3D objects
        let mut demo = AtmosStreamDecoder::open_demo(
            DemoScene::OverheadFlyby,
            48_000,
            AtmosRenderConfig::default(),
        );
        let chunk = demo.read_stereo_frames(1024).unwrap();
        assert_eq!(chunk.stereo_interleaved.len(), 2048);
        let rms: f32 = (chunk.stereo_interleaved.iter().map(|v| v * v).sum::<f32>()
            / chunk.stereo_interleaved.len() as f32)
            .sqrt();
        assert!(rms > 0.005, "Demo scene must produce audible binaural signal (rms={rms})");
        let snap = demo.snapshot(true);
        assert_eq!(snap.objects.len(), 3);

        // 2. Write a synthetic 7.1.4 (12-channel) 16-bit WAV and run offline 24-bit Binaural WAV export!
        let in_wav = std::env::temp_dir().join("tuner_test_714_in.wav");
        let out_wav = std::env::temp_dir().join("tuner_test_binaural_out.wav");
        {
            let frames = 2400u32; // 50 ms at 48 kHz
            let ch = 12u16;
            let data_size = frames * ch as u32 * 2;
            let mut bytes = Vec::with_capacity(44 + data_size as usize);
            bytes.extend_from_slice(b"RIFF");
            bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            bytes.extend_from_slice(&16u32.to_le_bytes());
            bytes.extend_from_slice(&1u16.to_le_bytes());
            bytes.extend_from_slice(&ch.to_le_bytes());
            bytes.extend_from_slice(&48_000u32.to_le_bytes());
            bytes.extend_from_slice(&(48_000u32 * ch as u32 * 2).to_le_bytes());
            bytes.extend_from_slice(&(ch * 2).to_le_bytes());
            bytes.extend_from_slice(&16u16.to_le_bytes());
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&data_size.to_le_bytes());
            for f in 0..frames {
                let s = ((f as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 12000.0) as i16;
                for c in 0..ch {
                    // Put signal in Top Front Right (ch 9) to test height channel rendering!
                    let val = if c == 9 { s } else { 0i16 };
                    bytes.extend_from_slice(&val.to_le_bytes());
                }
            }
            std::fs::write(&in_wav, bytes).unwrap();
        }

        let probe = probe_media_file(&in_wav).expect("must probe 12ch WAV");
        assert_eq!(probe.tracks[0].channels, 12);

        let cancel = AtomicBool::new(false);
        let mut last_frac = 0.0_f32;
        export_binaural_track(
            &probe,
            0,
            &out_wav,
            ExportFormat::Wav24,
            AtmosRenderConfig::default(),
            None,
            &cancel,
            |p| last_frac = p.fraction,
        )
        .expect("offline binaural WAV export must succeed");
        assert!((last_frac - 1.0).abs() < 1e-4);

        let out_hdr = parse_wav_header(&out_wav).expect("exported WAV must be valid");
        assert_eq!(out_hdr.channels, 2);
        assert_eq!(out_hdr.bits_per_sample, 24);
        assert_eq!(out_hdr.sample_rate, 48_000);
        assert_eq!(out_hdr.total_frames, 2400);

        let _ = std::fs::remove_file(&in_wav);
        let _ = std::fs::remove_file(&out_wav);
    }

    #[test]
    fn end_to_end_mkv_multitrack_truehd_eac3_flac_and_remux_mkv() {
        use super::container::has_ffmpeg;
        if !has_ffmpeg() {
            return;
        }
        let pid = std::process::id();
        let tmp_mkv = std::env::temp_dir().join(format!("tuner_e2e_{pid}.mkv"));
        let out_flac = std::env::temp_dir().join(format!("tuner_e2e_{pid}.flac"));
        let out_remux = std::env::temp_dir().join(format!("tuner_e2e_{pid}_binaural.mkv"));

        // Synthesize a real multi-track MKV (video + 5.1 E-AC-3 + 5.1 TrueHD) via ffmpeg
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v", "error", "-y",
                "-f", "lavfi", "-i", "color=c=black:s=160x90:d=0.6:r=24",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.6",
                "-filter_complex", "[1:a]pan=5.1(side)|FL=c0|FR=0.6*c0|FC=0.5*c0|LFE=0.3*c0|SL=0.4*c0|SR=0.4*c0[a1];[a1]asplit=2[a_ec3][a_thd]",
                "-map", "0:v:0",
                "-map", "[a_ec3]",
                "-map", "[a_thd]",
                "-c:v", "mpeg4",
                "-c:a:0", "eac3",
                "-c:a:1", "truehd", "-strict", "-2",
                "-metadata:s:a:0", "title=DD+ Surround",
                "-metadata:s:a:1", "title=TrueHD Lossless",
            ])
            .arg(&tmp_mkv)
            .status()
            .expect("spawn ffmpeg");
        assert!(status.success(), "ffmpeg failed to synthesize multi-track MKV");

        // 1. Pure-Rust Matroska probe must find BOTH audio tracks and prioritize TrueHD!
        let probe = probe_media_file(&tmp_mkv).expect("pure-Rust MKV probe must succeed");
        assert_eq!(probe.container, "MKV");
        assert_eq!(probe.tracks.len(), 2, "must discover both E-AC-3 and TrueHD tracks");
        let thd_idx = probe
            .tracks
            .iter()
            .position(|t| t.codec_id == "A_TRUEHD")
            .expect("must find A_TRUEHD track");
        let ec3_idx = probe
            .tracks
            .iter()
            .position(|t| t.codec_id == "A_EAC3")
            .expect("must find A_EAC3 track");

        // 2. Pure-Rust TrueHD MKV streaming decode -> binaural stereo (0 ffmpeg involved!)
        let mut dec_thd = AtmosStreamDecoder::open_file(
            probe.clone(),
            thd_idx,
            0.0,
            AtmosRenderConfig::default(),
        )
        .expect("open pure-Rust TrueHD MKV track");
        let c_thd = dec_thd.read_stereo_frames(2048).expect("decode TrueHD MKV frames");
        assert!(!c_thd.stereo_interleaved.is_empty());
        let rms_thd: f32 = (c_thd.stereo_interleaved.iter().map(|v| v * v).sum::<f32>()
            / c_thd.stereo_interleaved.len() as f32)
            .sqrt();
        assert!(rms_thd > 0.01, "TrueHD MKV binaural output should be audible (rms={rms_thd})");

        // 3. Non-JOC E-AC-3 MKV track cleanly falls back and decodes audible binaural stereo!
        let mut dec_ec3 = AtmosStreamDecoder::open_file(
            probe.clone(),
            ec3_idx,
            0.0,
            AtmosRenderConfig::default(),
        )
        .expect("open E-AC-3 MKV track");
        let c_ec3 = dec_ec3.read_stereo_frames(2048).expect("decode E-AC-3 MKV frames");
        assert!(!c_ec3.stereo_interleaved.is_empty());

        // 4. Offline export to 24-bit Binaural FLAC
        let cancel = AtomicBool::new(false);
        export_binaural_track(
            &probe,
            thd_idx,
            &out_flac,
            ExportFormat::Flac24,
            AtmosRenderConfig::default(),
            None,
            &cancel,
            |_| {},
        )
        .expect("FLAC export must succeed");
        assert!(std::fs::metadata(&out_flac).unwrap().len() > 1000);

        // 5. Offline Remux MKV -> preserves original video + 2 audio tracks AND appends 3rd Binaural Atmos FLAC track!
        export_binaural_track(
            &probe,
            thd_idx,
            &out_remux,
            ExportFormat::RemuxMkv,
            AtmosRenderConfig::default(),
            None,
            &cancel,
            |_| {},
        )
        .expect("MKV remux export must succeed");

        let remux_probe = probe_media_file(&out_remux).expect("remuxed MKV must parse cleanly");
        assert_eq!(remux_probe.tracks.len(), 3, "remuxed MKV must have original 2 tracks + 1 new Binaural Atmos track");
        assert!(
            remux_probe.tracks[2].title.contains("Binaural Atmos"),
            "new track title should be labeled Binaural Atmos (got '{}')",
            remux_probe.tracks[2].title
        );

        let _ = std::fs::remove_file(&tmp_mkv);
        let _ = std::fs::remove_file(&out_flac);
        let _ = std::fs::remove_file(&out_remux);
    }
}
