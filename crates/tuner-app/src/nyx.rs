//! Nyx pixel-art nebula background with OKLab colour presets, faithful to Playd & Money.
//! Artwork from t3-nyx-theme by Deepusleepy (MIT, assets/NYX-LICENSE.txt).

use eframe::egui::{
    self, pos2, vec2, Color32, ColorImage, Painter, Rect, Rounding, Shape, Stroke, TextureHandle,
    TextureOptions,
};
use eframe::epaint::RectShape;
use std::collections::HashMap;

pub const SOURCE_W: usize = 480;
pub const SOURCE_H: usize = 270;
pub const TILE: f32 = 4.0;
pub const LICENSE: &str = include_str!("../../../assets/NYX-LICENSE.txt");

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Preset {
    Nyx,
    Ember,
    Aurora,
    Ocean,
    Rose,
    Gold,
    Silver,
}

impl Preset {
    pub const ALL: [Preset; 7] = [
        Preset::Nyx,
        Preset::Ember,
        Preset::Aurora,
        Preset::Ocean,
        Preset::Rose,
        Preset::Gold,
        Preset::Silver,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Preset::Nyx => "nyx",
            Preset::Ember => "ember",
            Preset::Aurora => "aurora",
            Preset::Ocean => "ocean",
            Preset::Rose => "rose",
            Preset::Gold => "gold",
            Preset::Silver => "silver",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Preset::Nyx => "Nyx",
            Preset::Ember => "Ember",
            Preset::Aurora => "Aurora",
            Preset::Ocean => "Ocean",
            Preset::Rose => "Rose",
            Preset::Gold => "Gold",
            Preset::Silver => "Silver",
        }
    }

    pub fn from_key(key: &str) -> Preset {
        Preset::ALL
            .into_iter()
            .find(|p| p.key().eq_ignore_ascii_case(key))
            .unwrap_or(Preset::Nyx)
    }

    fn hues(self) -> Option<(f64, f64)> {
        match self {
            Preset::Nyx => None,
            Preset::Ember => Some((38.0, 65.0)),
            Preset::Aurora => Some((150.0, 195.0)),
            Preset::Ocean => Some((235.0, 210.0)),
            Preset::Rose => Some((355.0, 325.0)),
            Preset::Gold => Some((85.0, 60.0)),
            Preset::Silver => Some((0.0, 0.0)),
        }
    }

    fn tint(self) -> Option<Tint> {
        let (main, second) = self.hues()?;
        Some(Tint {
            primary_hue: main.to_radians(),
            secondary_hue: second.to_radians(),
            chroma: if self == Preset::Silver { 0.0 } else { 0.12 },
        })
    }
}

pub fn dim_for_visibility(visibility: f32) -> f32 {
    0.92 - 0.56 * visibility.clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
struct Tint {
    primary_hue: f64,
    secondary_hue: f64,
    chroma: f64,
}

fn oklab(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let linear = |v: f64| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (lr, lg, lb) = (linear(r), linear(g), linear(b));
    let l = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb).cbrt();
    let m = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb).cbrt();
    let s = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb).cbrt();
    (
        0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    )
}

fn from_oklab(lightness: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let srgb = |v: f64| {
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    let (mut a, mut b) = (a, b);
    for _ in 0..40 {
        let l = (lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let m = (lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let s = (lightness - 0.0894841775 * a - 1.291485548 * b).powi(3);
        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let bl = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;
        if [r, g, bl].iter().all(|v| (-0.000001..=1.000001).contains(v)) {
            return (
                srgb(r.clamp(0.0, 1.0)),
                srgb(g.clamp(0.0, 1.0)),
                srgb(bl.clamp(0.0, 1.0)),
            );
        }
        a *= 0.85;
        b *= 0.85;
    }
    let grey = lightness.max(0.0).powi(3);
    (grey, grey, grey)
}

fn gap(from: f64, to: f64) -> f64 {
    (to - from + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
}

fn hue_of(r: f64, g: f64, b: f64) -> f64 {
    let (_, a, b) = oklab(r, g, b);
    b.atan2(a)
}

impl Tint {
    fn recolor(&self, rgb: [u8; 3]) -> [u8; 3] {
        let (r, g, b) = (
            rgb[0] as f64 / 255.0,
            rgb[1] as f64 / 255.0,
            rgb[2] as f64 / 255.0,
        );
        let (lightness, a, bb) = oklab(r, g, b);
        let chroma = a.hypot(bb);
        let (hue, new_chroma) = if chroma < 0.015 {
            (self.primary_hue, if self.chroma == 0.0 { 0.0 } else { chroma })
        } else {
            let violet = hue_of(0x7D as f64 / 255.0, 0x45 as f64 / 255.0, 0xC2 as f64 / 255.0);
            let blue = hue_of(0x6F as f64 / 255.0, 0x8C as f64 / 255.0, 1.0);
            let span = gap(blue, violet);
            let offset = gap(blue, bb.atan2(a));
            let t = if span == 0.0 {
                1.0
            } else {
                (offset / span).clamp(0.0, 1.0)
            };
            (
                self.secondary_hue + gap(self.secondary_hue, self.primary_hue) * t,
                chroma * (self.chroma / 0.10).min(1.25),
            )
        };
        let (r, g, b) = from_oklab(lightness, new_chroma * hue.cos(), new_chroma * hue.sin());
        [
            (r * 255.0).round() as u8,
            (g * 255.0).round() as u8,
            (b * 255.0).round() as u8,
        ]
    }
}

fn focus(seed: u8) -> (f32, f32) {
    match seed {
        3 => (0.68, 0.24),
        5 => (0.58, 0.34),
        7 => (0.36, 0.56),
        _ => (0.62, 0.30),
    }
}

fn crop_for(width: f32, height: f32, seed: u8) -> (usize, usize, usize, usize, f32) {
    let tile = TILE
        .max(width / SOURCE_W as f32)
        .max(height / SOURCE_H as f32);
    let columns = ((width / tile).ceil() as usize).clamp(1, SOURCE_W);
    let rows = ((height / tile).ceil() as usize).clamp(1, SOURCE_H);
    if seed == 0 {
        return (SOURCE_W - columns, SOURCE_H - rows, columns, rows, tile);
    }
    let (fx, fy) = focus(seed);
    let left = ((fx * SOURCE_W as f32 - columns as f32 / 2.0)
        .round()
        .max(0.0) as usize)
        .min(SOURCE_W - columns);
    let top = ((fy * SOURCE_H as f32 - rows as f32 / 2.0)
        .round()
        .max(0.0) as usize)
        .min(SOURCE_H - rows);
    (left, top, columns, rows, tile)
}

fn corner_inset(offset_from_near_edge: f32, radius: f32) -> f32 {
    if radius <= 0.0 || offset_from_near_edge >= radius {
        return 0.0;
    }
    let d = radius - offset_from_near_edge.max(0.0);
    radius - (radius * radius - d * d).max(0.0).sqrt()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GridKey {
    seed: u8,
    width_tenths: i32,
    height_tenths: i32,
    radius_tenths: i32,
}

struct CachedGrid {
    uv: Rect,
    segments: Vec<(f32, f32, f32, f32)>,
}

pub struct Field {
    source: Option<Vec<[u8; 3]>>,
    textures: HashMap<Preset, TextureHandle>,
    grids: HashMap<GridKey, CachedGrid>,
}

impl Field {
    pub fn new() -> Field {
        let source = image::load_from_memory_with_format(
            include_bytes!("../../../assets/nyx-nebula.png"),
            image::ImageFormat::Png,
        )
        .ok()
        .map(|img| img.to_rgb8())
        .filter(|img| img.width() as usize == SOURCE_W && img.height() as usize == SOURCE_H)
        .map(|img| img.pixels().map(|p| p.0).collect());
        Field {
            source,
            textures: HashMap::new(),
            grids: HashMap::new(),
        }
    }

    fn texture(&mut self, ctx: &egui::Context, preset: Preset) -> Option<TextureHandle> {
        if let Some(tex) = self.textures.get(&preset) {
            return Some(tex.clone());
        }
        let source = self.source.as_ref()?;
        let tint = preset.tint();
        let mut mapped: HashMap<[u8; 3], [u8; 3]> = HashMap::new();
        let mut rgb = Vec::with_capacity(SOURCE_W * SOURCE_H * 3);
        for pixel in source {
            let out = match &tint {
                Some(t) => *mapped.entry(*pixel).or_insert_with(|| t.recolor(*pixel)),
                None => *pixel,
            };
            rgb.extend_from_slice(&out);
        }
        let image = ColorImage::from_rgb([SOURCE_W, SOURCE_H], &rgb);
        let tex = ctx.load_texture(format!("nyx-{}", preset.key()), image, TextureOptions::NEAREST);
        self.textures.insert(preset, tex.clone());
        Some(tex)
    }

    fn grid_for(&mut self, rect: Rect, radius: f32, seed: u8) -> &CachedGrid {
        let key = GridKey {
            seed,
            width_tenths: (rect.width() * 10.0).round() as i32,
            height_tenths: (rect.height() * 10.0).round() as i32,
            radius_tenths: (radius * 10.0).round() as i32,
        };
        if !self.grids.contains_key(&key) {
            if self.grids.len() >= 32 {
                self.grids.clear();
            }
            let (left, top, columns, rows, tile) = crop_for(rect.width(), rect.height(), seed);
            let size = vec2(columns as f32 * tile, rows as f32 * tile);
            let local_rect = Rect::from_min_size(pos2(0.0, 0.0), rect.size());
            let target = if seed == 0 {
                Rect::from_min_size(local_rect.max - size, size)
            } else {
                Rect::from_min_size(local_rect.min, size)
            };
            let u = |x: f32| (left as f32 + (x - target.left()) / tile) / SOURCE_W as f32;
            let v = |y: f32| (top as f32 + (y - target.top()) / tile) / SOURCE_H as f32;
            let uv = Rect::from_min_max(
                pos2(u(local_rect.left()), v(local_rect.top())),
                pos2(u(local_rect.right()), v(local_rect.bottom())),
            );
            let mut segments = Vec::new();
            let mut x = target.left();
            while x <= local_rect.right() {
                if x >= local_rect.left() {
                    let mid = x + 0.5;
                    let inset = corner_inset((mid - local_rect.left()).min(local_rect.right() - mid), radius);
                    if local_rect.top() + inset < local_rect.bottom() - inset {
                        segments.push((x, local_rect.top() + inset, x + 1.0, local_rect.bottom() - inset));
                    }
                }
                x += tile;
            }
            let mut y = target.top();
            while y <= local_rect.bottom() {
                if y >= local_rect.top() {
                    let mid = y + 0.5;
                    let inset = corner_inset((mid - local_rect.top()).min(local_rect.bottom() - mid), radius);
                    if local_rect.left() + inset < local_rect.right() - inset {
                        segments.push((local_rect.left() + inset, y, local_rect.right() - inset, y + 1.0));
                    }
                }
                y += tile;
            }
            self.grids.insert(key, CachedGrid { uv, segments });
        }
        &self.grids[&key]
    }

    pub fn paint(
        &mut self,
        ctx: &egui::Context,
        painter: &Painter,
        rect: Rect,
        radius: f32,
        seed: u8,
        preset: Preset,
        dim: f32,
    ) {
        let Some(texture) = self.texture(ctx, preset) else {
            painter.rect_filled(rect, radius, Color32::BLACK);
            return;
        };
        let grid = self.grid_for(rect, radius, seed);
        let rounding = Rounding::same(radius);
        painter.add(RectShape {
            rect,
            rounding,
            fill: Color32::WHITE,
            stroke: Stroke::NONE,
            blur_width: 0.0,
            fill_texture_id: texture.id(),
            uv: grid.uv,
        });

        let origin = rect.min.to_vec2();
        let lines: Vec<Shape> = grid
            .segments
            .iter()
            .map(|&(x0, y0, x1, y1)| {
                Shape::rect_filled(
                    Rect::from_min_max(pos2(x0, y0) + origin, pos2(x1, y1) + origin),
                    0.0,
                    Color32::BLACK,
                )
            })
            .collect();
        painter.extend(lines);
        if dim > 0.0 {
            painter.rect_filled(
                rect,
                rounding,
                Color32::from_black_alpha((dim.clamp(0.0, 1.0) * 255.0).round() as u8),
            );
        }
    }
}
