use eframe::egui::{
    Align2, Color32, CursorIcon, Id, Mesh, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo,
    epaint::PathStroke, pos2, vec2,
};
use rays_core::{BAND_COUNT, Band, Biquad, FilterKind, MAX_FREQ, MAX_GAIN, MAX_Q, MIN_FREQ, MIN_GAIN, MIN_Q, Profile};

use crate::lang::t;
use crate::response::measured_db;
use crate::theme::{self, DANGER, TEXT, TEXT_3, alpha, mix, white};
use crate::widgets::{format_db, format_hz};

/// Mitad de la escala vertical con solo el ecualizador y con la respuesta de los Rays.
const SPAN_DB: [f32; 2] = [15.0, 18.0];
const GRAB: f32 = 24.0;

pub struct Curve<'a> {
    /// Lo que se edita.
    pub profile: &'a mut Profile,
    /// Lo que se dibuja: el mismo perfil, a mitad de su animación.
    pub shown: &'a Profile,
    pub selected: &'a mut usize,
    pub accent: Color32,
    pub rejected: &'a [usize],
    /// 0 dibuja solo el ecualizador y 1 lo suma a la respuesta de los Rays.
    pub real: f32,
}

/// Punto agarrado: la distancia al centro en horizontal, y la ganancia y la altura al empezar.
type Grab = (usize, f32, f32, f32);

#[derive(Clone, Copy)]
struct Axes {
    plot: Rect,
    real: f32,
    span: f32,
}

impl Axes {
    fn x(self, freq: f32) -> f32 {
        self.plot.left() + self.plot.width() * (freq / MIN_FREQ).ln() / (MAX_FREQ / MIN_FREQ).ln()
    }

    fn y(self, db: f32) -> f32 {
        self.plot.center().y - db / self.span * self.plot.height() / 2.0
    }

    /// Desde dónde cuenta la ganancia: la línea de 0 dB o la respuesta de los Rays.
    fn base(self, freq: f32) -> f32 {
        self.real * measured_db(freq)
    }

    /// Un punto fuera de la gráfica se queda en el borde, para poder agarrarlo.
    fn node(self, band: &Band) -> Pos2 {
        let limit = self.span - 1.0;
        pos2(self.x(band.freq), self.y((self.base(band.freq) + band.gain).clamp(-limit, limit)))
    }

    fn freq(self, x: f32) -> f32 {
        MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf((x - self.plot.left()) / self.plot.width())
    }

    fn db_per_point(self) -> f32 {
        self.span / (self.plot.height() / 2.0)
    }
}

impl Curve<'_> {
    pub fn show(self, ui: &Ui, rect: Rect) -> Response {
        let plot = Rect::from_min_max(rect.min + vec2(44.0, 50.0), rect.max - vec2(20.0, 30.0));
        let axes = Axes { plot, real: self.real, span: SPAN_DB[0] + (SPAN_DB[1] - SPAN_DB[0]) * self.real };
        let id = Id::unique("curve");
        let mut response = ui.interact(plot.expand(12.0), id, Sense::click_and_drag());

        let node = |p: &Profile, i: usize| axes.node(&p.bands[i]);
        let nearest = |p: Pos2| {
            let distance = |i: &usize| node(self.profile, *i).distance(p) - if *i == *self.selected { 4.0 } else { 0.0 };
            (0..BAND_COUNT).min_by(|a, b| distance(a).total_cmp(&distance(b))).filter(|i| distance(i) < GRAB)
        };
        let hovered = response.hover_pos().and_then(nearest);
        let before = self.profile.clone();

        let mut grab: Option<Grab> = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        if ui.input(|i| i.pointer.primary_pressed()) && response.is_pointer_button_down_on() {
            grab = response
                .interact_pointer_pos()
                .and_then(|p| nearest(p).map(|i| (i, node(self.profile, i).x - p.x, self.profile.bands[i].gain, p.y)));
            if let Some((i, ..)) = grab {
                *self.selected = i;
            }
        }
        if !response.is_pointer_button_down_on() && !response.dragged() {
            grab = None;
        }
        ui.data_mut(|d| d.insert_temp(id, grab));

        if let (Some((i, offset, from, start)), Some(p)) = (grab, response.interact_pointer_pos()) {
            let band = &mut self.profile.bands[i];
            let x = p.x + offset;
            let gain = (from + (start - p.y) * axes.db_per_point()).clamp(MIN_GAIN, MAX_GAIN);
            let moved = vec2(x - axes.x(band.freq), (gain - band.gain) / axes.db_per_point());
            if response.dragged() && moved.length() > 0.5 {
                band.freq = axes.freq(x).clamp(MIN_FREQ, MAX_FREQ);
                band.gain = if gain.abs() < 0.12 { 0.0 } else { gain };
            }
        }
        if let Some(i) = hovered.filter(|_| response.double_clicked()) {
            self.profile.bands[i].gain = 0.0;
        }
        if response.hovered() {
            let wheel = ui.input(|i| i.smooth_scroll_delta().y);
            if wheel != 0.0 {
                let band = &mut self.profile.bands[hovered.unwrap_or(*self.selected)];
                band.q = (band.q * (wheel * 0.004).exp()).clamp(MIN_Q, MAX_Q);
            }
        }
        if *self.profile != before {
            response.mark_changed();
        }
        let active = grab.map(|(i, ..)| i);
        let shown = if active.is_some() { &*self.profile } else { self.shown };

        self.paint(ui, axes, shown, hovered, active);
        response.widget_info(|| WidgetInfo::labeled(Role::Slider, true, t!("Curva del ecualizador")));
        let cursor = if active.is_some() { CursorIcon::Grabbing } else { CursorIcon::Grab };
        if hovered.is_some() || active.is_some() { response.on_hover_cursor(cursor) } else { response }
    }

    fn paint(&self, ui: &Ui, axes: Axes, shown: &Profile, hovered: Option<usize>, active: Option<usize>) {
        let (paint, plot) = (ui.painter(), axes.plot);
        for db in [-12.0, -6.0, 0.0, 6.0, 12.0_f32] {
            let line = Stroke::new(1.0, white(if db == 0.0 { 0.16 } else { 0.05 }));
            paint.hline(plot.x_range(), axes.y(db), line);
            let text = if db > 0.0 { format!("+{db:.0}") } else { format!("{db:.0}").replace('-', "\u{2212}") };
            paint.text(pos2(plot.left() - 12.0, axes.y(db)), Align2::RIGHT_CENTER, text, theme::regular(11.0), TEXT_3);
        }
        for freq in [20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0_f32] {
            let x = axes.x(freq);
            paint.vline(x, plot.y_range(), Stroke::new(1.0, white(0.035)));
            let text = if freq >= 1000.0 { format!("{:.0}k", freq / 1000.0) } else { format!("{freq:.0}") };
            paint.text(pos2(x, plot.bottom() + 18.0), Align2::CENTER_CENTER, text, theme::regular(11.0), TEXT_3);
        }

        let filters: Vec<Biquad> = shown.bands.iter().map(|b| b.biquad()).collect();
        let steps = (plot.width() / 2.0) as usize;
        let xs: Vec<f32> = (0..=steps).map(|i| plot.left() + plot.width() * i as f32 / steps as f32).collect();
        let base: Vec<f32> = xs.iter().map(|x| axes.base(axes.freq(*x))).collect();
        let line = |filters: &[Biquad]| -> Vec<Pos2> {
            let sum = |x: f32| filters.iter().map(|b| b.gain_db(f64::from(axes.freq(x)))).sum::<f64>() as f32;
            xs.iter().zip(&base).map(|(x, base)| pos2(*x, axes.y(base + sum(*x)))).collect()
        };
        let rays = line(&[]);

        let clipped = paint.with_clip_rect(plot.expand2(vec2(0.0, 12.0)));
        let own = line(&filters[*self.selected..=*self.selected]);
        clipped.add(fill(&own, &rays, white(0.07), white(0.02)));
        let total = line(&filters);
        clipped.add(fill(&total, &rays, alpha(self.accent, 0.34), alpha(self.accent, 0.03)));
        if self.real > 0.0 {
            clipped.add(Shape::line(rays, PathStroke::new(1.5, white(0.42 * self.real))));
        }
        clipped.add(Shape::line(total.clone(), PathStroke::new(7.0, alpha(self.accent, 0.10))));
        clipped.add(Shape::line(total, PathStroke::new(2.4, mix(self.accent, Color32::WHITE, 0.25))));

        for i in (0..BAND_COUNT).filter(|i| i != self.selected).chain([*self.selected]) {
            let band = &shown.bands[i];
            let center = axes.node(band);
            let id = Id::unique(("node", i));
            let near = hovered == Some(i) || active == Some(i);
            let hover = ui.ctx().animate_bool_with_time(id.with("hover"), near, 0.14);
            let chosen = ui.ctx().animate_bool_with_time(id.with("chosen"), i == *self.selected, 0.18);
            let off = band.kind == FilterKind::Off;
            let color = if self.rejected.contains(&i) {
                DANGER
            } else if off {
                Color32::from_gray(120)
            } else {
                self.accent
            };
            let radius = 8.0 + 2.0 * chosen + 1.5 * hover;
            paint.circle_filled(center, radius + 8.0 * chosen + 3.0 * hover, alpha(color, 0.10 + 0.10 * chosen));
            paint.circle_filled(center + vec2(0.0, 1.5), radius + 0.5, Color32::from_black_alpha(80));
            paint.circle_filled(center, radius, mix(mix(theme::BASE, color, 0.55), Color32::WHITE, chosen));
            paint.circle_stroke(center, radius, Stroke::new(1.5, mix(color, Color32::WHITE, chosen)));
            let ink = mix(TEXT, theme::BASE, chosen);
            paint.text(center, Align2::CENTER_CENTER, i + 1, theme::semibold(10.5), ink);
        }
        if let Some(i) = active {
            bubble(ui, plot, axes.node(&shown.bands[i]), &shown.bands[i]);
        }
    }
}

fn bubble(ui: &Ui, plot: Rect, node: Pos2, band: &Band) {
    let text = format!("{}   {}", format_hz(band.freq.into()), format_db(band.gain.into()));
    let galley = ui.painter().layout_no_wrap(text, theme::medium(12.5), TEXT);
    let size = galley.size() + vec2(22.0, 13.0);
    let above = node.y - 38.0 > plot.top() + size.y / 2.0;
    let x = node.x.clamp(plot.left() + size.x / 2.0, plot.right() - size.x / 2.0);
    let rect = Rect::from_center_size(pos2(x, node.y + if above { -38.0 } else { 38.0 }), size);
    ui.painter().rect_filled(rect, 9.0, Color32::from_rgb(44, 44, 51));
    ui.painter().rect_stroke(rect, 9.0, Stroke::new(1.0, white(0.10)), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, TEXT);
}

fn fill(points: &[Pos2], from: &[Pos2], edge: Color32, base: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    for (i, (p, from)) in points.iter().zip(from).enumerate() {
        mesh.colored_vertex(*p, edge);
        mesh.colored_vertex(*from, base);
        if i > 0 {
            let n = i as u32 * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    mesh
}
