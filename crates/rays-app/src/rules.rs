use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Espera más larga que se puede elegir para la música, en segundos.
pub const MAX_DELAY: u32 = 600;
/// Sin observaciones durante este tiempo, la cuenta de la música empieza de nuevo.
const GAP: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Su perfil suena mientras el juego esté abierto. Manda sobre la música.
    #[serde(rename = "juego")]
    Game,
    /// Su perfil entra tras un rato en primer plano y sin juegos abiertos.
    #[serde(rename = "musica")]
    Music,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Nombre del ejecutable en minúsculas, como `cs2.exe`.
    pub app: String,
    pub kind: Kind,
    /// Nombre del perfil. Vacío si aún no se eligió.
    #[serde(default)]
    pub profile: String,
}

/// Perfiles automáticos, tal como se guardan en los ajustes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Auto {
    pub on: bool,
    /// Segundos seguidos en primer plano para que entre un perfil de música.
    pub music_delay: u32,
    pub rules: Vec<Rule>,
}

impl Default for Auto {
    fn default() -> Self {
        Self { on: true, music_delay: 30, rules: Vec::new() }
    }
}

impl Auto {
    /// Una sola regla por app, con el nombre normalizado.
    pub fn sanitized(mut self) -> Self {
        self.music_delay = self.music_delay.min(MAX_DELAY);
        let mut seen = BTreeSet::new();
        self.rules.iter_mut().for_each(|r| r.app = r.app.trim().to_lowercase());
        self.rules.retain(|r| !r.app.is_empty() && seen.insert(r.app.clone()));
        self
    }
}

/// Decide qué regla manda a partir de lo que está abierto. No conoce Windows ni los auriculares.
#[derive(Debug, Default)]
pub struct Director {
    /// Juegos abiertos. El último es el que estuvo en primer plano más recientemente.
    games: Vec<String>,
    /// Apps de música que ya entraron, en el mismo orden.
    music: Vec<String>,
    /// App de música en primer plano y desde cuándo.
    waiting: Option<(String, Instant)>,
    /// Desactivadas a mano hasta que se cierren.
    dismissed: BTreeSet<String>,
    open: BTreeSet<String>,
    last: Option<Instant>,
}

fn to_end(list: &mut [String], app: &str) {
    if let Some(at) = list.iter().position(|a| a == app) {
        list[at..].rotate_left(1);
    }
}

impl Director {
    /// `running` y `focused` van en minúsculas. `focused` es `None` si no se sabe.
    pub fn observe(&mut self, auto: &Auto, running: &BTreeSet<String>, focused: Option<&str>, now: Instant) {
        let rules = &auto.rules;
        let delay = Duration::from_secs(auto.music_delay.into());
        let of = |kind| rules.iter().filter(move |r| r.kind == kind && running.contains(&r.app));
        self.open = rules.iter().filter(|r| running.contains(&r.app)).map(|r| r.app.clone()).collect();
        self.dismissed.retain(|app| self.open.contains(app));

        self.games.retain(|app| of(Kind::Game).any(|r| r.app == *app));
        for rule in of(Kind::Game) {
            if !self.games.contains(&rule.app) {
                self.games.push(rule.app.clone());
            }
        }
        self.music.retain(|app| of(Kind::Music).any(|r| r.app == *app));

        if self.last.replace(now).is_some_and(|last| now.duration_since(last) > GAP) || !self.games.is_empty() {
            self.waiting = None;
        }
        let Some(focused) = focused else { return };
        to_end(&mut self.games, focused);
        if self.music.iter().any(|app| app == focused) {
            to_end(&mut self.music, focused);
        } else if self.games.is_empty() && !self.dismissed.contains(focused) && of(Kind::Music).any(|r| r.app == focused) {
            let since = match self.waiting.take() {
                Some((app, since)) if app == focused => since,
                _ => now,
            };
            if now.duration_since(since) >= delay {
                self.music.push(focused.to_owned());
            } else {
                self.waiting = Some((focused.to_owned(), since));
            }
            return;
        }
        self.waiting = None;
    }

    /// La app cuyo perfil debe sonar. Las que no tienen un perfil válido no cuentan.
    pub fn active<'a>(&self, rules: &'a [Rule], usable: impl Fn(&Rule) -> bool) -> Option<&'a Rule> {
        let pick = |list: &[String]| {
            let live = list.iter().rev().filter(|app| !self.dismissed.contains(*app));
            live.filter_map(|app| rules.iter().find(|r| r.app == *app)).find(|r| usable(r))
        };
        pick(&self.games).or_else(|| pick(&self.music))
    }

    pub fn dismiss(&mut self, app: &str) {
        self.dismissed.insert(app.to_owned());
        self.music.retain(|a| a != app);
        self.waiting = None;
    }

    /// Deshace `dismiss`. A petición del usuario, la música entra sin esperar.
    pub fn resume(&mut self, app: &str, kind: Kind) {
        self.dismissed.remove(app);
        if kind == Kind::Music && self.open.contains(app) && !self.music.iter().any(|a| a == app) {
            self.music.push(app.to_owned());
        }
    }

    pub fn is_open(&self, app: &str) -> bool {
        self.open.contains(app)
    }

    pub fn is_dismissed(&self, app: &str) -> bool {
        self.dismissed.contains(app)
    }

    /// La música ya cumplió su espera.
    pub fn has_entered(&self, app: &str) -> bool {
        self.music.iter().any(|a| a == app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scene {
        auto: Auto,
        director: Director,
        now: Instant,
    }

    impl Scene {
        fn new() -> Self {
            let rule = |app: &str, kind| Rule { app: app.into(), kind, profile: app.into() };
            let rules = vec![
                rule("cs2.exe", Kind::Game),
                rule("elden.exe", Kind::Game),
                rule("ytm-rs.exe", Kind::Music),
                rule("otra.exe", Kind::Music),
            ];
            Self { auto: Auto { rules, ..Auto::default() }, director: Director::default(), now: Instant::now() }
        }

        /// Pasan `seconds` con estas apps abiertas. La primera está en primer plano.
        fn pass(&mut self, seconds: u64, open: &[&str]) -> Option<&str> {
            let running = open.iter().map(|a| a.to_string()).collect();
            for _ in 0..seconds {
                self.now += Duration::from_secs(1);
                self.director.observe(&self.auto, &running, open.first().copied(), self.now);
            }
            self.active()
        }

        fn active(&self) -> Option<&str> {
            self.director.active(&self.auto.rules, |r| !r.profile.is_empty()).map(|r| r.app.as_str())
        }
    }

    #[test]
    fn a_game_stays_until_it_is_closed() {
        let mut s = Scene::new();
        assert_eq!(s.pass(1, &["code.exe"]), None);
        assert_eq!(s.pass(1, &["code.exe", "cs2.exe"]), Some("cs2.exe"));
        assert_eq!(s.pass(100, &["discord.exe", "cs2.exe"]), Some("cs2.exe"));
        assert_eq!(s.pass(1, &["discord.exe"]), None);
    }

    #[test]
    fn with_two_games_the_last_focused_wins() {
        let mut s = Scene::new();
        assert_eq!(s.pass(1, &["cs2.exe", "elden.exe"]), Some("cs2.exe"));
        assert_eq!(s.pass(1, &["elden.exe", "cs2.exe"]), Some("elden.exe"));
        assert_eq!(s.pass(9, &["discord.exe", "cs2.exe", "elden.exe"]), Some("elden.exe"));
        assert_eq!(s.pass(1, &["discord.exe", "cs2.exe"]), Some("cs2.exe"));
    }

    #[test]
    fn music_needs_thirty_seconds_in_a_row() {
        let mut s = Scene::new();
        assert_eq!(s.pass(30, &["ytm-rs.exe"]), None);
        assert_eq!(s.pass(1, &["code.exe", "ytm-rs.exe"]), None);
        assert_eq!(s.pass(30, &["ytm-rs.exe"]), None);
        assert_eq!(s.pass(1, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
        assert_eq!(s.pass(500, &["code.exe", "ytm-rs.exe"]), Some("ytm-rs.exe"));
        assert_eq!(s.pass(1, &["code.exe"]), None);
        assert_eq!(s.pass(5, &["ytm-rs.exe"]), None);
    }

    #[test]
    fn the_wait_can_be_chosen() {
        let mut s = Scene::new();
        s.auto.music_delay = 5;
        assert_eq!(s.pass(5, &["ytm-rs.exe"]), None);
        assert_eq!(s.pass(1, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
        let mut s = Scene::new();
        s.auto.music_delay = 0;
        assert_eq!(s.pass(1, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
        let mut s = Scene::new();
        s.pass(20, &["ytm-rs.exe"]);
        s.auto.music_delay = 10;
        assert_eq!(s.pass(1, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
    }

    #[test]
    fn a_pause_in_the_watch_restarts_the_count() {
        let mut s = Scene::new();
        s.pass(20, &["ytm-rs.exe"]);
        s.now += Duration::from_secs(3600);
        assert_eq!(s.pass(20, &["ytm-rs.exe"]), None);
        assert_eq!(s.pass(11, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
    }

    #[test]
    fn a_game_beats_music_and_gives_it_back_at_once() {
        let mut s = Scene::new();
        s.pass(31, &["ytm-rs.exe"]);
        assert_eq!(s.pass(1, &["ytm-rs.exe", "cs2.exe"]), Some("cs2.exe"));
        assert_eq!(s.pass(1, &["code.exe", "ytm-rs.exe"]), Some("ytm-rs.exe"));
    }

    #[test]
    fn music_does_not_enter_while_a_game_is_open() {
        let mut s = Scene::new();
        assert_eq!(s.pass(60, &["ytm-rs.exe", "cs2.exe"]), Some("cs2.exe"));
        assert_eq!(s.pass(30, &["ytm-rs.exe"]), None);
        s.pass(1, &["cs2.exe", "ytm-rs.exe"]);
        s.director.dismiss("cs2.exe");
        assert_eq!(s.pass(60, &["ytm-rs.exe", "cs2.exe"]), None);
    }

    #[test]
    fn dismissing_lasts_until_the_app_is_reopened() {
        let mut s = Scene::new();
        s.pass(31, &["ytm-rs.exe"]);
        s.director.dismiss("ytm-rs.exe");
        assert_eq!(s.pass(90, &["ytm-rs.exe"]), None);
        s.pass(1, &[]);
        assert_eq!(s.pass(30, &["ytm-rs.exe"]), None);
        assert_eq!(s.pass(1, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
        s.pass(1, &["cs2.exe", "ytm-rs.exe"]);
        s.director.dismiss("cs2.exe");
        assert_eq!(s.active(), Some("ytm-rs.exe"));
        s.director.resume("cs2.exe", Kind::Game);
        assert_eq!(s.active(), Some("cs2.exe"));
        s.director.dismiss("ytm-rs.exe");
        s.director.resume("ytm-rs.exe", Kind::Music);
        assert_eq!(s.pass(1, &["ytm-rs.exe"]), Some("ytm-rs.exe"));
    }

    #[test]
    fn a_rule_without_profile_is_skipped() {
        let mut s = Scene::new();
        s.auto.rules[0].profile.clear();
        assert_eq!(s.pass(1, &["cs2.exe", "elden.exe"]), Some("elden.exe"));
        s.auto.rules.remove(1);
        assert_eq!(s.pass(1, &["cs2.exe", "elden.exe"]), None);
    }

    #[test]
    fn rules_are_cleaned() {
        let json = r#"{"rules":[{"app":" CS2.exe","kind":"juego","profile":"FPS"},{"app":"cs2.exe","kind":"musica"},{"app":" ","kind":"juego"}]}"#;
        let auto = serde_json::from_str::<Auto>(json).unwrap().sanitized();
        assert_eq!(
            auto,
            Auto {
                on: true,
                music_delay: 30,
                rules: vec![Rule { app: "cs2.exe".into(), kind: Kind::Game, profile: "FPS".into() }]
            }
        );
    }
}
