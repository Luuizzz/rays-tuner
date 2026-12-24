use eframe::egui::{
    Align, Align2, Color32, DragValue, Label, Layout, Popup, PopupCloseBehavior, Rect, Response, RichText, Role, ScrollArea,
    Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

use crate::lang::t;
use crate::rules::{Auto, Kind, MAX_DELAY, Rule};
use crate::settings::{card, inside};
use crate::theme::{self, OK, TEXT, TEXT_2, TEXT_3, WARN, icon, white};
use crate::watch::{Presence, Watcher};
use crate::widgets::{icon_button, parse_number, switch, text_button};

const ROW: f32 = 52.0;

/// Lo que la página necesita saber para pintarse.
pub struct Page<'a> {
    pub watcher: &'a Watcher,
    /// Nombres de los perfiles y si caben en el DSP.
    pub profiles: &'a [(String, bool)],
    /// Regla cuyo perfil suena ahora.
    pub playing: Option<&'a Rule>,
    pub accent: Color32,
}

impl Page<'_> {
    pub fn show(&self, ui: &mut Ui, area: Rect, auto: &mut Auto) {
        let paint = ui.painter();
        paint.text(pos2(area.left(), area.top() + 16.0), Align2::LEFT_CENTER, t!("Automático"), theme::semibold(27.0), TEXT);
        let note = match (auto.on, self.playing) {
            (false, _) => t!("En pausa: suena lo que tienes guardado en tus Rays").to_owned(),
            (true, Some(rule)) => t!("Suena «{}» por {}", rule.profile, rule.app),
            (true, None) => t!("Cada app con su perfil. Al cerrarla vuelve lo guardado en tus Rays").to_owned(),
        };
        let color = if auto.on && self.playing.is_some() { OK } else { TEXT_2 };
        paint.text(pos2(area.left(), area.top() + 51.0), Align2::LEFT_CENTER, note, theme::regular(13.0), color);
        let corner = Rect::from_min_max(pos2(area.right() - 220.0, area.top()), pos2(area.right(), area.top() + 36.0));
        inside(ui, corner, Layout::right_to_left(Align::Center), |ui| {
            switch(ui, &mut auto.on, t!("Perfiles automáticos"), self.accent);
            let text = if auto.on { t!("Encendido") } else { t!("En pausa") };
            ui.label(RichText::new(text).font(theme::regular(12.5)).color(TEXT_2));
        });

        let body = Rect::from_min_max(pos2(area.left(), area.top() + 80.0), area.max);
        inside(ui, body, Layout::top_down(Align::Min), |ui| {
            ScrollArea::vertical().id_salt("automatico").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                self.group(ui, auto, Kind::Game);
                self.group(ui, auto, Kind::Music);
                let text = t!("Los perfiles automáticos suenan sin guardarse en la memoria de tus Rays");
                ui.label(RichText::new(text).font(theme::regular(12.0)).color(TEXT_3));
            });
        });
    }

    fn group(&self, ui: &mut Ui, auto: &mut Auto, kind: Kind) {
        let wait = wait(auto.music_delay);
        let (title, about) = match kind {
            Kind::Game => {
                (t!("Juegos"), t!("El perfil suena mientras el juego esté abierto, aunque cambies de ventana").to_owned())
            }
            Kind::Music => (t!("Música"), t!("Entra {}, si no hay juegos abiertos", wait)),
        };
        let count = auto.rules.iter().filter(|r| r.kind == kind).count();
        card(ui, title, 68.0 + count as f32 * ROW, |ui, rect| {
            ui.painter().text(rect.min + vec2(0.0, 4.0), Align2::LEFT_CENTER, about, theme::regular(12.5), TEXT_2);
            let mut removed = None;
            let rows = auto.rules.iter_mut().enumerate().filter(|(_, r)| r.kind == kind);
            for (line, (i, rule)) in rows.enumerate() {
                let at = Rect::from_min_size(rect.min + vec2(0.0, 24.0 + line as f32 * ROW), vec2(rect.width(), ROW - 6.0));
                ui.push_id(rule.app.clone(), |ui| {
                    if self.row(ui, at, rule, &wait) {
                        removed = Some(i);
                    }
                });
            }
            let foot = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 32.0), rect.max);
            inside(ui, foot, Layout::left_to_right(Align::Center), |ui| {
                let label = if kind == Kind::Game { t!("Añadir juego") } else { t!("Añadir app de música") };
                let button = text_button(ui, icon::PLUS, label);
                if let Some(app) = self.pick_app(&button, auto) {
                    auto.rules.push(Rule { app, kind, profile: String::new() });
                }
                if kind == Kind::Music {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| delay(ui, &mut auto.music_delay));
                }
            });
            if let Some(i) = removed {
                auto.rules.remove(i);
            }
        });
    }

    /// Una app con su perfil. Devuelve `true` si se pidió quitarla.
    fn row(&self, ui: &mut Ui, at: Rect, rule: &mut Rule, wait: &str) -> bool {
        ui.painter().rect_filled(at, 10.0, white(0.045));
        let presence = self.watcher.presence(rule);
        let playing = self.playing.is_some_and(|p| p.app == rule.app);
        let known = self.profiles.iter().find(|(name, _)| *name == rule.profile);
        let (color, state) = match (known, presence) {
            _ if playing => (OK, t!("Suena ahora").to_owned()),
            (None, _) if rule.profile.is_empty() => (WARN, t!("Elige su perfil").to_owned()),
            (None, _) => (WARN, t!("Ya no existe el perfil «{}». Elige otro", rule.profile)),
            (Some((_, false)), _) => (WARN, t!("Una banda de ese perfil no cabe en el DSP").to_owned()),
            (_, Presence::Closed) => (TEXT_3, t!("Sin abrir").to_owned()),
            (_, Presence::Open) => (TEXT_2, t!("Abierto, en espera").to_owned()),
            (_, Presence::Waiting) => (TEXT_2, t!("Abierta, entra {}", wait)),
            (_, Presence::Dismissed) => (TEXT_3, t!("Desactivado hasta que cierres la app").to_owned()),
        };
        ui.painter().circle_filled(pos2(at.left() + 18.0, at.center().y), 4.0, color);
        let words = Rect::from_min_max(at.min + vec2(34.0, 5.0), pos2(at.right() - 330.0, at.bottom()));
        inside(ui, words, Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(Label::new(RichText::new(&rule.app).font(theme::medium(13.0)).color(TEXT)).truncate());
            ui.add(Label::new(RichText::new(state).font(theme::regular(12.0)).color(color)).truncate());
        });

        let mut remove = false;
        let tools = Rect::from_min_max(pos2(at.right() - 322.0, at.top()), at.max - vec2(8.0, 0.0));
        inside(ui, tools, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            remove = icon_button(ui, icon::TRASH, &t!("Quitar {}", rule.app), true).clicked();
            if presence == Presence::Dismissed {
                if icon_button(ui, icon::PLAY, t!("Volver a activar"), true).clicked() {
                    self.watcher.resume(rule);
                }
            } else if icon_button(ui, icon::PAUSE, t!("Desactivar hasta que cierres la app"), playing).clicked() {
                self.watcher.dismiss(&rule.app);
            }
            self.pick_profile(ui, rule);
        });
        remove
    }

    fn pick_profile(&self, ui: &mut Ui, rule: &mut Rule) {
        let (rect, response) = ui.allocate_exact_size(vec2(210.0, 30.0), eframe::egui::Sense::click());
        ui.painter().rect_filled(rect, 8.0, white(if response.hovered() { 0.14 } else { 0.08 }));
        if response.has_focus() {
            ui.painter().rect_stroke(rect.expand(2.0), 10.0, Stroke::new(1.5, white(0.7)), StrokeKind::Outside);
        }
        let (text, ink) = if rule.profile.is_empty() { (t!("Elegir perfil"), TEXT_2) } else { (rule.profile.as_str(), TEXT) };
        let line = Rect::from_min_max(rect.min + vec2(12.0, 6.0), rect.max - vec2(30.0, 0.0));
        ui.new_child(UiBuilder::new().max_rect(line).layout(Layout::top_down(Align::Min)))
            .add(Label::new(RichText::new(text).font(theme::medium(12.5)).color(ink)).truncate());
        let arrow = pos2(rect.right() - 16.0, rect.center().y);
        ui.painter().text(arrow, Align2::CENTER_CENTER, icon::DOWN, theme::icons(14.0), TEXT_2);
        let label = t!("Perfil de {}: {}", rule.app, text);
        response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
        let chosen = menu(&response, 210.0, self.profiles.len(), |ui| {
            let mut chosen = None;
            if self.profiles.is_empty() {
                hint(ui, t!("Aún no tienes perfiles"));
            }
            for (name, _) in self.profiles {
                if item(ui, name, None, *name == rule.profile) {
                    chosen = Some(name.clone());
                }
            }
            chosen
        });
        if let Some(name) = chosen {
            rule.profile = name;
        }
    }

    fn pick_app(&self, button: &Response, auto: &Auto) -> Option<String> {
        let mut open = self.watcher.open_apps();
        open.retain(|a| auto.rules.iter().all(|r| r.app != a.app));
        menu(button, 300.0, open.len() * 2, |ui| {
            hint(ui, if open.is_empty() { t!("Abre la app y vuelve aquí para elegirla") } else { t!("Apps abiertas ahora") });
            let mut chosen = None;
            for a in &open {
                if item(ui, &a.app, Some(&a.title), false) {
                    chosen = Some(a.app.clone());
                }
            }
            chosen
        })
    }
}

fn wait(seconds: u32) -> String {
    match seconds {
        0 => t!("en cuanto está en primer plano").to_owned(),
        1 => t!("tras 1 segundo en primer plano").to_owned(),
        n => t!("tras {} segundos en primer plano", n),
    }
}

/// Espera de la música. Se arrastra o se escribe.
fn delay(ui: &mut Ui, seconds: &mut u32) {
    ui.scope(|ui| {
        ui.style_mut().override_font_id = Some(theme::medium(13.0));
        ui.visuals_mut().widgets.inactive.weak_bg_fill = white(0.08);
        ui.spacing_mut().interact_size = vec2(74.0, 30.0);
        let parse =
            |text: &str| parse_number(text.trim().trim_end_matches("segundos").trim_end_matches("seconds").trim_end_matches('s'));
        let field = DragValue::new(seconds).range(0..=MAX_DELAY).speed(0.2).suffix(" s").custom_parser(parse);
        let response = ui.add(field).on_hover_text(t!("Arrastra, o haz clic para escribir los segundos"));
        response.widget_info(|| WidgetInfo::labeled(Role::SpinButton, true, t!("Segundos de espera de la música")));
    });
    ui.label(RichText::new(t!("Espera en primer plano")).font(theme::regular(12.5)).color(TEXT_2));
}

fn hint(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).font(theme::regular(12.0)).color(TEXT_2));
    ui.add_space(4.0);
}

fn menu<R>(button: &Response, width: f32, lines: usize, add: impl FnOnce(&mut Ui) -> Option<R>) -> Option<R> {
    let popup = Popup::menu(button).width(width).gap(6.0).close_behavior(PopupCloseBehavior::CloseOnClick);
    let shown = popup.show(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 2.0;
        let height = (lines as f32 * 30.0 + 40.0).min(260.0);
        ScrollArea::vertical().id_salt("menu").max_height(height).show(ui, add).inner
    });
    shown.and_then(|s| s.inner)
}

fn item(ui: &mut Ui, text: &str, detail: Option<&str>, chosen: bool) -> bool {
    let height = if detail.is_some() { 44.0 } else { 30.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), eframe::egui::Sense::click());
    let fill = if response.hovered() || response.has_focus() { white(0.12) } else { white(if chosen { 0.07 } else { 0.0 }) };
    ui.painter().rect_filled(rect, 7.0, fill);
    let line = Rect::from_min_max(rect.min + vec2(10.0, 6.0), rect.max - vec2(8.0, 0.0));
    let mut child = ui.new_child(UiBuilder::new().id_salt(text).max_rect(line).layout(Layout::top_down(Align::Min)));
    child.spacing_mut().item_spacing.y = 1.0;
    child.add(Label::new(RichText::new(text).font(theme::medium(12.5)).color(TEXT)).truncate());
    if let Some(detail) = detail {
        child.add(Label::new(RichText::new(detail).font(theme::regular(11.5)).color(TEXT_2)).truncate());
    }
    response.widget_info(|| WidgetInfo::selected(Role::MenuItem, true, chosen, text));
    response.clicked()
}
