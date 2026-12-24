use std::path::{Path, PathBuf};
use std::{fs, io};

use eframe::egui::{
    Align, Align2, Color32, Label, Layout, Rect, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::lang::{Language, t};
use crate::rules::Auto;
use crate::store::replace;
use crate::theme::{self, Style, TEXT, TEXT_2, TEXT_3, icon, mix, white};
use crate::widgets::{Knob, focus_ring, parse_number, segmented, switch, text_button};

pub const ZOOMS: [f32; 4] = [0.9, 1.0, 1.1, 1.25];
const HUES: [f32; 7] = [350.0, 25.0, 48.0, 145.0, 190.0, 222.0, 285.0];
const PAD: f32 = 20.0;

/// Preferencias de la app. Ninguna afecta a lo que se envía a los auriculares.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub style: Style,
    /// Tono principal en grados. `None` lo deduce del sonido del perfil.
    pub hue: Option<f32>,
    /// Tono secundario del fondo. `None` lo deduce del principal.
    pub second_hue: Option<f32>,
    pub vividness: f32,
    pub glow: f32,
    pub light: f32,
    pub speed: f32,
    pub reduce_motion: bool,
    pub zoom: f32,
    /// Tamaño de la ventana al cerrar, sin contar el tamaño de la interfaz.
    pub window: [f32; 2],
    /// Carpeta de perfiles elegida. `None` usa la de la app.
    pub profiles_dir: Option<PathBuf>,
    /// Perfiles automáticos por app.
    pub auto: Auto,
    /// La gráfica suma el ecualizador a la respuesta de los Rays.
    pub real: bool,
    /// Barra lateral estrecha, solo con iconos.
    pub narrow: bool,
    /// Lista de perfiles recogida.
    pub folded: bool,
    /// Al cerrar la ventana, la app sigue en la bandeja.
    pub to_tray: bool,
    /// Ya se avisó de que la app sigue en la bandeja.
    pub tray_noted: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            style: Style::default(),
            hue: None,
            second_hue: None,
            vividness: 0.58,
            glow: 1.0,
            light: 1.0,
            speed: 1.0,
            reduce_motion: false,
            zoom: 1.0,
            window: [1120.0, 720.0],
            profiles_dir: None,
            auto: Auto::default(),
            real: true,
            narrow: false,
            folded: false,
            to_tray: true,
            tray_noted: false,
        }
    }
}

/// Lo que la página pide a la app.
pub enum Action {
    PickFolder,
    DefaultFolder,
    OpenProfiles,
    OpenData,
    Startup(bool),
}

impl Settings {
    fn sanitized(mut self) -> Self {
        let neutral = Self::default();
        let fit = |v: f32, lo: f32, hi: f32, other: f32| if v.is_finite() { v.clamp(lo, hi) } else { other };
        let hue = |h: Option<f32>| h.filter(|h| h.is_finite()).map(|h| h.rem_euclid(360.0));
        (self.hue, self.second_hue) = (hue(self.hue), hue(self.second_hue));
        self.vividness = fit(self.vividness, 0.0, 0.9, neutral.vividness);
        self.glow = fit(self.glow, 0.0, 1.5, neutral.glow);
        self.light = fit(self.light, 0.0, 2.0, neutral.light);
        self.speed = fit(self.speed, 0.0, 3.0, neutral.speed);
        self.window = [fit(self.window[0], 960.0, 8000.0, 1120.0), fit(self.window[1], 640.0, 8000.0, 720.0)];
        self.auto = self.auto.sanitized();
        self.zoom = fit(self.zoom, ZOOMS[0], ZOOMS[3], neutral.zoom);
        self
    }

    /// Un archivo dañado se aparta y se usan los valores por defecto.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("ajustes.json");
        let Ok(text) = fs::read_to_string(&path) else { return Self::default() };
        serde_json::from_str::<Self>(&text).map(Self::sanitized).unwrap_or_else(|_| {
            let _ = fs::rename(&path, dir.join("ajustes-dañados.json"));
            Self::default()
        })
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        replace(&dir.join("ajustes.json"), serde_json::to_string_pretty(self)?.as_bytes())
    }

    /// Color de los iconos de la lista: cada perfil el suyo, o gris en los estilos sobrios.
    pub fn icon(&self, tilt: f32) -> Color32 {
        if self.style == Style::Gradient { self.accent(tilt) } else { TEXT_2 }
    }

    pub fn accent(&self, tilt: f32) -> Color32 {
        if self.style == Style::Graphite {
            return Color32::from_rgb(168, 168, 176);
        }
        theme::color(self.hue.unwrap_or_else(|| theme::hue(tilt)), self.vividness)
    }

    pub fn second(&self, tilt: f32) -> Color32 {
        match self.second_hue {
            Some(hue) => theme::color(hue, self.vividness),
            None => theme::companion(self.accent(tilt)),
        }
    }

    fn reset_look(&mut self) {
        let look = Self::default();
        *self = Self {
            style: look.style,
            hue: look.hue,
            second_hue: look.second_hue,
            vividness: look.vividness,
            glow: look.glow,
            light: look.light,
            speed: look.speed,
            reduce_motion: look.reduce_motion,
            zoom: look.zoom,
            ..self.clone()
        };
    }

    /// Página de ajustes. Los cambios se ven al momento.
    pub fn show(&mut self, ui: &mut Ui, area: Rect, colors: [Color32; 2], profiles_dir: &Path, startup: bool) -> Option<Action> {
        let mut action = None;
        let paint = ui.painter();
        paint.text(pos2(area.left(), area.top() + 16.0), Align2::LEFT_CENTER, t!("Ajustes"), theme::semibold(27.0), TEXT);
        let note = t!("Solo cambian la app. Nada de esto se envía a tus Rays");
        paint.text(pos2(area.left(), area.top() + 51.0), Align2::LEFT_CENTER, note, theme::regular(13.0), TEXT_2);
        let corner = Rect::from_min_max(pos2(area.right() - 220.0, area.top()), pos2(area.right(), area.top() + 36.0));
        inside(ui, corner, Layout::right_to_left(Align::Center), |ui| {
            if text_button(ui, icon::RESET, t!("Restablecer aspecto")).clicked() {
                self.reset_look();
            }
        });

        let body = Rect::from_min_max(pos2(area.left(), area.top() + 80.0), area.max);
        inside(ui, body, Layout::top_down(Align::Min), |ui| {
            ScrollArea::vertical().id_salt("ajustes").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                card(ui, t!("Estilo"), 32.0, |ui, rect| {
                    inside(ui, rect, Layout::left_to_right(Align::Center), |ui| {
                        let mut at = Style::ALL.iter().position(|s| *s == self.style).unwrap_or(0);
                        if segmented(ui, t!("Estilo"), &[t!("Degradado"), t!("Negro"), t!("Grafito")], &mut at) {
                            self.style = Style::ALL[at];
                        }
                        ui.add_space(12.0);
                        let note = match self.style {
                            Style::Gradient => t!("El fondo sigue al sonido del perfil"),
                            Style::Black => t!("Fondo liso, con color solo en la curva y los controles"),
                            Style::Graphite => t!("Gris liso, sin color"),
                        };
                        ui.label(RichText::new(note).font(theme::regular(12.5)).color(TEXT_2));
                    });
                });
                if self.style != Style::Graphite {
                    card(ui, "Color", 128.0, |ui, rect| {
                        let [left, right] = split(rect, 36.0);
                        hue_picker(ui, left, t!("Principal"), t!("según el sonido del perfil"), &mut self.hue, colors[0]);
                        if self.style == Style::Gradient {
                            hue_picker(ui, right, t!("Secundario"), t!("según el principal"), &mut self.second_hue, colors[1]);
                        }
                    });
                }
                if self.style == Style::Gradient {
                    card(ui, t!("Degradado"), 56.0, |ui, rect| {
                        let sliders: [(&str, &mut f32, f32); 4] = [
                            (t!("Intensidad"), &mut self.glow, 1.5),
                            (t!("Viveza"), &mut self.vividness, 0.9),
                            (t!("Luz de fondo"), &mut self.light, 2.0),
                            (t!("Movimiento"), &mut self.speed, 3.0),
                        ];
                        let gap = 26.0;
                        let width = (rect.width() - gap * 3.0) / 4.0;
                        for (i, (label, value, max)) in sliders.into_iter().enumerate() {
                            let still = label == t!("Movimiento") && self.reduce_motion;
                            let at = Rect::from_min_size(rect.min + vec2(i as f32 * (width + gap), 0.0), vec2(width, 52.0));
                            inside(ui, at, Layout::top_down(Align::Min), |ui| {
                                let knob = Knob {
                                    label,
                                    range: 0.0..=max,
                                    log: false,
                                    bipolar: false,
                                    hues: false,
                                    enabled: !still,
                                    format: |v| format!("{:.0} %", v * 100.0),
                                    parse: |text| parse_number(text.trim().trim_end_matches('%')).map(|v| v / 100.0),
                                };
                                let shown = *value;
                                knob.show(ui, value, shown, colors[0]);
                            });
                        }
                    });
                }
                card(ui, t!("Interfaz"), if cfg!(windows) { 116.0 } else { 74.0 }, |ui, rect| {
                    let line = |n: f32| Rect::from_min_size(rect.min + vec2(0.0, n * 42.0), vec2(rect.width(), 32.0));
                    inside(ui, line(0.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.label(RichText::new(t!("Tamaño")).font(theme::regular(12.5)).color(TEXT_2));
                        let closest =
                            |z: f32| (0..ZOOMS.len()).min_by(|a, b| (ZOOMS[*a] - z).abs().total_cmp(&(ZOOMS[*b] - z).abs()));
                        let mut at = closest(self.zoom).unwrap_or(1);
                        if segmented(ui, t!("Tamaño"), &["90 %", "100 %", "110 %", "125 %"], &mut at) {
                            self.zoom = ZOOMS[at];
                        }
                        ui.add_space(28.0);
                        switch(ui, &mut self.reduce_motion, t!("Reducir movimiento"), colors[0]);
                        ui.label(RichText::new(t!("Reducir movimiento")).font(theme::regular(12.5)).color(TEXT_2));
                    });
                    inside(ui, line(1.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.label(RichText::new(t!("Idioma")).font(theme::regular(12.5)).color(TEXT_2));
                        let mut at = usize::from(self.language == Language::English);
                        if segmented(ui, t!("Idioma"), &["Español", "English"], &mut at) {
                            self.language = [Language::Spanish, Language::English][at];
                        }
                    });
                    if cfg!(windows) {
                        inside(ui, line(2.0), Layout::left_to_right(Align::Center), |ui| {
                            let mut on = startup;
                            if switch(ui, &mut on, t!("Iniciar con Windows"), colors[0]).changed() {
                                action = Some(Action::Startup(on));
                            }
                            let help = t!("Empieza escondida en la bandeja, lista para tus perfiles automáticos");
                            ui.label(RichText::new(t!("Iniciar con Windows")).font(theme::regular(12.5)).color(TEXT_2))
                                .on_hover_text(help);
                            ui.add_space(28.0);
                            switch(ui, &mut self.to_tray, t!("Seguir en la bandeja al cerrar"), colors[0]);
                            ui.label(
                                RichText::new(t!("Seguir en la bandeja al cerrar")).font(theme::regular(12.5)).color(TEXT_2),
                            );
                        });
                    }
                });
                card(ui, t!("Carpeta de perfiles"), 62.0, |ui, rect| {
                    let line = Rect::from_min_size(rect.min, vec2(rect.width(), 20.0));
                    inside(ui, line, Layout::top_down(Align::Min), |ui| {
                        let path = profiles_dir.display().to_string();
                        let text = RichText::new(&path).font(theme::regular(13.0)).color(TEXT);
                        ui.add(Label::new(text).truncate()).on_hover_text(path);
                    });
                    let buttons = Rect::from_min_max(rect.min + vec2(0.0, 30.0), rect.max);
                    inside(ui, buttons, Layout::left_to_right(Align::Center), |ui| {
                        if text_button(ui, icon::FOLDER, t!("Cambiar")).clicked() {
                            action = Some(Action::PickFolder);
                        }
                        if text_button(ui, icon::FOLDER_OPEN, t!("Abrir")).clicked() {
                            action = Some(Action::OpenProfiles);
                        }
                        if self.profiles_dir.is_some() && text_button(ui, icon::RESET, t!("Usar la de la app")).clicked() {
                            action = Some(Action::DefaultFolder);
                        }
                        if text_button(ui, icon::SAVE, t!("Respaldos y datos")).clicked() {
                            action = Some(Action::OpenData);
                        }
                    });
                });
                card(ui, t!("Atajos"), 84.0, |ui, rect| {
                    let keys = [
                        ("Ctrl+S", t!("Guardar")),
                        ("Ctrl+B", t!("Cambiar la gráfica")),
                        ("Ctrl+P", t!("Solo ver")),
                        ("Ctrl+L", t!("Barra lateral")),
                        ("Ctrl+N", t!("Nuevo perfil")),
                        ("Ctrl+D", t!("Duplicar")),
                        ("Ctrl+Z", t!("Deshacer")),
                        ("Ctrl+Y", t!("Rehacer")),
                        ("Ctrl+,", t!("Ajustes")),
                        (t!("Doble clic"), t!("Punto a 0 dB")),
                    ];
                    for (i, (key, what)) in keys.into_iter().enumerate() {
                        let (column, line) = ((i / 4) as f32, (i % 4) as f32);
                        let at = rect.min + vec2(column * rect.width() / 3.0, 8.0 + line * 22.0);
                        let end = ui.painter().text(at, Align2::LEFT_CENTER, key, theme::medium(12.0), TEXT).right();
                        ui.painter().text(pos2(end + 8.0, at.y), Align2::LEFT_CENTER, what, theme::regular(12.0), TEXT_2);
                    }
                });
                let version = concat!("Rays Tuner ", env!("CARGO_PKG_VERSION"));
                ui.label(RichText::new(version).font(theme::regular(12.0)).color(TEXT_3));
            });
        });
        action
    }
}

pub fn inside<R>(ui: &mut Ui, rect: Rect, layout: Layout, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(layout), add).inner
}

fn split(rect: Rect, gap: f32) -> [Rect; 2] {
    let size = vec2((rect.width() - gap) / 2.0, rect.height());
    [Rect::from_min_size(rect.min, size), Rect::from_min_size(rect.min + vec2(size.x + gap, 0.0), size)]
}

pub fn card(ui: &mut Ui, title: &str, height: f32, add: impl FnOnce(&mut Ui, Rect)) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height + 32.0 + PAD * 1.5), Sense::hover());
    ui.painter().rect_filled(rect, 16.0, theme::panel());
    ui.painter().rect_stroke(rect, 16.0, Stroke::new(1.0, white(0.055)), StrokeKind::Inside);
    ui.painter().text(rect.min + vec2(PAD, 22.0), Align2::LEFT_CENTER, title, theme::semibold(13.5), TEXT);
    let content = Rect::from_min_size(rect.min + vec2(PAD, 42.0), vec2(rect.width() - PAD * 2.0, height));
    add(&mut ui.new_child(UiBuilder::new().id_salt(title).max_rect(content)), content);
}

fn hue_picker(ui: &mut Ui, rect: Rect, name: &'static str, auto: &str, hue: &mut Option<f32>, current: Color32) {
    let y = rect.top() + 9.0;
    ui.painter().text(pos2(rect.left(), y), Align2::LEFT_CENTER, name, theme::regular(12.5), TEXT_2);
    if hue.is_none() {
        ui.painter().text(pos2(rect.right(), y), Align2::RIGHT_CENTER, format!("Auto, {auto}"), theme::regular(12.0), TEXT_3);
    }
    let row = Rect::from_min_size(rect.min + vec2(0.0, 26.0), vec2(rect.width(), 30.0));
    inside(ui, row, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (chip, response) = ui.allocate_exact_size(vec2(50.0, 26.0), Sense::click());
        let chosen = ui.ctx().animate_bool_with_time(response.id, hue.is_none(), 0.16);
        ui.painter().rect_filled(chip, 13.0, mix(white(0.08), current, chosen));
        let ink = mix(TEXT_2, theme::BASE, chosen);
        ui.painter().text(chip.center(), Align2::CENTER_CENTER, "Auto", theme::medium(12.0), ink);
        focus_ring(ui, &response, chip, 13.0);
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, hue.is_none(), t!("{} automático", name)));
        if response.clicked() {
            *hue = None;
        }
        for value in HUES {
            let (at, response) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
            let selected = *hue == Some(value);
            let grow = ui.ctx().animate_bool_with_time(response.id, selected || response.hovered(), 0.14);
            ui.painter().circle_filled(at.center(), 8.5 + 1.5 * grow, theme::color(value, 0.62));
            if selected {
                ui.painter().circle_stroke(at.center(), 12.5, Stroke::new(1.5, white(0.85)));
            }
            focus_ring(ui, &response, at, 13.0);
            response.widget_info(|| {
                WidgetInfo::selected(Role::RadioButton, true, selected, t!("{}, tono {}", name, format_args!("{:.0}", value)))
            });
            if response.clicked() {
                *hue = Some(value);
            }
        }
    });
    let slider = Rect::from_min_size(rect.min + vec2(0.0, 70.0), vec2(rect.width(), 52.0));
    inside(ui, slider, Layout::top_down(Align::Min), |ui| {
        let mut value = hue.unwrap_or_else(|| theme::hue_of(current));
        let shown = value;
        let knob = Knob {
            label: if name == t!("Principal") { t!("Tono principal") } else { t!("Tono secundario") },
            range: 0.0..=359.0,
            log: false,
            bipolar: false,
            hues: true,
            enabled: true,
            format: |v| format!("{v:.0}°"),
            parse: |text| parse_number(text.trim().trim_end_matches('°')),
        };
        ui.push_id(name, |ui| {
            if knob.show(ui, &mut value, shown, current).changed() && value != shown {
                *hue = Some(value);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_bad_and_partial_files() {
        let dir = std::env::temp_dir().join(format!("rays-settings-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        fs::write(dir.join("ajustes.json"), r#"{"glow": 99, "hue": -10, "desconocido": 1}"#).unwrap();
        let read = Settings::load(&dir);
        assert_eq!((read.glow, read.hue, read.zoom), (1.5, Some(350.0), 1.0));
        read.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), read);
        fs::write(dir.join("ajustes.json"), "{roto").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        assert!(dir.join("ajustes-dañados.json").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resetting_the_look_keeps_the_rest() {
        let folder = Some(PathBuf::from("x"));
        let mut s = Settings {
            hue: Some(3.0),
            style: Style::Graphite,
            to_tray: false,
            profiles_dir: folder.clone(),
            ..Settings::default()
        };
        s.reset_look();
        assert_eq!(s, Settings { to_tray: false, profiles_dir: folder, ..Settings::default() });
    }
}
