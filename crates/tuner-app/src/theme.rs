//! Modern dark design system for Tuner — true black canvas, clean neutral dark surfaces,
//! generous rounded corners, Inter sans-serif typography, and zero outline clutter.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Margin, Painter, Pos2, Rect, Response, RichText, Rounding, Sense, Shape, Stroke, Ui,
};
use eframe::epaint::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::epaint::{Galley, Shadow};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// MARK: - Tokens

pub const CANVAS: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
pub const SURFACE1: Color32 = Color32::from_rgb(0x14, 0x14, 0x16);
pub const SURFACE2: Color32 = Color32::from_rgb(0x1D, 0x1D, 0x20);
pub const SURFACE3: Color32 = Color32::from_rgb(0x26, 0x26, 0x2A);
pub const SURFACE4: Color32 = Color32::from_rgb(0x32, 0x32, 0x38);

pub const IVORY: Color32 = Color32::from_rgb(0xF5, 0xF5, 0xF7);
pub const SECONDARY: Color32 = Color32::from_rgb(0x98, 0x98, 0x9F);
pub const TERTIARY: Color32 = Color32::from_rgb(0x63, 0x63, 0x66);

/// Acoustic ice-blue signature accent for frequency curve, spatial wavefield & active resonance.
pub const ACCENT: Color32 = Color32::from_rgb(0x5B, 0xA8, 0xFF);
pub const ACCENT_BRIGHT: Color32 = Color32::from_rgb(0x8A, 0xC6, 0xFF);
pub const EMERALD: Color32 = Color32::from_rgb(0x58, 0xD6, 0x8D);
pub const AMBER: Color32 = Color32::from_rgb(0xE5, 0xA9, 0x3C);
pub const CORAL: Color32 = Color32::from_rgb(0xE8, 0x6A, 0x65);

pub const WINDOW_RADIUS: f32 = 16.0;
pub const R_CARD: f32 = 26.0;
pub const R_ROW: f32 = 16.0;
pub const R_CONTROL: f32 = 14.0;
pub const R_PILL: f32 = 18.0;

pub fn alpha(color: Color32, opacity: f32) -> Color32 {
    let [r, g, b, _] = color.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (opacity.clamp(0.0, 1.0) * 255.0) as u8)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

pub fn display(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

// MARK: - Theme Install

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let f = |bytes: &'static [u8]| FontData::from_static(bytes);
    fonts.font_data.insert("inter".into(), f(include_bytes!("../../../assets/fonts/Inter-Regular.ttf")));
    fonts.font_data.insert("inter-medium".into(), f(include_bytes!("../../../assets/fonts/Inter-Medium.ttf")));
    fonts.font_data.insert("inter-semibold".into(), f(include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf")));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "inter".into());
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let family = |first: &str| {
        let mut list = vec![first.to_string()];
        list.extend(fallbacks.iter().cloned());
        list
    };
    fonts.families.insert(FontFamily::Name("medium".into()), family("inter-medium"));
    fonts.families.insert(FontFamily::Name("semibold".into()), family("inter-semibold"));
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::dark();
    v.dark_mode = true;
    v.override_text_color = None;
    v.panel_fill = CANVAS;
    v.window_fill = SURFACE1;
    v.extreme_bg_color = SURFACE2;
    v.faint_bg_color = SURFACE1;
    v.code_bg_color = SURFACE2;
    v.window_stroke = Stroke::NONE;
    v.window_rounding = Rounding::same(R_CARD);
    v.menu_rounding = Rounding::same(18.0);
    v.window_shadow = Shadow {
        offset: vec2(0.0, 18.0),
        blur: 56.0,
        spread: 0.0,
        color: Color32::from_black_alpha(200),
    };
    v.popup_shadow = Shadow {
        offset: vec2(0.0, 10.0),
        blur: 28.0,
        spread: 0.0,
        color: Color32::from_black_alpha(180),
    };
    v.selection.bg_fill = alpha(ACCENT, 0.24);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = ACCENT_BRIGHT;
    v.text_cursor.stroke = Stroke::new(1.5_f32, IVORY);
    v.striped = false;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.collapsing_header_frame = false;

    let rounding = Rounding::same(R_CONTROL);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE1;
    w.noninteractive.weak_bg_fill = SURFACE1;
    w.noninteractive.bg_stroke = Stroke::NONE;
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, IVORY);
    w.noninteractive.rounding = rounding;
    w.inactive.bg_fill = SURFACE2;
    w.inactive.weak_bg_fill = SURFACE2;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0_f32, IVORY);
    w.inactive.rounding = rounding;
    w.inactive.expansion = 0.0;
    w.hovered.bg_fill = SURFACE3;
    w.hovered.weak_bg_fill = SURFACE3;
    w.hovered.bg_stroke = Stroke::NONE;
    w.hovered.fg_stroke = Stroke::new(1.0_f32, IVORY);
    w.hovered.rounding = rounding;
    w.hovered.expansion = 0.0;
    w.active.bg_fill = SURFACE4;
    w.active.weak_bg_fill = SURFACE4;
    w.active.bg_stroke = Stroke::NONE;
    w.active.fg_stroke = Stroke::new(1.0_f32, IVORY);
    w.active.rounding = rounding;
    w.active.expansion = 0.0;
    w.open.bg_fill = SURFACE3;
    w.open.weak_bg_fill = SURFACE3;
    w.open.bg_stroke = Stroke::NONE;
    w.open.fg_stroke = Stroke::new(1.0_f32, IVORY);
    w.open.rounding = rounding;
    ctx.set_visuals(v);

    ctx.style_mut(|style| {
        style.interaction.selectable_labels = false;
        style.spacing.item_spacing = vec2(10.0, 8.0);
        style.spacing.button_padding = vec2(14.0, 8.0);
        style.spacing.interact_size = vec2(40.0, 34.0);
        style.spacing.combo_height = 300.0;
        style.spacing.menu_margin = Margin::same(8.0);
        style.spacing.window_margin = Margin::same(24.0);
        style.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 6.0,
            floating_width: 6.0,
            floating_allocated_width: 0.0,
            handle_min_length: 32.0,
            bar_inner_margin: 2.0,
            bar_outer_margin: 2.0,
            ..egui::style::ScrollStyle::floating()
        };
        style.text_styles.insert(egui::TextStyle::Body, body(14.0));
        style.text_styles.insert(egui::TextStyle::Button, body(13.5));
        style.text_styles.insert(egui::TextStyle::Small, body(12.0));
        style.text_styles.insert(egui::TextStyle::Heading, display(26.0));
    });
}

// MARK: - Surface state (Nyx translucent vs solid Obsidian)

static ON_FIELD: AtomicBool = AtomicBool::new(false);

pub fn set_on_field(on: bool) {
    ON_FIELD.store(on, Ordering::Relaxed);
}

pub fn card_fill() -> Color32 {
    if ON_FIELD.load(Ordering::Relaxed) {
        alpha(SURFACE1, 0.82)
    } else {
        SURFACE1
    }
}

pub fn card_fill_nested() -> Color32 {
    if ON_FIELD.load(Ordering::Relaxed) {
        alpha(SURFACE2, 0.86)
    } else {
        SURFACE2
    }
}

pub fn card<R>(ui: &mut Ui, margin: Margin, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::none()
        .fill(card_fill())
        .rounding(Rounding::same(R_CARD))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

// MARK: - Text & Brand Mark

pub fn galley(ui: &Ui, text: impl Into<String>, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.into(), TextFormat::simple(font, color));
    job.wrap = TextWrapping::truncate_at_width(max_width.max(8.0));
    ui.fonts(|f| f.layout_job(job))
}

pub fn text_at(
    ui: &Ui,
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    let g = galley(ui, text, font, color, max_width);
    let rect = anchor.anchor_size(at, g.size());
    painter.galley(rect.min, g, color);
    rect
}

pub fn page_title(ui: &mut Ui, title: &str, subtitle: Option<String>, trailing: impl FnOnce(&mut Ui)) {
    let left_max = (ui.available_width() - 350.0).max(200.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(left_max);
            ui.label(RichText::new(title).font(display(26.0)).color(IVORY));
            if let Some(sub) = subtitle {
                ui.add_space(2.0);
                ui.label(RichText::new(sub).font(body(13.0)).color(SECONDARY));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), trailing);
    });
    ui.add_space(18.0);
}

pub fn section_heading(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(medium(16.0)).color(IVORY));
    ui.add_space(8.0);
}

/// Bespoke Tuner emblem: dark titanium tile with concentric acoustic wave arcs & tuning core.
pub fn brand_mark(painter: &Painter, rect: Rect) {
    let size = rect.width();
    let c = rect.center();
    painter.rect_filled(rect, size * 0.28, SURFACE2);
    for (ring, opacity) in [(0.38_f32, 0.35_f32), (0.26, 0.65)] {
        let r = size * ring;
        for half in [(-0.85_f32, 0.85_f32), (std::f32::consts::PI - 0.85, std::f32::consts::PI + 0.85)] {
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = half.0 + (half.1 - half.0) * (i as f32 / 16.0);
                    pos2(c.x + r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            painter.add(Shape::line(pts, Stroke::new(1.5_f32, alpha(ACCENT_BRIGHT, opacity))));
        }
    }
    painter.circle_filled(c, size * 0.11, IVORY);
}

/// Generates a 64x64 RGBA app icon matching `brand_mark` for the window & taskbar.
pub fn app_icon() -> egui::IconData {
    let size = 64usize;
    let mut rgba = vec![0u8; size * size * 4];
    let center = (size as f32 - 1.0) * 0.5;
    let r_tile = size as f32 * 0.5;
    let corner = size as f32 * 0.28;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            // Rounded square SDF
            let qx = dx.abs() - (r_tile - corner);
            let qy = dy.abs() - (r_tile - corner);
            let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner;
            let alpha_cov = (0.5 - sdf).clamp(0.0, 1.0);
            if alpha_cov <= 0.0 {
                continue;
            }
            let dist = dx.hypot(dy);
            let angle = dy.atan2(dx);
            let in_arc = angle.abs() < 0.9 || (std::f32::consts::PI - angle.abs()) < 0.9;

            let (mut r, mut g, mut b) = (0x16 as f32, 0x16 as f32, 0x1A as f32);
            if dist < 6.8 {
                let cov = (6.8 - dist).clamp(0.0, 1.0);
                r = r * (1.0 - cov) + 244.0 * cov;
                g = g * (1.0 - cov) + 242.0 * cov;
                b = b * (1.0 - cov) + 238.0 * cov;
            } else if in_arc && ((dist - 15.5).abs() < 2.1 || (dist - 23.0).abs() < 2.0) {
                let ring_cov = if (dist - 15.5).abs() < 2.1 {
                    (2.1 - (dist - 15.5).abs()).clamp(0.0, 1.0) * 0.85
                } else {
                    (2.0 - (dist - 23.0).abs()).clamp(0.0, 1.0) * 0.55
                };
                r = r * (1.0 - ring_cov) + 120.0 * ring_cov;
                g = g * (1.0 - ring_cov) + 188.0 * ring_cov;
                b = b * (1.0 - ring_cov) + 255.0 * ring_cov;
            }
            let idx = (y * size + x) * 4;
            rgba[idx] = r.round() as u8;
            rgba[idx + 1] = g.round() as u8;
            rgba[idx + 2] = b.round() as u8;
            rgba[idx + 3] = (alpha_cov * 255.0).round() as u8;
        }
    }
    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

// MARK: - Controls

pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(semibold(13.5)).color(Color32::from_rgb(0x0E, 0x0E, 0x10)))
            .fill(IVORY)
            .rounding(Rounding::same(R_PILL))
            .min_size(vec2(0.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn accent_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(semibold(13.5)).color(Color32::from_rgb(0x08, 0x0C, 0x12)))
            .fill(ACCENT)
            .rounding(Rounding::same(R_PILL))
            .min_size(vec2(0.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn secondary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(medium(13.5)).color(IVORY))
            .fill(SURFACE3)
            .rounding(Rounding::same(R_PILL))
            .min_size(vec2(0.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn quiet_button(ui: &mut Ui, text: &str, color: Color32) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(medium(13.0)).color(color))
            .frame(false)
            .min_size(vec2(0.0, 30.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Smooth animated capsule switch (Money / iOS style).
pub fn switch(ui: &mut Ui, on: &mut bool, active_color: Color32) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(42.0, 24.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool_with_time(response.id, *on, 0.14);
    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, mix(SURFACE3, active_color, t));
    let knob = pos2(rect.left() + 12.0 + t * 18.0, rect.center().y);
    painter.circle_filled(
        knob,
        9.0,
        if *on { Color32::from_rgb(0x0B, 0x0C, 0x0E) } else { SECONDARY },
    );
    response
}

/// Labeled setting row with switch on the right.
pub fn toggle_row(ui: &mut Ui, title: &str, subtitle: &str, on: &mut bool, accent: Color32) -> bool {
    let mut changed = false;
    let max_text_w = (ui.available_width() - 60.0).max(120.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(max_text_w);
            ui.label(RichText::new(title).font(medium(14.0)).color(IVORY));
            if !subtitle.is_empty() {
                ui.label(RichText::new(subtitle).font(body(12.2)).color(SECONDARY));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if switch(ui, on, accent).changed() {
                changed = true;
            }
        });
    });
    changed
}

/// Sleek horizontal slider with clean filled track, circular thumb, and right-aligned value label.
pub fn sleek_slider(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    label: &str,
    value_text: String,
    accent: Color32,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .font(medium(13.0))
                    .color(if enabled { SECONDARY } else { TERTIARY }),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(value_text)
                        .font(medium(12.5))
                        .color(if enabled { IVORY } else { TERTIARY }),
                );
            });
        });
        ui.add_space(2.0);
        let width = ui.available_width().max(80.0);
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, 22.0),
            if enabled { Sense::click_and_drag() } else { Sense::hover() },
        );
        let response = if enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response
        };
        let min = *range.start();
        let max = *range.end();
        let span = (max - min).max(1e-6);

        if enabled && (response.dragged() || response.clicked()) {
            if let Some(pos) = response.interact_pointer_pos() {
                let t = ((pos.x - rect.left() - 8.0) / (rect.width() - 16.0).max(1.0)).clamp(0.0, 1.0);
                let next = min + t * span;
                if (next - *value).abs() > 1e-4 {
                    *value = next;
                    changed = true;
                }
            }
        }
        if enabled && response.double_clicked() {
            let mid = if min < 0.0 && max > 0.0 { 0.0 } else { min + span * 0.5 };
            *value = mid;
            changed = true;
        }
        let _ = id_salt;

        let norm = ((*value - min) / span).clamp(0.0, 1.0);
        let painter = ui.painter();
        let track = Rect::from_min_max(
            pos2(rect.left() + 8.0, rect.center().y - 2.5),
            pos2(rect.right() - 8.0, rect.center().y + 2.5),
        );
        painter.rect_filled(track, 2.5, SURFACE3);

        let fill_color = if enabled { accent } else { SURFACE4 };
        if min < 0.0 && max > 0.0 {
            let zero_x = track.left() + (-min / span) * track.width();
            let val_x = track.left() + norm * track.width();
            let fill = Rect::from_min_max(
                pos2(zero_x.min(val_x), track.top()),
                pos2(zero_x.max(val_x), track.bottom()),
            );
            painter.rect_filled(fill, 2.5, fill_color);
        } else {
            let val_x = track.left() + norm * track.width();
            let fill = Rect::from_min_max(track.min, pos2(val_x, track.bottom()));
            painter.rect_filled(fill, 2.5, fill_color);
        }

        let thumb_x = track.left() + norm * track.width();
        let thumb_r = if response.hovered() || response.dragged() { 7.5 } else { 6.5 };
        painter.circle_filled(
            pos2(thumb_x, rect.center().y),
            thumb_r,
            if enabled { IVORY } else { TERTIARY },
        );
    });
    changed
}

/// Segmented pill control (e.g. Off / Balanced / Warm / Detailed).
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    options: &[(T, &str)],
    enabled: bool,
) -> bool {
    let mut changed = false;
    let total_w = ui.available_width();
    let count = options.len().max(1) as f32;
    let (bg_rect, _) = ui.allocate_exact_size(vec2(total_w, 34.0), Sense::hover());
    ui.painter().rect_filled(bg_rect, 17.0, SURFACE2);

    let inner = bg_rect.shrink(3.0);
    let seg_w = inner.width() / count;
    for (i, &(val, label)) in options.iter().enumerate() {
        let seg = Rect::from_min_size(
            pos2(inner.left() + i as f32 * seg_w, inner.top()),
            vec2(seg_w, inner.height()),
        );
        let resp = ui.interact(
            seg,
            ui.make_persistent_id(("seg", label, i)),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        let resp = if enabled {
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            resp
        };
        let selected = *current == val;
        if selected {
            ui.painter().rect_filled(
                seg,
                14.0,
                if enabled { SURFACE4 } else { SURFACE3 },
            );
        } else if enabled && resp.hovered() {
            ui.painter().rect_filled(seg, 14.0, alpha(SURFACE3, 0.7));
        }
        let color = if !enabled {
            TERTIARY
        } else if selected {
            IVORY
        } else if resp.hovered() {
            IVORY
        } else {
            SECONDARY
        };
        text_at(
            ui,
            ui.painter(),
            seg.center(),
            Align2::CENTER_CENTER,
            label,
            if selected { medium(12.5) } else { body(12.5) },
            color,
            seg_w - 8.0,
        );
        if enabled && resp.clicked() && !selected {
            *current = val;
            changed = true;
        }
    }
    changed
}

/// Thin rounded horizontal level bar.
pub fn level_bar(painter: &Painter, rect: Rect, fraction: f32, color: Color32) {
    painter.rect_filled(rect, rect.height() / 2.0, SURFACE3);
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.005 {
        let mut filled = rect;
        filled.set_width((rect.width() * f).max(rect.height()));
        painter.rect_filled(filled, rect.height() / 2.0, color);
    }
}

// MARK: - Crisp Vector Icons

#[derive(Clone, Copy)]
pub enum Icon {
    Sound,
    Atmos,
    Parametric,
    Devices,
    Settings,
    Headphones,
    Speaker,
    Check,
    Refresh,
    Download,
}

pub fn icon(painter: &Painter, rect: Rect, kind: Icon, color: Color32) {
    let stroke = Stroke::new(1.55_f32, color);
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    match kind {
        Icon::Sound => {
            // 3 vertical equalizer sliders
            for (i, knob_y) in [(-0.62_f32, -0.25_f32), (0.0, 0.30), (0.62, -0.10)] {
                let x = c.x + i * s;
                painter.line_segment([pos2(x, c.y - s * 0.8), pos2(x, c.y + s * 0.8)], stroke);
                painter.circle_filled(pos2(x, c.y + knob_y * s), 2.3, color);
            }
        }
        Icon::Atmos => {
            // 3D spatial dome with elevated orbital ring and floating zenith node
            painter.circle_stroke(c, s * 0.80, Stroke::new(1.35_f32, alpha(color, 0.72)));
            let pts: Vec<Pos2> = (0..=20)
                .map(|i| {
                    let a = (i as f32 / 20.0) * std::f32::consts::TAU;
                    pos2(c.x + s * 0.80 * a.cos(), c.y + s * 0.30 * a.sin())
                })
                .collect();
            painter.add(Shape::line(pts, stroke));
            painter.circle_filled(pos2(c.x + s * 0.28, c.y - s * 0.42), 2.3, color);
        }
        Icon::Parametric => {
            // Smooth bell filter curve
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let t = i as f32 / 16.0;
                    let x = c.x - s * 0.85 + t * s * 1.7;
                    let bell = (-((t - 0.5) * 4.2).powi(2)).exp();
                    let y = c.y + s * 0.45 - bell * s * 1.05;
                    pos2(x, y)
                })
                .collect();
            painter.add(Shape::line(pts, stroke));
            painter.circle_filled(pos2(c.x, c.y - s * 0.6), 2.0, color);
        }
        Icon::Devices | Icon::Headphones => {
            let r = s * 0.68;
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = std::f32::consts::PI + (i as f32 / 16.0) * std::f32::consts::PI;
                    pos2(c.x + r * a.cos(), c.y + s * 0.1 + r * a.sin())
                })
                .collect();
            painter.add(Shape::line(pts, stroke));
            painter.rect_filled(
                Rect::from_center_size(pos2(c.x - r, c.y + s * 0.32), vec2(s * 0.34, s * 0.64)),
                2.5,
                color,
            );
            painter.rect_filled(
                Rect::from_center_size(pos2(c.x + r, c.y + s * 0.32), vec2(s * 0.34, s * 0.64)),
                2.5,
                color,
            );
        }
        Icon::Speaker => {
            let box_r = Rect::from_center_size(c, vec2(s * 1.25, s * 1.65));
            painter.rect_stroke(box_r, 3.0, stroke);
            painter.circle_stroke(pos2(c.x, c.y + s * 0.22), s * 0.34, stroke);
            painter.circle_filled(pos2(c.x, c.y - s * 0.42), s * 0.12, color);
        }
        Icon::Settings => {
            painter.circle_stroke(c, s * 0.35, stroke);
            for k in 0..6 {
                let a = k as f32 * std::f32::consts::TAU / 6.0;
                let p1 = pos2(c.x + s * 0.52 * a.cos(), c.y + s * 0.52 * a.sin());
                let p2 = pos2(c.x + s * 0.82 * a.cos(), c.y + s * 0.82 * a.sin());
                painter.line_segment([p1, p2], Stroke::new(1.8_f32, color));
            }
        }
        Icon::Check => {
            painter.add(Shape::line(
                vec![
                    pos2(c.x - s * 0.5, c.y),
                    pos2(c.x - s * 0.12, c.y + s * 0.38),
                    pos2(c.x + s * 0.55, c.y - s * 0.36),
                ],
                stroke,
            ));
        }
        Icon::Refresh => {
            let r = s * 0.68;
            let pts: Vec<Pos2> = (0..=18)
                .map(|i| {
                    let a = -0.55 + (i as f32 / 18.0) * (std::f32::consts::TAU - 1.15);
                    pos2(c.x + r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            if let Some(&tip) = pts.last() {
                painter.add(Shape::line(pts, stroke));
                painter.line_segment([tip, pos2(tip.x - s * 0.32, tip.y - s * 0.10)], stroke);
                painter.line_segment([tip, pos2(tip.x - s * 0.04, tip.y - s * 0.36)], stroke);
            }
        }
        Icon::Download => {
            painter.line_segment([pos2(c.x, c.y - s * 0.72), pos2(c.x, c.y + s * 0.34)], stroke);
            painter.add(Shape::line(
                vec![
                    pos2(c.x - s * 0.38, c.y - s * 0.04),
                    pos2(c.x, c.y + s * 0.36),
                    pos2(c.x + s * 0.38, c.y - s * 0.04),
                ],
                stroke,
            ));
            painter.line_segment(
                [pos2(c.x - s * 0.56, c.y + s * 0.68), pos2(c.x + s * 0.56, c.y + s * 0.68)],
                stroke,
            );
        }
    }
}
