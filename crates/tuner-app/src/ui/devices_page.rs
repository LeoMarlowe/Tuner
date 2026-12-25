//! Per-Device Audio Manager, Windows APO Engine Attachment, and Built-in WASAPI Spatial Audition Bench.

use crate::apo_installer::EngineStatus;
use crate::audio_devices::AudioDeviceInfo;
use crate::audition::{AuditionBench, AuditionSignal};
use crate::theme::*;
use eframe::egui::{self, pos2, vec2, Align2, Margin, Rect, RichText, Sense, Ui};
use tuner_core::profile::TunerStore;

pub enum DevicePageAction {
    SwitchSystemOutput(String),
    AttachAllDevices,
    RefreshDevices,
    CopyActiveProfileTo(String),
    ToggleAudition,
    SetAuditionSignal(AuditionSignal),
    InstallEngine,
}

pub fn show_devices_page(
    ui: &mut Ui,
    devices: &[AudioDeviceInfo],
    selected_id: &str,
    store: &TunerStore,
    engine: &EngineStatus,
    setup_busy: bool,
    audition: &AuditionBench,
) -> Vec<DevicePageAction> {
    let mut actions = Vec::new();

    page_title(
        ui,
        "Devices",
        Some("Click any device to switch Windows audio output and load its saved equalizer profile.".into()),
        |ui| {
            if secondary_button(ui, "Refresh").clicked() {
                actions.push(DevicePageAction::RefreshDevices);
            }
        },
    );

    let unattached_count = devices
        .iter()
        .filter(|d| !d.is_hands_free && !d.apo_attached)
        .count();

    // One-click automatic engine setup / update & attachment for ALL connected/paired outputs
    if !engine.is_ready() {
        card(ui, Margin::symmetric(24.0, 20.0), |ui| {
            let max_text_w = (ui.available_width() - 208.0).max(200.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(max_text_w);
                    let heading = if engine.dll_outdated {
                        "Audio engine update ready"
                    } else {
                        "Enable system-wide audio engine"
                    };
                    let desc = if engine.dll_outdated {
                        "A newer native Tuner DSP engine (baked Neumann KU100 & KEMAR HRIRs, Hadamard FDN room, 3-band leveler, and Fletcher-Munson loudness) is ready to install."
                    } else {
                        "Installs Tuner's native Windows APO inside audiodg.exe and automatically equips all connected and paired speakers and headphones in one step."
                    };
                    ui.label(RichText::new(heading).font(medium(15.0)).color(IVORY));
                    ui.add_space(2.0);
                    ui.label(RichText::new(desc).font(body(13.0)).color(SECONDARY));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!setup_busy, |ui| {
                        let lbl = if setup_busy {
                            "Updating engine..."
                        } else if engine.dll_outdated {
                            "Update audio engine"
                        } else {
                            "Enable on all outputs"
                        };
                        if accent_button(ui, lbl).clicked() {
                            actions.push(DevicePageAction::InstallEngine);
                        }
                    });
                });
            });
        });
        ui.add_space(16.0);
    } else if unattached_count > 0 {
        card(ui, Margin::symmetric(24.0, 18.0), |ui| {
            let max_text_w = (ui.available_width() - 208.0).max(200.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(max_text_w);
                    let heading = if unattached_count == 1 {
                        "1 new audio output ready to enable".to_string()
                    } else {
                        format!("{unattached_count} new audio outputs ready to enable")
                    };
                    ui.label(RichText::new(heading).font(medium(14.5)).color(IVORY));
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Automatically hooks Tuner's native APO onto newly connected devices in a single step.")
                            .font(body(12.8))
                            .color(SECONDARY),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!setup_busy, |ui| {
                        let lbl = if setup_busy { "Enabling..." } else { "Enable new outputs" };
                        if accent_button(ui, lbl).clicked() {
                            actions.push(DevicePageAction::AttachAllDevices);
                        }
                    });
                });
            });
        });
        ui.add_space(16.0);
    }

    // Active Connected Windows Playback Devices
    card(ui, Margin::symmetric(24.0, 20.0), |ui| {
        section_heading(ui, "Connected outputs");
        if devices.is_empty() {
            ui.label(RichText::new("No active Windows audio playback devices found.").font(body(13.5)).color(SECONDARY));
        } else {
            for dev in devices {
                let is_selected = dev.endpoint_id.eq_ignore_ascii_case(selected_id);
                let saved_profile = store
                    .devices
                    .get(&dev.endpoint_id)
                    .map(|c| {
                        format!(
                            "{}{}",
                            c.active_slot.title(),
                            if c.enabled { "" } else { " · Bypassed" }
                        )
                    })
                    .unwrap_or_else(|| "Game (new)".into());

                let (row_rect, row_resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::click());
                let row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let fill = if is_selected {
                    SURFACE2
                } else if row_resp.hovered() {
                    alpha(SURFACE2, 0.55)
                } else {
                    egui::Color32::TRANSPARENT
                };
                if fill != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(row_rect.expand2(vec2(8.0, 0.0)), R_ROW, fill);
                }

                let cy = row_rect.center().y;
                let tile = Rect::from_min_size(pos2(row_rect.left() + 6.0, cy - 20.0), vec2(40.0, 40.0));
                ui.painter().rect_filled(
                    tile,
                    12.0,
                    if dev.apo_attached { alpha(EMERALD, 0.14) } else { SURFACE3 },
                );
                icon(
                    ui.painter(),
                    tile.shrink(11.0),
                    if dev.is_headphones { Icon::Headphones } else { Icon::Speaker },
                    if dev.apo_attached { EMERALD } else { IVORY },
                );

                let text_x = tile.right() + 14.0;
                let max_text_w = (row_rect.width() - 340.0).max(120.0);
                let title = if dev.is_default {
                    format!("{}  ·  Default", dev.friendly_name)
                } else {
                    dev.friendly_name.clone()
                };
                text_at(
                    ui,
                    ui.painter(),
                    pos2(text_x, cy - 2.0),
                    Align2::LEFT_BOTTOM,
                    title,
                    medium(14.5),
                    IVORY,
                    max_text_w,
                );
                let meta = if dev.is_hands_free {
                    format!(
                        "{:.1} kHz · {} ch · Bluetooth Hands-Free (use Stereo output for music & Atmos)",
                        dev.sample_rate as f32 / 1000.0,
                        dev.channels
                    )
                } else {
                    format!(
                        "{:.1} kHz · {} ch · Saved: {} · {}",
                        dev.sample_rate as f32 / 1000.0,
                        dev.channels,
                        saved_profile,
                        if dev.apo_attached { "Engine active" } else { "Pending engine" }
                    )
                };
                text_at(
                    ui,
                    ui.painter(),
                    pos2(text_x, cy + 3.0),
                    Align2::LEFT_TOP,
                    meta,
                    body(12.2),
                    if dev.is_hands_free {
                        AMBER
                    } else if dev.apo_attached {
                        EMERALD
                    } else {
                        SECONDARY
                    },
                    max_text_w,
                );

                // Action buttons on right side of row: 1-click Windows output switch + quick presets
                let btn_area = Rect::from_min_max(
                    pos2(row_rect.right() - 268.0, cy - 17.0),
                    pos2(row_rect.right() - 6.0, cy + 17.0),
                );
                let mut clicked_btn = false;
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(btn_area)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        if dev.is_default {
                            let (pill, _) = ui.allocate_exact_size(vec2(106.0, 30.0), Sense::hover());
                            ui.painter().rect_filled(pill, 15.0, alpha(EMERALD, 0.14));
                            text_at(
                                ui,
                                ui.painter(),
                                pill.center(),
                                Align2::CENTER_CENTER,
                                "Playing here",
                                medium(12.2),
                                EMERALD,
                                98.0,
                            );
                        } else if primary_button(ui, "Use output").clicked() {
                            actions.push(DevicePageAction::SwitchSystemOutput(dev.endpoint_id.clone()));
                            clicked_btn = true;
                        }
                        if !is_selected && quiet_button(ui, "Copy here", SECONDARY).clicked() {
                            actions.push(DevicePageAction::CopyActiveProfileTo(dev.endpoint_id.clone()));
                            clicked_btn = true;
                        }
                    },
                );

                if row_resp.clicked() && !clicked_btn {
                    actions.push(DevicePageAction::SwitchSystemOutput(dev.endpoint_id.clone()));
                }
                ui.add_space(4.0);
            }
        }
    });

    ui.add_space(16.0);

    // Built-in WASAPI Spatial & Acoustic Audition Bench
    card(ui, Margin::symmetric(24.0, 20.0), |ui| {
        let max_text_w = (ui.available_width() - 168.0).max(180.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width(max_text_w);
                section_heading(ui, "Spatial audition bench");
                ui.label(
                    RichText::new("Test equalizer curves, 3D surround virtualization, dialogue presence, and volume leveling live on the selected device.")
                        .font(body(13.0))
                        .color(SECONDARY),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let playing = audition.is_playing();
                let btn = if playing {
                    accent_button(ui, "Stop playback")
                } else {
                    primary_button(ui, "Play test signal")
                };
                if btn.clicked() {
                    actions.push(DevicePageAction::ToggleAudition);
                }
            });
        });
        ui.add_space(12.0);
        let mut sig = audition.signal();
        if segmented(
            ui,
            &mut sig,
            &[
                (AuditionSignal::SpatialOrbit, "3D Orbit"),
                (AuditionSignal::WarmChord, "Acoustic Chord"),
                (AuditionSignal::PinkNoise, "Pink Noise"),
                (AuditionSignal::VoiceCadence, "Vocal Presence"),
            ],
            true,
        ) {
            actions.push(DevicePageAction::SetAuditionSignal(sig));
        }
    });

    // Remembered offline devices (so the user can see their per-device profiles persist even when Bluetooth headphones are off!)
    let offline: Vec<_> = store
        .devices
        .values()
        .filter(|saved| !devices.iter().any(|d| d.endpoint_id.eq_ignore_ascii_case(&saved.endpoint_id)))
        .collect();
    if !offline.is_empty() {
        ui.add_space(16.0);
        card(ui, Margin::symmetric(24.0, 20.0), |ui| {
            section_heading(ui, "Remembered devices (disconnected)");
            for saved in offline {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&saved.display_name).font(medium(13.5)).color(SECONDARY));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("Saved profile: {}", saved.active_slot.title()))
                                .font(body(12.5))
                                .color(TERTIARY),
                        );
                    });
                });
                ui.add_space(4.0);
            }
        });
    }

    actions
}
