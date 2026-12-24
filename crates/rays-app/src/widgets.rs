use std::ops::RangeInclusive;

use eframe::egui::{
    Align2, Color32, CursorIcon, DragValue, EventFilter, Id, Key, Mesh, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, vec2,
};

use crate::theme::{self, TEXT, TEXT_2, alpha, mix, white};

fn fade(ui: &Ui, response: &Response, name: &str, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(response.id.with(name), on, 0.14)
}

pub fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: f32) {
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), radius + 2.0, Stroke::new(1.5, white(0.7)), StrokeKind::Outside);
    }
}

/// Botón cuadrado con icono. `label` se muestra al pasar el ratón y lo leen los lectores de pantalla.
pub fn icon_button(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), sense);
    paint_icon_button(ui, rect, &response, icon, enabled, white(0.10));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    response.on_hover_text(label)
}

pub fn paint_icon_button(ui: &Ui, rect: Rect, response: &Response, icon: &str, enabled: bool, hover_fill: Color32) {
    let hover = fade(ui, response, "hover", enabled && response.hovered());
    let press = fade(ui, response, "press", response.is_pointer_button_down_on());
    ui.painter().rect_filled(rect, 8.0, alpha(hover_fill, hover));
    let color = if enabled { mix(TEXT_2, TEXT, hover) } else { white(0.20) };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, theme::icons(16.0 - press), color);
    focus_ring(ui, response, rect, 8.0);
}

pub fn text_button(ui: &mut Ui, icon: &str, label: &str) -> Response {
    text_button_if(ui, icon, label, true)
}

pub fn text_button_if(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> Response {
    let ink = if enabled { TEXT } else { white(0.35) };
    label_button(ui, icon, label, enabled, |hover| (white(if enabled { 0.08 + 0.06 * hover } else { 0.05 }), ink))
}

/// La acción principal de la pantalla.
pub fn primary_button(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> Response {
    let ink = if enabled { theme::BASE } else { white(0.35) };
    label_button(ui, icon, label, enabled, |hover| (if enabled { white(0.92 + 0.08 * hover) } else { white(0.07) }, ink))
}

fn label_button(ui: &mut Ui, icon: &str, label: &str, enabled: bool, colors: impl Fn(f32) -> (Color32, Color32)) -> Response {
    let width = ui.painter().layout_no_wrap(label.into(), theme::medium(12.5), TEXT).size().x;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width + 42.0, 30.0), sense);
    let (fill, ink) = colors(fade(ui, &response, "hover", enabled && response.hovered()));
    let y = rect.center().y;
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().text(pos2(rect.left() + 18.0, y), Align2::CENTER_CENTER, icon, theme::icons(14.0), ink);
    ui.painter().text(pos2(rect.left() + 31.0, y), Align2::LEFT_CENTER, label, theme::medium(12.5), ink);
    focus_ring(ui, &response, rect, 8.0);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    response
}

pub fn switch(ui: &mut Ui, on: &mut bool, label: &str, accent: Color32) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time_and_easing(response.id, *on, 0.2, |t| 1.0 - (1.0 - t).powi(3));
    ui.painter().rect_filled(rect, 10.0, mix(Color32::from_rgb(66, 66, 76), accent, t));
    let x = rect.left() + 10.0 + t * 14.0;
    ui.painter().circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    focus_ring(ui, &response, rect, 10.0);
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, label));
    response
}

pub struct Knob<'a> {
    pub label: &'a str,
    pub range: RangeInclusive<f32>,
    pub log: bool,
    /// El relleno sale del cero en lugar del extremo izquierdo.
    pub bipolar: bool,
    /// El raíl muestra todos los tonos.
    pub hues: bool,
    pub enabled: bool,
    pub format: fn(f64) -> String,
    pub parse: fn(&str) -> Option<f64>,
}

impl Knob<'_> {
    fn to_unit(&self, v: f32) -> f32 {
        let (lo, hi) = (*self.range.start(), *self.range.end());
        let t = if self.log { (v / lo).ln() / (hi / lo).ln() } else { (v - lo) / (hi - lo) };
        t.clamp(0.0, 1.0)
    }

    fn at_unit(&self, t: f32) -> f32 {
        let (lo, hi) = (*self.range.start(), *self.range.end());
        let t = t.clamp(0.0, 1.0);
        if self.log { lo * (hi / lo).powf(t) } else { lo + (hi - lo) * t }
    }

    /// Etiqueta, valor editable y deslizador. `shown` es el valor animado que se dibuja.
    pub fn show(self, ui: &mut Ui, value: &mut f32, shown: f32, accent: Color32) -> Response {
        let width = ui.available_width();
        let space = ui.allocate_space(vec2(width, 52.0)).1;
        let ui = &mut ui.new_child(eframe::egui::UiBuilder::new().max_rect(space));
        let area = ui.max_rect();
        ui.painter().text(area.left_top() + vec2(0.0, 11.0), Align2::LEFT_CENTER, self.label, theme::regular(12.5), TEXT_2);

        let speed = if self.log { f64::from(*value) * 0.006 } else { 0.05 };
        let before = *value;
        let field = Rect::from_min_max(pos2(area.right() - 84.0, area.top()), pos2(area.right() + 6.0, area.top() + 22.0));
        ui.style_mut().override_font_id = Some(theme::medium(13.0));
        let drag = DragValue::new(value).speed(speed).range(self.range.clone()).custom_formatter(|v, _| (self.format)(v));
        let layout = eframe::egui::Layout::right_to_left(eframe::egui::Align::Center);
        let builder = eframe::egui::UiBuilder::new().max_rect(field).layout(layout);
        let number = ui.scope_builder(builder, |ui| ui.add_enabled(self.enabled, drag.custom_parser(self.parse))).inner;

        let track = Rect::from_min_max(pos2(area.left(), area.top() + 28.0), pos2(area.right(), area.top() + 50.0));
        let sense = if self.enabled { Sense::click_and_drag() } else { Sense::hover() };
        let mut response = ui.interact(track, Id::unique(("knob", self.label)), sense).on_hover_cursor(CursorIcon::PointingHand);
        let inner = track.shrink2(vec2(8.0, 0.0));
        if self.enabled {
            let held = response.is_pointer_button_down_on() || response.dragged() || response.clicked();
            if let Some(p) = response.interact_pointer_pos().filter(|_| held) {
                *value = self.at_unit((p.x - inner.left()) / inner.width());
            }
            if self.bipolar && response.double_clicked() {
                *value = 0.0;
            }
            if response.has_focus() {
                let filter = EventFilter { horizontal_arrows: true, ..Default::default() };
                ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
                let steps = ui.input(|i| i.num_presses(Key::ArrowRight) as f32 - i.num_presses(Key::ArrowLeft) as f32);
                if steps != 0.0 {
                    *value = self.at_unit(self.to_unit(*value) + steps * 0.01);
                }
            }
        }
        if *value != before {
            response.mark_changed();
        }

        let shown = if response.dragged() || number.dragged() { *value } else { shown };
        let hover = fade(ui, &response, "hover", self.enabled && (response.hovered() || response.dragged()));
        let y = track.center().y;
        let x = |v: f32| inner.left() + inner.width() * self.to_unit(v);
        let rail = Rect::from_min_max(pos2(track.left(), y - 2.0), pos2(track.right(), y + 2.0));
        let origin = if self.bipolar { x(0.0) } else { track.left() };
        let (from, to) = (origin.min(x(shown)), origin.max(x(shown)));
        let paint = ui.painter();
        if self.hues {
            paint.add(rainbow(Rect::from_min_max(pos2(x(0.0), y - 2.5), pos2(x(360.0), y + 2.5))));
        } else {
            paint.rect_filled(rail, 2.0, white(0.13));
            let fill = if self.enabled { accent } else { white(0.2) };
            paint.rect_filled(Rect::from_min_max(pos2(from, y - 2.0), pos2(to, y + 2.0)), 2.0, fill);
        }
        let knob = pos2(x(shown), y);
        paint.circle_filled(knob + vec2(0.0, 1.0), 8.0 + hover, Color32::from_black_alpha(70));
        paint.circle_filled(knob, 7.0 + hover, if self.enabled { Color32::WHITE } else { Color32::from_gray(110) });
        focus_ring(ui, &response, Rect::from_center_size(knob, vec2(16.0, 16.0)), 8.0);
        response.widget_info(|| WidgetInfo::slider(self.enabled, f64::from(*value), self.label));
        response.union(number)
    }
}

fn rainbow(rect: Rect) -> Mesh {
    const STEPS: u32 = 36;
    let mut mesh = Mesh::default();
    for i in 0..=STEPS {
        let t = i as f32 / STEPS as f32;
        let (x, color) = (rect.left() + rect.width() * t, theme::color(t * 360.0, 0.62));
        mesh.colored_vertex(pos2(x, rect.top()), color);
        mesh.colored_vertex(pos2(x, rect.bottom()), color);
        if i > 0 {
            let n = i * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    mesh
}

/// Opciones excluyentes en una misma barra. Devuelve `true` si cambia la elegida.
pub fn segmented(ui: &mut Ui, name: &str, options: &[&str], selected: &mut usize) -> bool {
    let widest = |text: &&str| ui.painter().layout_no_wrap((*text).into(), theme::medium(12.5), TEXT).size().x + 20.0;
    let width = options.iter().map(widest).fold(58.0, f32::max);
    let (bar, _) = ui.allocate_exact_size(vec2(width * options.len() as f32 + 6.0, 32.0), Sense::hover());
    ui.painter().rect_filled(bar, 10.0, Color32::from_black_alpha(70));
    let before = *selected;
    let slide = ui.ctx().animate_value_with_time(Id::unique(("segmented", name)), before as f32, 0.16);
    let cell = |i: f32| Rect::from_min_size(bar.min + vec2(3.0 + i * width, 3.0), vec2(width, 26.0));
    ui.painter().rect_filled(cell(slide), 8.0, white(0.16));
    for (i, label) in options.iter().enumerate() {
        let rect = cell(i as f32);
        let response = ui.interact(rect, Id::unique(("segment", name, i)), Sense::click());
        if response.clicked() {
            *selected = i;
        }
        let ink = mix(TEXT_2, TEXT, fade(ui, &response, "ink", i == before || response.hovered()));
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, *label, theme::medium(12.5), ink);
        focus_ring(ui, &response, rect, 8.0);
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, i == before, format!("{name} {label}")));
    }
    *selected != before
}

pub fn format_hz(v: f64) -> String {
    if v >= 9995.0 {
        format!("{:.1} kHz", v / 1000.0)
    } else if v >= 999.5 {
        format!("{:.2} kHz", v / 1000.0)
    } else {
        format!("{v:.0} Hz")
    }
}

pub fn parse_hz(text: &str) -> Option<f64> {
    let t = text.trim().to_lowercase().replace(',', ".");
    let t = t.trim_end_matches("hz").trim_end();
    let (t, scale) = t.strip_suffix('k').map_or((t, 1.0), |t| (t.trim_end(), 1000.0));
    t.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * scale)
}

pub fn format_db(v: f64) -> String {
    let v = if v.abs() < 0.05 { 0.0 } else { v };
    let sign = if v > 0.0 {
        "+"
    } else if v < 0.0 {
        "\u{2212}"
    } else {
        ""
    };
    format!("{sign}{:.1} dB", v.abs())
}

pub fn parse_number(text: &str) -> Option<f64> {
    let t = text.trim().to_lowercase().replace(',', ".").replace('\u{2212}', "-");
    t.trim_end_matches("db").trim().parse().ok().filter(|v: &f64| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values_are_understood() {
        assert_eq!(parse_hz("1,25 kHz"), Some(1250.0));
        assert_eq!(parse_hz("80"), Some(80.0));
        assert_eq!(parse_hz("abc"), None);
        assert_eq!(parse_number("\u{2212}3,5 dB"), Some(-3.5));
    }

    #[test]
    fn what_is_shown_can_be_typed_back() {
        for v in [20.0, 440.0, 1250.0, 16_000.0] {
            assert_eq!(parse_hz(&format_hz(v)), Some(v));
        }
        assert_eq!(parse_number(&format_db(-3.5)), Some(-3.5));
        assert_eq!(format_db(-0.01), "0.0 dB");
    }
}
