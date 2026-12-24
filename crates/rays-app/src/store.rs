use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

use rays_core::{Band, Profile};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Library {
    pub format: u32,
    /// `None` cuando se muestra lo leído de los auriculares.
    pub selected: Option<usize>,
    pub profiles: Vec<Profile>,
}

impl Default for Library {
    fn default() -> Self {
        let example = |name: &str, bands: [(f32, f32, f32); 4]| {
            let mut p = Profile::flat(name);
            for (slot, (freq, gain, q)) in [0, 2, 4, 6].into_iter().zip(bands) {
                p.bands[slot] = Band::peaking(freq, gain, q);
            }
            p
        };
        let profiles = vec![
            Profile::flat("Plano"),
            example("Más graves", [(45.0, 5.0, 0.6), (220.0, -1.5, 0.9), (1250.0, 0.0, 1.0), (6500.0, 0.8, 1.0)]),
            example("Voces claras", [(40.0, -1.5, 0.7), (240.0, -2.2, 0.8), (2100.0, 2.8, 0.9), (6500.0, 1.2, 1.2)]),
            example("Más detalle", [(50.0, 1.0, 0.7), (300.0, -1.8, 0.9), (1250.0, 0.0, 1.0), (7600.0, 3.6, 0.8)]),
        ];
        Self { format: 1, selected: Some(0), profiles }
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Carga los perfiles. Un archivo dañado se aparta, nunca se sobrescribe.
    pub fn load(&self) -> (Library, Option<String>) {
        let path = self.dir.join("perfiles.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Library::default(), None),
            Err(e) => return self.set_aside(&path, &e.to_string()),
        };
        match serde_json::from_str::<Library>(&text) {
            Ok(mut library) => {
                library.profiles = library.profiles.into_iter().map(Profile::sanitized).collect();
                library.selected = library.selected.filter(|i| *i < library.profiles.len());
                (library, None)
            }
            Err(e) => self.set_aside(&path, &e.to_string()),
        }
    }

    fn set_aside(&self, path: &Path, reason: &str) -> (Library, Option<String>) {
        let aside = self.dir.join(format!("perfiles-dañado-{}.json", stamp()));
        let _ = fs::rename(path, &aside);
        (Library::default(), Some(format!("No pude leer tus perfiles ({reason}). Aparté el archivo original")))
    }

    pub fn save(&self, library: &Library) -> io::Result<()> {
        let json = serde_json::to_string_pretty(library)?;
        fs::create_dir_all(&self.dir)?;
        replace(&self.dir.join("perfiles.json"), json.as_bytes())
    }

    /// Guarda un respaldo. Devuelve `false` si ya había uno idéntico.
    pub fn backup(&self, json: &str) -> io::Result<bool> {
        let dir = self.dir.join("respaldos");
        fs::create_dir_all(&dir)?;
        for entry in fs::read_dir(&dir)?.flatten() {
            if fs::read_to_string(entry.path()).is_ok_and(|old| old == json) {
                return Ok(false);
            }
        }
        replace(&dir.join(format!("rays-{}.json", stamp())), json.as_bytes())?;
        Ok(true)
    }
}

/// Escribe en un archivo temporal y lo renombra, para no dejar nada a medias.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path)
}

/// Fecha y hora UTC, como `2026-12-24-061530`.
fn stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = civil(secs / 86_400);
    let (h, min, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
    format!("{y}-{m:02}-{d:02}-{h:02}{min:02}{s:02}")
}

/// Días desde 1970 a fecha del calendario gregoriano.
fn civil(mut days: u64) -> (u64, u64, u64) {
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    for length in [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    (year, month, days + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("rays-tuner-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Store::new(dir)
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_811), (2026, 12, 24));
    }

    #[test]
    fn examples_fit_the_dsp() {
        for p in Library::default().profiles {
            assert!(p.rejected().is_empty() && p.clipping_db() == 0.0, "{}", p.name);
        }
    }

    #[test]
    fn saves_and_loads() {
        let store = temp("save");
        let library = Library { selected: Some(2), ..Library::default() };
        store.save(&library).unwrap();
        assert_eq!(store.load(), (library, None));
        fs::remove_dir_all(store.dir()).unwrap();
    }

    #[test]
    fn a_damaged_file_is_kept() {
        let store = temp("bad");
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.dir().join("perfiles.json"), "{roto").unwrap();
        let (library, warning) = store.load();
        assert!(library == Library::default() && warning.is_some());
        let kept = fs::read_dir(store.dir()).unwrap().flatten().any(|e| fs::read_to_string(e.path()).unwrap() == "{roto");
        assert!(kept);
        fs::remove_dir_all(store.dir()).unwrap();
    }

    #[test]
    fn identical_backups_are_not_repeated() {
        let store = temp("backup");
        assert!(store.backup("a").unwrap());
        assert!(!store.backup("a").unwrap());
        fs::remove_dir_all(store.dir()).unwrap();
    }
}
