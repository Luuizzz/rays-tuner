use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, ecolor::Hsva};

use rays_core::Profile;
use serde::{Deserialize, Serialize};

pub const TEXT: Color32 = Color32::from_rgb(244, 244, 247);
pub const TEXT_2: Color32 = Color32::from_rgb(172, 172, 182);
pub const TEXT_3: Color32 = Color32::from_rgb(134, 134, 146);
pub const BASE: Color32 = Color32::from_rgb(15, 15, 18);
pub const WARN: Color32 = Color32::from_rgb(255, 190, 92);
pub const DANGER: Color32 = Color32::from_rgb(255, 107, 107);
pub const OK: Color32 = Color32::from_rgb(98, 214, 140);

pub mod icon {
    pub const HEADPHONES: &str = "\u{e0f1}";
    pub const PLUS: &str = "\u{e13d}";
    pub const COPY: &str = "\u{e09e}";
    pub const TRASH: &str = "\u{e18e}";
    pub const IMPORT: &str = "\u{e0b2}";
    pub const EXPORT: &str = "\u{e19e}";
    pub const MINIMIZE: &str = "\u{e11c}";
    pub const MAXIMIZE: &str = "\u{e167}";
    pub const CLOSE: &str = "\u{e1b2}";
    pub const REFRESH: &str = "\u{e145}";
    pub const RESET: &str = "\u{e148}";
    pub const SAVE: &str = "\u{e14d}";
    pub const UNDO: &str = "\u{e2a1}";
    pub const SETTINGS: &str = "\u{e154}";
    pub const FOLDER: &str = "\u{e0d7}";
    pub const FOLDER_OPEN: &str = "\u{e247}";
    pub const REDO: &str = "\u{e2a0}";
    pub const PANEL: &str = "\u{e12a}";
    pub const RIGHT: &str = "\u{e06f}";
    pub const SEARCH: &str = "\u{e151}";
    pub const AUTO: &str = "\u{e1b4}";
    pub const DOWN: &str = "\u{e06d}";
    pub const PAUSE: &str = "\u{e12e}";
    pub const PENCIL: &str = "\u{e1f9}";
    pub const PLAY: &str = "\u{e13c}";
    pub const PROFILE: &str = "\u{e29a}";
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    #[default]
    Gradient,
    Black,
    Graphite,
}

impl Style {
    pub const ALL: [Self; 3] = [Self::Gradient, Self::Black, Self::Graphite];

    /// Número del icono dentro del ejecutable, el mismo que en `build.rs`.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn icon(self) -> u16 {
        match self {
            Self::Gradient => 1,
            Self::Black => 2,
            Self::Graphite => 3,
        }
    }

    pub fn icon_png(self) -> &'static [u8] {
        match self {
            Self::Gradient => include_bytes!("../assets/icon.png"),
            Self::Black => include_bytes!("../assets/icon-negro.png"),
            Self::Graphite => include_bytes!("../assets/icon-grafito.png"),
        }
    }

    /// Fondo liso del estilo. `None` si es el degradado.
    pub fn flat(self) -> Option<Color32> {
        match self {
            Self::Gradient => None,
            Self::Black => Some(Color32::from_rgb(8, 8, 9)),
            Self::Graphite => Some(Color32::from_rgb(27, 27, 29)),
        }
    }
}

static ON_BLACK: AtomicBool = AtomicBool::new(false);

pub fn set_style(style: Style) {
    ON_BLACK.store(style == Style::Black, Ordering::Relaxed);
}

/// Relleno de las tarjetas: oscurece el fondo, salvo en negro, donde lo aclara un poco.
pub fn panel() -> Color32 {
    if ON_BLACK.load(Ordering::Relaxed) { white(0.02) } else { Color32::from_black_alpha(72) }
}

/// Blanco translúcido, para superficies sobre el fondo animado.
pub fn white(alpha: f32) -> Color32 {
    Color32::from_white_alpha((alpha * 255.0) as u8)
}

pub fn alpha(color: Color32, alpha: f32) -> Color32 {
    color.gamma_multiply(alpha)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// Inclinación tonal entre -1 (brillante) y 1 (con cuerpo). El color de la app sale de aquí.
pub fn tilt(profile: &Profile) -> f32 {
    let average = |freqs: [f64; 4]| freqs.iter().map(|f| profile.response_db(*f)).sum::<f64>() / 4.0;
    let low = average([35.0, 60.0, 110.0, 200.0]);
    let high = average([3000.0, 5500.0, 9000.0, 14_000.0]);
    (((low - high) / 5.0) as f32).clamp(-1.0, 1.0)
}

/// Graves en naranja, equilibrio en violeta y agudos en cian.
pub fn hue(tilt: f32) -> f32 {
    (if tilt >= 0.0 { 258.0 + tilt * 127.0 } else { 258.0 + tilt * 70.0 }).rem_euclid(360.0)
}

pub fn color(hue: f32, vividness: f32) -> Color32 {
    Hsva::new((hue / 360.0).rem_euclid(1.0), vividness, 1.0, 1.0).into()
}

pub fn hue_of(color: Color32) -> f32 {
    Hsva::from(color).h * 360.0
}

/// Color frío que acompaña al principal en el fondo.
pub fn companion(accent: Color32) -> Color32 {
    mix(Color32::from_rgb(accent.b(), accent.r(), accent.g()), Color32::from_rgb(82, 97, 158), 0.6)
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let files: [(&str, &'static [u8]); 4] = [
        ("regular", include_bytes!("../assets/fonts/Inter-Regular.ttf")),
        ("medium", include_bytes!("../assets/fonts/Inter-Medium.ttf")),
        ("semibold", include_bytes!("../assets/fonts/Inter-SemiBold.ttf")),
        ("icons", include_bytes!("../assets/fonts/lucide.ttf")),
    ];
    for (name, bytes) in files {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
        fonts.families.insert(FontFamily::Name(name.into()), vec![name.into()]);
    }
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, vec!["regular".into()]);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.interaction.selectable_labels = false;
        style.interaction.tooltip_delay = 0.35;
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        let v = &mut style.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = Color32::from_rgb(38, 38, 44);
        v.window_stroke = Stroke::new(1.0, white(0.08));
        v.menu_corner_radius = CornerRadius::same(9);
        v.window_corner_radius = CornerRadius::same(14);
        v.selection.bg_fill = white(0.22);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.text_edit_bg_color = Some(Color32::TRANSPARENT);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.bg_fill = Color32::TRANSPARENT;
            w.weak_bg_fill = Color32::TRANSPARENT;
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = CornerRadius::same(6);
            w.expansion = 0.0;
        }
        v.widgets.hovered.weak_bg_fill = white(0.08);
        v.widgets.active.weak_bg_fill = white(0.12);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rays_core::Band;

    #[test]
    fn tilt_follows_the_sound() {
        let mut p = Profile::flat("x");
        assert_eq!(tilt(&p), 0.0);
        p.bands[0] = Band::peaking(60.0, 8.0, 0.6);
        assert!(tilt(&p) > 0.3);
        p.bands[0] = Band::peaking(7000.0, 8.0, 0.6);
        assert!(tilt(&p) < -0.3);
    }
}
