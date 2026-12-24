use eframe::egui::{
    self, Align2, Color32, Context, FontId, Frame, Id, Key, LayerId, Modifiers, Order, Pos2, Rect, Role, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use eframe::glow;
use rays_core::{BAND_COUNT, Band, FilterKind, MAX_FREQ, MAX_GAIN, MAX_Q, MIN_FREQ, MIN_Q, Profile};
use rays_hid::{Check, Command, Event, Link, Snapshot, Worker};

use crate::backdrop::Backdrop;
use crate::curve::Curve;
use crate::files::{Done, Files};
use crate::motion::{SNAPPY, SOFT, Spring, smoothstep};
use crate::store::{Library, Store};
use crate::theme::{self, DANGER, OK, TEXT, TEXT_2, TEXT_3, WARN, icon, white};
use crate::widgets::{
    Knob, focus_ring, format_db, format_hz, icon_button, parse_hz, parse_number, primary_button, switch, text_button,
};
use crate::window::{self, TITLEBAR};

const SIDEBAR: f32 = 236.0;
const MARGIN: f32 = 28.0;
const UNDO_LIMIT: usize = 60;
const SAVE_DELAY: f64 = 0.6;
const TOAST_TIME: f64 = 4.0;

/// Relación entre lo que se ve y lo que suena en los auriculares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    /// Suena lo guardado.
    Saved,
    /// Enviando la vista previa.
    Sending,
    /// Suena la vista previa y ya se releyó.
    Previewing,
    /// Guardando en flash.
    Storing,
}

struct Toast {
    text: String,
    color: Color32,
    since: f64,
}

/// Los valores en pantalla, siempre de camino hacia los reales.
struct Motion {
    bands: [[Spring; 3]; BAND_COUNT],
    pre_gain: Spring,
    tilt: Spring,
    row: Spring,
    pill: Spring,
    toast: Spring,
}

impl Motion {
    fn at(profile: &Profile) -> Self {
        Self {
            bands: profile.bands.map(|b| parameters(&b).map(Spring::at)),
            pre_gain: Spring::at(profile.effective_pre_gain()),
            tilt: Spring::at(theme::tilt(profile)),
            row: Spring::at(-1.0),
            pill: Spring::at(0.0),
            toast: Spring::at(0.0),
        }
    }

    fn step(&mut self, profile: &Profile, dt: f32, hold: bool) -> bool {
        let mut moving = false;
        for (springs, band) in self.bands.iter_mut().zip(&profile.bands) {
            for (spring, target) in springs.iter_mut().zip(parameters(band)) {
                if hold {
                    spring.snap(target);
                } else {
                    moving |= spring.step(target, dt, SNAPPY);
                }
            }
        }
        moving |= self.pre_gain.step(profile.effective_pre_gain(), dt, SNAPPY);
        moving | self.tilt.step(theme::tilt(profile), dt, SOFT / 2.0)
    }

    fn profile(&self, real: &Profile) -> Profile {
        let mut shown = real.clone();
        for (band, [freq, gain, q]) in shown.bands.iter_mut().zip(&self.bands) {
            (band.freq, band.gain, band.q) = (freq.value.exp(), gain.value, q.value.exp());
        }
        shown
    }
}

/// Frecuencia y Q se animan en escala logarítmica, como se perciben.
fn parameters(band: &Band) -> [f32; 3] {
    [band.freq.ln(), band.gain, band.q.ln()]
}

pub struct RaysApp {
    store: Store,
    files: Files,
    worker: Worker,
    backdrop: Backdrop,
    link: Link,
    output: Output,
    /// Último perfil enviado. `None` si suena lo leído de los auriculares.
    sent: Option<Profile>,
    /// Resultado de releer la última vista previa.
    check: Check,
    /// Hay un respaldo en disco, condición para escribir en flash.
    backed_up: bool,
    device: Option<Profile>,
    library: Library,
    undo: Vec<Library>,
    editing: bool,
    dirty_since: Option<f64>,
    band: usize,
    motion: Motion,
    toast: Option<Toast>,
    clock: f32,
    last_active: f64,
}

impl RaysApp {
    pub fn new(cc: &eframe::CreationContext<'_>, simulate: bool) -> Self {
        theme::install(&cc.egui_ctx);
        window::round_corners(cc);
        let dirs = directories::ProjectDirs::from("", "", "RaysTuner");
        let store = Store::new(dirs.map_or_else(|| "RaysTuner".into(), |d| d.data_dir().to_owned()));
        let (library, warning) = store.load();
        let ctx = cc.egui_ctx.clone();
        let start = library.selected.and_then(|i| library.profiles.get(i)).cloned().unwrap_or_else(|| Profile::flat(""));
        Self {
            store,
            files: Files::new(),
            worker: Worker::spawn(simulate, move || ctx.request_repaint()),
            backdrop: Backdrop::new(cc.gl.as_ref()),
            link: Link::Searching,
            output: Output::Saved,
            sent: None,
            check: Check::default(),
            backed_up: false,
            device: None,
            library,
            undo: Vec::new(),
            editing: false,
            dirty_since: None,
            band: 0,
            motion: Motion::at(&start),
            toast: warning.map(|text| Toast { text, color: WARN, since: 0.0 }),
            clock: 0.0,
            last_active: 0.0,
        }
    }

    fn current(&self) -> Profile {
        let saved = self.library.selected.and_then(|i| self.library.profiles.get(i));
        saved.or(self.device.as_ref()).cloned().unwrap_or_else(|| Profile::flat("Mis Rays"))
    }

    fn snapshot(&self) -> Option<&Snapshot> {
        match &self.link {
            Link::Ready { snapshot, .. } => Some(snapshot),
            _ => None,
        }
    }

    fn say(&mut self, ctx: &Context, text: impl Into<String>, color: Color32) {
        self.toast = Some(Toast { text: text.into(), color, since: ctx.input(|i| i.time) });
    }

    fn remember(&mut self) {
        self.undo.push(self.library.clone());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
    }

    fn touch(&mut self, ctx: &Context) {
        self.dirty_since = Some(ctx.input(|i| i.time));
    }

    fn select(&mut self, ctx: &Context, selected: Option<usize>) {
        self.library.selected = selected;
        self.touch(ctx);
    }

    fn add(&mut self, ctx: &Context, mut profile: Profile) {
        self.remember();
        let base = profile.name.clone();
        let mut n = 2;
        while self.library.profiles.iter().any(|p| p.name == profile.name) {
            profile.name = format!("{base} {n}");
            n += 1;
        }
        self.library.profiles.push(profile);
        self.select(ctx, Some(self.library.profiles.len() - 1));
    }

    /// Aplica una edición. Un arrastre completo cuenta como un solo paso de deshacer.
    fn commit(&mut self, ctx: &Context, draft: Profile) {
        match self.library.selected {
            Some(i) => {
                if !self.editing {
                    self.remember();
                }
                self.library.profiles[i] = draft;
                self.touch(ctx);
            }
            None => {
                self.add(ctx, draft);
                self.say(ctx, "Creé una copia para editar. Lo guardado en tus Rays sigue igual", TEXT_2);
            }
        }
        self.editing = true;
    }

    fn undo(&mut self, ctx: &Context) {
        if let Some(previous) = self.undo.pop() {
            self.library = previous;
            self.touch(ctx);
        }
    }

    fn save_now(&mut self, ctx: &Context) {
        self.dirty_since = None;
        if let Err(e) = self.store.save(&self.library) {
            self.say(ctx, format!("No pude guardar tus perfiles: {e}"), DANGER);
        }
    }

    /// Toma como referencia lo guardado en los auriculares y lo respalda en disco.
    fn adopt(&mut self, ctx: &Context, snapshot: &Snapshot, simulated: bool) {
        self.device = Some(snapshot.profile());
        if simulated {
            self.backed_up = true;
            return;
        }
        let result = self.store.backup(&snapshot.backup_json());
        self.backed_up = result.is_ok();
        match result {
            Ok(true) => self.say(ctx, "Respaldo de tus Rays guardado", OK),
            Ok(false) => {}
            Err(e) => self.say(ctx, format!("No pude guardar el respaldo, así que no escribiré en la memoria: {e}"), DANGER),
        }
    }

    fn can_write(&self) -> bool {
        self.snapshot().is_some_and(|s| s.write_blocker().is_none())
    }

    /// Hace que suene lo que se ve. No toca la memoria de los auriculares.
    fn follow(&mut self) {
        if !self.can_write() || self.output == Output::Storing {
            return;
        }
        let wanted = self.library.selected.map(|_| self.current());
        match (&wanted, &self.sent) {
            (None, None) => {}
            (None, Some(_)) => {
                self.worker.send(Command::Restore);
                (self.output, self.sent) = (Output::Saved, None);
            }
            (Some(new), old) => {
                let same = old
                    .as_ref()
                    .is_some_and(|old| old.bands == new.bands && old.effective_pre_gain() == new.effective_pre_gain());
                if !same && new.rejected().is_empty() {
                    self.worker.send(Command::Preview(Box::new(new.clone())));
                    (self.output, self.sent) = (Output::Sending, wanted);
                }
            }
        }
    }

    fn receive(&mut self, ctx: &Context) {
        let events: Vec<Event> = self.worker.poll().collect();
        for event in events {
            match event {
                Event::Link(link) => {
                    if let Link::Ready { snapshot, simulated } = &link {
                        self.adopt(ctx, snapshot, *simulated);
                        // Al conectar se muestra lo que suena de verdad.
                        self.library.selected = None;
                    } else if self.library.selected.is_none()
                        && !matches!(link, Link::Reading)
                        && !self.library.profiles.is_empty()
                    {
                        self.library.selected = Some(0);
                    }
                    if !matches!(link, Link::Ready { .. } | Link::Reading) {
                        self.device = None;
                    }
                    (self.output, self.sent) = (Output::Saved, None);
                    self.link = link;
                }
                Event::Previewing(check) => {
                    if self.output == Output::Sending {
                        self.output = Output::Previewing;
                        self.check = check;
                    }
                }
                Event::Saved(snapshot) => {
                    if let Link::Ready { snapshot: old, simulated } = &mut self.link {
                        *old = snapshot.clone();
                        let simulated = *simulated;
                        self.adopt(ctx, &snapshot, simulated);
                    }
                    if self.output == Output::Storing {
                        self.output = Output::Saved;
                    }
                    self.say(ctx, "Guardado en la memoria de tus Rays", OK);
                }
                Event::WriteFailed(e) => {
                    self.output = Output::Saved;
                    self.library.selected = None;
                    self.sent = None;
                    self.say(ctx, format!("{e}. Volví a tu sonido anterior"), DANGER);
                }
            }
        }
        let done: Vec<Done> = self.files.poll().collect();
        for item in done {
            match item {
                Done::Imported(Ok(profile)) => {
                    let text = format!("Importé «{}»", profile.name);
                    self.add(ctx, profile);
                    self.say(ctx, text, OK);
                }
                Done::Imported(Err(e)) => self.say(ctx, e, DANGER),
                Done::Exported(Ok(path)) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.say(ctx, format!("Exporté {name}"), OK);
                }
                Done::Exported(Err(e)) => self.say(ctx, format!("No pude exportar: {e}"), DANGER),
            }
        }
        for file in ctx.input(|i| i.raw.dropped_files.clone()) {
            self.files.open(ctx, file.path().to_owned());
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, area: Rect, dt: f32) -> bool {
        let paint = ui.painter().clone();
        paint.rect_filled(area, 0.0, Color32::from_black_alpha(64));
        paint.vline(area.right(), area.y_range(), Stroke::new(1.0, white(0.05)));
        paint.text(area.min + vec2(28.0, 26.0), Align2::CENTER_CENTER, icon::HEADPHONES, theme::icons(17.0), TEXT);
        paint.text(area.min + vec2(46.0, 26.0), Align2::LEFT_CENTER, "Rays Tuner", theme::semibold(15.0), TEXT);

        let card = Rect::from_min_max(pos2(area.left() + 12.0, area.bottom() - 116.0), area.max - vec2(12.0, 12.0));
        let body = Rect::from_min_max(area.min + vec2(12.0, 62.0), pos2(area.right() - 12.0, card.top() - 10.0));
        let mut moving = false;
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let origin = ui.cursor().top();
            let slot = ui.painter().add(egui::Shape::Noop);
            let target = self.library.selected.map_or(0.0, |i| 86.0 + i as f32 * 38.0);

            let device_accent = self.device.as_ref().map(|d| theme::accent(theme::tilt(d)));
            if row(ui, "Mis Rays", icon::HEADPHONES, device_accent, self.library.selected.is_none(), self.device.is_some()) {
                self.select(ui.ctx(), None);
            }
            ui.add_space(12.0);
            let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
            ui.painter().text(head.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, "Perfiles", theme::medium(12.0), TEXT_3);
            let tools = Rect::from_min_max(pos2(head.right() - 68.0, head.top()), head.max);
            ui.scope_builder(UiBuilder::new().max_rect(tools).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, icon::IMPORT, "Importar AutoEQ o perfil", true).clicked() {
                    self.files.pick(ui.ctx());
                }
                if icon_button(ui, icon::PLUS, "Nuevo perfil", true).clicked() {
                    self.add(ui.ctx(), Profile::flat("Nuevo perfil"));
                }
            });
            ui.add_space(2.0);

            let mut clicked = None;
            let mut scrolled = 0.0;
            let list = ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                scrolled = ui.min_rect().top();
                for (i, p) in self.library.profiles.iter().enumerate() {
                    ui.push_id(i, |ui| {
                        if row(
                            ui,
                            &p.name,
                            icon::PROFILE,
                            Some(theme::accent(theme::tilt(p))),
                            self.library.selected == Some(i),
                            true,
                        ) {
                            clicked = Some(i);
                        }
                    });
                }
            });
            if clicked.is_some() {
                self.select(ui.ctx(), clicked);
            }

            if self.motion.row.value < 0.0 {
                self.motion.row.snap(target);
            }
            moving = self.motion.row.step(target, dt, SNAPPY);
            let scroll = scrolled - list.inner_rect.top();
            let in_list = smoothstep(0.0, 86.0, self.motion.row.value);
            let y = origin + self.motion.row.value + scroll * in_list;
            let marker = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 36.0));
            let limit = if self.library.selected.is_some() && !moving { list.inner_rect } else { body };
            let marker = marker.intersect(limit);
            if marker.is_positive() {
                ui.painter().set(slot, egui::Shape::rect_filled(marker, 9.0, white(0.11)));
            }
        });
        self.device_card(ui, card);
        moving
    }

    fn device_card(&mut self, ui: &mut Ui, card: Rect) {
        ui.painter().rect_filled(card, 13.0, white(0.055));
        let (color, title, detail, simulated) = match &self.link {
            Link::Searching => (TEXT_3, "Buscando tus Rays", "Conéctalos por USB-C".to_owned(), false),
            Link::Reading => (WARN, "Leyendo", "Un momento".to_owned(), false),
            Link::Ready { snapshot, simulated } => {
                let firmware = snapshot.firmware.as_deref().unwrap_or("desconocido");
                let title = if *simulated { "Rays simulados" } else { "Rays conectados" };
                let mode = if snapshot.write_blocker().is_some() { ", solo lectura" } else { "" };
                (if *simulated { WARN } else { OK }, title, format!("Firmware {firmware}{mode}"), *simulated)
            }
            Link::Failed(e) => (DANGER, "No pude leerlos", e.to_string(), false),
        };
        let paint = ui.painter();
        paint.circle_filled(card.min + vec2(18.0, 22.0), 4.0, color);
        paint.text(card.min + vec2(31.0, 22.0), Align2::LEFT_CENTER, title, theme::medium(13.0), TEXT);
        let detail_ui = Rect::from_min_size(card.min + vec2(14.0, 34.0), vec2(card.width() - 28.0, 16.0));
        ui.scope_builder(UiBuilder::new().max_rect(detail_ui), |ui| {
            let text = egui::RichText::new(&detail).font(theme::regular(12.0)).color(TEXT_2);
            ui.add(egui::Label::new(text).truncate());
        });
        let actions = Rect::from_min_max(card.left_bottom() + vec2(12.0, -42.0), card.right_bottom() - vec2(8.0, 10.0));
        ui.scope_builder(UiBuilder::new().max_rect(actions).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            if simulated {
                if text_button(ui, icon::CLOSE, "Salir de simulación").clicked() {
                    self.worker.send(Command::Simulate(false));
                }
            } else if matches!(self.link, Link::Searching) {
                if text_button(ui, icon::HEADPHONES, "Probar simulación").clicked() {
                    self.worker.send(Command::Simulate(true));
                }
            } else if text_button(ui, icon::REFRESH, "Volver a leer").clicked() {
                self.worker.send(Command::Refresh);
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, area: Rect, draft: &mut Profile, rejected: &[(usize, rays_core::OutOfRange)]) {
        let on_device = self.library.selected.is_none();
        let tools = Rect::from_min_max(pos2(area.right() - 184.0, area.top()), pos2(area.right(), area.top() + 36.0));
        let title = Rect::from_min_max(area.min, pos2(tools.left() - 12.0, area.top() + 38.0));
        if on_device {
            ui.painter().text(title.left_center() - vec2(0.0, 3.0), Align2::LEFT_CENTER, "Mis Rays", theme::semibold(27.0), TEXT);
        } else {
            ui.scope_builder(UiBuilder::new().max_rect(title), |ui| {
                let edit = TextEdit::singleline(&mut draft.name).font(theme::semibold(27.0)).frame(Frame::NONE).char_limit(60);
                let response = ui.add(edit.margin(egui::Margin::ZERO).desired_width(title.width()).id(Id::unique("name")));
                response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Nombre del perfil"));
            });
        }

        let (text, color, help) = if let Some((i, why)) = rejected.first() {
            (format!("La banda {} no cabe en el DSP. Baja su ganancia o sube su Q", i + 1), DANGER, why.to_string())
        } else if let (true, Some(s)) = (on_device, self.snapshot()) {
            let n = s.verified_bands();
            let worst =
                s.worst_deviation_db().map_or("hay una banda ilegible".to_owned(), |d| format!("diferencia máxima {d:.3} dB"));
            let color = if n == BAND_COUNT { TEXT_2 } else { WARN };
            let text = format!("Preset {}. {n} de {BAND_COUNT} bandas coinciden con nuestro cálculo ({worst})", s.preset_name());
            (text, color, "Recalculamos cada banda y la comparamos con la que guarda el DSP".into())
        } else if let Some(why) = self.snapshot().and_then(Snapshot::write_blocker) {
            (format!("No puedo enviarlo a tus Rays: {why}"), WARN, String::new())
        } else if let (Output::Previewing, Some(problem)) = (self.output, &self.check.problem) {
            (format!("Suena, pero no puedo guardarlo: {problem}"), WARN, self.check.detail.clone())
        } else if self.snapshot().is_some() {
            let text = match self.output {
                Output::Sending => "Enviando la vista previa",
                Output::Previewing => "Vista previa: suena ahora y se pierde al desconectar",
                Output::Storing => "Guardando, no desconectes los auriculares",
                Output::Saved => "Guardado en la memoria de tus Rays",
            };
            (text.to_owned(), TEXT_2, "Elige «Mis Rays» para volver a lo que tienes guardado".into())
        } else {
            ("Perfil guardado en este equipo".to_owned(), TEXT_2, self.store.dir().display().to_string())
        };
        let line =
            Rect::from_min_size(area.min + vec2(0.0, 42.0), vec2(area.width() - if on_device { 0.0 } else { 330.0 }, 18.0));
        ui.scope_builder(UiBuilder::new().max_rect(line), |ui| {
            let label = egui::Label::new(egui::RichText::new(text).font(theme::regular(13.0)).color(color)).truncate();
            let response = ui.add(label);
            if !help.is_empty() {
                response.on_hover_text(help);
            }
        });
        if !on_device && self.can_write() {
            let actions =
                Rect::from_min_max(pos2(area.right() - 320.0, area.top() + 38.0), pos2(area.right(), area.top() + 70.0));
            ui.scope_builder(UiBuilder::new().max_rect(actions).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                let ready = self.output == Output::Previewing && self.backed_up && rejected.is_empty();
                if ready && self.check.problem.is_some() {
                    if text_button(ui, icon::COPY, "Copiar diagnóstico").clicked() {
                        ui.ctx().copy_text(self.check.detail.clone());
                        self.say(ui.ctx(), "Diagnóstico copiado", OK);
                    }
                } else if primary_button(ui, icon::SAVE, "Guardar en los Rays", ready).clicked() {
                    self.output = Output::Storing;
                    self.worker.send(Command::Save);
                }
                if self.output != Output::Saved && text_button(ui, icon::UNDO, "Descartar").clicked() {
                    self.select(ui.ctx(), None);
                }
            });
        }

        ui.scope_builder(UiBuilder::new().max_rect(tools).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !on_device && icon_button(ui, icon::TRASH, "Eliminar perfil", true).clicked() {
                self.delete(ui.ctx());
            }
            if icon_button(ui, icon::EXPORT, "Exportar", true).clicked() {
                self.files.export(ui.ctx(), self.current());
            }
            if icon_button(ui, icon::COPY, "Duplicar", true).clicked() {
                self.add(ui.ctx(), self.current());
            }
            if !on_device && icon_button(ui, icon::RESET, "Poner todas las ganancias a cero", true).clicked() {
                draft.bands.iter_mut().for_each(|b| b.gain = 0.0);
            }
            if icon_button(ui, icon::UNDO, "Deshacer (Ctrl+Z)", !self.undo.is_empty()).clicked() {
                self.undo(ui.ctx());
            }
        });
    }

    fn delete(&mut self, ctx: &Context) {
        let Some(i) = self.library.selected else { return };
        self.remember();
        let gone = self.library.profiles.remove(i);
        let left = self.library.profiles.len();
        self.select(ctx, (left > 0).then(|| i.min(left.saturating_sub(1))));
        self.say(ctx, format!("Eliminé «{}». Ctrl+Z lo recupera", gone.name), TEXT_2);
    }

    fn pills(&mut self, ui: &mut Ui, area: Rect, draft: &Profile, rejected: &[usize], dt: f32) -> bool {
        ui.painter().rect_filled(area, 12.0, Color32::from_black_alpha(56));
        let width = (area.width() - 8.0) / BAND_COUNT as f32;
        let moving = self.motion.pill.step(self.band as f32, dt, SNAPPY);
        let cell = |i: f32| Rect::from_min_size(area.min + vec2(4.0 + i * width, 4.0), vec2(width, area.height() - 8.0));
        ui.painter().rect_filled(cell(self.motion.pill.value).shrink2(vec2(1.0, 0.0)), 9.0, white(0.14));
        for (i, band) in draft.bands.iter().enumerate() {
            let rect = cell(i as f32);
            let response = ui.interact(rect, Id::unique(("pill", i)), Sense::click());
            if response.clicked() {
                self.band = i;
            }
            let chosen = ui.ctx().animate_bool_with_time(response.id, self.band == i || response.hovered(), 0.14);
            let color = if rejected.contains(&i) {
                DANGER
            } else if band.kind == FilterKind::Off {
                white(0.28)
            } else {
                theme::mix(TEXT_2, TEXT, chosen)
            };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, format_hz(band.freq.into()), theme::medium(12.5), color);
            focus_ring(ui, &response, rect.shrink(2.0), 8.0);
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, self.band == i, format!("Banda {}", i + 1)));
        }
        moving
    }

    fn inspector(&mut self, ui: &mut Ui, area: Rect, draft: &mut Profile, accent: Color32) {
        let gap = 30.0;
        let toggle = 96.0;
        let column = (area.width() - toggle - gap * 4.0) / 4.0;
        let at = |i: f32| {
            Rect::from_min_size(pos2(area.left() + toggle + gap + i * (column + gap), area.top()), vec2(column, area.height()))
        };
        let inside = |ui: &mut Ui, rect: Rect, add: &mut dyn FnMut(&mut Ui)| {
            ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| add(ui));
        };

        let band = &mut draft.bands[self.band];
        let shown = &self.motion.bands[self.band];
        let mut on = band.kind != FilterKind::Off;
        ui.painter().text(
            area.min + vec2(0.0, 11.0),
            Align2::LEFT_CENTER,
            format!("Banda {}", self.band + 1),
            theme::semibold(13.5),
            TEXT,
        );
        inside(ui, Rect::from_min_size(area.min + vec2(0.0, 28.0), vec2(toggle, 24.0)), &mut |ui| {
            if switch(ui, &mut on, "Banda activa", accent).changed() {
                band.kind = if on { FilterKind::Peaking } else { FilterKind::Off };
            }
        });
        if on && band.kind != FilterKind::Peaking {
            let label = band.kind.label();
            ui.painter().text(area.min + vec2(44.0, 38.0), Align2::LEFT_CENTER, label, theme::regular(12.0), TEXT_2);
        }
        inside(ui, at(0.0), &mut |ui| {
            let knob = Knob {
                label: "Frecuencia",
                range: MIN_FREQ..=MAX_FREQ,
                log: true,
                bipolar: false,
                enabled: on,
                format: format_hz,
                parse: parse_hz,
            };
            knob.show(ui, &mut band.freq, shown[0].value.exp(), accent);
        });
        inside(ui, at(1.0), &mut |ui| {
            let knob = Knob {
                label: "Ganancia",
                range: -MAX_GAIN..=MAX_GAIN,
                log: false,
                bipolar: true,
                enabled: on,
                format: format_db,
                parse: parse_number,
            };
            knob.show(ui, &mut band.gain, shown[1].value, accent);
        });
        inside(ui, at(2.0), &mut |ui| {
            let knob = Knob {
                label: "Q",
                range: MIN_Q..=MAX_Q,
                log: true,
                bipolar: false,
                enabled: on,
                format: |v| format!("{v:.2}"),
                parse: parse_number,
            };
            knob.show(ui, &mut band.q, shown[2].value.exp(), accent);
        });

        ui.painter().vline(at(3.0).left() - gap / 2.0, area.y_range(), Stroke::new(1.0, white(0.07)));
        let clipping = draft.clipping_db();
        let mut auto = draft.auto_pre_gain;
        let mut value = draft.effective_pre_gain();
        inside(ui, at(3.0), &mut |ui| {
            let knob = Knob {
                label: "Pre-gain",
                range: -12.0..=0.0,
                log: false,
                bipolar: false,
                enabled: !auto,
                format: format_db,
                parse: parse_number,
            };
            if knob.show(ui, &mut value, self.motion.pre_gain.value, accent).changed() && !auto {
                draft.pre_gain = value;
            }
        });
        let foot = Rect::from_min_size(at(3.0).left_top() + vec2(0.0, 56.0), vec2(column, 22.0));
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        ui.scope_builder(UiBuilder::new().max_rect(foot).layout(layout), |ui| {
            if switch(ui, &mut auto, "Pre-gain automático", accent).changed() {
                draft.pre_gain = draft.safe_pre_gain();
                draft.auto_pre_gain = auto;
            }
            let (text, color) =
                if clipping > 0.05 { (format!("Satura {clipping:.1} dB"), WARN) } else { ("Automático".into(), TEXT_2) };
            ui.label(egui::RichText::new(text).font(theme::regular(12.0)).color(color));
        });
    }

    fn overlay(&mut self, ui: &Ui, dt: f32) -> bool {
        let now = ui.input(|i| i.time);
        let paint = ui.ctx().layer_painter(LayerId::new(Order::Foreground, Id::unique("overlay")));
        let screen = ui.max_rect();
        let visible = self.toast.as_ref().is_some_and(|t| now - t.since < TOAST_TIME);
        let moving = self.motion.toast.step(f32::from(visible), dt, SOFT);
        if let Some(toast) = &self.toast {
            let t = self.motion.toast.value;
            let galley = paint.layout(toast.text.clone(), theme::medium(13.0), TEXT, screen.width() - SIDEBAR - 120.0);
            let size = galley.size() + vec2(46.0, 20.0);
            let center =
                pos2((screen.left() + SIDEBAR + screen.right()) / 2.0, screen.top() + 14.0 + size.y / 2.0 - (1.0 - t) * 26.0);
            let rect = Rect::from_center_size(center, size);
            paint.rect_filled(rect, 12.0, Color32::from_rgb(46, 46, 53).gamma_multiply(t));
            paint.rect_stroke(rect, 12.0, Stroke::new(1.0, white(0.10 * t)), StrokeKind::Inside);
            paint.circle_filled(pos2(rect.left() + 18.0, rect.center().y), 4.0, toast.color.gamma_multiply(t));
            paint.galley_with_override_text_color(rect.min + vec2(32.0, 10.0), galley, TEXT.gamma_multiply(t));
        }
        if visible {
            let left = self.toast.as_ref().map_or(0.0, |t| TOAST_TIME - (now - t.since));
            ui.ctx().request_repaint_after_secs(left as f32 + 0.01);
        } else if !moving {
            self.toast = None;
        }

        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            paint.rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            let zone = screen.shrink(24.0);
            paint.rect_stroke(zone, 18.0, Stroke::new(2.0, white(0.5)), StrokeKind::Inside);
            paint.text(zone.center(), Align2::CENTER_CENTER, "Suelta el archivo para importarlo", theme::semibold(20.0), TEXT);
        }
        moving
    }
}

fn row(ui: &mut Ui, name: &str, glyph: &str, accent: Option<Color32>, selected: bool, enabled: bool) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), sense);
    let hover = ui.ctx().animate_bool_with_time(response.id, enabled && response.hovered() && !selected, 0.14);
    ui.painter().rect_filled(rect, 9.0, white(0.05 * hover));
    let color = accent.filter(|_| enabled).unwrap_or(white(0.25));
    ui.painter().text(rect.left_center() + vec2(19.0, 0.0), Align2::CENTER_CENTER, glyph, theme::icons(15.0), color);
    let ink = if !enabled {
        white(0.35)
    } else if selected {
        TEXT
    } else {
        theme::mix(TEXT_2, TEXT, hover)
    };
    elided(ui, rect.left_center() + vec2(38.0, 0.0), rect.width() - 48.0, name, theme::medium(13.5), ink);
    focus_ring(ui, &response, rect.shrink(2.0), 8.0);
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, name));
    response.clicked()
}

fn elided(ui: &Ui, left: Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(left - vec2(0.0, galley.size().y / 2.0), galley, color);
}

impl eframe::App for RaysApp {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        self.receive(ctx);
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
            self.undo(ctx);
        }

        let (now, dt, focused, busy, held) = ctx.input(|i| {
            let busy = i.pointer.is_moving() || i.pointer.any_down() || i.smooth_scroll_delta() != egui::Vec2::ZERO;
            (i.time, i.unstable_dt.min(1.0 / 30.0), i.focused, busy || !i.events.is_empty(), i.pointer.any_down())
        });
        if busy {
            self.last_active = now;
        }
        // El fondo fluye mientras se usa la app y se detiene poco a poco al dejarla quieta.
        let drift = if focused { 1.0 - smoothstep(5.0, 9.0, (now - self.last_active) as f32) } else { 0.0 };
        self.clock += dt * drift;

        let current = self.current();
        let mut moving = self.motion.step(&current, dt, held && self.editing);
        let accent = theme::accent(self.motion.tilt.value);
        let screen = ui.max_rect();
        ui.painter().rect_filled(screen, 0.0, theme::BASE);
        if let Some(callback) = self.backdrop.paint(screen, self.clock, accent) {
            ui.painter().add(callback);
        }

        window::titlebar(ui);
        moving |= self.sidebar(ui, Rect::from_min_size(screen.min, vec2(SIDEBAR, screen.height())), dt);

        let mut draft = self.current();
        let shown = if draft == current { self.motion.profile(&current) } else { self.motion.profile(&draft) };
        let before = (self.library.selected, draft.clone());
        let rejected = draft.rejected();
        let bad: Vec<usize> = rejected.iter().map(|(i, _)| *i).collect();
        let main = Rect::from_min_max(
            pos2(screen.left() + SIDEBAR + MARGIN, screen.top() + TITLEBAR + 4.0),
            screen.max - vec2(MARGIN, 22.0),
        );
        self.header(ui, Rect::from_min_size(main.min, vec2(main.width(), 72.0)), &mut draft, &rejected);

        let inspector = Rect::from_min_max(pos2(main.left(), main.bottom() - 80.0), main.max);
        let pills = Rect::from_min_max(pos2(main.left(), inspector.top() - 60.0), pos2(main.right(), inspector.top() - 20.0));
        let graph = Rect::from_min_max(pos2(main.left(), main.top() + 80.0), pos2(main.right(), pills.top() - 16.0));
        ui.painter().rect_filled(graph, 16.0, Color32::from_black_alpha(72));
        ui.painter().rect_stroke(graph, 16.0, Stroke::new(1.0, white(0.055)), StrokeKind::Inside);
        Curve { profile: &mut draft, shown: &shown, selected: &mut self.band, accent, rejected: &bad }.show(ui, graph);
        moving |= self.pills(ui, pills, &draft, &bad, dt);
        self.inspector(ui, inspector, &mut draft, accent);

        // Si la selección cambió en este fotograma, el borrador pertenece al perfil anterior.
        if self.library.selected == before.0 && self.current() == before.1 && draft != before.1 {
            self.commit(ctx, draft);
            moving = true;
        } else if !held {
            self.editing = false;
        }
        if self.current() != current {
            moving = true;
        }
        self.follow();
        moving |= self.overlay(ui, dt);
        window::resize_edges(ui);

        if let Some(since) = self.dirty_since {
            if now - since >= SAVE_DELAY && !held {
                self.save_now(ctx);
            } else {
                ctx.request_repaint_after_secs(SAVE_DELAY as f32);
            }
        }
        if moving {
            ctx.request_repaint();
        } else if drift > 0.0 {
            ctx.request_repaint_after_secs(1.0 / 30.0);
        }
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        self.worker.stop();
        if self.dirty_since.is_some()
            && let Err(e) = self.store.save(&self.library)
        {
            eprintln!("No pude guardar los perfiles: {e}");
        }
        if let Some(gl) = gl {
            self.backdrop.destroy(gl);
        }
    }
}
