//! Precision Parametric Equalizer Studio:
//! - Interactive draggable filter nodes directly on the frequency-response curve (drag Freq/Gain, scroll Q)
//! - Built-in measured headphone AutoEQ presets (including Soundcore Space Q45 Harman & Warm Spatial!)
//! - Load / Export Equalizer APO / AutoEQ `.txt` files natively via Windows dialogs or paste

use crate::theme::*;
use eframe::egui::{self, pos2, vec2, Align2, Color32, Margin, Rect, RichText, Sense, Shape, Stroke, Ui};
use tuner_core::dsp::biquad::{BiquadCoeffs, FilterKind};
use tuner_core::profile::{
    parse_autoeq_text, DeviceConfig, ParametricBand, HEADPHONE_PRESETS, MAX_PARAMETRIC_BANDS,
};

pub struct ParametricEvents {
    pub changed: bool,
    pub load_txt_dialog: bool,
    pub export_txt_dialog: bool,
    pub toast: Option<String>,
}

pub fn show_parametric_page(
    ui: &mut Ui,
    device: &mut DeviceConfig,
    import_text: &mut String,
    show_import: &mut bool,
) -> ParametricEvents {
    let mut ev = ParametricEvents {
        changed: false,
        load_txt_dialog: false,
        export_txt_dialog: false,
        toast: None,
    };

    let subtitle = format!(
        "{} · saved per device across all profiles",
        device.display_name
    );

    page_title(ui, "Parametric EQ", Some(subtitle), |ui| {
        ui.horizontal(|ui| {
            if switch(ui, &mut device.parametric_enabled, ACCENT).changed() {
                ev.changed = true;
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(if device.parametric_enabled { "Enabled" } else { "Off" })
                    .font(medium(13.5))
                    .color(if device.parametric_enabled { IVORY } else { SECONDARY }),
            );
            ui.add_space(10.0);
            if secondary_button(ui, "Import AutoEQ").clicked() {
                *show_import = !*show_import;
            }
            if device.parametric_bands.len() < MAX_PARAMETRIC_BANDS
                && primary_button(ui, "Add band").clicked()
            {
                let next_freq = match device.parametric_bands.len() {
                    0 => 105.0,
                    1 => 250.0,
                    2 => 1000.0,
                    3 => 3200.0,
                    4 => 8000.0,
                    _ => 1000.0,
                };
                device.parametric_bands.push(ParametricBand {
                    enabled: true,
                    kind: FilterKind::Peaking,
                    freq_hz: next_freq,
                    gain_db: 0.0,
                    q: 1.41,
                });
                device.parametric_enabled = true;
                mark_custom_if_needed(&mut device.parametric_preset_name);
                ev.changed = true;
            }
        });
    });

    // Live Interactive Parametric Response Curve
    card(ui, Margin::symmetric(24.0, 20.0), |ui| {
        // Quick Headphone Target Calibration bar + Load/Export .txt controls
        ui.horizontal(|ui| {
            ui.label(RichText::new("Headphone target").font(medium(13.0)).color(SECONDARY));
            let selected_label = if !device.parametric_preset_name.is_empty() {
                device.parametric_preset_name.clone()
            } else if !device.parametric_bands.is_empty() {
                format!("Custom ({} bands)", device.parametric_bands.len())
            } else {
                "None (select headphone EQ...)".to_string()
            };
            let selected_color = if !device.parametric_bands.is_empty() { IVORY } else { SECONDARY };
            egui::ComboBox::from_id_salt("headphone-preset-combo")
                .width(305.0)
                .selected_text(RichText::new(selected_label).font(body(12.8)).color(selected_color))
                .show_ui(ui, |ui| {
                    for preset in HEADPHONE_PRESETS {
                        let is_selected = device.parametric_preset_name == preset.name;
                        if ui
                            .selectable_label(is_selected, preset.name)
                            .on_hover_text(preset.subtitle)
                            .clicked()
                        {
                            let (preamp, bands, _) = parse_autoeq_text(preset.autoeq_txt);
                            if let Some(p) = preamp {
                                device.parametric_preamp_db = p;
                            }
                            device.parametric_bands = bands;
                            device.parametric_preset_name = preset.name.to_string();
                            device.parametric_enabled = true;
                            ev.changed = true;
                            ev.toast = Some(format!("Saved {} for {}", preset.name, device.display_name));
                        }
                    }
                    ui.separator();
                    if ui.selectable_label(false, "Clear all parametric bands").clicked() {
                        device.parametric_bands.clear();
                        device.parametric_preamp_db = 0.0;
                        device.parametric_preset_name.clear();
                        device.parametric_enabled = false;
                        ev.changed = true;
                        ev.toast = Some("Cleared parametric filters".into());
                    }
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !device.parametric_bands.is_empty() && quiet_button(ui, "Export .txt", SECONDARY).clicked() {
                    ev.export_txt_dialog = true;
                }
                ui.add_space(6.0);
                if quiet_button(ui, "Load .txt", ACCENT_BRIGHT).clicked() {
                    ev.load_txt_dialog = true;
                }
                ui.add_space(12.0);
                if ui
                    .add(
                        egui::DragValue::new(&mut device.parametric_preamp_db)
                            .range(-20.0..=12.0)
                            .speed(0.1)
                            .prefix("Preamp ")
                            .suffix(" dB")
                            .fixed_decimals(1),
                    )
                    .changed()
                {
                    ev.changed = true;
                }
            });
        });

        ui.add_space(12.0);

        let w = ui.available_width();
        let (outer, _) = ui.allocate_exact_size(vec2(w, 188.0), Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(outer, 16.0, Color32::from_rgb(0x09, 0x09, 0x0B));
        let plot = outer.shrink2(vec2(38.0, 20.0));
        let min_f = 20.0_f32;
        let max_f = 20000.0_f32;
        let min_db = -15.0_f32;
        let max_db = 15.0_f32;

        // Horizontal dB lines
        for db in [-12.0_f32, -6.0, 0.0, 6.0, 12.0] {
            let y = plot.bottom() - ((db - min_db) / (max_db - min_db)) * plot.height();
            painter.line_segment(
                [pos2(plot.left(), y), pos2(plot.right(), y)],
                Stroke::new(1.0_f32, Color32::from_white_alpha(if db == 0.0 { 26 } else { 10 })),
            );
            let lbl = if db > 0.0 {
                format!("+{}", db as i32)
            } else {
                format!("{}", db as i32)
            };
            text_at(
                ui,
                painter,
                pos2(plot.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                lbl,
                body(10.0),
                TERTIARY,
                28.0,
            );
        }

        // Subtle logarithmic frequency reference lines
        for &(freq, lbl) in &[
            (50.0_f32, "50"),
            (100.0, "100"),
            (250.0, "250"),
            (500.0, "500"),
            (1000.0, "1k"),
            (2000.0, "2k"),
            (4000.0, "4k"),
            (8000.0, "8k"),
            (16000.0, "16k"),
        ] {
            let t = (freq.ln() - min_f.ln()) / (max_f.ln() - min_f.ln());
            let x = plot.left() + t * plot.width();
            painter.line_segment(
                [pos2(x, plot.top()), pos2(x, plot.bottom())],
                Stroke::new(1.0_f32, Color32::from_white_alpha(8)),
            );
            text_at(
                ui,
                painter,
                pos2(x, outer.bottom() - 7.0),
                Align2::CENTER_CENTER,
                lbl,
                body(9.5),
                TERTIARY,
                28.0,
            );
        }

        let sr = 48000.0;
        let n = 140usize;
        let zero_y = plot.bottom() - ((0.0 - min_db) / (max_db - min_db)) * plot.height();
        let mut pts = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / (n - 1) as f32;
            let f = (min_f.ln() + t * (max_f.ln() - min_f.ln())).exp();
            let mut db = 0.0_f32;
            if device.parametric_enabled {
                for b in &device.parametric_bands {
                    if b.enabled {
                        db += BiquadCoeffs::design(b.kind, b.freq_hz, b.q, b.gain_db, sr)
                            .magnitude_db(f, sr);
                    }
                }
            }
            let y = plot.bottom() - ((db.clamp(min_db, max_db) - min_db) / (max_db - min_db)) * plot.height();
            pts.push(pos2(plot.left() + t * plot.width(), y));
        }

        let col = if device.parametric_enabled { ACCENT_BRIGHT } else { TERTIARY };
        if device.parametric_enabled {
            let fill_col = alpha(col, 0.11);
            for pair in pts.windows(2) {
                let a = pair[0];
                let b = pair[1];
                painter.add(Shape::convex_polygon(
                    vec![a, b, pos2(b.x, zero_y), pos2(a.x, zero_y)],
                    fill_col,
                    Stroke::NONE,
                ));
            }
        }
        painter.add(Shape::line(pts.clone(), Stroke::new(5.0_f32, alpha(col, 0.16))));
        painter.add(Shape::line(pts, Stroke::new(2.0_f32, col)));

        // Interactive draggable band nodes (drag Freq/Gain, scroll wheel adjusts Q, double-click toggles on/off)
        let enabled_master = device.parametric_enabled;
        for (idx, b) in device.parametric_bands.iter_mut().enumerate() {
            let t = (b.freq_hz.clamp(min_f, max_f).ln() - min_f.ln()) / (max_f.ln() - min_f.ln());
            let x = plot.left() + t * plot.width();
            let db = if b.kind.uses_gain() { b.gain_db } else { 0.0 };
            let y = plot.bottom() - ((db.clamp(min_db, max_db) - min_db) / (max_db - min_db)) * plot.height();

            let hit = Rect::from_center_size(pos2(x, y), vec2(24.0, 24.0));
            let resp = ui
                .interact(hit, ui.make_persistent_id(("peq-node", idx)), Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Move);

            if resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let tx = ((p.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
                    let new_f = (min_f.ln() + tx * (max_f.ln() - min_f.ln())).exp().round();
                    b.freq_hz = new_f.clamp(20.0, 20000.0);
                    if b.kind.uses_gain() {
                        let ty = ((plot.bottom() - p.y) / plot.height().max(1.0)).clamp(0.0, 1.0);
                        let new_g = ((min_db + ty * (max_db - min_db)) * 10.0).round() * 0.1;
                        b.gain_db = new_g.clamp(-24.0, 24.0);
                    }
                    b.enabled = true;
                    ev.changed = true;
                }
            }
            if resp.double_clicked() {
                b.enabled = !b.enabled;
                ev.changed = true;
            }
            if resp.hovered() {
                let scroll = ui.input(|inp| inp.raw_scroll_delta.y);
                if scroll.abs() > 0.5 {
                    let factor = if scroll > 0.0 { 1.10 } else { 1.0 / 1.10 };
                    b.q = ((b.q * factor) * 100.0).round() / 100.0;
                    b.q = b.q.clamp(0.2, 18.0);
                    ev.changed = true;
                }
            }

            let hot = resp.hovered() || resp.dragged();
            let c = if b.enabled && enabled_master { IVORY } else { TERTIARY };
            if hot {
                painter.circle_filled(pos2(x, y), 13.0, alpha(ACCENT, 0.22));
                let readout = if b.kind.uses_gain() {
                    format!("#{}  {:.0} Hz  {:+.1} dB  Q {:.2}", idx + 1, b.freq_hz, b.gain_db, b.q)
                } else {
                    format!("#{}  {:.0} Hz  Q {:.2}", idx + 1, b.freq_hz, b.q)
                };
                let pill_y = (y - 24.0).max(plot.top() + 10.0);
                let pill_x = x.clamp(plot.left() + 86.0, plot.right() - 86.0);
                let pill = Rect::from_center_size(pos2(pill_x, pill_y), vec2(170.0, 22.0));
                painter.rect_filled(pill, 11.0, SURFACE3);
                text_at(ui, painter, pill.center(), Align2::CENTER_CENTER, readout, medium(10.8), IVORY, 164.0);
            }
            painter.circle_filled(pos2(x, y), if hot { 6.5 } else { 5.2 }, c);
            if !hot {
                text_at(
                    ui,
                    painter,
                    pos2(x, y - 12.0),
                    Align2::CENTER_CENTER,
                    format!("{}", idx + 1),
                    medium(10.0),
                    SECONDARY,
                    16.0,
                );
            }
        }
    });

    // Optional AutoEQ / Equalizer APO `.txt` Paste Importer
    if *show_import {
        ui.add_space(14.0);
        card(ui, Margin::symmetric(24.0, 20.0), |ui| {
            section_heading(ui, "Import AutoEQ or Equalizer APO profile");
            ui.label(
                RichText::new("Paste any AutoEQ ParametricEQ.txt or click \"Load .txt\" above to open a file from disk. Preamp and all filters are parsed automatically.")
                    .font(body(13.0))
                    .color(SECONDARY),
            );
            ui.add_space(10.0);
            ui.add(
                egui::TextEdit::multiline(import_text)
                    .desired_width(ui.available_width())
                    .desired_rows(6)
                    .font(body(13.0))
                    .hint_text("Preamp: -5.5 dB\nFilter 1: ON LSC Fc 105 Hz Gain -6.2 dB Q 0.70\nFilter 2: ON PK Fc 3333 Hz Gain 5.7 dB Q 3.43"),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Apply filters").clicked() {
                    let (preamp, bands, graphic) = parse_autoeq_text(import_text);
                    if bands.is_empty() && graphic.is_none() && preamp.is_none() {
                        ev.toast = Some("No valid Preamp, Filter, or GraphicEQ lines found".into());
                    } else {
                        if let Some(p) = preamp {
                            device.parametric_preamp_db = p;
                        }
                        if !bands.is_empty() {
                            let count = bands.len();
                            device.parametric_bands = bands;
                            device.parametric_preset_name = "Custom AutoEQ".to_string();
                            device.parametric_enabled = true;
                            ev.toast = Some(format!("Imported {count} filters for {}", device.display_name));
                        } else if let Some(g) = graphic {
                            let prof = device.active_profile_mut();
                            prof.graphic_bands = g;
                            prof.graphic_eq_enabled = true;
                            ev.toast = Some("Imported GraphicEQ curve".into());
                        }
                        ev.changed = true;
                        *show_import = false;
                    }
                }
                if secondary_button(ui, "Cancel").clicked() {
                    *show_import = false;
                }
            });
        });
    }

    ui.add_space(16.0);

    // Filter Bands Table
    card(ui, Margin::symmetric(24.0, 20.0), |ui| {
        if device.parametric_bands.is_empty() {
            ui.label(
                RichText::new("No parametric bands yet. Pick \"Soundcore Space Q45\" from Headphone target above, click \"Add band\", or load an AutoEQ .txt file.")
                    .font(body(13.5))
                    .color(SECONDARY),
            );
            return;
        }

        let mut remove_idx: Option<usize> = None;
        for (i, band) in device.parametric_bands.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.set_min_height(38.0);
                if switch(ui, &mut band.enabled, ACCENT).changed() {
                    ev.changed = true;
                }
                ui.add_space(6.0);
                egui::ComboBox::from_id_salt(("peq-kind", i))
                    .width(96.0)
                    .selected_text(RichText::new(band.kind.label()).font(body(13.0)).color(IVORY))
                    .show_ui(ui, |ui| {
                        for k in FilterKind::ALL {
                            if ui.selectable_value(&mut band.kind, k, k.label()).changed() {
                                ev.changed = true;
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.label(RichText::new("Freq").font(body(12.0)).color(SECONDARY));
                if ui
                    .add(
                        egui::DragValue::new(&mut band.freq_hz)
                            .range(18.0..=20000.0)
                            .speed(10.0)
                            .suffix(" Hz")
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    ev.changed = true;
                }

                ui.add_space(8.0);
                ui.label(RichText::new("Gain").font(body(12.0)).color(SECONDARY));
                let uses_gain = band.kind.uses_gain();
                ui.add_enabled_ui(uses_gain, |ui| {
                    if ui
                        .add(
                            egui::DragValue::new(&mut band.gain_db)
                                .range(-24.0..=24.0)
                                .speed(0.1)
                                .suffix(" dB")
                                .fixed_decimals(1),
                        )
                        .changed()
                    {
                        ev.changed = true;
                    }
                });

                ui.add_space(8.0);
                ui.label(RichText::new("Q").font(body(12.0)).color(SECONDARY));
                if ui
                    .add(
                        egui::DragValue::new(&mut band.q)
                            .range(0.1..=18.0)
                            .speed(0.05)
                            .fixed_decimals(2),
                    )
                    .changed()
                {
                    ev.changed = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if quiet_button(ui, "Remove", CORAL).clicked() {
                        remove_idx = Some(i);
                    }
                });
            });
            ui.add_space(4.0);
        }

        if let Some(idx) = remove_idx {
            device.parametric_bands.remove(idx);
            if device.parametric_bands.is_empty() {
                device.parametric_preset_name.clear();
            } else {
                mark_custom_if_needed(&mut device.parametric_preset_name);
            }
            ev.changed = true;
        }
    });

    ev
}

fn mark_custom_if_needed(name: &mut String) {
    if !name.is_empty() && !name.ends_with(" (edited)") && name != "Custom" {
        name.push_str(" (edited)");
    }
}
