use std::collections::BTreeSet;
use std::path::PathBuf;

use eframe::egui::{
    self, Align2, Color32, Context, FontId, Frame, Id, Key, LayerId, Modifiers, Order, Pos2, Rect, Response, Role, ScrollArea,
    Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, ViewportCommand, WidgetInfo, pos2, vec2,
};
use eframe::glow;
use rays_core::{BAND_COUNT, Band, FilterKind, MAX_FREQ, MAX_GAIN, MAX_Q, MIN_FREQ, MIN_GAIN, MIN_PRE_GAIN, MIN_Q, Profile};
use rays_hid::{Check, Command, Event, Link, Snapshot, Worker};

use crate::auto;
use crate::backdrop::{Backdrop, Look};
use crate::curve::Curve;
use crate::files::{Done, Files, reveal};
use crate::lang::{self, t};
use crate::motion::{SNAPPY, SOFT, Spring, smoothstep};
use crate::rules::Rule;
use crate::settings::{Action, Settings};
use crate::startup;
use crate::store::{Library, Store, file_stem};
use crate::theme::{self, DANGER, OK, Style, TEXT, TEXT_2, TEXT_3, WARN, icon, white};
use crate::tray::{Ask, Tray};
use crate::watch::Watcher;
use crate::widgets::{
    Knob, focus_ring, format_db, format_hz, icon_button, parse_hz, parse_number, primary_button, segmented, switch, text_button,
    text_button_if,
};
use crate::window::{self, TITLEBAR};

/// Ancho de la barra lateral recogida y desplegada.
const SIDEBAR: [f32; 2] = [64.0, 236.0];
const MARGIN: f32 = 28.0;
/// Con más perfiles que estos aparece el buscador.
const SEARCH_FROM: usize = 7;
const UNDO_LIMIT: usize = 60;
const SAVE_DELAY: f64 = 0.6;
pub const MIN_SIZE: egui::Vec2 = vec2(960.0, 640.0);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// Un perfil, o lo guardado en los Rays.
    Sound,
    Auto,
    Settings,
}

/// Un perfil que suena sin estar guardado en los auriculares.
struct Trial {
    /// Nombre en la lista. `None` son los cambios hechos en «Mis Rays».
    name: Option<String>,
    profile: Profile,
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
    /// Color principal y secundario, componente a componente.
    colors: [[Spring; 3]; 2],
    row: Spring,
    pill: Spring,
    toast: Spring,
    /// Barra lateral: 0 recogida, 1 desplegada.
    side: Spring,
    /// Lista de perfiles: 0 recogida, 1 desplegada.
    list: Spring,
    /// Fondo liso de los estilos sobrios, y su opacidad.
    flat: [Spring; 4],
    /// Gráfica: 0 solo el ecualizador, 1 la respuesta de los Rays.
    real: Spring,
}

impl Motion {
    fn at(profile: &Profile, settings: &Settings) -> Self {
        let tilt = theme::tilt(profile);
        Self {
            bands: profile.bands.map(|b| parameters(&b).map(Spring::at)),
            pre_gain: Spring::at(profile.effective_pre_gain()),
            tilt: Spring::at(tilt),
            colors: [settings.accent(tilt), settings.second(tilt)].map(|c| channels(c).map(Spring::at)),
            row: Spring::at(-1.0),
            pill: Spring::at(0.0),
            toast: Spring::at(0.0),
            side: Spring::at(f32::from(!settings.narrow)),
            list: Spring::at(f32::from(settings.narrow || !settings.folded)),
            real: Spring::at(f32::from(settings.real)),
            flat: flat(settings, [0.0; 3]).map(Spring::at),
        }
    }

    fn step(&mut self, profile: &Profile, settings: &Settings, dt: f32, hold: bool) -> bool {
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
        moving |= self.side.step(f32::from(!settings.narrow), dt, SNAPPY);
        moving |= self.list.step(f32::from(settings.narrow || !settings.folded), dt, SNAPPY);
        moving |= self.real.step(f32::from(settings.real), dt, SOFT);
        let [r, g, b, _] = self.flat.map(|c| c.value);
        for (spring, target) in self.flat.iter_mut().zip(flat(settings, [r, g, b])) {
            moving |= spring.step(target, dt, SOFT);
        }
        moving |= self.tilt.step(theme::tilt(profile), dt, SOFT / 2.0);
        let tilt = self.tilt.value;
        for (springs, color) in self.colors.iter_mut().zip([settings.accent(tilt), settings.second(tilt)]) {
            for (spring, target) in springs.iter_mut().zip(channels(color)) {
                moving |= spring.step(target, dt, SNAPPY);
            }
        }
        moving
    }

    /// Opacidad de los textos de la barra lateral, que desaparecen antes de que falte sitio.
    fn words(&self) -> f32 {
        smoothstep(0.35, 0.95, self.side.value)
    }

    fn sidebar(&self) -> f32 {
        SIDEBAR[0] + (SIDEBAR[1] - SIDEBAR[0]) * self.side.value
    }

    fn colors(&self) -> [Color32; 2] {
        self.colors.map(|c| {
            let [r, g, b] = c.map(|v| (v.value.clamp(0.0, 1.0) * 255.0).round() as u8);
            Color32::from_rgb(r, g, b)
        })
    }

    fn profile(&self, real: &Profile) -> Profile {
        let mut shown = real.clone();
        for (band, [freq, gain, q]) in shown.bands.iter_mut().zip(&self.bands) {
            (band.freq, band.gain, band.q) = (freq.value.exp(), gain.value, q.value.exp());
        }
        shown
    }
}

/// Color y opacidad del fondo liso. Al volver al degradado se desvanece con el color que tenía.
fn flat(settings: &Settings, last: [f32; 3]) -> [f32; 4] {
    let ([r, g, b], opacity) = settings.style.flat().map_or((last, 0.0), |c| (channels(c), 1.0));
    [r, g, b, opacity]
}

fn channels(color: Color32) -> [f32; 3] {
    [color.r(), color.g(), color.b()].map(|v| f32::from(v) / 255.0)
}

/// Frecuencia y Q se animan en escala logarítmica, como se perciben.
fn parameters(band: &Band) -> [f32; 3] {
    [band.freq.ln(), band.gain, band.q.ln()]
}

pub struct RaysApp {
    settings: Settings,
    page: Page,
    settings_changed: Option<f64>,
    /// Tamaño de interfaz con el que se fijó el mínimo de la ventana.
    sized_for: f32,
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
    redo: Vec<Library>,
    /// Se ven los cambios hechos sobre lo leído de los auriculares, si los hay.
    loose_shown: bool,
    /// Ya se avisó de que hay cambios sin guardar al salir.
    warned: bool,
    /// Lo que suena de prueba. Elegir otro perfil solo lo muestra.
    trial: Option<Trial>,
    /// Guardar en los Rays en cuanto la prueba esté comprobada.
    store_next: bool,
    search: String,
    editing: bool,
    dirty_since: Option<f64>,
    band: usize,
    motion: Motion,
    toast: Option<Toast>,
    clock: f32,
    last_active: f64,
    focused: bool,
    watcher: Watcher,
    /// Regla cuyo perfil suena ahora.
    playing: Option<Rule>,
    /// Regla que espera a que termine la prueba manual en esta ventana.
    held: Option<Rule>,
    /// App cuyo perfil no se pudo enviar. No se insiste hasta reconectar.
    failed: Option<String>,
    tray: Tray,
    /// Escondida en la bandeja.
    hidden: bool,
    quitting: bool,
    /// Estilo del icono que tiene ahora la ventana.
    icon: Style,
    /// Arranca con Windows.
    startup: bool,
    /// Empezó en la bandeja y aún no se ha mostrado.
    cloaked: bool,
}

fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = match name.rsplit_once(' ') {
        Some((base, n)) if n.parse::<u16>().is_ok() && !base.is_empty() && base != "FPS" => base,
        _ => name,
    };
    let next = |n: usize| if base.starts_with("FPS ") { format!("{base} ({n})") } else { format!("{base} {n}") };
    let mut found = name.to_owned();
    let mut n = 2;
    while taken(&found) {
        found = next(n);
        n += 1;
    }
    found
}

/// Un perfil que solo cambió de nombre entre dos versiones de la lista.
fn renamed(before: &[Profile], after: &[Profile]) -> Option<(String, String)> {
    let names = |list: &[Profile]| list.iter().map(|p| p.name.clone()).collect::<BTreeSet<_>>();
    let (old, new) = (names(before), names(after));
    let (mut gone, mut come) = (old.difference(&new), new.difference(&old));
    let (from, to) = (gone.next()?, come.next()?);
    let find = |list: &[Profile], name: &str| list.iter().find(|p| p.name == name).cloned();
    let same = Profile { name: to.clone(), ..find(before, from)? } == find(after, to)?;
    (same && gone.next().is_none() && come.next().is_none()).then(|| (from.clone(), to.clone()))
}

impl RaysApp {
    pub fn new(cc: &eframe::CreationContext<'_>, simulate: bool, hidden: bool, dir: PathBuf, settings: Settings) -> Self {
        theme::install(&cc.egui_ctx);
        window::round_corners(cc);
        if hidden {
            window::cloak(cc, true);
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut store = Store::new(dir, settings.profiles_dir.clone());
        let (library, warning) = store.load();
        let journal = store.dir().join("en_ram.json");
        let wake = || {
            let ctx = cc.egui_ctx.clone();
            move || ctx.request_repaint()
        };
        let start = library.selected.and_then(|i| library.profiles.get(i)).cloned().unwrap_or_else(|| Profile::flat(""));
        Self {
            store,
            files: Files::new(),
            worker: Worker::spawn(simulate, Some(journal), wake()),
            backdrop: Backdrop::new(cc.gl.as_ref()),
            link: Link::Searching,
            output: Output::Saved,
            sent: None,
            check: Check::default(),
            backed_up: false,
            device: None,
            library,
            undo: Vec::new(),
            redo: Vec::new(),
            loose_shown: false,
            warned: false,
            trial: None,
            store_next: false,
            search: String::new(),
            editing: false,
            dirty_since: None,
            band: 0,
            motion: Motion::at(&start, &settings),
            watcher: Watcher::spawn(settings.auto.clone(), wake()),
            tray: Tray::spawn(settings.style.icon(), wake()),
            playing: None,
            held: None,
            failed: None,
            hidden,
            quitting: false,
            icon: settings.style,
            startup: startup::is_on(),
            cloaked: hidden,
            settings,
            page: Page::Sound,
            settings_changed: None,
            sized_for: 1.0,
            toast: warning.map(|text| Toast { text, color: WARN, since: 0.0 }),
            clock: 0.0,
            last_active: 0.0,
            focused: true,
        }
    }

    fn current(&self) -> Profile {
        let loose = || self.library.loose.as_ref().filter(|_| self.loose_shown);
        let edited = self.library.selected.map_or_else(loose, |i| self.library.visible(i));
        let device = || self.device.as_ref().map(|d| Profile { name: lang::get(&d.name).to_owned(), ..d.clone() });
        edited.cloned().or_else(device).unwrap_or_else(|| Profile::flat(t!("Mis Rays")))
    }

    /// Lo que se ve tiene cambios sin guardar.
    fn is_edited(&self) -> bool {
        self.library.selected.map_or(self.loose_shown && self.library.loose.is_some(), |i| self.library.is_edited(i))
    }

    /// Vuelve a lo que suena de verdad. Los cambios sin guardar quedan apuntados.
    fn release(&mut self) {
        (self.library.selected, self.loose_shown) = (None, false);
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
        self.redo.clear();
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
        self.loose_shown = true;
        self.page = Page::Sound;
        self.touch(ctx);
    }

    fn add(&mut self, ctx: &Context, mut profile: Profile) {
        self.remember();
        self.settings.folded = false;
        profile.name = self.free_name(&profile.name);
        self.library.profiles.push(profile);
        self.select(ctx, Some(self.library.profiles.len() - 1));
        self.library.sort();
    }

    /// Un nombre que aún no se use. «Graves 2» repetido da «Graves 3», y «FPS 1» da «FPS 1 (2)»,
    /// porque «FPS 2» es otro preset.
    fn free_name(&self, name: &str) -> String {
        free_name(name, |name| self.library.profiles.iter().any(|p| file_stem(&p.name).eq_ignore_ascii_case(&file_stem(name))))
    }

    /// Apunta una edición, sin guardarla. Un arrastre completo cuenta como un solo paso de deshacer.
    fn commit(&mut self, ctx: &Context, draft: Profile) {
        if !self.editing {
            self.remember();
        }
        self.warned = false;
        if let Some(i) = self.library.selected {
            let old = self.library.profiles[i].name.clone();
            if draft.name != old && self.library.rename(i, &draft.name) {
                if !self.library.profiles.iter().any(|p| p.name == old) {
                    self.follow_rename(Some((old, draft.name.clone())));
                }
                self.touch(ctx);
            }
            self.library.edit(i, draft);
        } else {
            let same = |d: &Profile| d.bands == draft.bands && d.pre_gain == draft.pre_gain && !draft.auto_pre_gain;
            let back = self.device.as_ref().is_some_and(same);
            self.library.loose = (!back).then_some(draft);
            self.loose_shown = true;
        }
        self.editing = true;
    }

    fn undo(&mut self, ctx: &Context) {
        if let Some(previous) = self.undo.pop() {
            let old = std::mem::replace(&mut self.library, previous);
            self.follow_rename(renamed(&old.profiles, &self.library.profiles));
            self.redo.push(old);
            self.loose_shown = self.library.loose.is_some();
            self.touch(ctx);
        }
    }

    fn redo(&mut self, ctx: &Context) {
        if let Some(next) = self.redo.pop() {
            let old = std::mem::replace(&mut self.library, next);
            self.follow_rename(renamed(&old.profiles, &self.library.profiles));
            self.undo.push(old);
            self.loose_shown = self.library.loose.is_some();
            self.touch(ctx);
        }
    }

    /// Las reglas siguen a su perfil si cambia de nombre.
    fn follow_rename(&mut self, change: Option<(String, String)>) {
        let Some((from, to)) = change else { return };
        if let Some(trial) = self.trial.as_mut().filter(|t| t.name.as_ref() == Some(&from)) {
            trial.name = Some(to.clone());
        }
        let mut touched = false;
        for rule in self.settings.auto.rules.iter_mut().filter(|r| r.profile == from) {
            rule.profile.clone_from(&to);
            touched = true;
        }
        if touched {
            self.settings_changed = Some(0.0);
        }
    }

    /// Guarda en su archivo los cambios del perfil que se ve.
    fn save_profile(&mut self, ctx: &Context) {
        let Some(i) = self.library.selected.filter(|i| self.library.is_edited(*i)) else { return };
        let saved = self.library.keep(i);
        self.undo.iter_mut().chain(&mut self.redo).for_each(|step| step.rebase(&saved));
        if self.save_now(ctx) {
            self.say(ctx, t!("Guardé los cambios de «{}»", saved.name), OK);
        }
    }

    fn discard_edits(&mut self) {
        self.remember();
        match self.library.selected {
            Some(i) => drop(self.library.drafts.remove(&self.library.profiles[i].name)),
            None => self.library.loose = None,
        }
    }

    /// `false` la primera vez que se intenta salir con cambios sin guardar.
    fn may_leave(&mut self, ctx: &Context) -> bool {
        let mut names: Vec<String> = self.library.drafts.keys().map(|name| format!("«{name}»")).collect();
        names.extend(self.library.loose.iter().map(|_| t!("Mis Rays").to_owned()));
        if names.is_empty() || std::mem::replace(&mut self.warned, true) {
            return true;
        }
        self.say(ctx, t!("Cambios sin guardar en {}. Guárdalos, o sal otra vez para perderlos", names.join(", ")), WARN);
        false
    }

    fn save_device_as(&mut self, ctx: &Context) {
        if self.is_edited() || self.snapshot().is_some_and(|s| s.copy_blocker().is_none()) {
            let mut profile = self.current();
            profile.name = self.free_name(&profile.name);
            self.save_as(ctx, profile);
        }
    }

    /// Perfil que suena igual que lo guardado en los auriculares.
    fn twin(&self) -> Option<&Profile> {
        self.library.profiles.iter().find(|p| self.is_saved(p))
    }

    /// Nombre en la lista de lo que se ve. `None` en «Mis Rays».
    fn shown_name(&self) -> Option<String> {
        self.library.selected.map(|i| self.library.profiles[i].name.clone())
    }

    /// Lo que se ve es lo que se está probando.
    fn on_trial(&self) -> bool {
        let here = self.library.selected.is_some() || self.is_edited();
        here && self.trial.as_ref().is_some_and(|t| t.name == self.shown_name())
    }

    /// Hace sonar lo que se ve, sin guardarlo en los auriculares.
    fn try_out(&mut self) {
        let profile = self.current();
        self.trial = (!self.is_saved(&profile)).then(|| Trial { name: self.shown_name(), profile });
    }

    /// El perfil que se ve se puede guardar en los auriculares.
    fn can_store(&self) -> bool {
        let sound = self.can_write() && self.backed_up && self.library.selected.is_some() && !self.is_edited();
        let stuck = self.on_trial() && self.output == Output::Previewing && self.check.problem.is_some();
        let profile = self.current();
        sound && !stuck && self.output != Output::Storing && profile.rejected().is_empty() && !self.is_saved(&profile)
    }

    /// Antes de guardar suena y se comprueba. `store_when_ready` hace el resto.
    fn store_in_rays(&mut self) {
        if self.can_store() {
            self.try_out();
            self.store_next = true;
        }
    }

    fn store_when_ready(&mut self) {
        if !self.store_next || self.output == Output::Sending {
            return;
        }
        self.store_next = false;
        if self.output == Output::Previewing && self.check.problem.is_none() && self.on_trial() && self.can_store() {
            self.output = Output::Storing;
            self.worker.send(Command::Save);
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        // Con Mayús primero: si no, Ctrl+Z se llevaría también Ctrl+Mayús+Z.
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || pressed(Modifiers::COMMAND, Key::Y) {
            self.redo(ctx);
        }
        if pressed(Modifiers::COMMAND, Key::Z) {
            self.undo(ctx);
        }
        if pressed(Modifiers::COMMAND, Key::N) {
            self.add(ctx, Profile::flat(t!("Nuevo perfil")));
        }
        if pressed(Modifiers::COMMAND, Key::D) {
            self.add(ctx, self.current());
        }
        if pressed(Modifiers::COMMAND, Key::B) {
            self.settings.real = !self.settings.real;
            self.settings_changed = Some(0.0);
        }
        if pressed(Modifiers::COMMAND, Key::P) {
            if self.on_trial() {
                self.trial = None;
            } else if self.can_write()
                && self.output != Output::Storing
                && (self.library.selected.is_some() || self.is_edited())
                && self.why_not_try(self.current().rejected().is_empty()).is_none()
            {
                self.try_out();
            }
        }
        if pressed(Modifiers::COMMAND, Key::L) {
            self.settings.narrow = !self.settings.narrow;
            self.settings_changed = Some(0.0);
        }
        if pressed(Modifiers::COMMAND, Key::Comma) {
            self.toggle(Page::Settings);
        }
        if pressed(Modifiers::COMMAND, Key::S) {
            if self.library.selected.is_none() {
                self.save_device_as(ctx);
            } else if self.is_edited() {
                self.save_profile(ctx);
            } else {
                self.store_in_rays();
            }
        }
    }

    fn toggle(&mut self, page: Page) {
        self.page = if self.page == page { Page::Sound } else { page };
        self.startup = startup::is_on();
    }

    fn save_now(&mut self, ctx: &Context) -> bool {
        self.dirty_since = None;
        let result = self.store.save(&self.library);
        if let Err(e) = &result {
            self.say(ctx, t!("No pude guardar tus perfiles: {}", e), DANGER);
        }
        result.is_ok()
    }

    /// Al volver a la ventana, recoge lo que haya cambiado en la carpeta o en los auriculares.
    fn catch_up(&mut self, ctx: &Context) {
        if self.dirty_since.is_some() {
            self.save_now(ctx);
        } else if let Some(profiles) = self.store.changed() {
            let name = self.library.selected.map(|i| self.library.profiles[i].name.clone());
            self.library.selected = name.and_then(|name| profiles.iter().position(|p| p.name == name));
            let change = renamed(&self.library.profiles, &profiles);
            let mut drafts = std::mem::take(&mut self.library.drafts);
            if let Some((from, to)) = &change
                && let Some(draft) = drafts.remove(from)
            {
                drafts.insert(to.clone(), Profile { name: to.clone(), ..draft });
            }
            self.follow_rename(change);
            self.library.profiles = profiles;
            self.library.adopt_drafts(drafts);
            self.undo.clear();
            self.redo.clear();
        }
        self.worker.send(Command::Sync);
    }

    fn act(&mut self, ctx: &Context, action: Action) {
        let shown = match action {
            Action::PickFolder => return self.files.pick_folder(ctx, self.store.profiles_dir()),
            Action::DefaultFolder => return self.change_folder(ctx, None),
            Action::OpenProfiles => reveal(&self.store.profiles_dir()),
            Action::OpenData => reveal(self.store.dir()),
            Action::Startup(on) => {
                if let Err(e) = startup::set(on) {
                    self.say(ctx, t!("No pude cambiar el inicio con Windows: {}", e), DANGER);
                }
                self.startup = startup::is_on();
                return;
            }
        };
        if let Err(e) = shown {
            self.say(ctx, t!("No pude abrir la carpeta: {}", e), DANGER);
        }
    }

    fn change_folder(&mut self, ctx: &Context, folder: Option<PathBuf>) {
        if folder.as_ref() == Some(&self.store.profiles_dir()) {
            return;
        }
        self.save_now(ctx);
        match self.store.move_to(folder.clone(), &self.library) {
            Ok(library) => {
                let old = std::mem::replace(&mut self.library, library);
                self.library.adopt_drafts(old.drafts);
                self.library.loose = old.loose;
                self.undo.clear();
                self.redo.clear();
                self.settings.profiles_dir = folder;
                self.save_settings(ctx);
                self.say(ctx, t!("Tus perfiles ahora están en {}", self.store.profiles_dir().display()), OK);
            }
            Err(e) => self.say(ctx, t!("No pude usar esa carpeta: {}", e), DANGER),
        }
    }

    fn save_settings(&mut self, ctx: &Context) {
        self.settings_changed = None;
        if let Err(e) = self.settings.save(self.store.dir()) {
            self.say(ctx, t!("No pude guardar los ajustes: {}", e), DANGER);
        }
    }

    /// Ajusta el tamaño de la interfaz, sin pasar de lo que cabe en la pantalla.
    fn fit_zoom(&mut self, ctx: &Context) {
        let now = ctx.zoom_factor();
        let (screen, inner) = ctx.input(|i| (i.viewport().monitor_size, i.viewport_rect().size()));
        let limit =
            screen.filter(|s| s.x > 1.0).map_or(f32::MAX, |s| (s.x * now / MIN_SIZE.x).min((s.y * now - 48.0) / MIN_SIZE.y));
        let zoom = self.settings.zoom.min(limit).max(0.5);
        if (zoom - now).abs() > 0.004 {
            ctx.set_zoom_factor(zoom);
        } else if self.sized_for != now {
            // Un fotograma después, cuando las medidas ya usan el tamaño nuevo.
            self.sized_for = now;
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(MIN_SIZE));
            let needed = inner.max(MIN_SIZE);
            if needed != inner {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(needed));
            }
        }
    }

    /// Abre el diálogo de guardar en la carpeta de perfiles.
    fn save_as(&mut self, ctx: &Context, profile: Profile) {
        self.files.save(ctx, profile, self.store.profiles_dir());
    }

    /// Un perfil guardado en la carpeta aparece en la lista. En otro sitio es solo una copia.
    fn saved_as(&mut self, ctx: &Context, path: &std::path::Path, profile: Profile) {
        let same_dir = path.parent().and_then(|p| p.canonicalize().ok()) == self.store.profiles_dir().canonicalize().ok();
        if !same_dir || path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("json")) {
            self.say(ctx, t!("Guardé una copia en {}", path.display()), OK);
            return;
        }
        self.remember();
        let key = |name: &str| file_stem(name).to_lowercase();
        let wanted = key(&profile.name);
        let text = t!("Guardé «{}» en tus perfiles", profile.name);
        let at = self.library.profiles.iter().position(|p| key(&p.name) == wanted).unwrap_or_else(|| {
            self.library.profiles.push(profile.clone());
            self.library.profiles.len() - 1
        });
        self.library.drafts.remove(&profile.name);
        let same = |p: &Profile| p.bands == profile.bands && p.effective_pre_gain() == profile.effective_pre_gain();
        if self.loose_shown && self.library.loose.as_ref().is_some_and(same) {
            self.library.loose = None;
        }
        self.library.profiles[at] = profile;
        self.select(ctx, Some(at));
        self.library.sort();
        self.save_now(ctx);
        self.say(ctx, text, OK);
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
            Ok(true) => self.say(ctx, t!("Respaldo de tus Rays guardado"), OK),
            Ok(false) => {}
            Err(e) => self.say(ctx, t!("No pude guardar el respaldo, así que no escribiré en la memoria: {}", e), DANGER),
        }
    }

    fn can_write(&self) -> bool {
        self.snapshot().is_some_and(|s| s.write_blocker().is_none())
    }

    /// Los auriculares ya tienen guardado este perfil, con los redondeos del DSP.
    fn is_saved(&self, profile: &Profile) -> bool {
        let same_gain = |d: &Profile| (d.pre_gain - profile.effective_pre_gain()).abs() < 0.005;
        let custom = self.snapshot().is_some_and(|s| s.copy_blocker().is_none());
        custom && self.device.as_ref().is_some_and(|d| same_gain(d) && d.bands == profile.bands.map(Band::quantized))
    }

    /// Perfil de la app que manda ahora, si se puede enviar.
    fn automatic(&self) -> Option<(Rule, Profile)> {
        let find = |rule: &Rule| self.library.profiles.iter().find(|p| p.name == rule.profile && p.rejected().is_empty());
        let rule = self.watcher.active(|rule| find(rule).is_some())?;
        let profile = find(&rule)?.clone();
        Some((rule, profile))
    }

    /// Único sitio que decide qué suena: lo que se prueba en la ventana, el perfil de la app que
    /// manda o lo guardado, en ese orden. No toca la memoria de los auriculares.
    fn follow(&mut self) {
        if !self.can_write() || self.output == Output::Storing {
            return;
        }
        // Lo que se prueba sigue los cambios mientras se tenga delante.
        if self.on_trial() {
            let profile = self.current();
            self.trial = self.trial.take().map(|t| Trial { profile, ..t });
        }
        let manual = self.trial.as_ref().map(|t| t.profile.clone());
        let mut auto = self.automatic();
        if self.failed.is_some() && self.failed.as_ref() == auto.as_ref().map(|(rule, _)| &rule.app) {
            auto = None;
        } else {
            self.failed = None;
        }
        let testing = self.focused && self.page != Page::Auto && manual.is_some();
        self.held = None;
        let before = self.playing.take();
        let wanted = match auto {
            Some((rule, _)) if testing => {
                self.held = Some(rule);
                manual
            }
            Some((rule, profile)) => {
                self.trial = None;
                if before.as_ref().map(|b| &b.app) != Some(&rule.app) {
                    // Por si la web cambió los auriculares desde la última lectura: eso es lo que hay que respetar.
                    self.worker.send(Command::Sync);
                }
                self.playing = Some(rule);
                Some(profile)
            }
            None => manual,
        };
        let wanted = wanted.filter(|p| !self.is_saved(p));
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
                        self.release();
                        self.trial = None;
                        self.failed = None;
                    } else if self.library.selected.is_none()
                        && !matches!(link, Link::Reading)
                        && !self.library.profiles.is_empty()
                    {
                        (self.library.selected, self.loose_shown) = (Some(0), false);
                    }
                    if !matches!(link, Link::Ready { .. } | Link::Reading) {
                        self.device = None;
                    }
                    (self.output, self.sent, self.playing) = (Output::Saved, None, None);
                    self.link = link;
                }
                Event::Previewing(check) => {
                    if self.output == Output::Sending {
                        self.output = Output::Previewing;
                        self.check = check;
                    }
                }
                Event::Changed(snapshot) => {
                    if let Link::Ready { snapshot: old, simulated } = &mut self.link {
                        *old = snapshot.clone();
                        let simulated = *simulated;
                        self.adopt(ctx, &snapshot, simulated);
                    }
                    // Si hay un envío en camino, solo cambia aquello a lo que se volverá después.
                    if matches!(self.output, Output::Saved | Output::Previewing) {
                        self.release();
                        self.trial = None;
                        (self.output, self.sent) = (Output::Saved, None);
                        let what = match self.playing.take() {
                            Some(rule) => {
                                self.watcher.dismiss(&rule.app);
                                t!("Desactivé el perfil de {} para no pisarlo", rule.app)
                            }
                            None => t!("Ya ves lo que tienen ahora").to_owned(),
                        };
                        self.say(ctx, t!("Tus Rays cambiaron desde otro programa. {}", what), OK);
                    }
                }
                Event::Recovered => {
                    self.say(ctx, t!("La app se había cerrado de golpe. Devolví a tus Rays su sonido guardado"), OK);
                }
                Event::Saved(snapshot) => {
                    if let Link::Ready { snapshot: old, simulated } = &mut self.link {
                        *old = snapshot.clone();
                        let simulated = *simulated;
                        self.adopt(ctx, &snapshot, simulated);
                    }
                    if self.output == Output::Storing {
                        self.output = Output::Saved;
                        self.trial = None;
                    }
                    self.say(ctx, t!("Guardado en la memoria de tus Rays"), OK);
                }
                Event::WriteFailed(e) => {
                    self.output = Output::Saved;
                    (self.trial, self.sent) = (None, None);
                    self.failed = self.playing.take().map(|rule| rule.app);
                    self.say(ctx, t!("{}. Volví a tu sonido anterior", lang::error(&e)), DANGER);
                }
            }
        }
        let done: Vec<Done> = self.files.poll().collect();
        for item in done {
            match item {
                Done::Imported(Ok(profile)) => {
                    let text = t!("Importé «{}»", profile.name);
                    self.add(ctx, profile);
                    self.say(ctx, text, OK);
                }
                Done::Imported(Err(e)) => self.say(ctx, e, DANGER),
                Done::Exported(Ok((path, profile))) => self.saved_as(ctx, &path, profile),
                Done::Folder(path) => self.change_folder(ctx, Some(path)),
                Done::Exported(Err(e)) => self.say(ctx, t!("No pude guardar el archivo: {}", e), DANGER),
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
        let words = self.motion.words();
        let logo = TEXT.gamma_multiply(words);
        let inside = paint.with_clip_rect(area);
        inside.text(area.min + vec2(28.0, 26.0), Align2::CENTER_CENTER, icon::HEADPHONES, theme::icons(17.0), logo);
        inside.text(area.min + vec2(46.0, 26.0), Align2::LEFT_CENTER, "Rays Tuner", theme::semibold(15.0), logo);
        let narrow = self.settings.narrow;
        let button = Rect::from_center_size(pos2(area.right() - 32.0, area.top() + 26.0), vec2(32.0, 32.0));
        ui.scope_builder(UiBuilder::new().max_rect(button), |ui| {
            let label = if narrow { t!("Desplegar la barra (Ctrl+L)") } else { t!("Recoger la barra (Ctrl+L)") };
            if icon_button(ui, icon::PANEL, label, true).clicked() {
                self.settings.narrow = !narrow;
                self.settings_changed = Some(0.0);
            }
        });

        let card = Rect::from_min_max(pos2(area.left() + 12.0, area.bottom() - 116.0), area.max - vec2(12.0, 12.0));
        let body = Rect::from_min_max(area.min + vec2(12.0, 62.0), pos2(area.right() - 12.0, card.top() - 92.0));
        let mut moving = false;
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let origin = ui.cursor().top();
            let slot = ui.painter().add(egui::Shape::Noop);
            let searching = self.library.profiles.len() > SEARCH_FROM;
            if !searching {
                self.search.clear();
            }
            let query = if narrow { String::new() } else { self.search.trim().to_lowercase() };
            let visible: Vec<usize> = (0..self.library.profiles.len())
                .filter(|i| self.library.profiles[*i].name.to_lowercase().contains(&query))
                .collect();
            let (side, open) = (self.motion.side.value, self.motion.list.value);
            let search_height = if searching { 40.0 * side * open } else { 0.0 };
            let list_top = 86.0 + search_height;
            let position = self.library.selected.map(|i| visible.iter().position(|v| *v == i));
            let target = position.map_or(0.0, |at| list_top + at.unwrap_or(0) as f32 * 38.0);

            let device_accent = self.device.as_ref().map(|d| self.settings.icon(theme::tilt(d)));
            let rays = row(
                ui,
                t!("Mis Rays"),
                Glyph::Icon(icon::HEADPHONES),
                words,
                device_accent,
                self.page == Page::Sound && self.library.selected.is_none(),
                self.device.is_some(),
            );
            if self.library.loose.is_some() {
                mark(ui, rays.rect);
            }
            if rays.clicked() {
                self.select(ui.ctx(), None);
            }
            ui.add_space(12.0);
            let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
            let rule = white(0.10 * (1.0 - words));
            ui.painter().hline(head.x_range().shrink(6.0), head.center().y, Stroke::new(1.0, rule));
            if words > 0.0 {
                self.list_header(ui, head, words);
            }
            ui.add_space(2.0);
            if search_height > 4.0 {
                let (space, _) = ui.allocate_exact_size(vec2(ui.available_width(), search_height - 2.0), Sense::hover());
                self.search_field(ui, space, words * open);
            }

            let mut clicked = None;
            let mut scrolled = 0.0;
            let room = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), ui.available_height() * open));
            let mut list_ui = ui.new_child(UiBuilder::new().max_rect(room));
            list_ui.multiply_opacity(open);
            list_ui.set_clip_rect(room.intersect(ui.clip_rect()));
            let area = ScrollArea::vertical().id_salt("perfiles").auto_shrink([false, false]).min_scrolled_height(0.0);
            let list = area.show(&mut list_ui, |ui| {
                scrolled = ui.min_rect().top();
                for i in visible {
                    let p = &self.library.profiles[i];
                    ui.push_id(i, |ui| {
                        let line = row(
                            ui,
                            &p.name,
                            Glyph::Profile,
                            words,
                            Some(self.settings.icon(theme::tilt(p))),
                            self.page == Page::Sound && self.library.selected == Some(i),
                            true,
                        );
                        if self.library.is_edited(i) {
                            mark(ui, line.rect);
                        }
                        if line.clicked() {
                            clicked = Some(i);
                        }
                    });
                }
            });
            if clicked.is_some() {
                self.select(ui.ctx(), clicked);
            }
            if list.content_size.y > list.inner_rect.height() + 1.0 && open == 1.0 {
                let edge = Stroke::new(1.0, white(0.08));
                ui.painter().hline(body.x_range().shrink(6.0), body.bottom() + 4.0, edge);
            }

            if self.motion.row.value < 0.0 {
                self.motion.row.snap(target);
            }
            moving = self.motion.row.step(target, dt, SNAPPY);
            let scroll = scrolled - list.inner_rect.top();
            let in_list = smoothstep(0.0, list_top, self.motion.row.value);
            let y = origin + self.motion.row.value + scroll * in_list;
            let marker = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 36.0));
            let limit = if self.library.selected.is_some() && !moving { list.inner_rect } else { body };
            let marker = marker.intersect(limit);
            let hidden = self.library.selected.is_some() && open < 1.0;
            if marker.is_positive() && !hidden && self.page == Page::Sound && position != Some(None) {
                ui.painter().set(slot, egui::Shape::rect_filled(marker, 9.0, white(0.11)));
            }
        });
        let bottom = Rect::from_min_max(pos2(body.left(), card.top() - 84.0), pos2(body.right(), card.top() - 10.0));
        ui.scope_builder(UiBuilder::new().max_rect(bottom), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let color = if self.playing.is_some() { OK } else { TEXT_2 };
            for (page, name, glyph, color) in
                [(Page::Auto, t!("Automático"), icon::AUTO, color), (Page::Settings, t!("Ajustes"), icon::SETTINGS, TEXT_2)]
            {
                let open = self.page == page;
                if open {
                    let at = Rect::from_min_size(ui.cursor().min, vec2(bottom.width(), 36.0));
                    ui.painter().rect_filled(at, 9.0, white(0.11));
                }
                if row(ui, name, Glyph::Icon(glyph), words, Some(color), open, true).clicked() {
                    self.toggle(page);
                }
            }
        });
        self.device_card(ui, card);
        moving
    }

    fn device_card(&mut self, ui: &mut Ui, card: Rect) {
        ui.painter().rect_filled(card, 13.0, white(0.055));
        let (color, title, detail, simulated) = match &self.link {
            Link::Searching => (TEXT_3, t!("Buscando tus Rays"), t!("Conéctalos por USB-C").to_owned(), false),
            Link::Reading => (WARN, t!("Leyendo"), t!("Un momento").to_owned(), false),
            Link::Ready { snapshot, simulated } => {
                let firmware = snapshot.firmware.as_deref().unwrap_or(t!("desconocido"));
                let title = if *simulated { t!("Rays simulados") } else { t!("Rays conectados") };
                let mode = if snapshot.write_blocker().is_some() { t!(", solo lectura") } else { "" };
                (
                    if *simulated { WARN } else { OK },
                    title,
                    match &self.playing {
                        Some(rule) => t!("«{}» por {}", rule.profile, rule.app),
                        None => t!("Firmware {}{}", firmware, mode),
                    },
                    *simulated,
                )
            }
            Link::Failed(e) => (DANGER, t!("No pude leerlos"), lang::error(e), false),
        };
        let words = self.motion.words();
        if words == 0.0 {
            return self.narrow_card(ui, card, color, &format!("{title}\n{detail}"), simulated);
        }
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(card));
        ui.set_clip_rect(card.intersect(ui.clip_rect()));
        ui.multiply_opacity(words);
        let paint = ui.painter();
        paint.circle_filled(card.min + vec2(18.0, 22.0), 4.0, color);
        paint.text(card.min + vec2(31.0, 22.0), Align2::LEFT_CENTER, title, theme::medium(13.0), TEXT);
        let detail_ui = Rect::from_min_size(card.min + vec2(14.0, 34.0), vec2((card.width() - 28.0).max(20.0), 16.0));
        ui.scope_builder(UiBuilder::new().max_rect(detail_ui), |ui| {
            let text = egui::RichText::new(&detail).font(theme::regular(12.0)).color(TEXT_2);
            ui.add(egui::Label::new(text).truncate());
        });
        let actions = Rect::from_min_max(card.left_bottom() + vec2(12.0, -42.0), card.right_bottom() - vec2(8.0, 10.0));
        ui.scope_builder(UiBuilder::new().max_rect(actions).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            if simulated {
                if text_button(ui, icon::CLOSE, t!("Salir de simulación")).clicked() {
                    self.worker.send(Command::Simulate(false));
                }
            } else if matches!(self.link, Link::Searching) {
                if text_button(ui, icon::HEADPHONES, t!("Probar simulación")).clicked() {
                    self.worker.send(Command::Simulate(true));
                }
            } else if text_button(ui, icon::REFRESH, t!("Volver a leer")).clicked() {
                self.worker.send(Command::Refresh);
            }
        });
    }

    fn narrow_card(&mut self, ui: &mut Ui, card: Rect, color: Color32, help: &str, simulated: bool) {
        let state = Rect::from_min_size(card.min, vec2(card.width(), 44.0));
        ui.painter().circle_filled(state.center(), 4.5, color);
        ui.interact(state, Id::unique("estado"), Sense::hover()).on_hover_text(help);
        let button = Rect::from_center_size(pos2(card.center().x, card.bottom() - 26.0), vec2(32.0, 32.0));
        ui.scope_builder(UiBuilder::new().max_rect(button), |ui| {
            let (glyph, label, command) = if simulated {
                (icon::CLOSE, t!("Salir de simulación"), Command::Simulate(false))
            } else if matches!(self.link, Link::Searching) {
                (icon::HEADPHONES, t!("Probar simulación"), Command::Simulate(true))
            } else {
                (icon::REFRESH, t!("Volver a leer"), Command::Refresh)
            };
            if icon_button(ui, glyph, label, true).clicked() {
                self.worker.send(command);
            }
        });
    }

    /// Título de la lista. Al pulsarlo se recoge o se despliega.
    fn list_header(&mut self, ui: &mut Ui, head: Rect, words: f32) {
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(head));
        ui.set_clip_rect(head.expand(3.0).intersect(ui.clip_rect()));
        ui.multiply_opacity(words);
        let title = Rect::from_min_max(head.min, pos2((head.right() - 70.0).max(head.left()), head.bottom()));
        let response = ui.interact(title, Id::unique("lista"), Sense::click());
        let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.14);
        let ink = theme::mix(TEXT_3, TEXT, hover);
        let end = ui.painter().text(
            head.left_center() + vec2(10.0, 0.0),
            Align2::LEFT_CENTER,
            t!("Perfiles"),
            theme::medium(12.0),
            ink,
        );
        let glyph = if self.settings.folded { icon::RIGHT } else { icon::DOWN };
        ui.painter().text(pos2(end.right() + 13.0, head.center().y), Align2::CENTER_CENTER, glyph, theme::icons(13.0), ink);
        focus_ring(ui, &response, title.shrink(3.0), 7.0);
        let folded = self.settings.folded;
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, !folded, t!("Perfiles")));
        let help = if folded { t!("Desplegar la lista") } else { t!("Recoger la lista") };
        if response.on_hover_text(help).clicked() {
            self.settings.folded = !folded;
            self.settings_changed = Some(0.0);
        }
        let tools = Rect::from_min_max(pos2(head.right() - 68.0, head.top()), head.max);
        ui.scope_builder(UiBuilder::new().max_rect(tools).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_button(ui, icon::IMPORT, t!("Importar AutoEQ o perfil"), true).clicked() {
                self.files.pick(ui.ctx(), self.store.profiles_dir());
            }
            if icon_button(ui, icon::PLUS, t!("Nuevo perfil"), true).clicked() {
                self.add(ui.ctx(), Profile::flat(t!("Nuevo perfil")));
            }
        });
    }

    fn search_field(&mut self, ui: &mut Ui, space: Rect, opacity: f32) {
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(space));
        ui.set_clip_rect(space.intersect(ui.clip_rect()));
        ui.multiply_opacity(opacity);
        let field = Rect::from_min_size(space.min, vec2(space.width(), 32.0));
        ui.painter().rect_filled(field, 9.0, Color32::from_black_alpha(70));
        let glass = field.left_center() + vec2(19.0, 0.0);
        ui.painter().text(glass, Align2::CENTER_CENTER, icon::SEARCH, theme::icons(14.0), TEXT_3);
        let inner = Rect::from_min_max(field.min + vec2(38.0, 7.0), field.max - vec2(8.0, 6.0));
        if inner.width() < 20.0 {
            return;
        }
        let edit = TextEdit::singleline(&mut self.search).font(theme::regular(13.0)).frame(Frame::NONE);
        let edit = edit.hint_text(t!("Buscar")).margin(egui::Margin::ZERO).desired_width(inner.width());
        let response = ui.new_child(UiBuilder::new().max_rect(inner)).add(edit.id(Id::unique("search")));
        response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, t!("Buscar perfil")));
    }

    /// Qué muestra la gráfica, y el selector para cambiarlo.
    fn graph_header(&mut self, ui: &mut Ui, graph: Rect, accent: Color32) {
        let strip = Rect::from_min_size(graph.min + vec2(20.0, 10.0), vec2(graph.width() - 30.0, 32.0));
        ui.scope_builder(UiBuilder::new().max_rect(strip).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            let mut at = usize::from(!self.settings.real);
            if segmented(ui, t!("Gráfica"), &[t!("Respuesta real"), t!("Solo EQ")], &mut at) {
                self.settings.real = at == 0;
                self.settings_changed = Some(0.0);
            }
        });
        let legend = |x: f32, color: Color32, text: &str| {
            let y = strip.center().y;
            ui.painter().line_segment([pos2(x, y), pos2(x + 14.0, y)], Stroke::new(2.4, color));
            ui.painter().text(pos2(x + 21.0, y), Align2::LEFT_CENTER, text, theme::regular(12.0), TEXT_2).right() + 20.0
        };
        let line = theme::mix(accent, Color32::WHITE, 0.25);
        if self.settings.real {
            let next = legend(strip.left(), line, t!("Con este sonido"));
            let end = legend(next, white(0.42), t!("Rays sin ecualizar"));
            let zone = Rect::from_min_max(strip.min, pos2(end, strip.bottom()));
            ui.interact(zone, Id::unique("leyenda"), Sense::hover()).on_hover_text(t!(
                "Medición de los Rays que muestra la web de Moondrop, con 0 dB en 500 Hz. Tu unidad y tu oído pueden variar un poco. No incluye el pre-gain"
            ));
        } else {
            legend(strip.left(), line, t!("Lo que añade el ecualizador. 0 dB = tus Rays sin ecualizar"));
        }
    }

    fn header(&mut self, ui: &mut Ui, area: Rect, draft: &mut Profile, rejected: &[(usize, rays_core::OutOfRange)]) {
        let on_device = self.library.selected.is_none();
        let (edited, here) = (self.is_edited(), self.on_trial());
        let tools = Rect::from_min_max(pos2(area.right() - 256.0, area.top()), pos2(area.right(), area.top() + 36.0));
        let title = Rect::from_min_max(area.min, pos2(tools.left() - 12.0, area.top() + 38.0));
        if on_device {
            ui.painter().text(
                title.left_center() - vec2(0.0, 3.0),
                Align2::LEFT_CENTER,
                t!("Mis Rays"),
                theme::semibold(27.0),
                TEXT,
            );
        } else {
            ui.scope_builder(UiBuilder::new().max_rect(title), |ui| {
                let edit = TextEdit::singleline(&mut draft.name).font(theme::semibold(27.0)).frame(Frame::NONE).char_limit(60);
                let response = ui.add(edit.margin(egui::Margin::ZERO).desired_width(title.width()).id(Id::unique("name")));
                response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, t!("Nombre del perfil")));
                if !response.has_focus() {
                    let width = ui.painter().layout_no_wrap(draft.name.clone(), theme::semibold(27.0), TEXT).size().x;
                    let at = pos2((title.left() + width + 20.0).min(title.right() - 10.0), response.rect.center().y);
                    let ink = if response.hovered() { TEXT } else { TEXT_3 };
                    ui.painter().text(at, Align2::CENTER_CENTER, icon::PENCIL, theme::icons(15.0), ink);
                }
                response.on_hover_text(t!("Haz clic para cambiar el nombre"));
            });
        }

        let (text, color, help) = if let Some((i, why)) = rejected.first() {
            (t!("La banda {} no cabe en el DSP. Baja su ganancia o sube su Q", i + 1), DANGER, lang::out_of_range(why))
        } else if let Some(rule) = &self.playing {
            let help = t!("Vuelve a sonar lo guardado en tus Rays al cerrar la app o al desactivar su perfil").to_owned();
            (t!("Ahora suena «{}» por {}", rule.profile, rule.app), OK, help)
        } else if let Some(trial) = self.trial.as_ref().filter(|_| !here) {
            let help = t!("Lo que ves no suena hasta que pulses «Probar sin guardar en Rays»").to_owned();
            (t!("Ahora suena «{}», sin guardar", trial.profile.name), TEXT_2, help)
        } else if let (true, Some(s)) = (on_device && !edited, self.snapshot()) {
            let n = s.verified_bands();
            let worst = s
                .worst_deviation_db()
                .map_or(t!("hay una banda ilegible").to_owned(), |d| t!("diferencia máxima {} dB", format_args!("{:.3}", d)));
            let color = if n == BAND_COUNT { TEXT_2 } else { WARN };
            let text = match s.copy_blocker() {
                Some(why) => t!("Preset {}: {}", lang::get(s.preset_name()), lang::get(why)),
                None if self.twin().is_some() => {
                    t!("{}, igual que tu perfil «{}»", lang::get(s.preset_name()), self.twin().map_or("", |p| &p.name))
                }
                None => t!("{}. {} de {} bandas comprobadas", lang::get(s.preset_name()), n, BAND_COUNT),
            };
            (text, color, t!("Recalculamos cada banda y la comparamos con la que guarda el DSP: {}", worst))
        } else if let Some(why) = self.snapshot().and_then(Snapshot::write_blocker) {
            (t!("No puedo enviarlo a tus Rays: {}", lang::get(why)), WARN, String::new())
        } else if let (Output::Previewing, Some(problem), true) = (self.output, &self.check.problem, here) {
            (t!("Suena, pero no puedo guardarlo: {}", lang::check(problem)), WARN, lang::check(&self.check.detail))
        } else if let (Output::Previewing, Some(rule), true) = (self.output, &self.held, here) {
            let help = t!("El perfil «{}» entra al salir de esta ventana o al pulsar «Dejar de probar»", rule.profile);
            (t!("Probando: el perfil de {} espera", rule.app), TEXT_2, help)
        } else if edited {
            let help = t!("No cambian el perfil hasta que pulses «Guardar»").to_owned();
            let text = if here { t!("Cambios sin guardar. Los estás probando") } else { t!("Cambios sin guardar") };
            (text.to_owned(), WARN, help)
        } else if self.snapshot().is_some() {
            let text = match self.output {
                _ if !here && self.is_saved(&self.current()) => t!("Guardado en la memoria de tus Rays"),
                _ if !here => t!("Solo lo estás viendo. Suena lo guardado en tus Rays"),
                Output::Sending => t!("Enviando la prueba"),
                Output::Previewing => t!("Probando: suena ahora y se pierde al desconectar"),
                Output::Storing => t!("Guardando, no desconectes los auriculares"),
                Output::Saved => t!("Guardado en la memoria de tus Rays"),
            };
            let help = if here && self.output == Output::Previewing && !self.check.detail.is_empty() {
                t!("Diferencias sin importancia al releer:\n{}", lang::check(&self.check.detail))
            } else {
                t!("Elige «Mis Rays» para ver lo que tienes guardado").into()
            };
            (text.to_owned(), TEXT_2, help)
        } else {
            (t!("Perfil guardado en este equipo").to_owned(), TEXT_2, self.store.profiles_dir().display().to_string())
        };
        let actions = Rect::from_min_max(pos2(area.left(), area.top() + 38.0), pos2(area.right(), area.top() + 70.0));
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        let ends = ui.scope_builder(UiBuilder::new().max_rect(actions).layout(layout), |ui| {
            self.actions(ui, on_device, edited, rejected.is_empty());
            ui.cursor().right()
        });
        let left = ends.inner;
        let line = Rect::from_min_size(area.min + vec2(0.0, 42.0), vec2((left - area.left() - 14.0).max(60.0), 18.0));
        ui.scope_builder(UiBuilder::new().max_rect(line), |ui| {
            let label = egui::Label::new(egui::RichText::new(text).font(theme::regular(13.0)).color(color)).truncate();
            let response = ui.add(label);
            if !help.is_empty() {
                response.on_hover_text(help);
            }
        });
        ui.scope_builder(UiBuilder::new().max_rect(tools).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !on_device && icon_button(ui, icon::TRASH, t!("Eliminar perfil"), true).clicked() {
                self.delete(ui.ctx());
            }
            if icon_button(ui, icon::EXPORT, t!("Guardar una copia"), true).clicked() {
                self.save_as(ui.ctx(), self.current());
            }
            if icon_button(ui, icon::COPY, t!("Duplicar"), true).clicked() {
                self.add(ui.ctx(), self.current());
            }
            if !on_device && icon_button(ui, icon::RESET, t!("Poner todas las ganancias a cero"), true).clicked() {
                draft.bands.iter_mut().for_each(|b| b.gain = 0.0);
            }
            if icon_button(ui, icon::REDO, t!("Rehacer (Ctrl+Y)"), !self.redo.is_empty()).clicked() {
                self.redo(ui.ctx());
            }
            if icon_button(ui, icon::UNDO, t!("Deshacer (Ctrl+Z)"), !self.undo.is_empty()).clicked() {
                self.undo(ui.ctx());
            }
        });
    }

    /// Botones de la derecha, según lo que se ve y si tiene cambios sin guardar.
    fn actions(&mut self, ui: &mut Ui, on_device: bool, edited: bool, fits: bool) {
        let ctx = ui.ctx().clone();
        if on_device && !edited {
            let Some(blocked) = self.snapshot().map(|s| s.copy_blocker().is_some()) else { return };
            if primary_button(ui, icon::SAVE, t!("Guardar como perfil"), !blocked).clicked() {
                self.save_device_as(&ctx);
            }
            if let Some(rule) = &self.playing
                && text_button(ui, icon::PAUSE, t!("Desactivar")).on_hover_text(t!("Hasta que cierres la app")).clicked()
            {
                self.watcher.dismiss(&rule.app);
            }
            if self.trial.is_some() && text_button(ui, icon::UNDO, t!("Dejar de probar")).clicked() {
                self.trial = None;
            }
            if self.library.loose.is_some() && text_button(ui, icon::UNDO, t!("Recuperar cambios")).clicked() {
                self.loose_shown = true;
            }
            return;
        }
        if on_device {
            if primary_button(ui, icon::SAVE, t!("Guardar como perfil"), true).clicked() {
                self.save_device_as(&ctx);
            }
        } else if edited {
            if primary_button(ui, icon::SAVE, t!("Guardar"), true).on_hover_text("Ctrl+S").clicked() {
                self.save_profile(&ctx);
            }
        } else if self.can_write() {
            if self.on_trial() && self.output == Output::Previewing && self.check.problem.is_some() {
                if text_button(ui, icon::COPY, t!("Copiar diagnóstico")).clicked() {
                    ctx.copy_text(self.check.detail.clone());
                    self.say(&ctx, t!("Diagnóstico copiado"), OK);
                }
            } else {
                let button = primary_button(ui, icon::SAVE, t!("Guardar en los Rays"), self.can_store());
                let help = if self.is_saved(&self.current()) { t!("Ya está guardado en tus Rays") } else { "Ctrl+S" };
                if button.on_hover_text(help).clicked() {
                    self.store_in_rays();
                }
            }
        }
        if edited && text_button(ui, icon::RESET, t!("Descartar cambios")).clicked() {
            self.discard_edits();
        }
        if !self.can_write() || self.output == Output::Storing {
            return;
        }
        if self.on_trial() {
            if text_button(ui, icon::UNDO, t!("Dejar de probar")).on_hover_text("Ctrl+P").clicked() {
                self.trial = None;
            }
        } else {
            let why = self.why_not_try(fits);
            let label = t!("Probar sin guardar en Rays");
            let button = text_button_if(ui, icon::PLAY, label, why.is_none());
            if button.on_hover_text(why.unwrap_or("Ctrl+P")).clicked() {
                self.try_out();
            }
        }
    }

    /// Por qué no tiene sentido probar lo que se ve. `None` si se puede.
    fn why_not_try(&self, fits: bool) -> Option<&'static str> {
        let current = self.current();
        let sounds = match &self.sent {
            Some(sent) => sent.bands == current.bands && sent.effective_pre_gain() == current.effective_pre_gain(),
            None => self.is_saved(&current),
        };
        if !fits {
            Some(t!("Hay una banda que no cabe en el DSP"))
        } else if self.output == Output::Sending {
            Some(t!("Espera a que termine el envío"))
        } else if sounds {
            Some(t!("Ya está sonando en tus Rays"))
        } else {
            None
        }
    }

    fn delete(&mut self, ctx: &Context) {
        let Some(i) = self.library.selected else { return };
        self.remember();
        let gone = self.library.profiles.remove(i);
        self.trial = self.trial.take().filter(|t| t.name.as_ref() != Some(&gone.name));
        self.library.drafts.remove(&gone.name);
        let left = self.library.profiles.len();
        self.select(ctx, (left > 0).then(|| i.min(left.saturating_sub(1))));
        self.say(ctx, t!("Eliminé «{}». Ctrl+Z lo recupera", gone.name), TEXT_2);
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
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, self.band == i, t!("Banda {}", i + 1)));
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
            t!("Banda {}", self.band + 1),
            theme::semibold(13.5),
            TEXT,
        );
        inside(ui, Rect::from_min_size(area.min + vec2(0.0, 28.0), vec2(toggle, 24.0)), &mut |ui| {
            if switch(ui, &mut on, t!("Banda activa"), accent).changed() {
                band.kind = if on { FilterKind::Peaking } else { FilterKind::Off };
            }
        });
        if on && band.kind != FilterKind::Peaking {
            let label = band.kind.label();
            ui.painter().text(area.min + vec2(44.0, 38.0), Align2::LEFT_CENTER, label, theme::regular(12.0), TEXT_2);
        }
        inside(ui, at(0.0), &mut |ui| {
            let knob = Knob {
                label: t!("Frecuencia"),
                range: MIN_FREQ..=MAX_FREQ,
                log: true,
                bipolar: false,
                hues: false,
                enabled: on,
                format: format_hz,
                parse: parse_hz,
            };
            knob.show(ui, &mut band.freq, shown[0].value.exp(), accent);
        });
        inside(ui, at(1.0), &mut |ui| {
            let knob = Knob {
                label: t!("Ganancia"),
                range: MIN_GAIN..=MAX_GAIN,
                log: false,
                bipolar: true,
                hues: false,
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
                hues: false,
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
                range: MIN_PRE_GAIN..=0.0,
                log: false,
                bipolar: false,
                hues: false,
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
            if switch(ui, &mut auto, t!("Pre-gain automático"), accent).changed() {
                draft.pre_gain = draft.safe_pre_gain();
                draft.auto_pre_gain = auto;
            }
            let (text, color) = if clipping > 0.05 {
                (t!("Satura {} dB", format_args!("{:.1}", clipping)), WARN)
            } else {
                (t!("Automático").into(), TEXT_2)
            };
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
            let galley =
                paint.layout(toast.text.clone(), theme::medium(13.0), TEXT, screen.width() - self.motion.sidebar() - 120.0);
            let size = galley.size() + vec2(46.0, 20.0);
            let center = pos2(
                (screen.left() + self.motion.sidebar() + screen.right()) / 2.0,
                screen.top() + 14.0 + size.y / 2.0 - (1.0 - t) * 26.0,
            );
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
            paint.text(
                zone.center(),
                Align2::CENTER_CENTER,
                t!("Suelta el archivo para importarlo"),
                theme::semibold(20.0),
                TEXT,
            );
        }
        moving
    }
}

enum Glyph<'a> {
    Icon(&'a str),
    /// El icono de perfil, que en la barra recogida pasa a ser sus iniciales.
    Profile,
}

/// Dos letras para reconocer un perfil: «FPS 1» da «F1» y «Más graves», «MG».
fn initials(name: &str) -> String {
    let mut words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let first = words.next().unwrap_or("?");
    let mut found: String = first.chars().take(1).collect();
    match words.next_back() {
        Some(last) => found.extend(last.chars().take(1)),
        None => found.extend(first.chars().skip(1).take(1)),
    }
    found.to_uppercase()
}

fn row(
    ui: &mut Ui,
    name: &str,
    glyph: Glyph<'_>,
    words: f32,
    accent: Option<Color32>,
    selected: bool,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut response) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), sense);
    let hover = ui.ctx().animate_bool_with_time(response.id, enabled && response.hovered() && !selected, 0.14);
    ui.painter().rect_filled(rect, 9.0, white(0.05 * hover));
    let color = accent.filter(|_| enabled).unwrap_or(white(0.25));
    let at = rect.left_center() + vec2(20.0, 0.0);
    let paint = ui.painter();
    match glyph {
        Glyph::Icon(glyph) => {
            paint.text(at, Align2::CENTER_CENTER, glyph, theme::icons(15.0), color);
        }
        Glyph::Profile => {
            paint.text(at, Align2::CENTER_CENTER, icon::PROFILE, theme::icons(15.0), color.gamma_multiply(words));
            let short = color.gamma_multiply(1.0 - words);
            paint.text(at, Align2::CENTER_CENTER, initials(name), theme::semibold(12.5), short);
        }
    }
    let ink = if !enabled {
        white(0.35)
    } else if selected {
        TEXT
    } else {
        theme::mix(TEXT_2, TEXT, hover)
    };
    if words > 0.0 {
        let width = (rect.width() - 48.0).max(0.0);
        elided(ui, rect.left_center() + vec2(38.0, 0.0), width, name, theme::medium(13.5), ink.gamma_multiply(words));
    } else {
        response = response.on_hover_text(name);
    }
    focus_ring(ui, &response, rect.shrink(2.0), 8.0);
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, name));
    response
}

/// Punto a la derecha de una fila con cambios sin guardar.
fn mark(ui: &Ui, row: Rect) {
    ui.painter().circle_filled(pos2(row.right() - 9.0, row.center().y), 3.0, WARN);
}

fn elided(ui: &Ui, left: Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(left - vec2(0.0, galley.size().y / 2.0), galley, color);
}

impl RaysApp {
    /// Esconde la ventana. La app sigue junto al reloj, sin dibujar nada.
    fn hide(&mut self, ctx: &Context) {
        if self.dirty_since.is_some() {
            self.save_now(ctx);
        }
        if !std::mem::replace(&mut self.settings.tray_noted, true) {
            self.tray.notify(
                t!("Rays Tuner sigue abierto"),
                t!("Está aquí, junto al reloj. Para cerrarlo del todo, clic derecho y «Salir»"),
            );
        }
        self.save_settings(ctx);
        (self.hidden, self.focused) = (true, false);
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn unhide(&mut self, ctx: &Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn attend_tray(&mut self, ctx: &Context) {
        while let Some(ask) = self.tray.poll() {
            match ask {
                Ask::Open => self.unhide(ctx),
                Ask::Auto(on) => {
                    self.settings.auto.on = on;
                    self.save_settings(ctx);
                }
                Ask::Quit if !self.may_leave(ctx) => self.unhide(ctx),
                Ask::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
        let closing = !self.hidden && !self.quitting && ctx.input(|i| i.viewport().close_requested());
        if closing && self.settings.to_tray && self.tray.is_shown() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide(ctx);
        } else if closing && !self.may_leave(ctx) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
    }
}

impl eframe::App for RaysApp {
    /// Todo lo que debe seguir funcionando con la ventana escondida.
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if self.cloaked && !self.hidden {
            window::cloak(frame, false);
            self.cloaked = false;
        }
        self.receive(ctx);
        self.attend_tray(ctx);
        let focused = !self.hidden && ctx.input(|i| i.focused);
        if focused && !self.focused {
            self.catch_up(ctx);
        }
        self.focused = focused;
        self.store_when_ready();
        self.watcher.set_auto(&self.settings.auto);
        self.watcher.browse(self.page == Page::Auto && focused);
        self.follow();
        let tip = match &self.playing {
            Some(rule) => t!("Rays Tuner\n«{}» por {}", rule.profile, rule.app),
            None => "Rays Tuner".to_owned(),
        };
        self.tray.update(&tip, self.settings.auto.on, self.settings.style.icon());
        if self.icon != self.settings.style {
            self.icon = self.settings.style;
            window::set_icon(frame, self.icon);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        lang::set(self.settings.language);
        theme::set_style(self.settings.style);
        self.fit_zoom(ctx);
        let free = ctx.input(|i| i.viewport().maximized != Some(true) && i.viewport().minimized != Some(true));
        if free {
            let size = ctx.viewport_rect().size() * ctx.zoom_factor();
            self.settings.window = [size.x.round(), size.y.round()];
        }
        self.shortcuts(ctx);

        let (now, dt, focused, busy, held) = ctx.input(|i| {
            let busy = i.pointer.is_moving() || i.pointer.any_down() || i.smooth_scroll_delta() != egui::Vec2::ZERO;
            (i.time, i.unstable_dt.min(1.0 / 30.0), i.focused, busy || !i.events.is_empty(), i.pointer.any_down())
        });
        if busy {
            self.last_active = now;
        }
        // El fondo fluye mientras se usa la app y se detiene poco a poco al dejarla quieta.
        let still = self.settings.reduce_motion || self.settings.style.flat().is_some() || self.settings.speed == 0.0;
        let drift = if focused && !still { 1.0 - smoothstep(5.0, 9.0, (now - self.last_active) as f32) } else { 0.0 };
        self.clock += dt * drift * self.settings.speed;
        // Con un paso tan largo los muelles llegan a su destino en un solo fotograma.
        let dt = if self.settings.reduce_motion { 1.0 } else { dt };

        let current = self.current();
        let mut moving = self.motion.step(&current, &self.settings, dt, held && self.editing);
        let colors = self.motion.colors();
        let accent = colors[0];
        let screen = ui.max_rect();
        ui.painter().rect_filled(screen, 0.0, theme::BASE);
        let look = Look { time: self.clock, colors, glow: self.settings.glow, light: self.settings.light };
        let [r, g, b, flat] = self.motion.flat.map(|c| (c.value.clamp(0.0, 1.0) * 255.0).round() as u8);
        if flat < 255
            && let Some(callback) = self.backdrop.paint(screen, look)
        {
            ui.painter().add(callback);
        }
        ui.painter().rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(r, g, b, flat));

        window::titlebar(ui);
        moving |= self.sidebar(ui, Rect::from_min_size(screen.min, vec2(self.motion.sidebar(), screen.height())), dt);

        let mut draft = self.current();
        let shown = if draft == current { self.motion.profile(&current) } else { self.motion.profile(&draft) };
        let before = (self.library.selected, draft.clone());
        let rejected = draft.rejected();
        let bad: Vec<usize> = rejected.iter().map(|(i, _)| *i).collect();
        let main = Rect::from_min_max(
            pos2(screen.left() + self.motion.sidebar() + MARGIN, screen.top() + TITLEBAR + 4.0),
            screen.max - vec2(MARGIN, 22.0),
        );
        if self.page != Page::Sound {
            let before = self.settings.clone();
            let action = if self.page == Page::Auto {
                let fits = |p: &Profile| (p.name.clone(), p.rejected().is_empty());
                let profiles: Vec<_> = self.library.profiles.iter().map(fits).collect();
                let page = auto::Page { watcher: &self.watcher, profiles: &profiles, playing: self.playing.as_ref(), accent };
                page.show(ui, main, &mut self.settings.auto);
                None
            } else {
                self.settings.show(ui, main, colors, &self.store.profiles_dir(), self.startup)
            };
            if let Some(action) = action {
                self.act(ctx, action);
            }
            if self.settings != before {
                self.settings_changed = Some(now);
                moving = true;
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.page = Page::Sound;
                moving = true;
            }
        } else {
            self.header(ui, Rect::from_min_size(main.min, vec2(main.width(), 72.0)), &mut draft, &rejected);

            let inspector = Rect::from_min_max(pos2(main.left(), main.bottom() - 80.0), main.max);
            let pills = Rect::from_min_max(pos2(main.left(), inspector.top() - 60.0), pos2(main.right(), inspector.top() - 20.0));
            let graph = Rect::from_min_max(pos2(main.left(), main.top() + 80.0), pos2(main.right(), pills.top() - 16.0));
            ui.painter().rect_filled(graph, 16.0, theme::panel());
            ui.painter().rect_stroke(graph, 16.0, Stroke::new(1.0, white(0.055)), StrokeKind::Inside);
            let real = self.motion.real.value;
            Curve { profile: &mut draft, shown: &shown, selected: &mut self.band, accent, rejected: &bad, real }.show(ui, graph);
            self.graph_header(ui, graph, accent);
            moving |= self.pills(ui, pills, &draft, &bad, dt);
            self.inspector(ui, inspector, &mut draft, accent);

            // Si la selección cambió en este fotograma, el borrador pertenece al perfil anterior.
            if self.library.selected == before.0 && self.current() == before.1 && draft != before.1 {
                self.commit(ctx, draft);
                moving = true;
            } else if !held {
                self.editing = false;
            }
        }
        if self.current() != current {
            moving = true;
        }
        self.follow();
        moving |= self.overlay(ui, dt);
        window::resize_edges(ui);

        if let Some(since) = self.settings_changed {
            if now - since >= SAVE_DELAY && !held {
                self.save_settings(ctx);
            } else {
                ctx.request_repaint_after_secs(SAVE_DELAY as f32);
            }
        }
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
        if let Err(e) = self.settings.save(self.store.dir()) {
            eprintln!("No pude guardar los ajustes: {e}");
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_names_do_not_collide_with_other_presets() {
        let used = ["FPS 1", "Graves", "Graves 2", "Mi preset"];
        let free = |name| free_name(name, |n| used.contains(&n));
        assert_eq!(free("FPS 1"), "FPS 1 (2)");
        assert_eq!(free("FPS 2"), "FPS 2");
        assert_eq!((free("Graves 2"), free("Mi preset")), ("Graves 3".into(), "Mi preset 2".into()));
    }

    #[test]
    fn initials_tell_presets_apart() {
        let short = ["FPS 1", "FPS 2", "Más graves", "Default", "Juegos 3A", "ñu", "1", "…"].map(initials);
        assert_eq!(short, ["F1", "F2", "MG", "DE", "J3", "ÑU", "1", "?"]);
    }

    #[test]
    fn only_a_pure_rename_is_followed() {
        let list = |names: &[&str]| names.iter().map(|n| Profile::flat(*n)).collect::<Vec<_>>();
        let pair = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
        assert_eq!(renamed(&list(&["a", "b"]), &list(&["c", "a"])), pair("b", "c"));
        assert_eq!(renamed(&list(&["a", "b"]), &list(&["a"])), None);
        assert_eq!(renamed(&list(&["a"]), &list(&["a", "b"])), None);
        assert_eq!(renamed(&list(&["a", "b"]), &list(&["c", "d"])), None);
        let mut other = list(&["a", "c"]);
        other[1].bands[0].gain = 3.0;
        assert_eq!(renamed(&list(&["a", "b"]), &other), None);
    }
}
