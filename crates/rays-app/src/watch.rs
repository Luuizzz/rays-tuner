use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::rules::{Auto, Director, Kind, Rule};
use crate::system::{self, OpenApp, Processes};

const TICK: Duration = Duration::from_secs(1);
/// La lista completa de procesos se pide una de cada tantas vueltas.
const LIST_EVERY: u32 = 2;

#[derive(Default)]
struct State {
    auto: Auto,
    director: Director,
    /// La página de reglas está a la vista y necesita la lista de apps.
    browsing: bool,
    open: Vec<OpenApp>,
    stop: bool,
}

/// Situación de la app de una regla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Closed,
    Open,
    /// Música abierta que aún no cumplió su espera.
    Waiting,
    Dismissed,
}

impl State {
    fn idle(&self) -> bool {
        !self.stop && !self.browsing && (!self.auto.on || self.auto.rules.is_empty())
    }

    fn presence(&self, rule: &Rule) -> Presence {
        match rule.kind {
            _ if !self.director.is_open(&rule.app) => Presence::Closed,
            _ if self.director.is_dismissed(&rule.app) => Presence::Dismissed,
            Kind::Music if !self.director.has_entered(&rule.app) => Presence::Waiting,
            _ => Presence::Open,
        }
    }

    /// Todo lo que la interfaz muestra o usa. Solo se la despierta si cambia.
    fn face(&self) -> (Option<Rule>, Vec<Presence>, Vec<OpenApp>) {
        let active = self.director.active(&self.auto.rules, |_| true).cloned();
        (active, self.auto.rules.iter().map(|r| self.presence(r)).collect(), self.open.clone())
    }
}

/// Hilo que mira qué apps están abiertas. No envía nada a los auriculares: solo informa.
/// Sin reglas, o con los automáticos en pausa, duerme del todo.
pub struct Watcher {
    shared: Arc<(Mutex<State>, Condvar)>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Watcher {
    pub fn spawn(auto: Auto, wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new((Mutex::new(State { auto, ..State::default() }), Condvar::new()));
        let theirs = shared.clone();
        thread::Builder::new().name("rays-apps".into()).spawn(move || run(&theirs, wake)).expect("no se pudo crear el hilo");
        Self { shared }
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.shared.0));
        self.shared.1.notify_all();
    }

    pub fn set_auto(&self, auto: &Auto) {
        if lock(&self.shared.0).auto != *auto {
            self.change(|s| s.auto = auto.clone());
        }
    }

    pub fn browse(&self, on: bool) {
        if lock(&self.shared.0).browsing != on {
            self.change(|s| s.browsing = on);
        }
    }

    pub fn active(&self, usable: impl Fn(&Rule) -> bool) -> Option<Rule> {
        let state = lock(&self.shared.0);
        state.director.active(&state.auto.rules, usable).filter(|_| state.auto.on).cloned()
    }

    pub fn dismiss(&self, app: &str) {
        self.change(|s| s.director.dismiss(app));
    }

    pub fn resume(&self, rule: &Rule) {
        self.change(|s| s.director.resume(&rule.app, rule.kind));
    }

    pub fn presence(&self, rule: &Rule) -> Presence {
        lock(&self.shared.0).presence(rule)
    }

    pub fn open_apps(&self) -> Vec<OpenApp> {
        lock(&self.shared.0).open.clone()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.change(|s| s.stop = true);
    }
}

fn run(shared: &(Mutex<State>, Condvar), wake: impl Fn()) {
    let (state, changed) = shared;
    let mut processes = Processes::new();
    let mut turn = 0;
    loop {
        let guard = lock(state);
        if guard.idle() {
            turn = 0;
        }
        let guard = changed.wait_while(guard, |s| s.idle()).unwrap_or_else(PoisonError::into_inner);
        if guard.stop {
            return;
        }
        let browsing = guard.browsing;
        drop(guard);

        let focused = system::focused();
        let unknown = focused.is_some_and(|pid| !processes.contains_key(&pid));
        if (turn % LIST_EVERY == 0 || unknown)
            && let Some(list) = system::processes()
        {
            processes = list;
        }
        turn = turn.wrapping_add(1);
        let open = if browsing { system::open_apps(&processes) } else { Vec::new() };
        let running = processes.values().cloned().collect();
        let focused = focused.and_then(|pid| processes.get(&pid));

        let mut guard = lock(state);
        let before = guard.face();
        let State { auto, director, .. } = &mut *guard;
        director.observe(&auto.rules, &running, focused.map(String::as_str), Instant::now());
        guard.open = open;
        let news = guard.face() != before;
        if news {
            wake();
        }
        // Un cambio de reglas se nota al momento.
        let known = (guard.auto.clone(), guard.browsing);
        let same = |s: &mut State| !s.stop && s.browsing == known.1 && s.auto == known.0;
        drop(changed.wait_timeout_while(guard, TICK, same));
    }
}
