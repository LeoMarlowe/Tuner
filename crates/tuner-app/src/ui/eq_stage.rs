//! Hero Acoustic Stage: Interactive 10-band Frequency-Response Spline Curve + Live 32-band FFT
//! Spectrum Analyzer + Aligned Graphic EQ Faders + 3D Virtual Soundstage Radar View.

use crate::theme::*;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, Margin, Rect, RichText, Sense, Shape,
    Stroke, Ui,
};
use tuner_core::dsp::combined_response_db;
use tuner_core::dsp::spectrum::SPECTRUM_BANDS;
use tuner_core::ipc::ApoTelemetryPod;
use tuner_core::profile::{AudioProfile, ProfileSlot};
use tuner_core::{GRAPHIC_EQ_FREQS, GRAPHIC_EQ_LABELS};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StageView {
    Equalizer,
    Soundstage,
}

const MIN_FREQ: f32 = 22.0;
const MAX_FREQ: f32 = 21000.0;
const MIN_DB: f32 = -13.5;
const MAX_DB: f32 = 13.5;

fn freq_to_x(freq: f32, rect: Rect) -> f32 {
    let t = (freq.ln() - MIN_FREQ.ln()) / (MAX_FREQ.ln() - MIN_FREQ.ln());
    rect.left() + t.clamp(0.0, 1.0) * rect.width()
}

fn db_to_y(db: f32, rect: Rect) -> f32 {
    let t = (db - MIN_DB) / (MAX_DB - MIN_DB);
    rect.bottom() - t.clamp(0.0, 1.0) * rect.height()
}

fn y_to_db(y: f32, rect: Rect) -> f32 {
    let t = (rect.bottom() - y) / rect.height().max(1.0);
    (MIN_DB + t * (MAX_DB - MIN_DB)).clamp(-12.0, 12.0)
}

pub struct StageOutput {
    pub changed: bool,
    pub toggle_audition: bool,
    pub reset_eq: bool,
}

/// Renders the centerpiece Hero Acoustic Stage card.
pub fn show_acoustic_stage(
    ui: &mut Ui,
    slot: ProfileSlot,
    profile: &mut AudioProfile,
    device_parametric: Option<&[tuner_core::profile::ParametricBand]>,
    endpoint_volume: f32,
    device_enabled: bool,
    telemetry: &ApoTelemetryPod,
    stage_view: &mut StageView,
    audition_playing: bool,
    orbit_angle: f32,
) -> StageOutput {
    let mut out = StageOutput {
        changed: false,
        toggle_audition: false,
        reset_eq: false,
    };

    let perf_locked = slot == ProfileSlot::Game && profile.performance_mode;
    let eq_editable = device_enabled && !perf_locked;
    let sr = if telemetry.sample_rate >= 8000 {
        telemetry.sample_rate as f32
    } else {
        48000.0
    };

    card(ui, Margin::symmetric(26.0, 22.0), |ui| {
        // Stage header row
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(slot.title()).font(display(19.0)).color(IVORY));
                    if perf_locked {
                        ui.add_space(8.0);
                        let (pill, _) = ui.allocate_exact_size(vec2(124.0, 22.0), Sense::hover());
                        ui.painter().rect_filled(pill, 11.0, alpha(AMBER, 0.16));
                        text_at(
                            ui,
                            ui.painter(),
                            pill.center(),
                            Align2::CENTER_CENTER,
                            "Performance mode",
                            medium(11.5),
                            AMBER,
                            116.0,
                        );
                    }
                    if profile.small_speaker_boost {
                        ui.add_space(6.0);
                        let (pill, _) = ui.allocate_exact_size(vec2(132.0, 22.0), Sense::hover());
                        ui.painter().rect_filled(pill, 11.0, alpha(EMERALD, 0.16));
                        text_at(
                            ui,
                            ui.painter(),
                            pill.center(),
                            Align2::CENTER_CENTER,
                            "Small speaker boost",
                            medium(11.5),
                            EMERALD,
                            124.0,
                        );
                    }
                    if telemetry.using_measured_hrir != 0 && profile.surround_virtualizer {
                        ui.add_space(6.0);
                        let (pill, _) = ui.allocate_exact_size(vec2(88.0, 22.0), Sense::hover());
                        ui.painter().rect_filled(pill, 11.0, alpha(ACCENT, 0.16));
                        text_at(
                            ui,
                            ui.painter(),
                            pill.center(),
                            Align2::CENTER_CENTER,
                            "HRIR active",
                            medium(11.5),
                            ACCENT_BRIGHT,
                            80.0,
                        );
                    }
                });
                ui.label(RichText::new(slot.subtitle()).font(body(13.0)).color(SECONDARY));
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Quick view switch: Equalizer vs 3D Soundstage
                ui.allocate_ui_with_layout(
                    vec2(210.0, 34.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        segmented(
                            ui,
                            stage_view,
                            &[
                                (StageView::Equalizer, "Curve & EQ"),
                                (StageView::Soundstage, "Soundstage"),
                            ],
                            true,
                        );
                    },
                );
                ui.add_space(8.0);
                // Built-in quick acoustic audition button
                let aud_label = if audition_playing { "Stop test" } else { "Test sound" };
                let aud_btn = if audition_playing {
                    accent_button(ui, aud_label)
                } else {
                    secondary_button(ui, aud_label)
                };
                if aud_btn.clicked() {
                    out.toggle_audition = true;
                }
                if eq_editable && *stage_view == StageView::Equalizer {
                    ui.add_space(4.0);
                    if quiet_button(ui, "Flat", SECONDARY).clicked() {
                        profile.graphic_bands = [0.0; 10];
                        out.changed = true;
                        out.reset_eq = true;
                    }
                }
            });
        });

        ui.add_space(16.0);

        match *stage_view {
            StageView::Equalizer => {
                if paint_eq_canvas(ui, slot, profile, device_parametric, endpoint_volume, device_enabled, eq_editable, telemetry, sr) {
                    out.changed = true;
                }
                ui.add_space(16.0);
                if paint_fader_bank(ui, profile, eq_editable, perf_locked) {
                    out.changed = true;
                }
            }
            StageView::Soundstage => {
                paint_soundstage_radar(
                    ui,
                    slot,
                    profile,
                    device_enabled,
                    telemetry,
                    audition_playing,
                    orbit_angle,
                );
            }
        }
    });

    out
}

fn paint_eq_canvas(
    ui: &mut Ui,
    slot: ProfileSlot,
    profile: &mut AudioProfile,
    device_parametric: Option<&[tuner_core::profile::ParametricBand]>,
    endpoint_volume: f32,
    device_enabled: bool,
    eq_editable: bool,
    telemetry: &ApoTelemetryPod,
    sr: f32,
) -> bool {
    let mut changed = false;
    let width = ui.available_width();
    let height = 204.0;
    let (outer, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter();

    // Recessed acoustic analyzer well (darker fill, generous radius, zero heavy border)
    painter.rect_filled(outer, 18.0, Color32::from_rgb(0x09, 0x09, 0x0B));
    let plot = outer.shrink2(vec2(38.0, 18.0));

    // Horizontal dB gridlines (-12, -6, 0, +6, +12)
    for db in [-12.0_f32, -6.0, 0.0, 6.0, 12.0] {
        let y = db_to_y(db, plot);
        let is_zero = db == 0.0;
        let line_color = if is_zero {
            Color32::from_white_alpha(26)
        } else {
            Color32::from_white_alpha(10)
        };
        painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0_f32, line_color));
        let lbl = if db > 0.0 {
            format!("+{}", db as i32)
        } else {
            format!("{}", db as i32)
        };
        text_at(
            ui,
            painter,
            pos2(plot.left() - 8.0, y),
            Align2::RIGHT_CENTER,
            lbl,
            body(10.5),
            TERTIARY,
            30.0,
        );
    }

    // Subtle vertical octave reference marks
    for &freq in &GRAPHIC_EQ_FREQS {
        let x = freq_to_x(freq, plot);
        painter.line_segment(
            [pos2(x, plot.top()), pos2(x, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_white_alpha(8)),
        );
    }

    // Live 32-band FFT Audio Spectrum glowing softly behind the curve
    let bar_slot_w = plot.width() / SPECTRUM_BANDS as f32;
    let bar_w = (bar_slot_w * 0.62).max(2.0);
    for (i, &mag) in telemetry.spectrum.iter().enumerate() {
        let m = mag.clamp(0.0, 1.0);
        if m < 0.015 {
            continue;
        }
        let h = m * plot.height() * 0.88;
        let x0 = plot.left() + i as f32 * bar_slot_w + (bar_slot_w - bar_w) * 0.5;
        let bar_rect = Rect::from_min_max(pos2(x0, plot.bottom() - h), pos2(x0 + bar_w, plot.bottom()));
        let col = if device_enabled {
            alpha(ACCENT, 0.10 + m * 0.22)
        } else {
            alpha(SECONDARY, 0.08 + m * 0.12)
        };
        painter.rect_filled(bar_rect, bar_w * 0.5, col);
    }

    // Compute both total DSP response (Graphic + Intelligent EQ + Dialogue + Parametric)
    // and pure Graphic EQ curve so draggable nodes always sit locked onto their own spline!
    let samples = 128usize;
    let mut total_pts = Vec::with_capacity(samples);
    let mut graphic_pts = Vec::with_capacity(samples);
    let zero_y = db_to_y(0.0, plot);

    let mut graphic_only_profile = profile.clone();
    graphic_only_profile.intelligent_eq = tuner_core::profile::IntelligentEqMode::Off;
    graphic_only_profile.dialogue_enhancer = false;
    graphic_only_profile.bass_boost_db = 0.0;
    graphic_only_profile.parametric_enabled = false;
    graphic_only_profile.small_speaker_boost = false;
    graphic_only_profile.loudness_compensation = false;
    let g_slot = ProfileSlot::Custom1;

    for i in 0..samples {
        let t = i as f32 / (samples - 1) as f32;
        let freq = (MIN_FREQ.ln() + t * (MAX_FREQ.ln() - MIN_FREQ.ln())).exp();
        let x = plot.left() + t * plot.width();
        let total_db = if device_enabled {
            combined_response_db(slot, profile, device_parametric, endpoint_volume, freq, sr)
                .clamp(MIN_DB, MAX_DB)
        } else {
            0.0
        };
        let graphic_db = if device_enabled && eq_editable {
            combined_response_db(g_slot, &graphic_only_profile, None, 1.0, freq, sr)
                .clamp(MIN_DB, MAX_DB)
        } else {
            total_db
        };
        total_pts.push(pos2(x, db_to_y(total_db, plot)));
        graphic_pts.push(pos2(x, db_to_y(graphic_db, plot)));
    }

    let accent_line = if !device_enabled {
        TERTIARY
    } else if slot == ProfileSlot::Game && profile.performance_mode {
        AMBER
    } else {
        ACCENT_BRIGHT
    };

    // Soft translucent ribbon under the total combined acoustic response
    let fill_col = alpha(accent_line, if device_enabled { 0.12 } else { 0.05 });
    for pair in total_pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let quad = vec![a, b, pos2(b.x, zero_y), pos2(a.x, zero_y)];
        painter.add(Shape::convex_polygon(quad, fill_col, Stroke::NONE));
    }

    // Secondary soft contour for total combined DSP response (shows Intelligent EQ + Dialogue lift)
    if device_enabled {
        painter.add(Shape::line(total_pts.clone(), Stroke::new(4.5_f32, alpha(accent_line, 0.14))));
        painter.add(Shape::line(total_pts, Stroke::new(1.4_f32, alpha(accent_line, 0.52))));
    }
    // Primary crisp foreground spline passing directly through all 10 interactive EQ nodes
    painter.add(Shape::line(graphic_pts, Stroke::new(2.2_f32, accent_line)));

    // 10 Interactive Draggable Nodes on the curve
    for i in 0..10 {
        let freq = GRAPHIC_EQ_FREQS[i];
        let x = freq_to_x(freq, plot);
        let y = db_to_y(
            if eq_editable {
                profile.graphic_bands[i]
            } else {
                combined_response_db(slot, profile, None, endpoint_volume, freq, sr).clamp(-12.0, 12.0)
            },
            plot,
        );
        let hit = Rect::from_center_size(pos2(x, y), vec2(26.0, 26.0));
        let resp = ui.interact(
            hit,
            ui.make_persistent_id(("eq-node", i)),
            if eq_editable { Sense::click_and_drag() } else { Sense::hover() },
        );
        let resp = if eq_editable {
            resp.on_hover_cursor(egui::CursorIcon::ResizeVertical)
        } else {
            resp
        };

        if eq_editable {
            if resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let next = (y_to_db(p.y, plot) * 2.0).round() * 0.5;
                    if (next - profile.graphic_bands[i]).abs() > 0.01 {
                        profile.graphic_bands[i] = next;
                        profile.graphic_eq_enabled = true;
                        changed = true;
                    }
                }
            }
            if resp.double_clicked() {
                profile.graphic_bands[i] = 0.0;
                changed = true;
            }
            if resp.hovered() {
                let scroll = ui.input(|inp| inp.raw_scroll_delta.y);
                if scroll.abs() > 0.5 {
                    let step = if scroll > 0.0 { 0.5 } else { -0.5 };
                    profile.graphic_bands[i] = (profile.graphic_bands[i] + step).clamp(-12.0, 12.0);
                    profile.graphic_eq_enabled = true;
                    changed = true;
                }
            }
        }

        let hot = resp.hovered() || resp.dragged();
        let r = if hot && eq_editable { 6.5 } else { 4.8 };
        if hot && eq_editable {
            painter.circle_filled(pos2(x, y), 12.0, alpha(accent_line, 0.18));
            let readout = format!(
                "{} Hz  {:+.1} dB",
                GRAPHIC_EQ_LABELS[i], profile.graphic_bands[i]
            );
            let pill_y = (y - 22.0).max(plot.top() + 8.0);
            let pill = Rect::from_center_size(pos2(x.clamp(plot.left() + 48.0, plot.right() - 48.0), pill_y), vec2(104.0, 22.0));
            painter.rect_filled(pill, 11.0, SURFACE3);
            text_at(ui, painter, pill.center(), Align2::CENTER_CENTER, readout, medium(11.0), IVORY, 98.0);
        }
        painter.circle_filled(pos2(x, y), r, if eq_editable { IVORY } else { alpha(accent_line, 0.7) });
        painter.circle_filled(pos2(x, y), r * 0.45, Color32::from_rgb(0x09, 0x09, 0x0B));
    }

    changed
}

fn paint_fader_bank(
    ui: &mut Ui,
    profile: &mut AudioProfile,
    editable: bool,
    perf_locked: bool,
) -> bool {
    let mut changed = false;
    let width = ui.available_width();
    let fader_h = 112.0;
    let total_h = fader_h + 44.0;
    let (area, _) = ui.allocate_exact_size(vec2(width, total_h), Sense::hover());

    let col_w = width / 10.0;
    let painter = ui.painter();

    for i in 0..10 {
        let cx = area.left() + (i as f32 + 0.5) * col_w;
        let val = profile.graphic_bands[i];

        // Top dB value label
        let val_str = if val.abs() < 0.05 {
            "0.0".to_string()
        } else {
            format!("{:+.1}", val)
        };
        text_at(
            ui,
            painter,
            pos2(cx, area.top() + 8.0),
            Align2::CENTER_CENTER,
            val_str,
            medium(11.5),
            if !editable {
                TERTIARY
            } else if val.abs() >= 0.05 {
                IVORY
            } else {
                SECONDARY
            },
            col_w - 2.0,
        );

        let track_top = area.top() + 22.0;
        let track_bottom = track_top + fader_h;
        let hit = Rect::from_min_max(
            pos2(cx - (col_w * 0.42).min(24.0), track_top - 4.0),
            pos2(cx + (col_w * 0.42).min(24.0), track_bottom + 4.0),
        );
        let resp = ui.interact(
            hit,
            ui.make_persistent_id(("eq-fader", i)),
            if editable { Sense::click_and_drag() } else { Sense::hover() },
        );
        let resp = if editable {
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            resp
        };

        if editable {
            if resp.dragged() || resp.clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let norm = ((track_bottom - p.y) / fader_h).clamp(0.0, 1.0);
                    let db = ((-12.0 + norm * 24.0) * 2.0).round() * 0.5;
                    if (db - profile.graphic_bands[i]).abs() > 0.01 {
                        profile.graphic_bands[i] = db;
                        profile.graphic_eq_enabled = true;
                        changed = true;
                    }
                }
            }
            if resp.double_clicked() {
                profile.graphic_bands[i] = 0.0;
                changed = true;
            }
            if resp.hovered() {
                let scroll = ui.input(|inp| inp.raw_scroll_delta.y);
                if scroll.abs() > 0.5 {
                    let step = if scroll > 0.0 { 0.5 } else { -0.5 };
                    profile.graphic_bands[i] = (profile.graphic_bands[i] + step).clamp(-12.0, 12.0);
                    profile.graphic_eq_enabled = true;
                    changed = true;
                }
            }
        }

        // Fader groove
        let groove = Rect::from_min_max(pos2(cx - 2.2, track_top), pos2(cx + 2.2, track_bottom));
        painter.rect_filled(groove, 2.2, SURFACE3);

        let mid_y = (track_top + track_bottom) * 0.5;
        let norm = ((profile.graphic_bands[i] + 12.0) / 24.0).clamp(0.0, 1.0);
        let knob_y = track_bottom - norm * fader_h;

        // Active fill bar from 0 dB center to knob
        if (knob_y - mid_y).abs() > 1.0 {
            let fill = Rect::from_min_max(
                pos2(cx - 2.2, knob_y.min(mid_y)),
                pos2(cx + 2.2, knob_y.max(mid_y)),
            );
            painter.rect_filled(fill, 2.2, if editable { ACCENT } else { SURFACE4 });
        }

        // Zero center tick
        painter.line_segment(
            [pos2(cx - 6.0, mid_y), pos2(cx + 6.0, mid_y)],
            Stroke::new(1.0_f32, Color32::from_white_alpha(20)),
        );

        // Knob
        let hot = resp.hovered() || resp.dragged();
        let r = if hot && editable { 7.5 } else { 6.2 };
        painter.circle_filled(
            pos2(cx, knob_y),
            r,
            if editable { IVORY } else { TERTIARY },
        );

        // Bottom frequency label
        text_at(
            ui,
            painter,
            pos2(cx, track_bottom + 14.0),
            Align2::CENTER_CENTER,
            GRAPHIC_EQ_LABELS[i],
            body(12.0),
            if hot && editable { IVORY } else { SECONDARY },
            col_w,
        );
    }

    if perf_locked {
        ui.add_space(4.0);
        ui.label(
            RichText::new("Performance mode optimizes positional accuracy and locks manual graphic EQ. Turn off Performance mode below to sculpt individual bands.")
                .font(body(12.5))
                .color(SECONDARY),
        );
    }
    changed
}

/// Interactive Overhead 7.1 Virtual Soundstage Dome Visualizer.
fn paint_soundstage_radar(
    ui: &mut Ui,
    slot: ProfileSlot,
    profile: &AudioProfile,
    device_enabled: bool,
    telemetry: &ApoTelemetryPod,
    audition_playing: bool,
    orbit_angle: f32,
) {
    let width = ui.available_width();
    let height = 340.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, 18.0, Color32::from_rgb(0x09, 0x09, 0x0B));
    let center = rect.center();
    let max_r = (rect.height() * 0.43).min(rect.width() * 0.34);

    let active = device_enabled && profile.surround_virtualizer;
    let perf = slot == ProfileSlot::Game && profile.performance_mode;
    let room = if perf { 0.08 } else { profile.surround_room_size };
    let intensity = if active { profile.surround_intensity } else { 0.0 };
    let energy = ((telemetry.rms_l + telemetry.rms_r) * 1.6).clamp(0.0, 1.0);

    // Acoustic room reflection boundary rings
    let room_r = max_r * (0.62 + room * 0.38);
    for (scale, a) in [(0.35_f32, 0.06_f32), (0.68, 0.08), (1.0, 0.11)] {
        painter.circle_stroke(
            center,
            max_r * scale,
            Stroke::new(1.0_f32, Color32::from_white_alpha((a * 255.0) as u8)),
        );
    }

    // Luminous acoustic field dome
    if active {
        let field_col = if perf { AMBER } else { ACCENT };
        painter.circle_filled(
            center,
            room_r * (0.94 + energy * 0.08),
            alpha(field_col, 0.06 + intensity * 0.08 + energy * 0.08),
        );
        painter.circle_stroke(
            center,
            room_r,
            Stroke::new(1.6_f32, alpha(field_col, 0.40 + energy * 0.35)),
        );
    }

    // 7.1 Virtual Speaker Positions around the listener
    let speakers: [(&str, f32); 7] = [
        ("C", 0.0),
        ("FL", -30.0),
        ("FR", 30.0),
        ("SL", -90.0),
        ("SR", 90.0),
        ("RL", -135.0),
        ("RR", 135.0),
    ];

    let spk_radius = max_r * 0.80;
    for (label, deg) in speakers {
        let rad = (deg - 90.0).to_radians();
        let pos = pos2(center.x + spk_radius * rad.cos(), center.y + spk_radius * rad.sin());
        let spk_col = if active {
            if perf { AMBER } else { ACCENT_BRIGHT }
        } else {
            TERTIARY
        };
        if active {
            painter.line_segment([center, pos], Stroke::new(1.0_f32, alpha(spk_col, 0.16)));
            painter.circle_filled(pos, 15.0 + energy * 5.0, alpha(spk_col, 0.14));
        }
        painter.circle_filled(pos, 11.0, SURFACE2);
        painter.circle_stroke(pos, 11.0, Stroke::new(1.4_f32, spk_col));
        text_at(ui, painter, pos, Align2::CENTER_CENTER, label, semibold(9.5), if active { IVORY } else { TERTIARY }, 24.0);
    }

    // Orbiting 3D Audition Beacon when audition playback is active
    if audition_playing {
        let rad = orbit_angle - std::f32::consts::FRAC_PI_2;
        let bx = center.x + (spk_radius * 0.85) * rad.cos();
        let by = center.y + (spk_radius * 0.85) * rad.sin();
        let beacon = pos2(bx, by);
        painter.circle_filled(beacon, 16.0, alpha(EMERALD, 0.22));
        painter.circle_filled(beacon, 6.0, EMERALD);
    }

    // Central Listener Head Silhouette
    painter.circle_filled(center, 18.0, SURFACE2);
    painter.circle_stroke(center, 18.0, Stroke::new(1.6_f32, IVORY));
    // Nose indicator pointing forward (top)
    painter.add(Shape::convex_polygon(
        vec![
            pos2(center.x, center.y - 24.0),
            pos2(center.x - 5.0, center.y - 16.0),
            pos2(center.x + 5.0, center.y - 16.0),
        ],
        IVORY,
        Stroke::NONE,
    ));
    // Headphone earcups on left/right
    painter.rect_filled(Rect::from_center_size(pos2(center.x - 19.0, center.y), vec2(5.0, 14.0)), 2.5, ACCENT);
    painter.rect_filled(Rect::from_center_size(pos2(center.x + 19.0, center.y), vec2(5.0, 14.0)), 2.5, ACCENT);

    // Status captions in corners of stage
    let mode_text = if !device_enabled {
        "Bypassed"
    } else if !profile.surround_virtualizer {
        "Direct stereo"
    } else if telemetry.using_measured_hrir != 0 {
        "14-channel measured HRIR convolution"
    } else if perf {
        "Performance HRTF · tight positional field"
    } else {
        "Binaural HRTF · 7.1 virtual acoustic room"
    };
    text_at(
        ui,
        painter,
        pos2(rect.left() + 18.0, rect.bottom() - 16.0),
        Align2::LEFT_BOTTOM,
        mode_text,
        medium(12.5),
        SECONDARY,
        rect.width() - 36.0,
    );
    let fmt_text = if telemetry.sample_rate > 0 {
        format!(
            "{:.1} kHz · {} ch",
            telemetry.sample_rate as f32 / 1000.0,
            telemetry.channels
        )
    } else {
        "48.0 kHz · Ready".to_string()
    };
    text_at(
        ui,
        painter,
        pos2(rect.right() - 18.0, rect.bottom() - 16.0),
        Align2::RIGHT_BOTTOM,
        fmt_text,
        body(12.0),
        TERTIARY,
        180.0,
    );
}
