use std::path::{Path, PathBuf};
use std::{fs, io};

use rays_core::BAND_COUNT;
use serde::{Deserialize, Serialize};

use crate::device::Snapshot;
use crate::protocol::RawBand;
use crate::session::{Target, target_of};

/// Nota en disco mientras suena algo sin guardar. Si la app muere sin despedirse, al volver a abrirla
/// permite distinguir lo que dejamos sonando de lo que estaba guardado.
pub struct Journal {
    path: PathBuf,
    /// Lo último escrito, para no repetirlo.
    last: Option<Note>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub saved: Snapshot,
    /// Lo que puede estar sonando. Un cierre a mitad de un cambio deja una mezcla.
    pub sent: Vec<Target>,
}

#[derive(Serialize, Deserialize)]
struct Doc {
    format: u8,
    firmware: Option<String>,
    global_gain: Option<f32>,
    /// `None` si no se pudo leer.
    pre_gain: Option<f32>,
    saved: State,
    sent: Vec<State>,
}

#[derive(Serialize, Deserialize)]
struct State {
    preset: u8,
    pre_gain: i16,
    bands: Vec<String>,
}

impl State {
    fn new(target: &Target) -> Self {
        Self { preset: target.preset, pre_gain: target.pre_gain, bands: target.bands.iter().map(RawBand::hex).collect() }
    }

    fn target(&self) -> Option<Target> {
        let bands: Option<Vec<RawBand>> = self.bands.iter().map(|text| RawBand::from_hex(text)).collect();
        let bands: [RawBand; BAND_COUNT] = bands?.try_into().ok()?;
        Some(Target { preset: self.preset, pre_gain: self.pre_gain, bands })
    }
}

impl Journal {
    pub fn new(path: PathBuf) -> Self {
        Self { path, last: None }
    }

    /// `None` si no hay nota o no se entiende.
    pub fn read(&self) -> Option<Note> {
        let doc: Doc = serde_json::from_str(&fs::read_to_string(&self.path).ok()?).ok()?;
        let saved = doc.saved.target()?;
        let sent: Option<Vec<Target>> = doc.sent.iter().map(State::target).collect();
        let saved = Snapshot {
            firmware: doc.firmware,
            preset: saved.preset,
            pre_gain: doc.pre_gain,
            global_gain: doc.global_gain,
            bands: saved.bands,
        };
        (doc.format == 1).then_some(Note { saved, sent: sent? })
    }

    /// Si el disco falla se sigue adelante: solo se pierde esta red de seguridad.
    pub fn write(&mut self, note: Note) {
        if self.last.as_ref() == Some(&note) {
            return;
        }
        let doc = Doc {
            format: 1,
            firmware: note.saved.firmware.clone(),
            global_gain: note.saved.global_gain,
            pre_gain: note.saved.pre_gain,
            saved: State::new(&target_of(&note.saved)),
            sent: note.sent.iter().map(State::new).collect(),
        };
        if store(&self.path, &doc).is_ok() {
            self.last = Some(note);
        }
    }

    pub fn clear(&mut self) {
        self.last = None;
        let _ = fs::remove_file(&self.path);
    }
}

fn store(path: &Path, doc: &Doc) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, serde_json::to_string(doc)?)?;
    fs::rename(&temporary, path)
}
