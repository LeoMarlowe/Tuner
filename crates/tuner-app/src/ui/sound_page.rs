//! Main Sound Console (Dolby Access profiles + Hero Acoustic Stage + Spatial & Dynamics Controls).

use super::eq_stage::{show_acoustic_stage, StageView};
use crate::theme::*;
use eframe::egui::{self, pos2, vec2, Align2, Margin, Rect, RichText, Sense, Ui};
use tuner_core::ipc::ApoTelemetryPod;
use tuner_core::profile::{DeviceConfig, HrirEntry, IntelligentEqMode, ProfileSlot};

pub struct SoundPageEvents {
    pub changed: bool,
    pub toggle_audition: bool,
    pub toast: Option<String>,
}

pub fn show_sound_page(
    ui: &mut Ui,
    device: &mut DeviceConfig,
    device_subtitle: &str,
    telemetry: &ApoTelemetryPod,
    hrirs: &[HrirEntry],
    stage_view: &mut StageView,
    audition_playing: bool,
    orbit_angle: f32,
) -> SoundPageEvents {
    let mut ev = SoundPageEvents {
        changed: false,
        toggle_audition: false,
        toast: None,
    };

    // Page title + Master Power Toggle
    page_title(ui, "Sound", Some(device_subtitle.to_string()), |ui| {
        ui.horizontal(|ui| {
            let mut on = device.enabled;
            if switch(ui, &mut on, EMERALD).changed() {
                device.enabled = on;
                ev.changed = true;
                ev.toast = Some(if on {
                    format!("Audio processing enabled for {}", device.display_name)
                } else {
                    format!("Bypassed for {}", device.display_name)
                });
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(if device.enabled { "Active" } else { "Bypassed" })
                    .font(medium(13.5))
                    .color(if device.enabled { IVORY } else { SECONDARY }),
            );
        });
    });

    // Dolby Access Profile Mode Strip (Game | Movie | Music | Voice | Custom 1 | Custom 2 | Custom 3)
    let strip_w = ui.available_width();
    let (strip_rect, _) = ui.allocate_exact_size(vec2(strip_w, 42.0), Sense::hover());
    ui.painter().rect_filled(strip_rect, 21.0, card_fill());
    let inner = strip_rect.shrink(4.0);
    let slot_w = inner.width() / ProfileSlot::ALL.len() as f32;

    for (i, slot) in ProfileSlot::ALL.into_iter().enumerate() {
        let cell = Rect::from_min_size(
            pos2(inner.left() + i as f32 * slot_w, inner.top()),
            vec2(slot_w, inner.height()),
        );
        let resp = ui
            .interact(cell, ui.make_persistent_id(("profile-tab", i)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let selected = device.active_slot == slot;
        if selected {
            ui.painter().rect_filled(cell, 17.0, SURFACE3);
        } else if resp.hovered() {
            ui.painter().rect_filled(cell, 17.0, alpha(SURFACE2, 0.85));
        }
        let color = if selected {
            IVORY
        } else if resp.hovered() {
            IVORY
        } else {
            SECONDARY
        };
        text_at(
            ui,
            ui.painter(),
            cell.center(),
            Align2::CENTER_CENTER,
            slot.title(),
            if selected { semibold(13.5) } else { body(13.5) },
            color,
            slot_w - 8.0,
        );
        if resp.clicked() && !selected {
            device.active_slot = slot;
            ev.changed = true;
        }
    }

    ui.add_space(16.0);

    // Hero Acoustic Stage (Frequency Response Curve + Live Spectrum + 10-band Faders / 3D Soundstage)
    let active_slot = device.active_slot;
    let enabled = device.enabled;
    let dev_peq = if device.parametric_enabled && !device.parametric_bands.is_empty() {
        Some(device.parametric_bands.clone())
    } else {
        None
    };
    let stage_out = show_acoustic_stage(
        ui,
        active_slot,
        device.active_profile_mut(),
        dev_peq.as_deref(),
        enabled,
        telemetry,
        stage_view,
        audition_playing,
        orbit_angle,
    );
    if stage_out.changed {
        ev.changed = true;
    }
    if stage_out.toggle_audition {
        ev.toggle_audition = true;
    }
    if stage_out.reset_eq {
        ev.toast = Some("Equalizer bands flattened".into());
    }

    ui.add_space(20.0);

    // Unified Studio Controls Console (2 open columns inside one calm plate — zero repetitive box clutter)
    let mut reset_profile_clicked = false;
    card(ui, Margin::symmetric(28.0, 24.0), |ui| {
        let total_w = ui.available_width();
        let two_col = total_w >= 680.0;
        let gap = 36.0;
        let col_w = if two_col { (total_w - gap) * 0.5 } else { total_w };

        let profile = device.active_profile_mut();
        let perf_locked = active_slot == ProfileSlot::Game && profile.performance_mode;

        let draw_left = |ui: &mut Ui, profile: &mut tuner_core::profile::AudioProfile, changed: &mut bool| {
            section_heading(ui, "Spatial & mode");

            // Game Performance Mode toggle (Dolby Access signature feature)
            if active_slot.supports_performance_mode() {
                if toggle_row(
                    ui,
                    "Performance mode",
                    "Tightens positional HRTF cues and emphasizes footsteps",
                    &mut profile.performance_mode,
                    AMBER,
                ) {
                    *changed = true;
                }
                ui.add_space(14.0);
            }

            // Intelligent Equalizer (Dolby Access: Off / Balanced / Warm / Detailed)
            if active_slot.supports_intelligent_eq() {
                ui.label(
                    RichText::new("Intelligent equalizer")
                        .font(medium(13.5))
                        .color(if enabled && !perf_locked { IVORY } else { TERTIARY }),
                );
                ui.add_space(4.0);
                if segmented(
                    ui,
                    &mut profile.intelligent_eq,
                    &[
                        (IntelligentEqMode::Off, "Off"),
                        (IntelligentEqMode::Balanced, "Balanced"),
                        (IntelligentEqMode::Warm, "Warm"),
                        (IntelligentEqMode::Detailed, "Detailed"),
                    ],
                    enabled && !perf_locked,
                ) {
                    *changed = true;
                }
                ui.add_space(16.0);
            }

            // Surround Virtualizer (Headphones)
            if toggle_row(
                ui,
                "Surround virtualizer",
                "Projects 7.1 and stereo audio into a binaural headphone soundstage",
                &mut profile.surround_virtualizer,
                ACCENT,
            ) {
                if profile.surround_virtualizer {
                    profile.small_speaker_boost = false;
                }
                *changed = true;
            }

            if profile.surround_virtualizer {
                ui.add_space(10.0);
                let sv_on = enabled && profile.surround_virtualizer;
                let mut sv_pct = profile.surround_intensity * 100.0;
                let sv_txt = format!("{}%", sv_pct.round() as i32);
                if sleek_slider(
                    ui,
                    "sv-intensity",
                    &mut sv_pct,
                    0.0..=100.0,
                    "Spatial width",
                    sv_txt,
                    ACCENT,
                    sv_on,
                ) {
                    profile.surround_intensity = sv_pct / 100.0;
                    *changed = true;
                }
                ui.add_space(8.0);

                let mut room_pct = profile.surround_room_size * 100.0;
                let room_txt = if perf_locked {
                    "Tight (Performance)".into()
                } else {
                    format!("{}%", room_pct.round() as i32)
                };
                if sleek_slider(
                    ui,
                    "sv-room",
                    &mut room_pct,
                    0.0..=100.0,
                    "Room acoustics",
                    room_txt,
                    ACCENT,
                    sv_on && !perf_locked,
                ) {
                    profile.surround_room_size = room_pct / 100.0;
                    *changed = true;
                }
                ui.add_space(12.0);

                // Spatial HRIR engine selector (Auto Atmos HRIR, explicit Built-in Analytic HRTF, or any discovered HeSuVi 14ch WAV!)
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Spatial model").font(medium(13.0)).color(SECONDARY));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let analytic = tuner_core::profile::HRIR_ANALYTIC_SENTINEL;
                        let selected_label = if profile.hrir_path.is_empty() {
                            if hrirs.is_empty() {
                                "Auto (Built-in HRTF)".to_string()
                            } else {
                                "Auto (Dolby Atmos HRIR)".to_string()
                            }
                        } else if profile.hrir_path == analytic {
                            "Built-in Binaural HRTF".to_string()
                        } else {
                            std::path::Path::new(&profile.hrir_path)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .map(|s| format!("HRIR · {s}"))
                                .unwrap_or_else(|| "Custom HRIR".into())
                        };
                        egui::ComboBox::from_id_salt("hrir-model-combo")
                            .width(216.0)
                            .selected_text(RichText::new(selected_label).font(body(13.0)).color(IVORY))
                            .show_ui(ui, |ui| {
                                let auto_lbl = if hrirs.is_empty() {
                                    "Auto (Built-in HRTF)"
                                } else {
                                    "Auto (Atmos / Atmos- Performance)"
                                };
                                if ui
                                    .selectable_label(profile.hrir_path.is_empty(), auto_lbl)
                                    .clicked()
                                {
                                    profile.hrir_path.clear();
                                    *changed = true;
                                }
                                if ui
                                    .selectable_label(profile.hrir_path == analytic, "Built-in Binaural HRTF (Zero-Latency)")
                                    .clicked()
                                {
                                    profile.hrir_path = analytic.to_string();
                                    *changed = true;
                                }
                                for entry in hrirs {
                                    let p_str = entry.path.to_string_lossy().to_string();
                                    let label = format!("{} — {}", entry.name, entry.description);
                                    let short = if label.len() > 46 {
                                        format!("{}…", &label[..45])
                                    } else {
                                        label
                                    };
                                    if ui
                                        .selectable_label(profile.hrir_path == p_str, short)
                                        .on_hover_text(&entry.description)
                                        .clicked()
                                    {
                                        profile.hrir_path = p_str;
                                        *changed = true;
                                    }
                                }
                            });
                    });
                });
            }

            ui.add_space(16.0);

            // Small / Budget PC Speaker Boost (Virtual Bass + 85 Hz Cone Guard + Box De-Mud + Desktop Width)
            if toggle_row(
                ui,
                "Small speaker boost",
                "Virtual bass, 85 Hz cone guard, plastic-box de-mud, and stereo width for budget PC speakers",
                &mut profile.small_speaker_boost,
                EMERALD,
            ) {
                if profile.small_speaker_boost {
                    profile.apply_budget_speaker_preset(active_slot);
                }
                *changed = true;
            }
            if profile.small_speaker_boost {
                ui.add_space(8.0);
                let spk_on = enabled && profile.small_speaker_boost;
                let mut spk_pct = profile.small_speaker_amount * 100.0;
                let spk_txt = format!("{}%", spk_pct.round() as i32);
                if sleek_slider(
                    ui,
                    "small-spk-amt",
                    &mut spk_pct,
                    10.0..=100.0,
                    "Enhancement strength",
                    spk_txt,
                    EMERALD,
                    spk_on,
                ) {
                    profile.small_speaker_amount = spk_pct / 100.0;
                    *changed = true;
                }
            }
        };

        let draw_right = |ui: &mut Ui, profile: &mut tuner_core::profile::AudioProfile, changed: &mut bool, reset_clicked: &mut bool| {
            section_heading(ui, "Dynamics & output");

            // Volume Leveler
            if toggle_row(
                ui,
                "Volume leveler",
                "Keeps whispers audible and tames loud spikes without pumping silence",
                &mut profile.volume_leveler,
                ACCENT,
            ) {
                *changed = true;
            }
            ui.add_space(6.0);
            let mut vl_pct = profile.volume_leveler_amount * 100.0;
            let vl_txt = format!("{}%", vl_pct.round() as i32);
            if sleek_slider(
                ui,
                "vl-amt",
                &mut vl_pct,
                0.0..=100.0,
                "Leveling strength",
                vl_txt,
                ACCENT,
                enabled && profile.volume_leveler,
            ) {
                profile.volume_leveler_amount = vl_pct / 100.0;
                *changed = true;
            }
            ui.add_space(12.0);

            // Dialogue Enhancer
            if toggle_row(
                ui,
                "Dialogue enhancer",
                "Lifts vocal clarity between 1 and 4 kHz over heavy soundtracks",
                &mut profile.dialogue_enhancer,
                ACCENT,
            ) {
                *changed = true;
            }
            ui.add_space(6.0);
            let mut dlg_pct = profile.dialogue_amount * 100.0;
            let dlg_txt = format!("{}%", dlg_pct.round() as i32);
            if sleek_slider(
                ui,
                "dlg-amt",
                &mut dlg_pct,
                0.0..=100.0,
                "Vocal presence",
                dlg_txt,
                ACCENT,
                enabled && profile.dialogue_enhancer,
            ) {
                profile.dialogue_amount = dlg_pct / 100.0;
                *changed = true;
            }
            ui.add_space(14.0);

            // Pro Equalizer Stage: Preamp, Bass Boost, Clarity, Balance, Clipping Protection
            let mut preamp = profile.preamp_db;
            let preamp_txt = format!("{:+.1} dB", preamp);
            if sleek_slider(
                ui,
                "preamp",
                &mut preamp,
                -12.0..=12.0,
                "Preamp gain",
                preamp_txt,
                IVORY,
                enabled,
            ) {
                profile.preamp_db = (preamp * 2.0).round() * 0.5;
                *changed = true;
            }
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                let half = (ui.available_width() - 16.0) * 0.5;
                ui.vertical(|ui| {
                    ui.set_width(half);
                    let mut bass = profile.bass_boost_db;
                    let bass_txt = format!("+{:.1} dB", bass);
                    if sleek_slider(
                        ui,
                        "bass-boost",
                        &mut bass,
                        0.0..=12.0,
                        "Bass boost",
                        bass_txt,
                        ACCENT,
                        enabled,
                    ) {
                        profile.bass_boost_db = (bass * 2.0).round() * 0.5;
                        *changed = true;
                    }
                });
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.set_width(half);
                    let mut clar = profile.clarity_amount * 100.0;
                    let clar_txt = format!("{}%", clar.round() as i32);
                    if sleek_slider(
                        ui,
                        "clarity",
                        &mut clar,
                        0.0..=100.0,
                        "Clarity",
                        clar_txt,
                        ACCENT,
                        enabled,
                    ) {
                        profile.clarity_amount = clar / 100.0;
                        *changed = true;
                    }
                });
            });
            ui.add_space(6.0);

            let mut bal = profile.balance * 100.0;
            let bal_txt = if bal.abs() < 1.0 {
                "Center".into()
            } else if bal < 0.0 {
                format!("L {}%", (-bal).round() as i32)
            } else {
                format!("R {}%", bal.round() as i32)
            };
            if sleek_slider(ui, "balance", &mut bal, -100.0..=100.0, "Channel balance", bal_txt, IVORY, enabled) {
                profile.balance = if bal.abs() < 2.0 { 0.0 } else { bal / 100.0 };
                *changed = true;
            }
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                if switch(ui, &mut profile.limiter_enabled, EMERALD).changed() {
                    *changed = true;
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Clipping protection (look-ahead limiter)")
                        .font(body(13.0))
                        .color(SECONDARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if quiet_button(ui, "Reset profile", SECONDARY).clicked() {
                        *reset_clicked = true;
                    }
                });
            });
        };

        if two_col {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    draw_left(ui, profile, &mut ev.changed);
                });
                ui.add_space(gap - ui.spacing().item_spacing.x);
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    draw_right(ui, profile, &mut ev.changed, &mut reset_profile_clicked);
                });
            });
        } else {
            draw_left(ui, profile, &mut ev.changed);
            ui.add_space(24.0);
            draw_right(ui, profile, &mut ev.changed, &mut reset_profile_clicked);
        }
    });

    if reset_profile_clicked {
        device.reset_active_profile();
        ev.changed = true;
        ev.toast = Some(format!("Reset {} to factory tuning", device.active_slot.title()));
    }

    ev
}
