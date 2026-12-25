//! Settings & Appearance page: Windows Startup, System Tray, APO Engine Management,
//! Obsidian / Nyx Appearance switcher (matching Money & Playd), and Profile Export/Backup.

use crate::apo_installer::EngineStatus;
use crate::nyx::{Field, Preset};
use crate::theme::*;
use eframe::egui::{self, pos2, vec2, Align2, Color32, Margin, Rect, RichText, Sense, Stroke, Ui};
use tuner_core::profile::TunerStore;

pub enum SettingsAction {
    ToggleAutostart(bool),
    ToggleHotkeys(bool),
    InstallEngine,
    UninstallEngine,
    ExportConfig,
    ImportConfig,
    SaveStore,
    OpenDataFolder,
}

pub fn show_settings_page(
    ui: &mut Ui,
    store: &mut TunerStore,
    engine: &EngineStatus,
    field: &mut Field,
    autostart_actual: bool,
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    let ctx = ui.ctx().clone();

    page_title(
        ui,
        "Settings",
        Some("Startup behavior, Windows audio engine, and visual appearance.".into()),
        |_| {},
    );

    // 1. General & Windows Startup
    card(ui, Margin::symmetric(26.0, 22.0), |ui| {
        section_heading(ui, "Windows & behavior");

        let mut start_win = autostart_actual;
        if toggle_row(
            ui,
            "Start with Windows",
            "Launch Tuner silently to the system tray when you sign in",
            &mut start_win,
            EMERALD,
        ) {
            store.start_with_windows = start_win;
            actions.push(SettingsAction::ToggleAutostart(start_win));
            actions.push(SettingsAction::SaveStore);
        }
        ui.add_space(12.0);

        if toggle_row(
            ui,
            "Minimize to system tray on close",
            "Keep per-device switching and tray quick-controls running in the background",
            &mut store.minimize_to_tray,
            ACCENT,
        ) {
            actions.push(SettingsAction::SaveStore);
        }
        ui.add_space(12.0);

        if toggle_row(
            ui,
            "Follow Windows default output device",
            "Automatically switch the active view when you plug in headphones or change Windows output",
            &mut store.follow_default_device,
            ACCENT,
        ) {
            actions.push(SettingsAction::SaveStore);
        }
        ui.add_space(12.0);

        if toggle_row(
            ui,
            "Global keyboard shortcuts",
            "Ctrl+Alt+T toggles audio processing on/off, Ctrl+Alt+P cycles profiles from any app",
            &mut store.global_hotkeys,
            ACCENT,
        ) {
            actions.push(SettingsAction::ToggleHotkeys(store.global_hotkeys));
            actions.push(SettingsAction::SaveStore);
        }
    });

    ui.add_space(16.0);

    // 2. Native Windows APO Audio Engine
    card(ui, Margin::symmetric(26.0, 22.0), |ui| {
        ui.horizontal(|ui| {
            section_heading(ui, "Audio engine & backups");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_button(ui, "Open config folder").clicked() {
                    actions.push(SettingsAction::OpenDataFolder);
                }
                ui.add_space(6.0);
                if quiet_button(ui, "Import JSON", SECONDARY).clicked() {
                    actions.push(SettingsAction::ImportConfig);
                }
                ui.add_space(6.0);
                if quiet_button(ui, "Export JSON", SECONDARY).clicked() {
                    actions.push(SettingsAction::ExportConfig);
                }
            });
        });

        let status_row = |ui: &mut Ui, label: &str, ok: bool, detail: &str| {
            ui.horizontal(|ui| {
                let (dot_r, _) = ui.allocate_exact_size(vec2(12.0, 18.0), Sense::hover());
                ui.painter()
                    .circle_filled(dot_r.center(), 4.0, if ok { EMERALD } else { AMBER });
                ui.label(RichText::new(label).font(medium(13.5)).color(IVORY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(detail).font(body(12.5)).color(SECONDARY));
                });
            });
            ui.add_space(4.0);
        };

        status_row(
            ui,
            "Native Rust APO DLL",
            engine.dll_installed,
            if engine.dll_installed {
                "Installed in C:\\ProgramData\\Tuner"
            } else {
                "Not installed yet"
            },
        );
        status_row(
            ui,
            "Windows Audio Engine COM registration",
            engine.com_registered,
            if engine.com_registered {
                "Registered"
            } else {
                "Pending setup"
            },
        );
        status_row(
            ui,
            "Unsigned APO permission (DisableProtectedAudioDG)",
            engine.protected_dg_disabled,
            if engine.protected_dg_disabled {
                "Enabled"
            } else {
                "Will be enabled during setup"
            },
        );

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let install_label = if engine.is_ready() {
                "Reinstall & attach all outputs"
            } else {
                "Enable engine on all outputs"
            };
            if primary_button(ui, install_label).clicked() {
                actions.push(SettingsAction::InstallEngine);
            }
            if engine.dll_installed || engine.com_registered {
                if secondary_button(ui, "Uninstall & restore all devices").clicked() {
                    actions.push(SettingsAction::UninstallEngine);
                }
            }
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new("System-wide audio processes natively inside audiodg.exe across stereo, 5.1, and 7.1 endpoints. Local unencrypted Dolby TrueHD Atmos and E-AC-3 JOC Atmos files decode natively in the Atmos tab; PlayReady DRM streams (Netflix) and the Windows Spatial Sound dropdown remain restricted to Microsoft/Dolby licensed packages.")
                .font(body(12.2))
                .color(TERTIARY),
        );
    });

    ui.add_space(16.0);

    // 3. Appearance (Obsidian True Black vs Nyx Field — faithful to Money & Playd)
    card(ui, Margin::symmetric(26.0, 22.0), |ui| {
        section_heading(ui, "Appearance");
        ui.label(
            RichText::new("Choose between pure Obsidian black or the Nyx pixel nebula background.")
                .font(body(13.0))
                .color(SECONDARY),
        );
        ui.add_space(14.0);

        let cur_preset = Preset::from_key(&store.appearance.preset);
        let tile_w = ((ui.available_width() - 20.0) * 0.5).clamp(180.0, 320.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            for nyx in [false, true] {
                ui.vertical(|ui| {
                    let (rect, resp) = ui.allocate_exact_size(vec2(tile_w, 148.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let selected = store.appearance.nyx == nyx;
                    if nyx {
                        field.paint(&ctx, ui.painter(), rect, 20.0, 3, cur_preset, 0.0);
                    } else {
                        ui.painter()
                            .rect_filled(rect, 20.0, Color32::from_rgb(0x09, 0x09, 0x0B));
                        // Subtle concentric wave engraving inside Obsidian preview tile
                        for (r, a) in [(46.0_f32, 0.14_f32), (30.0, 0.22), (16.0, 0.30)] {
                            ui.painter().circle_stroke(
                                rect.center(),
                                r,
                                Stroke::new(1.0_f32, alpha(ACCENT, a)),
                            );
                        }
                    }
                    if selected {
                        let badge = pos2(rect.right() - 22.0, rect.bottom() - 22.0);
                        ui.painter().circle_filled(badge, 11.0, IVORY);
                        icon(
                            ui.painter(),
                            Rect::from_center_size(badge, vec2(12.0, 12.0)),
                            Icon::Check,
                            Color32::from_rgb(0x0E, 0x0E, 0x10),
                        );
                    }
                    ui.add_space(4.0);
                    let lit = selected || resp.hovered();
                    ui.label(
                        RichText::new(if nyx { "Nyx" } else { "Obsidian" })
                            .font(if selected { medium(14.0) } else { body(14.0) })
                            .color(if lit { IVORY } else { SECONDARY }),
                    );
                    if resp.clicked() && !selected {
                        store.appearance.nyx = nyx;
                        actions.push(SettingsAction::SaveStore);
                    }
                });
            }
        });

        if store.appearance.nyx {
            ui.add_space(20.0);
            ui.label(RichText::new("Colour").font(medium(14.0)).color(IVORY));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for preset in Preset::ALL {
                    let (rect, resp) = ui.allocate_exact_size(vec2(54.0, 72.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let selected = cur_preset == preset;
                    let swatch =
                        Rect::from_center_size(pos2(rect.center().x, rect.top() + 24.0), vec2(40.0, 40.0));
                    field.paint(&ctx, ui.painter(), swatch, 20.0, 1, preset, 0.0);
                    if selected {
                        ui.painter()
                            .circle_stroke(swatch.center(), 24.0, Stroke::new(1.8_f32, IVORY));
                    }
                    let lit = selected || resp.hovered();
                    text_at(
                        ui,
                        ui.painter(),
                        pos2(rect.center().x, rect.bottom() - 2.0),
                        Align2::CENTER_BOTTOM,
                        preset.title(),
                        body(12.0),
                        if lit { IVORY } else { SECONDARY },
                        rect.width() + 10.0,
                    );
                    if resp.clicked() && !selected {
                        store.appearance.preset = preset.key().to_string();
                        actions.push(SettingsAction::SaveStore);
                    }
                }
            });

            ui.add_space(16.0);
            let mut vis = store.appearance.visibility * 100.0;
            let vis_txt = format!("{}%", vis.round() as i32);
            if sleek_slider(
                ui,
                "nyx-vis",
                &mut vis,
                0.0..=100.0,
                "Background visibility",
                vis_txt,
                IVORY,
                true,
            ) {
                store.appearance.visibility = vis / 100.0;
                actions.push(SettingsAction::SaveStore);
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new("Nyx art by Deepusleepy, from t3-nyx-theme (MIT).")
                    .font(body(12.0))
                    .color(TERTIARY),
            )
            .on_hover_text(crate::nyx::LICENSE);
        }
    });

    actions
}
