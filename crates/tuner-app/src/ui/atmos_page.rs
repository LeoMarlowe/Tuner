//! Atmos Studio — Local Unencrypted Dolby Atmos Decoder, Interactive 3D Object Room Visualizer,
//! Live Binaural Playback & High-Speed Offline Binaural Export.

use crate::atmos_player::{AtmosPlayer, ExportStatusView};
use crate::theme::*;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, Frame, Margin, Pos2, Rect, RichText, Rounding, Sense, Shape,
    Stroke, Ui,
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use tuner_core::atmos::exporter::ExportFormat;
use tuner_core::atmos::scene::{
    AtmosRenderConfig, AtmosSceneSnapshot, AtmosSpatialEngine, DemoScene, BED_COUNT_7_1_4,
    BED_LABELS_7_1_4, BED_POSITIONS_7_1_4,
};
use tuner_core::profile::HrirEntry;

/// Soft violet-cyan zenith tint paired with Acoustic Blue for clear 3D height readability.
const HEIGHT_TINT: Color32 = Color32::from_rgb(0xA7, 0x8B, 0xFA);

pub struct AtmosUiState {
    pub cam_yaw: f32,
    pub cam_pitch: f32,
    pub export_format: ExportFormat,
    /// Rolling 3D trails per Atmos object ID for smooth motion readability.
    trails: HashMap<u16, VecDeque<[f32; 3]>>,
}

impl Default for AtmosUiState {
    fn default() -> Self {
        Self {
            cam_yaw: -0.44,
            cam_pitch: 0.42,
            export_format: ExportFormat::Wav24,
            trails: HashMap::new(),
        }
    }
}

impl AtmosUiState {
    pub fn reset_camera(&mut self) {
        self.cam_yaw = -0.44;
        self.cam_pitch = 0.42;
    }

    fn is_default_camera(&self) -> bool {
        (self.cam_yaw + 0.44).abs() < 0.02 && (self.cam_pitch - 0.42).abs() < 0.02
    }

    fn record_trails(&mut self, snap: &AtmosSceneSnapshot) {
        if !snap.is_playing {
            return;
        }
        for obj in &snap.objects {
            if !obj.active {
                continue;
            }
            let entry = self.trails.entry(obj.id).or_insert_with(|| VecDeque::with_capacity(18));
            let pos = [obj.x, obj.y, obj.z];
            let push = match entry.back() {
                Some(last) => {
                    let dx = last[0] - pos[0];
                    let dy = last[1] - pos[1];
                    let dz = last[2] - pos[2];
                    (dx * dx + dy * dy + dz * dz) > 0.0004
                }
                None => true,
            };
            if push {
                if entry.len() >= 16 {
                    entry.pop_front();
                }
                entry.push_back(pos);
            }
        }
        // Drop stale IDs no longer in scene
        let ids: Vec<u16> = snap.objects.iter().map(|o| o.id).collect();
        self.trails.retain(|id, _| ids.contains(id));
    }
}

pub enum AtmosPageAction {
    OpenFileDialog,
    OpenSofaDialog,
    TogglePlayPause,
    StartDemo(DemoScene),
    SetDemoScene(DemoScene),
    Seek(f64),
    SwitchTrack(usize),
    UpdateRenderConfig(AtmosRenderConfig),
    StartExport(ExportFormat),
    CancelExport,
    ClearExport,
    RevealFile(PathBuf),
}

pub fn show_atmos_page(
    ui: &mut Ui,
    ui_state: &mut AtmosUiState,
    player: &AtmosPlayer,
    hrirs: &[HrirEntry],
    has_measured_hrir: bool,
    hrir_display_name: &str,
    device_name: &str,
) -> Vec<AtmosPageAction> {
    let mut actions = Vec::new();
    let snap = player.snapshot();
    ui_state.record_trails(&snap);

    let probe = player.probe();
    let is_demo = player.is_demo();
    let demo_scene = player.demo_scene();
    let selected_track = player.selected_track();
    let export_status = player.export_status();

    page_title(
        ui,
        "Atmos",
        Some(format!(
            "Local TrueHD Atmos and Dolby Digital Plus JOC decoding to {device_name}"
        )),
        |ui| {
            if primary_button(ui, "Open file").clicked() {
                actions.push(AtmosPageAction::OpenFileDialog);
            }
            if is_demo && snap.is_playing {
                if secondary_button(ui, "Stop demo").clicked() {
                    actions.push(AtmosPageAction::TogglePlayPause);
                }
            } else if secondary_button(ui, "3D Atmos Demo").clicked() {
                actions.push(AtmosPageAction::StartDemo(demo_scene));
            }
        },
    );

    // MARK: - Hero Card: Interactive 3D Atmos Listening Room + Integrated Transport Strip
    card(ui, Margin::same(18.0), |ui| {
        paint_3d_atmos_room(ui, ui_state, &snap, is_demo);

        ui.add_space(14.0);

        // Transport Strip
        ui.horizontal(|ui| {
            let play_label = if snap.is_playing { "Pause" } else { "Play" };
            if primary_button(ui, play_label).clicked() {
                actions.push(AtmosPageAction::TogglePlayPause);
            }

            ui.add_space(6.0);

            // Title + track selector / timeline
            let right_reserve = if probe.as_ref().map(|p| p.tracks.len() > 1).unwrap_or(false) {
                230.0
            } else {
                0.0
            };
            let mid_w = (ui.available_width() - right_reserve).max(200.0);

            ui.allocate_ui_with_layout(
                vec2(mid_w, 42.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.horizontal(|ui| {
                        let title_w = (mid_w - 110.0).max(80.0);
                        let g = galley(ui, &snap.info.title, medium(13.5), IVORY, title_w);
                        ui.label(g);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let time_text = match snap.duration_secs {
                                Some(dur) if dur > 0.1 => {
                                    format!("{} / {}", fmt_time(snap.position_secs), fmt_time(dur))
                                }
                                _ => fmt_time(snap.position_secs),
                            };
                            ui.label(RichText::new(time_text).font(body(12.0)).color(SECONDARY));
                        });
                    });
                    ui.add_space(4.0);

                    // Sleek interactive timeline scrubber
                    let bar_w = ui.available_width().max(80.0);
                    let seekable = snap.duration_secs.map(|d| d > 0.1).unwrap_or(false);
                    let (bar_rect, bar_resp) = ui.allocate_exact_size(
                        vec2(bar_w, 16.0),
                        if seekable {
                            Sense::click_and_drag()
                        } else {
                            Sense::hover()
                        },
                    );
                    let bar_resp = if seekable {
                        bar_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                    } else {
                        bar_resp
                    };
                    let track_rect = Rect::from_min_max(
                        pos2(bar_rect.left(), bar_rect.center().y - 2.5),
                        pos2(bar_rect.right(), bar_rect.center().y + 2.5),
                    );
                    ui.painter().rect_filled(track_rect, 2.5, SURFACE3);

                    if let Some(dur) = snap.duration_secs.filter(|&d| d > 0.1) {
                        let frac = (snap.position_secs / dur).clamp(0.0, 1.0) as f32;
                        if frac > 0.002 {
                            let fill = Rect::from_min_max(
                                track_rect.min,
                                pos2(track_rect.left() + track_rect.width() * frac, track_rect.bottom()),
                            );
                            ui.painter().rect_filled(fill, 2.5, ACCENT);
                        }
                        let kx = track_rect.left() + track_rect.width() * frac;
                        ui.painter().circle_filled(
                            pos2(kx, track_rect.center().y),
                            if bar_resp.hovered() || bar_resp.dragged() { 6.5 } else { 5.0 },
                            IVORY,
                        );
                        if bar_resp.clicked() || bar_resp.drag_stopped() {
                            if let Some(pos) = bar_resp.interact_pointer_pos() {
                                let t = ((pos.x - track_rect.left()) / track_rect.width().max(1.0))
                                    .clamp(0.0, 1.0) as f64;
                                actions.push(AtmosPageAction::Seek(t * dur));
                            }
                        }
                    } else if snap.is_playing {
                        // Subtle live streaming pulse for raw streams / demo
                        let pulse = ((snap.position_secs * 0.25).fract()) as f32;
                        let seg_w = track_rect.width() * 0.22;
                        let x0 = track_rect.left() + pulse * (track_rect.width() - seg_w);
                        let fill = Rect::from_min_max(
                            pos2(x0, track_rect.top()),
                            pos2(x0 + seg_w, track_rect.bottom()),
                        );
                        ui.painter().rect_filled(fill, 2.5, alpha(ACCENT, 0.72));
                    }
                },
            );

            // Multi-track switcher dropdown (for MKV / MP4 with multiple audio streams)
            if let Some(ref p) = probe {
                if p.tracks.len() > 1 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cur_lbl = p
                            .tracks
                            .get(selected_track)
                            .map(|t| t.label())
                            .unwrap_or_else(|| "Track 1".into());
                        egui::ComboBox::from_id_salt("atmos-track-select")
                            .width(210.0)
                            .selected_text(cur_lbl)
                            .show_ui(ui, |ui| {
                                for (idx, t) in p.tracks.iter().enumerate() {
                                    if ui
                                        .selectable_label(idx == selected_track, t.label())
                                        .clicked()
                                        && idx != selected_track
                                    {
                                        actions.push(AtmosPageAction::SwitchTrack(idx));
                                    }
                                }
                            });
                    });
                }
            }
        });
    });

    ui.add_space(16.0);

    // MARK: - Two-Column Control Deck (Spatial Rendering + Offline Binaural Export)
    let gap = 16.0;
    let col_w = ((ui.available_width() - gap) * 0.5).max(260.0);

    ui.horizontal_top(|ui| {
        // Left Column: Spatial Rendering Controls
        ui.allocate_ui_with_layout(
            vec2(col_w, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                card(ui, Margin::same(20.0), |ui| {
                    section_heading(ui, "Spatial rendering");

                    let mut cfg = player.render_config().clone();
                    let mut cfg_changed = false;

                    // Studio-Grade 3D Spatial Engine Switcher
                    let mut eng = cfg.engine;
                    let opts: [(AtmosSpatialEngine, &str); 3] = [
                        (AtmosSpatialEngine::NeumannKu100, "Neumann KU100"),
                        (AtmosSpatialEngine::AtmosHrirPlusKu100, "Atmos HRIR"),
                        (AtmosSpatialEngine::CustomSofa, "Custom .sofa"),
                    ];
                    if segmented(ui, &mut eng, &opts, true) {
                        cfg.engine = eng;
                        cfg.use_measured_hrir = eng == AtmosSpatialEngine::AtmosHrirPlusKu100;
                        cfg_changed = true;
                        if eng == AtmosSpatialEngine::CustomSofa && cfg.sofa_path.is_empty() {
                            actions.push(AtmosPageAction::OpenSofaDialog);
                        }
                    }

                    ui.add_space(6.0);
                    match cfg.engine {
                        AtmosSpatialEngine::NeumannKu100 => {
                            ui.label(
                                RichText::new("Studio-measured anechoic Neumann KU100 (SADIE II) 3D HRIR across all 7.1.4 beds and moving objects.")
                                    .font(body(11.8))
                                    .color(SECONDARY),
                            );
                        }
                        AtmosSpatialEngine::AtmosHrirPlusKu100 => {
                            if !hrirs.is_empty() {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Horizontal bed HRIR").font(body(12.2)).color(SECONDARY));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        egui::ComboBox::from_id_salt("atmos-hrir-combo")
                                            .width(176.0)
                                            .selected_text(RichText::new(hrir_display_name).font(body(12.2)).color(IVORY))
                                            .show_ui(ui, |ui| {
                                                for entry in hrirs {
                                                    let p_str = entry.path.to_string_lossy().to_string();
                                                    if ui
                                                        .selectable_label(cfg.hrir_path == p_str, &entry.name)
                                                        .on_hover_text(&entry.description)
                                                        .clicked()
                                                    {
                                                        cfg.hrir_path = p_str;
                                                        cfg_changed = true;
                                                    }
                                                }
                                            });
                                    });
                                });
                            } else {
                                ui.label(
                                    RichText::new("No 14-channel HeSuVi .wav HRIR found; using Neumann KU100 3D HRIR.")
                                        .font(body(11.8))
                                        .color(SECONDARY),
                                );
                            }
                        }
                        AtmosSpatialEngine::CustomSofa => {
                            ui.horizontal(|ui| {
                                let sofa_lbl = if cfg.sofa_path.is_empty() {
                                    "No .sofa loaded (using KU100 fallback)".to_string()
                                } else {
                                    std::path::Path::new(&cfg.sofa_path)
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("Custom SOFA")
                                        .to_string()
                                };
                                ui.label(RichText::new(sofa_lbl).font(body(12.0)).color(SECONDARY));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if quiet_button(ui, "Load .sofa", ACCENT_BRIGHT).clicked() {
                                        actions.push(AtmosPageAction::OpenSofaDialog);
                                    }
                                });
                            });
                        }
                        AtmosSpatialEngine::Analytic3D => {
                            ui.label(
                                RichText::new("Zero-latency mathematical 3D spherical HRTF.")
                                    .font(body(11.8))
                                    .color(SECONDARY),
                            );
                        }
                    }
                    let _ = has_measured_hrir;

                    ui.add_space(14.0);

                    let mut height_pct = cfg.height_emphasis * 100.0;
                    let height_lbl = format!("{:.0}%", height_pct);
                    if sleek_slider(
                        ui,
                        "atmos-height",
                        &mut height_pct,
                        0.0..=150.0,
                        "Height emphasis",
                        height_lbl,
                        HEIGHT_TINT,
                        true,
                    ) {
                        cfg.height_emphasis = height_pct / 100.0;
                        cfg_changed = true;
                    }

                    ui.add_space(10.0);

                    let mut refl_pct = cfg.room_reflections * 100.0;
                    let refl_lbl = format!("{:.0}%", refl_pct);
                    if sleek_slider(
                        ui,
                        "atmos-refl",
                        &mut refl_pct,
                        0.0..=100.0,
                        "Room reflections",
                        refl_lbl,
                        ACCENT,
                        true,
                    ) {
                        cfg.room_reflections = refl_pct / 100.0;
                        cfg_changed = true;
                    }

                    ui.add_space(10.0);

                    let gain_lbl = format!("{:+.1} dB", cfg.output_gain_db);
                    if sleek_slider(
                        ui,
                        "atmos-gain",
                        &mut cfg.output_gain_db,
                        -12.0..=6.0,
                        "Output gain",
                        gain_lbl,
                        IVORY,
                        true,
                    ) {
                        cfg_changed = true;
                    }

                    ui.add_space(14.0);

                    if toggle_row(
                        ui,
                        "Apply device EQ & DSP",
                        "Chains your active device profile onto Atmos playback",
                        &mut cfg.apply_device_dsp,
                        ACCENT,
                    ) {
                        cfg_changed = true;
                    }

                    if cfg_changed {
                        actions.push(AtmosPageAction::UpdateRenderConfig(cfg));
                    }

                    // Demo Scene selector (shown right here whenever Demo mode is active)
                    if is_demo {
                        ui.add_space(16.0);
                        ui.label(RichText::new("Demo scene").font(medium(13.0)).color(SECONDARY));
                        ui.add_space(6.0);
                        let mut sc = demo_scene;
                        let scene_opts = [
                            (DemoScene::OverheadFlyby, "Flyby"),
                            (DemoScene::CeilingRain, "Rain"),
                            (DemoScene::OrbitalDome, "Dome"),
                            (DemoScene::SpeakerWalk714, "7.1.4"),
                        ];
                        if segmented(ui, &mut sc, &scene_opts, true) {
                            actions.push(AtmosPageAction::SetDemoScene(sc));
                        }
                    }
                });
            },
        );

        ui.add_space(gap);

        // Right Column: Offline Binaural Export
        ui.allocate_ui_with_layout(
            vec2(col_w, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                card(ui, Margin::same(20.0), |ui| {
                    section_heading(ui, "Offline binaural export");

                    let fmt_opts = [
                        (ExportFormat::Wav24, "24-bit WAV"),
                        (ExportFormat::Flac24, "24-bit FLAC"),
                        (ExportFormat::RemuxMkv, "Add to MKV"),
                    ];
                    segmented(ui, &mut ui_state.export_format, &fmt_opts, true);
                    ui.add_space(10.0);

                    let desc = match ui_state.export_format {
                        ExportFormat::Wav24 => {
                            "Pure-Rust lossless stereo WAV rendered with full 3D object binauralization."
                        }
                        ExportFormat::Flac24 => {
                            "Lossless 24-bit binaural stereo FLAC for music players and phones."
                        }
                        ExportFormat::RemuxMkv => {
                            "Keeps original video, audio, and subtitles untouched and adds a default Binaural Atmos headphone track."
                        }
                    };
                    ui.label(RichText::new(desc).font(body(12.3)).color(SECONDARY));

                    ui.add_space(14.0);

                    // Loaded source summary tile
                    Frame::none()
                        .fill(card_fill_nested())
                        .rounding(Rounding::same(16.0))
                        .inner_margin(Margin::symmetric(14.0, 12.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if let Some(ref p) = probe {
                                ui.label(
                                    RichText::new(&p.file_name).font(medium(13.2)).color(IVORY),
                                );
                                ui.add_space(2.0);
                                let track_lbl = p
                                    .tracks
                                    .get(selected_track)
                                    .map(|t| t.label())
                                    .unwrap_or_default();
                                ui.label(
                                    RichText::new(format!("{} container - {track_lbl}", p.container))
                                        .font(body(12.0))
                                        .color(SECONDARY),
                                );
                            } else {
                                ui.label(
                                    RichText::new("No media file loaded")
                                        .font(medium(13.2))
                                        .color(IVORY),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(
                                        "Drop an .mkv, .mp4, .m4a, .thd, .ec3, or .wav file anywhere in Tuner to decode and export.",
                                    )
                                    .font(body(12.0))
                                    .color(SECONDARY),
                                );
                            }
                        });

                    ui.add_space(14.0);

                    // Export Action / Progress Block
                    match export_status {
                        Some(ExportStatusView {
                            output_path,
                            progress,
                            done: None,
                        }) => {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&progress.stage).font(medium(12.8)).color(IVORY),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let spd = if progress.speed_x > 0.1 {
                                            format!("{:.1}x realtime", progress.speed_x)
                                        } else {
                                            "Working...".into()
                                        };
                                        ui.label(
                                            RichText::new(spd).font(body(12.0)).color(ACCENT_BRIGHT),
                                        );
                                    },
                                );
                            });
                            ui.add_space(6.0);
                            let (r, _) =
                                ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                            level_bar(ui.painter(), r, progress.fraction, ACCENT);
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{:.0}% - {}",
                                        progress.fraction * 100.0,
                                        fmt_time(progress.rendered_secs)
                                    ))
                                    .font(body(12.0))
                                    .color(SECONDARY),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if secondary_button(ui, "Cancel").clicked() {
                                            actions.push(AtmosPageAction::CancelExport);
                                        }
                                    },
                                );
                            });
                            let _ = output_path;
                        }
                        Some(ExportStatusView {
                            output_path,
                            progress,
                            done: Some(Ok(saved_path)),
                        }) => {
                            ui.label(
                                RichText::new(format!(
                                    "Saved binaural audio ({:.1}x realtime)",
                                    progress.speed_x.max(1.0)
                                ))
                                .font(medium(13.0))
                                .color(EMERALD),
                            );
                            ui.add_space(2.0);
                            let name = saved_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("output");
                            ui.label(RichText::new(name).font(body(12.0)).color(SECONDARY));
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if primary_button(ui, "Open folder").clicked() {
                                    actions.push(AtmosPageAction::RevealFile(saved_path));
                                }
                                if secondary_button(ui, "Export another").clicked() {
                                    actions.push(AtmosPageAction::ClearExport);
                                }
                            });
                            let _ = output_path;
                        }
                        Some(ExportStatusView {
                            done: Some(Err(err)),
                            ..
                        }) => {
                            ui.label(RichText::new(err).font(body(12.3)).color(CORAL));
                            ui.add_space(10.0);
                            if secondary_button(ui, "Dismiss").clicked() {
                                actions.push(AtmosPageAction::ClearExport);
                            }
                        }
                        None => {
                            ui.horizontal(|ui| {
                                let can_export = probe.is_some();
                                ui.add_enabled_ui(can_export, |ui| {
                                    if accent_button(
                                        ui,
                                        &format!("Export {}", ui_state.export_format.label()),
                                    )
                                    .clicked()
                                    {
                                        actions.push(AtmosPageAction::StartExport(
                                            ui_state.export_format,
                                        ));
                                    }
                                });
                                if !can_export {
                                    ui.add_space(6.0);
                                    if quiet_button(ui, "Open file", ACCENT_BRIGHT).clicked() {
                                        actions.push(AtmosPageAction::OpenFileDialog);
                                    }
                                }
                            });
                        }
                    }
                });
            },
        );
    });

    actions
}

// MARK: - Interactive 3D Perspective Atmos Listening Room Visualizer

fn paint_3d_atmos_room(
    ui: &mut Ui,
    ui_state: &mut AtmosUiState,
    snap: &AtmosSceneSnapshot,
    is_demo: bool,
) {
    let w = ui.available_width();
    let h = 334.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::Grab);

    if resp.dragged() {
        let delta = resp.drag_delta();
        ui_state.cam_yaw = (ui_state.cam_yaw + delta.x * 0.0085).clamp(-std::f32::consts::PI, std::f32::consts::PI);
        ui_state.cam_pitch = (ui_state.cam_pitch + delta.y * 0.0075).clamp(0.08, 1.28);
    }
    if resp.double_clicked() {
        ui_state.reset_camera();
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 20.0, Color32::from_rgb(0x0B, 0x0B, 0x0E));

    let center = pos2(rect.center().x, rect.center().y + 4.0);
    let scale = (rect.width().min(rect.height()) * 0.305).max(88.0);
    let yaw = ui_state.cam_yaw;
    let pitch = ui_state.cam_pitch;
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();

    // Perspective 3D room-cube projection:
    // Room cube: x in [-1, 1] (L..R), y in [-1, 1] (back..front), z in [-0.35, 1.0] (floor..ceiling)
    let project = |x: f32, y: f32, z: f32| -> (Pos2, f32) {
        // Center room vertically around z = 0.25
        let rz = z - 0.28;
        // Rotate around vertical Z axis by yaw
        let rx = x * cy - y * sy;
        let ry = x * sy + y * cy;
        // Tilt by pitch (looking down from above-rear)
        let vy = ry * sp + rz * cp;
        let vz = ry * cp - rz * sp; // depth away from viewer (positive = deeper into screen)
        let cam_dist = 4.3_f32;
        let persp = cam_dist / (cam_dist + vz * 0.92).max(1.4);
        let sx = center.x + rx * scale * 1.18 * persp;
        let sy_pos = center.y - vy * scale * 1.12 * persp;
        (pos2(sx, sy_pos), persp)
    };

    let floor_z = -0.32_f32;
    let ceil_z = 1.0_f32;

    // 1. Subtle floor plane grid & room wireframe
    let floor_corners = [
        project(-1.0, 1.0, floor_z).0,
        project(1.0, 1.0, floor_z).0,
        project(1.0, -1.0, floor_z).0,
        project(-1.0, -1.0, floor_z).0,
    ];
    let ceil_corners = [
        project(-1.0, 1.0, ceil_z).0,
        project(1.0, 1.0, ceil_z).0,
        project(1.0, -1.0, ceil_z).0,
        project(-1.0, -1.0, ceil_z).0,
    ];

    // Floor subtle fill
    painter.add(Shape::convex_polygon(
        floor_corners.to_vec(),
        alpha(SURFACE2, 0.32),
        Stroke::NONE,
    ));

    // Floor grid lines
    let grid_stroke = Stroke::new(1.0_f32, alpha(SURFACE4, 0.32));
    for k in -1..=1 {
        let f = k as f32 * 0.5;
        painter.line_segment([project(f, -1.0, floor_z).0, project(f, 1.0, floor_z).0], grid_stroke);
        painter.line_segment([project(-1.0, f, floor_z).0, project(1.0, f, floor_z).0], grid_stroke);
    }

    // Floor & ceiling outer perimeter + 4 vertical corner struts
    let floor_edge = Stroke::new(1.1_f32, alpha(SURFACE4, 0.62));
    let ceil_edge = Stroke::new(1.0_f32, alpha(HEIGHT_TINT, 0.26));
    let pillar_edge = Stroke::new(1.0_f32, alpha(SURFACE4, 0.30));
    for i in 0..4 {
        let j = (i + 1) % 4;
        painter.line_segment([floor_corners[i], floor_corners[j]], floor_edge);
        painter.line_segment([ceil_corners[i], ceil_corners[j]], ceil_edge);
        painter.line_segment([floor_corners[i], ceil_corners[i]], pillar_edge);
    }

    // Subtle ceiling height crosshair
    let ceil_cross = Stroke::new(0.8_f32, alpha(HEIGHT_TINT, 0.14));
    painter.line_segment([project(-1.0, 0.0, ceil_z).0, project(1.0, 0.0, ceil_z).0], ceil_cross);
    painter.line_segment([project(0.0, -1.0, ceil_z).0, project(0.0, 1.0, ceil_z).0], ceil_cross);

    // Front screen indicator bar on front wall (y = +1.0)
    let scr_l = project(-0.60, 1.0, 0.24).0;
    let scr_r = project(0.60, 1.0, 0.24).0;
    painter.line_segment([scr_l, scr_r], Stroke::new(2.5_f32, alpha(ACCENT, 0.52)));
    let scr_mid = project(0.0, 1.04, 1.03).0;
    text_at(
        ui,
        &painter,
        scr_mid,
        Align2::CENTER_BOTTOM,
        "Front",
        body(10.5),
        alpha(SECONDARY, 0.78),
        60.0,
    );

    // Ear-level listener acoustic ring (z = 0.0)
    let ring_pts: Vec<Pos2> = (0..=40)
        .map(|i| {
            let a = (i as f32 / 40.0) * std::f32::consts::TAU;
            project(a.cos() * 0.56, a.sin() * 0.56, 0.0).0
        })
        .collect();
    painter.add(Shape::line(ring_pts, Stroke::new(1.0_f32, alpha(ACCENT, 0.18))));

    // 2. Listener head silhouette at origin (0, 0, 0)
    let (head_pos, head_p) = project(0.0, 0.0, 0.0);
    let (head_floor, _) = project(0.0, 0.0, floor_z);
    painter.line_segment([head_floor, head_pos], Stroke::new(1.0_f32, alpha(SURFACE4, 0.45)));
    painter.circle_filled(head_floor, 5.5 * head_p, alpha(SURFACE3, 0.6));
    painter.circle_filled(head_pos, 10.5 * head_p, SURFACE3);
    painter.circle_stroke(head_pos, 10.5 * head_p, Stroke::new(1.4_f32, alpha(IVORY, 0.7)));
    // Nose/facing chevron pointing toward Front (+y)
    let (nose_pos, _) = project(0.0, 0.17, 0.0);
    painter.line_segment([head_pos, nose_pos], Stroke::new(1.8_f32, alpha(ACCENT_BRIGHT, 0.85)));

    // 3. Render all 12 canonical 7.1.4 bed speakers with energy-reactive glow!
    for i in 0..BED_COUNT_7_1_4 {
        let [bx, by, bz] = BED_POSITIONS_7_1_4[i];
        let level = snap.bed_levels[i].clamp(0.0, 1.0);
        let is_height = i >= 8;
        let is_lfe = i == 3;
        let base_col = if is_height {
            HEIGHT_TINT
        } else if is_lfe {
            AMBER
        } else {
            ACCENT
        };

        let (p, persp) = project(bx, by, bz);
        if is_height {
            let (p_ceil, _) = project(bx, by, ceil_z);
            painter.line_segment([p, p_ceil], Stroke::new(1.0_f32, alpha(HEIGHT_TINT, 0.32)));
        }

        if level > 0.04 {
            painter.circle_filled(p, (8.0 + level * 15.0) * persp, alpha(base_col, 0.14 + level * 0.24));
        }
        let dot_r = (3.6 + level * 2.8) * persp;
        painter.circle_filled(
            p,
            dot_r,
            mix(SURFACE4, base_col, (0.35 + level * 0.65).clamp(0.0, 1.0)),
        );
        text_at(
            ui,
            &painter,
            pos2(p.x, p.y - dot_r - 3.0),
            Align2::CENTER_BOTTOM,
            BED_LABELS_7_1_4[i],
            body(10.0),
            if level > 0.15 { IVORY } else { TERTIARY },
            34.0,
        );
    }

    // 4. Render all live 3D Dolby Atmos Dynamic Objects (depth-sorted back to front!)
    let mut draw_objs: Vec<(f32, usize)> = snap
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.active)
        .map(|(idx, o)| {
            let (_, p) = project(o.x, o.y, o.z);
            (p, idx)
        })
        .collect();
    // Smaller perspective scale = farther from camera -> draw first
    draw_objs.sort_by(|a, b| a.0.total_cmp(&b.0));

    for (_, idx) in draw_objs {
        let obj = snap.objects[idx];
        let elev_t = obj.z.clamp(0.0, 1.0);
        let obj_col = mix(ACCENT_BRIGHT, HEIGHT_TINT, elev_t);

        // Motion trail
        if let Some(trail) = ui_state.trails.get(&obj.id) {
            if trail.len() >= 2 {
                for w_idx in 0..(trail.len() - 1) {
                    let a = trail[w_idx];
                    let b = trail[w_idx + 1];
                    let fade = (w_idx as f32 + 1.0) / trail.len() as f32;
                    let pa = project(a[0], a[1], a[2]).0;
                    let pb = project(b[0], b[1], b[2]).0;
                    painter.line_segment(
                        [pa, pb],
                        Stroke::new(1.6_f32 * fade, alpha(obj_col, fade * 0.45)),
                    );
                }
            }
        }

        // Floor shadow + vertical altitude stem (makes 3D elevation crystal clear!)
        let (pos, persp) = project(obj.x, obj.y, obj.z);
        let (shadow_pos, spersp) = project(obj.x, obj.y, floor_z);
        painter.circle_filled(shadow_pos, 4.2 * spersp, alpha(obj_col, 0.24));
        painter.line_segment(
            [shadow_pos, pos],
            Stroke::new(1.15_f32, alpha(obj_col, 0.35 + elev_t * 0.25)),
        );

        // Luminous object halo + crisp solid core
        let energy = obj.level.clamp(0.15, 1.0);
        let halo_r = (11.0 + energy * 14.0 + obj.size * 10.0) * persp;
        let core_r = (5.2 + energy * 3.4) * persp;
        painter.circle_filled(pos, halo_r, alpha(obj_col, 0.14 + energy * 0.18));
        painter.circle_filled(pos, core_r, obj_col);
        painter.circle_filled(pos, core_r * 0.45, IVORY);
    }

    // 5. Clean Top-Left Codec & Spatial Status Pill
    let active_obj_count = snap.objects.iter().filter(|o| o.active).count();
    let badge_text = if active_obj_count > 0 {
        format!(
            "{}  -  {} live 3D {}",
            snap.info.codec.display_name(),
            active_obj_count,
            if active_obj_count == 1 { "object" } else { "objects" }
        )
    } else if snap.is_playing {
        format!(
            "{}  -  {} ch spatial bed",
            snap.info.codec.display_name(),
            snap.info.total_channels.max(2)
        )
    } else {
        "Drop a Dolby Atmos file here or start 3D Demo".into()
    };
    let g_badge = galley(ui, &badge_text, medium(12.2), IVORY, rect.width() - 180.0);
    let pill_w = g_badge.size().x + 34.0;
    let pill_rect = Rect::from_min_size(pos2(rect.left() + 14.0, rect.top() + 14.0), vec2(pill_w, 28.0));
    painter.rect_filled(pill_rect, 14.0, alpha(SURFACE1, 0.86));
    let dot_col = if snap.is_playing {
        if active_obj_count > 0 { HEIGHT_TINT } else { EMERALD }
    } else {
        TERTIARY
    };
    painter.circle_filled(pos2(pill_rect.left() + 13.0, pill_rect.center().y), 3.5, dot_col);
    painter.galley(
        pos2(pill_rect.left() + 24.0, pill_rect.center().y - g_badge.size().y * 0.5),
        g_badge,
        IVORY,
    );

    // 6. Quiet Top-Right Orbit Hint / Reset Camera Control
    let hint_text = if ui_state.is_default_camera() {
        "Drag to orbit 3D room"
    } else {
        "Reset 3D view"
    };
    let g_hint = galley(ui, hint_text, body(11.5), SECONDARY, 150.0);
    let hint_rect = Rect::from_min_size(
        pos2(rect.right() - g_hint.size().x - 32.0, rect.top() + 14.0),
        vec2(g_hint.size().x + 18.0, 26.0),
    );
    if !ui_state.is_default_camera() {
        let hresp = ui
            .interact(hint_rect, ui.make_persistent_id("atmos-cam-reset"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        painter.rect_filled(
            hint_rect,
            13.0,
            if hresp.hovered() { SURFACE3 } else { alpha(SURFACE1, 0.82) },
        );
        if hresp.clicked() {
            ui_state.reset_camera();
        }
    }
    painter.galley(
        pos2(
            hint_rect.center().x - g_hint.size().x * 0.5,
            hint_rect.center().y - g_hint.size().y * 0.5,
        ),
        g_hint,
        if ui_state.is_default_camera() { TERTIARY } else { IVORY },
    );

    // Subtle legend in bottom-left when active
    if snap.is_playing || is_demo {
        let ly = rect.bottom() - 16.0;
        let lx = rect.left() + 16.0;
        painter.circle_filled(pos2(lx, ly), 3.5, ACCENT);
        text_at(ui, &painter, pos2(lx + 8.0, ly), Align2::LEFT_CENTER, "Ear level", body(11.0), TERTIARY, 70.0);
        painter.circle_filled(pos2(lx + 72.0, ly), 3.5, HEIGHT_TINT);
        text_at(ui, &painter, pos2(lx + 80.0, ly), Align2::LEFT_CENTER, "Ceiling height", body(11.0), TERTIARY, 95.0);
    }
}

fn fmt_time(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
