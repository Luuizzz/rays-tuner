use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use eframe::egui::Context;
use rays_core::{Profile, export_autoeq, parse_autoeq};

use crate::lang::{self, t};
use crate::store::{MAX_SIZE, file_stem, replace};

pub enum Done {
    Imported(Result<Profile, String>),
    /// Dónde quedó y qué se escribió, ya con el nombre elegido.
    Exported(Result<(PathBuf, Profile), String>),
    Folder(PathBuf),
}

/// Abre una carpeta en el explorador de archivos.
pub fn reveal(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
    std::process::Command::new(program).arg(dir).spawn().map(|_| ())
}

/// Diálogos de archivo en su propio hilo, para que la interfaz no se detenga.
pub struct Files {
    sender: Sender<Done>,
    receiver: Receiver<Done>,
}

impl Files {
    pub fn new() -> Self {
        let (sender, receiver) = channel();
        Self { sender, receiver }
    }

    pub fn poll(&self) -> impl Iterator<Item = Done> + '_ {
        self.receiver.try_iter()
    }

    fn run(&self, ctx: &Context, work: impl FnOnce() -> Option<Done> + Send + 'static) {
        let (sender, ctx) = (self.sender.clone(), ctx.clone());
        thread::spawn(move || {
            if let Some(done) = work() {
                let _ = sender.send(done);
                ctx.request_repaint();
            }
        });
    }

    pub fn pick(&self, ctx: &Context, dir: PathBuf) {
        self.run(ctx, move || {
            let path =
                rfd::FileDialog::new().set_directory(dir).add_filter(t!("AutoEQ o perfil"), &["txt", "json"]).pick_file()?;
            Some(Done::Imported(import(&path)))
        });
    }

    pub fn pick_folder(&self, ctx: &Context, dir: PathBuf) {
        self.run(ctx, move || {
            let dialog = rfd::FileDialog::new().set_title(t!("Carpeta de perfiles")).set_directory(dir);
            dialog.pick_folder().map(Done::Folder)
        });
    }

    pub fn open(&self, ctx: &Context, path: PathBuf) {
        self.run(ctx, move || Some(Done::Imported(import(&path))));
    }

    /// Pregunta dónde guardar, empezando por `dir`. El perfil toma el nombre del archivo.
    pub fn save(&self, ctx: &Context, profile: Profile, dir: PathBuf) {
        self.run(ctx, move || {
            let path = rfd::FileDialog::new()
                .set_title(t!("Guardar perfil"))
                .set_directory(dir)
                .add_filter(t!("Perfil de Rays Tuner"), &["json"])
                .add_filter(t!("Texto de AutoEQ"), &["txt"])
                .set_file_name(format!("{}.json", file_stem(&profile.name)))
                .save_file()?;
            Some(Done::Exported(write(path, profile)))
        });
    }
}

fn write(mut path: PathBuf, mut profile: Profile) -> Result<(PathBuf, Profile), String> {
    if !["json", "txt"].contains(&extension(&path).as_str()) {
        path.as_mut_os_string().push(".json");
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    if stem != file_stem(&profile.name) {
        profile.name = stem;
    }
    let profile = profile.sanitized();
    let text = if extension(&path) == "txt" {
        export_autoeq(&profile)
    } else {
        serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?
    };
    replace(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok((path, profile))
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn import(path: &Path) -> Result<Profile, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_SIZE {
        return Err(t!("El archivo es demasiado grande para ser un perfil").into());
    }
    let text = fs::read_to_string(path).map_err(|_| t!("El archivo no es de texto").to_string())?;
    if extension(path) == "json" {
        let profile: Profile =
            serde_json::from_str(&text).map_err(|_| t!("Ese JSON no es un perfil de Rays Tuner").to_string())?;
        return Ok(profile.sanitized());
    }
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    parse_autoeq(name.trim_end_matches(" ParametricEQ"), &text).map_err(|e| lang::import_error(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str, contents: &[u8]) -> Result<Profile, String> {
        let dir = std::env::temp_dir().join(format!("rays-files-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, contents).unwrap();
        let result = import(&path);
        fs::remove_dir_all(&dir).unwrap();
        result
    }

    #[test]
    fn imports_both_formats() {
        let text = b"Preamp: -3 dB\nFilter 1: ON PK Fc 100 Hz Gain 3 dB Q 1";
        assert_eq!(read("HD 600 ParametricEQ.txt", text).unwrap().name, "HD 600");
        let profile = Profile::flat("Mío");
        assert_eq!(read("a.JSON", serde_json::to_string(&profile).unwrap().as_bytes()).unwrap(), profile);
    }

    #[test]
    fn a_saved_profile_takes_the_name_of_its_file() {
        let dir = std::env::temp_dir().join(format!("rays-files-{}-save", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (path, profile) = write(dir.join("FPS v1.2"), Profile::flat("Mi preset")).unwrap();
        assert_eq!((path.file_name().unwrap().to_str(), profile.name.as_str()), (Some("FPS v1.2.json"), "FPS v1.2"));
        assert_eq!(import(&path).unwrap(), profile);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_foreign_files() {
        assert!(read("a.json", b"{}").is_err());
        assert!(read("a.txt", &[0xFF, 0xFE, 0x00]).is_err());
        assert!(read("b.txt", &vec![b'a'; MAX_SIZE as usize + 1]).unwrap_err().contains("grande"));
    }
}
