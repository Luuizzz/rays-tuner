use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

use rays_core::{Band, Profile};
use serde::Deserialize;

use crate::lang::t;

/// Más grande que esto no es un perfil.
pub const MAX_SIZE: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Library {
    /// `None` cuando se muestra lo leído de los auriculares.
    pub selected: Option<usize>,
    /// Los perfiles tal como están en la carpeta.
    pub profiles: Vec<Profile>,
    /// Perfiles editados y aún sin guardar, por nombre.
    pub drafts: BTreeMap<String, Profile>,
    /// Cambios sin guardar hechos sobre lo leído de los auriculares.
    pub loose: Option<Profile>,
}

fn same_sound(a: &Profile, b: &Profile) -> bool {
    a.bands == b.bands && a.pre_gain == b.pre_gain && a.auto_pre_gain == b.auto_pre_gain
}

impl Library {
    fn of(profiles: Vec<Profile>) -> Self {
        Self { selected: None, profiles, drafts: BTreeMap::new(), loose: None }
    }

    /// El perfil con sus cambios sin guardar.
    pub fn visible(&self, i: usize) -> Option<&Profile> {
        let saved = self.profiles.get(i)?;
        Some(self.drafts.get(&saved.name).unwrap_or(saved))
    }

    pub fn is_edited(&self, i: usize) -> bool {
        self.profiles.get(i).is_some_and(|p| self.drafts.contains_key(&p.name))
    }

    /// Apunta una edición sin tocar el perfil guardado. Si vuelve a sonar igual, deja de estar editado.
    pub fn edit(&mut self, i: usize, profile: Profile) {
        let saved = &self.profiles[i];
        if same_sound(saved, &profile) {
            self.drafts.remove(&saved.name);
        } else {
            self.drafts.insert(saved.name.clone(), Profile { name: saved.name.clone(), ..profile });
        }
    }

    /// Cambia el nombre. Devuelve `false` si mezclaría cambios sin guardar de dos perfiles.
    pub fn rename(&mut self, i: usize, name: &str) -> bool {
        let old = self.profiles[i].name.clone();
        let taken = self.profiles.iter().any(|p| p.name == name);
        if taken && (self.drafts.contains_key(name) || self.drafts.contains_key(&old)) {
            return false;
        }
        if let Some(draft) = self.drafts.remove(&old) {
            self.drafts.insert(name.to_owned(), Profile { name: name.to_owned(), ..draft });
        }
        name.clone_into(&mut self.profiles[i].name);
        true
    }

    /// Pasa los cambios al perfil y lo devuelve ya guardado.
    pub fn keep(&mut self, i: usize) -> Profile {
        if let Some(draft) = self.drafts.remove(&self.profiles[i].name) {
            self.profiles[i] = draft;
        }
        self.profiles[i].clone()
    }

    /// Pone al día un paso del historial tras guardar: se ve lo mismo que entonces, pero sin guardar.
    pub fn rebase(&mut self, saved: &Profile) {
        if let Some(i) = self.profiles.iter().position(|p| p.name == saved.name)
            && let Some(seen) = self.visible(i).cloned()
        {
            self.profiles[i] = saved.clone();
            self.edit(i, seen);
        }
    }

    /// Conserva los cambios sin guardar de los perfiles que siguen existiendo.
    pub fn adopt_drafts(&mut self, mut drafts: BTreeMap<String, Profile>) {
        drafts.retain(|name, _| self.profiles.iter().any(|p| p.name == *name));
        self.drafts = drafts;
    }

    /// Orden alfabético, el mismo que da la carpeta. La selección sigue en su perfil.
    pub fn sort(&mut self) {
        let mut order: Vec<usize> = (0..self.profiles.len()).collect();
        order.sort_by_key(|i| self.profiles[*i].name.to_lowercase());
        self.selected = self.selected.and_then(|s| order.iter().position(|i| *i == s));
        self.profiles = order.iter().map(|i| self.profiles[*i].clone()).collect();
    }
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
            Profile::flat(t!("Plano")),
            example(t!("Más graves"), [(45.0, 5.0, 0.6), (220.0, -1.5, 0.9), (1250.0, 0.0, 1.0), (6500.0, 0.8, 1.0)]),
            example(t!("Voces claras"), [(40.0, -1.5, 0.7), (240.0, -2.2, 0.8), (2100.0, 2.8, 0.9), (6500.0, 1.2, 1.2)]),
            example(t!("Más detalle"), [(50.0, 1.0, 0.7), (300.0, -1.8, 0.9), (1250.0, 0.0, 1.0), (7600.0, 3.6, 0.8)]),
        ];
        Self { selected: Some(0), ..Self::of(profiles) }
    }
}

/// Hasta la versión 0.2 todos los perfiles estaban en un solo archivo.
#[derive(Deserialize)]
struct Legacy {
    profiles: Vec<Profile>,
}

/// Contenido de la carpeta. La clave es el nombre en minúsculas, porque Windows no las distingue.
type Contents = BTreeMap<String, Entry>;

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    file: String,
    /// `None` si no se pudo leer como perfil. Esos archivos no se tocan nunca.
    text: Option<String>,
}

/// Una carpeta con un archivo por perfil, los respaldos y los perfiles eliminados.
pub struct Store {
    dir: PathBuf,
    /// Carpeta de perfiles elegida en los ajustes, si no es la de la app.
    folder: Option<PathBuf>,
    /// La carpeta de perfiles tal como la leímos o escribimos por última vez.
    known: Contents,
}

impl Store {
    pub fn new(dir: PathBuf, folder: Option<PathBuf>) -> Self {
        Self { dir, folder, known: Contents::new() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(|| self.dir.join("perfiles"))
    }

    /// Cambia de carpeta. Si la nueva no tiene perfiles, recibe una copia de los actuales.
    /// La anterior queda como estaba. Si algo falla, se sigue con ella.
    pub fn move_to(&mut self, folder: Option<PathBuf>, current: &Library) -> io::Result<Library> {
        let mut next = Self::new(self.dir.clone(), folder);
        fs::create_dir_all(next.profiles_dir())?;
        let mut library = Library::of(next.read_folder()?);
        if library.profiles.is_empty() {
            next.save(current)?;
            library.profiles.clone_from(&current.profiles);
        }
        library.sort();
        *self = next;
        Ok(library)
    }

    /// Carga los perfiles. Si la carpeta no existe la crea, con los perfiles de una versión
    /// anterior o con los de ejemplo.
    pub fn load(&mut self) -> (Library, Option<String>) {
        let dir = self.profiles_dir();
        let old = self.dir.join("perfiles.json");
        let (mut library, mut warning) = (Library::of(Vec::new()), None);
        let mut migrated = false;
        match fs::read_to_string(&old).map(|text| serde_json::from_str::<Legacy>(&text)) {
            Ok(Ok(legacy)) => {
                (library.profiles, migrated) = (legacy.profiles.into_iter().map(Profile::sanitized).collect(), true);
            }
            Ok(Err(e)) => {
                let _ = fs::rename(&old, self.dir.join(format!("perfiles-dañado-{}.json", stamp())));
                warning = Some(t!("No pude leer tus perfiles anteriores ({}). Aparté el archivo original", e));
            }
            Err(_) => {}
        }
        if dir.is_dir() {
            match self.read_folder() {
                Ok(mut found) => {
                    let missing: Vec<Profile> = library.profiles.drain(..).filter(|p| !found.contains(p)).collect();
                    found.extend(missing);
                    library.profiles = found;
                }
                Err(e) => warning = Some(t!("No pude leer la carpeta de perfiles: {}", e)),
            }
            let unreadable = self.known.values().filter(|e| e.text.is_none()).count();
            if unreadable > 0 && warning.is_none() && self.folder.is_none() {
                warning = Some(t!("{} archivos de la carpeta de perfiles no son perfiles válidos", unreadable));
            }
        } else if !migrated {
            library = Library::default();
        }
        if migrated || !dir.is_dir() {
            match self.save(&library) {
                Ok(()) if migrated => {
                    let _ = fs::rename(&old, self.dir.join("perfiles-anterior.json"));
                }
                Ok(()) => {}
                Err(e) => {
                    warning = Some(t!("No pude crear la carpeta {}: {}", dir.display(), e));
                    if self.folder.is_some() && !migrated {
                        library.profiles.clear();
                    }
                }
            }
        }
        library.sort();
        library.selected = (!library.profiles.is_empty()).then_some(0);
        (library, warning)
    }

    /// Perfiles nuevos si alguien cambió la carpeta desde fuera de la app.
    pub fn changed(&mut self) -> Option<Vec<Profile>> {
        if contents(&self.profiles_dir()).ok()? == self.known {
            return None;
        }
        self.read_folder().ok()
    }

    fn read_folder(&mut self) -> io::Result<Vec<Profile>> {
        self.known = contents(&self.profiles_dir())?;
        let mut library = Library::of(self.known.values().filter_map(Entry::profile).collect());
        library.sort();
        Ok(library.profiles)
    }

    /// Lleva los cambios a la carpeta. Solo escribe lo que cambió.
    pub fn save(&mut self, library: &Library) -> io::Result<()> {
        let dir = self.profiles_dir();
        fs::create_dir_all(&dir)?;
        let mut used = BTreeSet::new();
        for profile in &library.profiles {
            let json = serde_json::to_string_pretty(profile)?;
            let base = file_stem(&profile.name);
            let mut stem = base.clone();
            let mut n = 2;
            // Un archivo que no conocemos no se sobrescribe, salvo que ya diga lo mismo.
            let free = |stem: &str| {
                let key = format!("{stem}.json").to_lowercase();
                let path = dir.join(format!("{stem}.json"));
                let ours = self.known.get(&key).is_some_and(|e| e.text.is_some());
                !used.contains(&key) && (ours || !path.exists() || fs::read_to_string(&path).is_ok_and(|text| text == json))
            };
            while !free(&stem) {
                stem = format!("{base} ({n})");
                n += 1;
            }
            let file = format!("{stem}.json");
            let key = file.to_lowercase();
            let entry = Entry { file, text: Some(json) };
            if self.known.get(&key) != Some(&entry) {
                replace(&dir.join(&entry.file), entry.text.as_deref().unwrap_or_default().as_bytes())?;
                self.known.insert(key.clone(), entry);
            }
            used.insert(key);
        }
        let gone: Vec<String> =
            self.known.iter().filter(|(key, e)| e.text.is_some() && !used.contains(*key)).map(|(key, _)| key.clone()).collect();
        for key in gone {
            self.retire(&key, library)?;
            self.known.remove(&key);
        }
        Ok(())
    }

    /// Quita un archivo. Si su contenido no sigue en otro perfil, lo mueve a `eliminados`.
    fn retire(&self, key: &str, library: &Library) -> io::Result<()> {
        let entry = &self.known[key];
        let path = self.profiles_dir().join(&entry.file);
        if !path.exists() {
            return Ok(());
        }
        let untouched = fs::read_to_string(&path).ok() == entry.text;
        let renamed = entry
            .profile()
            .is_some_and(|old| library.profiles.iter().any(|p| Profile { name: old.name.clone(), ..p.clone() } == old));
        if untouched && renamed {
            return fs::remove_file(&path);
        }
        let trash = self.dir.join("eliminados");
        fs::create_dir_all(&trash)?;
        let kept = trash.join(format!("{}-{}", stamp(), entry.file));
        // Entre discos distintos no se puede renombrar.
        fs::rename(&path, &kept).or_else(|_| fs::copy(&path, &kept).and_then(|_| fs::remove_file(&path)))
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

impl Entry {
    /// Si se cambió el nombre del archivo desde el explorador, ese es el nombre del perfil.
    fn profile(&self) -> Option<Profile> {
        let mut profile = parse(self.text.as_deref()?)?;
        let stem = self.file.get(..self.file.len() - ".json".len())?;
        if file_stem(&profile.name).to_lowercase() != stem.to_lowercase() {
            profile.name = stem.to_owned();
        }
        Some(profile.sanitized())
    }
}

fn parse(text: &str) -> Option<Profile> {
    serde_json::from_str::<Profile>(text).ok().map(Profile::sanitized)
}

fn contents(dir: &Path) -> io::Result<Contents> {
    let mut found = Contents::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(file) = entry.file_name().into_string() else { continue };
        let key = file.to_lowercase();
        if !key.ends_with(".json") || !entry.path().is_file() {
            continue;
        }
        let small = entry.metadata().is_ok_and(|m| m.len() <= MAX_SIZE);
        let text = small.then(|| fs::read_to_string(entry.path()).ok()).flatten().filter(|text| parse(text).is_some());
        found.insert(key, Entry { file, text });
    }
    Ok(found)
}

/// Nombre de archivo válido en Windows para un perfil.
pub fn file_stem(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    let device = clean.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |prefix| device.strip_prefix(prefix).is_some_and(|n| n.chars().count() == 1 && n != "0");
    if clean.is_empty() {
        "Sin nombre".into()
    } else if ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || numbered("COM") || numbered("LPT") {
        format!("_{clean}")
    } else {
        clean.into()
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
        Store::new(dir, None)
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

    fn names(profiles: &[Profile]) -> Vec<&str> {
        profiles.iter().map(|p| p.name.as_str()).collect()
    }

    fn files(store: &Store) -> Vec<String> {
        contents(&store.profiles_dir()).unwrap().into_values().map(|e| e.file).collect()
    }

    #[test]
    fn creates_the_folder_and_reads_it_back() {
        let mut store = temp("save");
        let (mut library, warning) = store.load();
        assert_eq!((library.profiles.len(), warning), (4, None));
        assert_eq!(files(&store).len(), 4);
        library.profiles.push(Profile::flat("Web: FPS?"));
        store.save(&library).unwrap();
        assert!(files(&store).contains(&"Web_ FPS_.json".into()));
        let (again, _) = Store::new(store.dir.clone(), None).load();
        assert_eq!(again.profiles.len(), 5);
        assert!(library.profiles.iter().all(|p| again.profiles.contains(p)));
        assert!(store.changed().is_none());
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn an_empty_folder_stays_empty() {
        let mut store = temp("empty");
        fs::create_dir_all(store.profiles_dir()).unwrap();
        assert_eq!(store.load(), (Library::of(vec![]), None));
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn moves_profiles_from_the_old_single_file() {
        let mut store = temp("legacy");
        fs::create_dir_all(store.profiles_dir()).unwrap();
        let mine = Profile::flat("Mío");
        let json = serde_json::json!({ "format": 1, "selected": 0, "profiles": [mine, Profile::flat("Otro")] });
        fs::write(store.dir.join("perfiles.json"), json.to_string()).unwrap();
        // Una migración anterior cortada a medias no duplica nada.
        fs::write(store.profiles_dir().join("Mío.json"), serde_json::to_string(&mine).unwrap()).unwrap();
        let (library, warning) = store.load();
        assert_eq!((names(&library.profiles), warning), (vec!["Mío", "Otro"], None));
        assert_eq!(files(&store), ["Mío.json", "Otro.json"]);
        assert!(!store.dir.join("perfiles.json").exists() && store.dir.join("perfiles-anterior.json").exists());
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_kept() {
        let mut store = temp("bad");
        fs::create_dir_all(store.profiles_dir()).unwrap();
        fs::write(store.dir.join("perfiles.json"), "{roto").unwrap();
        fs::write(store.profiles_dir().join("Plano.json"), "{roto").unwrap();
        let (mut library, warning) = store.load();
        assert!(library.profiles.is_empty() && warning.is_some());
        library.profiles.push(Profile::flat("Plano"));
        store.save(&library).unwrap();
        assert_eq!(fs::read_to_string(store.profiles_dir().join("Plano.json")).unwrap(), "{roto");
        assert!(store.profiles_dir().join("Plano (2).json").exists());
        assert!(!store.dir.join("perfiles.json").exists());
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn renaming_leaves_one_file_and_deleting_keeps_a_copy() {
        let mut store = temp("rename");
        let mut library = Library::of(vec![Profile::flat("uno"), Profile::flat("dos")]);
        library.profiles[1].bands[0].gain = 3.0;
        store.save(&library).unwrap();
        library.profiles[0].name = "Tres".into();
        store.save(&library).unwrap();
        assert_eq!(files(&store), ["dos.json", "Tres.json"]);
        assert!(!store.dir.join("eliminados").exists());
        library.profiles.remove(1);
        store.save(&library).unwrap();
        assert_eq!(files(&store), ["Tres.json"]);
        assert_eq!(fs::read_dir(store.dir.join("eliminados")).unwrap().count(), 1);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn changing_folder_brings_profiles_only_when_it_is_empty() {
        let mut store = temp("move");
        let mine = Library::of(vec![Profile::flat("b"), Profile::flat("A")]);
        store.save(&mine).unwrap();
        let other = store.dir.join("otra");
        assert_eq!(names(&store.move_to(Some(other.clone()), &mine).unwrap().profiles), ["A", "b"]);
        assert_eq!(fs::read_dir(&other).unwrap().count(), 2);
        assert_eq!(fs::read_dir(store.dir.join("perfiles")).unwrap().count(), 2);
        store.save(&Library::of(vec![Profile::flat("solo")])).unwrap();
        assert_eq!(names(&store.move_to(None, &mine).unwrap().profiles), ["A", "b"]);
        assert_eq!(names(&store.move_to(Some(other), &mine).unwrap().profiles), ["solo"]);
        let blocked = store.dir.join("archivo");
        fs::write(&blocked, "x").unwrap();
        assert!(store.move_to(Some(blocked.join("dentro")), &mine).is_err());
        assert_eq!(files(&store), ["solo.json"]);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn edits_wait_until_they_are_kept() {
        let mut store = temp("borradores");
        let mut library = Library::of(vec![Profile::flat("a"), Profile::flat("b")]);
        store.save(&library).unwrap();
        let louder = |name: &str, gain| {
            let mut p = Profile::flat(name);
            p.bands[0].gain = gain;
            p
        };
        let before = library.clone();
        library.edit(0, louder("a", 3.0));
        store.save(&library).unwrap();
        assert_eq!(store.read_folder().unwrap(), before.profiles);
        assert!(library.is_edited(0) && !library.is_edited(1));
        assert_eq!(library.visible(0), Some(&louder("a", 3.0)));

        assert!(library.rename(0, "c"));
        assert_eq!(library.visible(0), Some(&louder("c", 3.0)));
        assert!(!library.rename(1, "c"));
        assert!(library.rename(0, "a"));

        let saved = library.keep(0);
        store.save(&library).unwrap();
        assert_eq!(store.read_folder().unwrap()[0], louder("a", 3.0));
        assert!(!library.is_edited(0));

        let mut undone = before;
        undone.rebase(&saved);
        assert_eq!((&undone.profiles[0], undone.visible(0)), (&saved, Some(&Profile::flat("a"))));
        undone.edit(0, louder("otro", 3.0));
        assert!(!undone.is_edited(0));
        fs::remove_dir_all(store.dir()).unwrap();
    }

    #[test]
    fn sorting_follows_the_selection() {
        let mut library = Library { selected: Some(0), ..Library::of(vec![Profile::flat("z"), Profile::flat("B")]) };
        library.sort();
        assert_eq!((names(&library.profiles), library.selected), (vec!["B", "z"], Some(1)));
    }

    #[test]
    fn notices_files_changed_from_the_explorer() {
        let mut store = temp("outside");
        store.save(&Library::of(vec![Profile::flat("uno")])).unwrap();
        let dir = store.profiles_dir();
        fs::rename(dir.join("uno.json"), dir.join("Mi web.json")).unwrap();
        assert_eq!(names(&store.changed().unwrap()), ["Mi web"]);
        assert!(store.changed().is_none());
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn an_unknown_file_is_never_overwritten() {
        let mut store = temp("unknown");
        store.save(&Library::of(vec![])).unwrap();
        let mut theirs = Profile::flat("uno");
        theirs.bands[0].gain = 7.0;
        let text = serde_json::to_string(&theirs).unwrap();
        fs::write(store.profiles_dir().join("uno.json"), &text).unwrap();
        let library = Library::of(vec![Profile::flat("uno")]);
        store.save(&library).unwrap();
        store.save(&library).unwrap();
        assert_eq!(fs::read_to_string(store.profiles_dir().join("uno.json")).unwrap(), text);
        assert_eq!(files(&store).len(), 2);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn file_names_are_valid_on_windows() {
        for (name, file) in [
            ("a/b: c?", "a_b_ c_"),
            ("fin. ", "fin"),
            ("con", "_con"),
            ("COM1.x", "_COM1.x"),
            ("..", "Sin nombre"),
            ("Comedia", "Comedia"),
        ] {
            assert_eq!(file_stem(name), file);
        }
    }

    #[test]
    fn identical_backups_are_not_repeated() {
        let store = temp("backup");
        assert!(store.backup("a").unwrap());
        assert!(!store.backup("a").unwrap());
        fs::remove_dir_all(&store.dir).unwrap();
    }
}
