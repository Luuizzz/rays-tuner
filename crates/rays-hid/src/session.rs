use std::path::PathBuf;
use std::time::Duration;

use rays_core::{BAND_COUNT, Profile};

use crate::device::{Error, Snapshot, Transport, read_snapshot};
use crate::journal::{Journal, Note};
use crate::protocol::{CUSTOM_PRESET, RawBand, Write, encode_gain};

/// Pausas de la web oficial, con algo de margen.
const AFTER_WRITE: Duration = Duration::from_millis(30);
const AFTER_PRESET: Duration = Duration::from_millis(150);
const AFTER_SAVE: Duration = Duration::from_millis(300);
/// Pausa entre relecturas, por si el DSP tarda en reflejar lo enviado.
const BEFORE_RETRY: Duration = Duration::from_millis(200);
const CHECKS: usize = 3;
/// El firmware puede redondear el pre-gain. Hasta aquí solo cambia un poco el volumen.
const PRE_GAIN_TOLERANCE_DB: f32 = 1.0;

/// Resultado de releer los auriculares tras un envío.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Check {
    /// Diferencia que impide guardar en flash. `None` si suena lo que enviamos.
    pub problem: Option<String>,
    /// Todo lo que no es idéntico, con los bytes enviados y leídos. Vacío si todo coincide.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub preset: u8,
    pub bands: [RawBand; BAND_COUNT],
    pub pre_gain: i16,
}

/// Conexión abierta. Recuerda lo guardado para poder volver a ello.
pub struct Session<T> {
    io: T,
    saved: Snapshot,
    now: Target,
    /// `now` coincide con lo que hay en los auriculares. Si no, se reenvía todo.
    sure: bool,
    /// Lo que se leyó al comprobar el último envío, con los redondeos del firmware.
    heard: Option<Target>,
    journal: Option<Journal>,
    recovered: bool,
}

pub fn target_of(saved: &Snapshot) -> Target {
    Target { preset: saved.preset, bands: saved.bands, pre_gain: encode_gain(saved.pre_gain.unwrap_or(0.0)) }
}

fn close_gain(a: i16, b: i16) -> bool {
    (f32::from(a) - f32::from(b)).abs() <= PRE_GAIN_TOLERANCE_DB * 256.0
}

impl Target {
    /// Suenan igual, aunque los bytes tengan otro redondeo.
    fn sounds_like(&self, other: &Self) -> bool {
        self.comes_from(&[other])
    }

    /// Cada parte procede de alguno de estos estados.
    fn comes_from(&self, sources: &[&Self]) -> bool {
        let any = |test: &dyn Fn(&Self) -> bool| sources.iter().any(|s| test(s));
        let same = |a: &RawBand, b: &RawBand| a.same_filter(b) || a.sounds_like(b);
        any(&|s| s.preset == self.preset)
            && any(&|s| close_gain(s.pre_gain, self.pre_gain))
            && (self.preset != CUSTOM_PRESET || (0..BAND_COUNT).all(|i| any(&|s| same(&s.bands[i], &self.bands[i]))))
    }
}

impl<T: Transport> Session<T> {
    pub fn open(io: T) -> Result<Self, Error> {
        Self::open_with(io, None)
    }

    /// Con `journal`, si la app se cerró a la fuerza y los auriculares conservan lo que dejó sonando,
    /// los devuelve a lo que tenían guardado.
    pub fn open_with(mut io: T, journal: Option<PathBuf>) -> Result<Self, Error> {
        let read = read_snapshot(&mut io)?;
        let mut journal = journal.map(Journal::new);
        let found = target_of(&read);
        let ours = journal.as_ref().and_then(Journal::read).filter(|note| {
            let saved = target_of(&note.saved);
            let sources: Vec<&Target> = note.sent.iter().chain([&saved]).collect();
            !found.sounds_like(&saved) && found.comes_from(&sources)
        });
        let recovered = ours.is_some();
        if let (None, Some(journal)) = (&ours, &mut journal) {
            journal.clear();
        }
        let saved = ours.map_or(read, |note| note.saved);
        let mut session = Self { now: found, saved, io, sure: !recovered, heard: None, journal, recovered };
        if recovered {
            session.restore()?;
        }
        Ok(session)
    }

    /// Al abrir hubo que deshacer lo que dejó sonando un cierre a la fuerza.
    pub fn recovered(&self) -> bool {
        self.recovered
    }

    /// `false` si el sistema ya cerró la conexión. No envía nada.
    pub fn is_alive(&mut self) -> bool {
        self.io.receive(&mut [0; 256], Duration::ZERO).is_ok()
    }

    pub fn saved(&self) -> &Snapshot {
        &self.saved
    }

    pub fn is_previewing(&self) -> bool {
        self.now != target_of(&self.saved)
    }

    fn write(&mut self, write: Write, pause: Duration) -> Result<(), Error> {
        debug_assert!(!write.is_permanent() || pause >= AFTER_SAVE);
        self.io.send(&write.frame())?;
        self.io.settle(pause);
        Ok(())
    }

    fn write_pre_gain(&mut self, value: i16, force: bool) -> Result<(), Error> {
        if force || value != self.now.pre_gain {
            self.write(Write::PreGain(value), AFTER_WRITE)?;
            self.now.pre_gain = value;
        }
        Ok(())
    }

    /// Lleva la RAM a `target`. Baja el volumen antes de cambiar las bandas y lo sube después,
    /// para que nunca suene más fuerte de lo previsto a mitad del cambio.
    fn go_to(&mut self, target: &Target) -> Result<(), Error> {
        let force = !std::mem::replace(&mut self.sure, false);
        self.write_pre_gain(target.pre_gain.min(self.now.pre_gain), force)?;
        let entering = force || self.now.preset != target.preset;
        if entering {
            self.write(Write::Preset(target.preset), AFTER_PRESET)?;
            self.now.preset = target.preset;
        }
        if target.preset == CUSTOM_PRESET {
            let mut changed = false;
            for (i, band) in target.bands.iter().enumerate() {
                if entering || !band.same_filter(&self.now.bands[i]) {
                    self.write(Write::Band(band.addressed(i)), AFTER_WRITE)?;
                    changed = true;
                }
            }
            if changed {
                self.write(Write::Commit, AFTER_WRITE)?;
            }
        }
        self.now.bands = target.bands;
        self.write_pre_gain(target.pre_gain, force)?;
        self.sure = true;
        Ok(())
    }

    /// Hace sonar un perfil sin guardarlo.
    pub fn preview(&mut self, profile: &Profile) -> Result<(), Error> {
        if let Some(reason) = self.saved.write_blocker() {
            return Err(Error::Protocol(reason));
        }
        let mut bands = self.saved.bands;
        for (i, band) in profile.bands.iter().enumerate() {
            bands[i] = RawBand::encode(i, band).map_err(|_| Error::Rejected(i))?;
        }
        let target = Target { preset: CUSTOM_PRESET, bands, pre_gain: encode_gain(profile.effective_pre_gain()) };
        let before = self.heard.take().unwrap_or_else(|| self.now.clone());
        self.note(vec![before, target.clone()]);
        self.go_to(&target)
    }

    fn note(&mut self, sent: Vec<Target>) {
        if let Some(journal) = &mut self.journal {
            journal.write(Note { saved: self.saved.clone(), sent });
        }
    }

    fn forget(&mut self) {
        self.heard = None;
        if let Some(journal) = &mut self.journal {
            journal.clear();
        }
    }

    /// Relee el dispositivo y lo compara con lo enviado. Solo falla si se pierde la conexión:
    /// una diferencia se informa, pero no interrumpe lo que suena.
    pub fn verify(&mut self) -> Result<Check, Error> {
        let mut check = Check::default();
        for attempt in 0..CHECKS {
            if attempt > 0 {
                self.io.settle(BEFORE_RETRY);
            }
            check = match read_snapshot(&mut self.io) {
                Ok(read) => {
                    self.heard = Some(target_of(&read));
                    self.compare(&read)
                }
                Err(Error::Protocol(what)) => Check { problem: Some(what.into()), detail: what.into() },
                Err(e) => return Err(e),
            };
            if check.problem.is_none() {
                break;
            }
        }
        self.sure &= check.problem.is_none();
        if let Some(heard) = self.heard.clone().filter(|_| self.is_previewing()) {
            self.note(vec![self.now.clone(), heard]);
        }
        Ok(check)
    }

    fn compare(&self, read: &Snapshot) -> Check {
        let (mut problems, mut detail) = (Vec::new(), Vec::new());
        if read.preset != self.now.preset {
            let text = format!("preset {} enviado, {} leído", self.now.preset, read.preset);
            problems.push(text.clone());
            detail.push(text);
        }
        let sent = f32::from(self.now.pre_gain) / 256.0;
        if read.pre_gain != Some(sent) {
            let got = read.pre_gain.map_or("nada".to_owned(), |g| format!("{g:.2} dB"));
            let text = format!("pre-gain {sent:.2} dB enviado, {got} leído");
            if read.pre_gain.is_none_or(|g| (g - sent).abs() > PRE_GAIN_TOLERANCE_DB) {
                problems.push(text.clone());
            }
            detail.push(text);
        }
        if self.now.preset == CUSTOM_PRESET {
            for (i, (sent, got)) in self.now.bands.iter().zip(&read.bands).enumerate() {
                if got.same_filter(sent) {
                    continue;
                }
                let gap = sent.difference_db(got).map_or("ilegible".to_owned(), |d| format!("difiere {d:.3} dB"));
                if !got.sounds_like(sent) {
                    problems.push(format!("banda {} {gap}", i + 1));
                }
                detail.push(format!("banda {} {gap}\n  enviado {}\n  leído   {}", i + 1, sent.hex(), got.hex()));
            }
        }
        if !detail.is_empty() {
            detail.insert(0, format!("firmware {}", read.firmware.as_deref().unwrap_or("desconocido")));
        }
        Check { problem: (!problems.is_empty()).then(|| problems.join(", ")), detail: detail.join("\n") }
    }

    /// Relee por si otro programa, como la web, cambió los auriculares. Devuelve `true` si cambiaron:
    /// entonces lo leído pasa a ser lo guardado y termina la vista previa.
    pub fn sync(&mut self) -> Result<bool, Error> {
        let previewing = self.is_previewing();
        if if previewing { self.heard.is_none() } else { !self.sure } {
            return Ok(false);
        }
        let mut read = || match read_snapshot(&mut self.io) {
            Err(Error::Protocol(_)) => Ok(None),
            other => other.map(Some),
        };
        let Some(first) = read()? else { return Ok(false) };
        let same = match &self.heard {
            Some(heard) if previewing => target_of(&first).sounds_like(heard),
            _ => first == self.saved,
        };
        // Dos lecturas iguales, para no quedarse con una a medio cambiar.
        if same || Some(&first) != read()?.as_ref() {
            return Ok(false);
        }
        self.now = target_of(&first);
        self.saved = first;
        self.sure = true;
        self.forget();
        Ok(true)
    }

    /// Vuelve a lo guardado en flash.
    pub fn restore(&mut self) -> Result<(), Error> {
        self.go_to(&target_of(&self.saved))?;
        self.forget();
        Ok(())
    }

    /// Termina la vista previa. Si otro programa cambió los auriculares mientras tanto, respeta
    /// lo que puso y devuelve `true`.
    pub fn leave(&mut self) -> Result<bool, Error> {
        if self.is_previewing() && self.sync()? {
            return Ok(true);
        }
        self.restore()?;
        Ok(false)
    }

    /// Guarda en flash lo que suena ahora. Primero verifica que sea correcto.
    pub fn save(&mut self) -> Result<(), Error> {
        if self.verify()?.problem.is_some() {
            return Err(Error::Protocol("los Rays no tienen lo que enviamos, así que no lo guardé"));
        }
        self.write(Write::SaveEq, AFTER_SAVE)?;
        self.write(Write::SaveGains, AFTER_SAVE)?;
        if self.verify()?.problem.is_some() {
            return Err(Error::Protocol("se guardó, pero al releerlo no coincide"));
        }
        self.saved = read_snapshot(&mut self.io)?;
        self.now = target_of(&self.saved);
        self.forget();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SimDevice;
    use rays_core::Band;

    fn bass() -> Profile {
        let mut p = Profile::flat("Graves");
        p.bands[0] = Band::peaking(45.0, 9.0, 0.6);
        p
    }

    fn open() -> Session<SimDevice> {
        Session::open(SimDevice::default()).unwrap()
    }

    #[test]
    fn preview_sounds_but_is_lost_on_unplug() {
        let mut s = open();
        s.preview(&bass()).unwrap();
        assert_eq!(s.verify().unwrap(), Check::default());
        assert!(s.is_previewing());
        assert_ne!(s.io.ram, s.io.flash);
        assert_eq!(s.io.flash_writes, 0);
        s.io.replug();
        assert_eq!(s.io.ram, SimDevice::default().ram);
    }

    #[test]
    fn restore_leaves_the_exact_original_bytes() {
        let mut s = open();
        s.preview(&bass()).unwrap();
        s.restore().unwrap();
        assert_eq!(s.io.ram, SimDevice::default().ram);
        assert!(!s.is_previewing() && s.io.flash_writes == 0);
    }

    #[test]
    fn save_survives_unplugging() {
        let mut s = open();
        s.preview(&bass()).unwrap();
        s.save().unwrap();
        s.io.replug();
        let after = read_snapshot(&mut s.io).unwrap();
        assert_eq!(&after, s.saved());
        assert_eq!(
            (after.profile().bands[0].freq, after.pre_gain),
            (45.0, Some(encode_gain(bass().safe_pre_gain()) as f32 / 256.0))
        );
        assert!(!s.is_previewing());
    }

    #[test]
    fn never_louder_than_full_scale_while_switching() {
        let mut s = open();
        for profile in [bass(), Profile::flat("x"), bass()] {
            s.preview(&profile).unwrap();
        }
        s.restore().unwrap();
        assert!(s.io.loudest < 0.05, "{}", s.io.loudest);
    }

    #[test]
    fn a_factory_preset_can_be_restored() {
        let mut sim = SimDevice::default();
        (sim.ram.preset, sim.flash.preset) = (3, 3);
        let mut s = Session::open(sim).unwrap();
        s.preview(&bass()).unwrap();
        assert_eq!(s.verify().unwrap(), Check::default());
        assert_eq!(s.io.ram.preset, CUSTOM_PRESET);
        s.restore().unwrap();
        assert_eq!((s.io.ram.preset, s.io.ram.pre_gain), (3, s.io.flash.pre_gain));
    }

    #[test]
    fn a_rejected_band_sends_nothing() {
        let mut s = open();
        let mut p = bass();
        p.bands[4] = Band::peaking(20_000.0, 12.0, 0.3);
        assert_eq!(s.preview(&p), Err(Error::Rejected(4)));
        assert_eq!(s.io.ram, SimDevice::default().ram);
    }

    #[test]
    fn what_did_not_arrive_is_not_saved() {
        let mut s = open();
        s.io.stuck_band = Some(0);
        s.preview(&bass()).unwrap();
        assert!(s.save().is_err());
        assert_eq!(s.io.flash_writes, 0);
    }

    #[test]
    fn refuses_to_write_when_the_reading_is_not_understood() {
        let mut sim = SimDevice::default();
        sim.ram.bands[2].0[7] ^= 0x08;
        let before = sim.ram.clone();
        let mut s = Session::open(sim).unwrap();
        assert!(s.preview(&bass()).is_err());
        assert_eq!(s.io.ram, before);
    }

    #[test]
    fn harmless_rounding_by_the_firmware_does_not_block_saving() {
        let mut s = open();
        (s.io.pre_gain_step, s.io.coefficient_mask) = (128, !0xF);
        s.preview(&bass()).unwrap();
        let check = s.verify().unwrap();
        assert_eq!(check.problem, None);
        assert!(check.detail.contains("pre-gain") && check.detail.contains("banda 1"), "{}", check.detail);
        s.save().unwrap();
        assert_eq!(s.io.flash_writes, 2);
    }

    #[test]
    fn a_mismatch_is_explained_and_keeps_sounding() {
        let mut s = open();
        s.io.stuck_band = Some(0);
        s.preview(&bass()).unwrap();
        let heard = s.io.ram.clone();
        let check = s.verify().unwrap();
        assert!(check.problem.unwrap().starts_with("banda 1 difiere"));
        assert_eq!(s.io.ram, heard);
        s.io.stuck_band = None;
        s.preview(&bass()).unwrap();
        assert_eq!(s.verify().unwrap(), Check::default());
    }

    #[test]
    fn restore_undoes_a_change_that_was_cut_short() {
        let mut s = open();
        s.io.fail_after = Some(4);
        assert!(s.preview(&bass()).is_err());
        assert_ne!(s.io.ram, SimDevice::default().ram);
        s.restore().unwrap();
        assert_eq!(s.io.ram, SimDevice::default().ram);
    }

    #[test]
    fn notices_changes_made_by_another_program() {
        let mut s = open();
        assert!(!s.sync().unwrap());
        s.io.ram.bands[2] = RawBand::encode(2, &Band::peaking(640.0, 3.0, 1.0)).unwrap();
        s.io.ram.pre_gain = -3 * 256;
        let outside = s.io.ram.clone();
        assert!(s.sync().unwrap());
        assert_eq!(s.saved().profile().bands[2].freq, 640.0);
        s.preview(&bass()).unwrap();
        assert!(!s.sync().unwrap());
        s.verify().unwrap();
        assert!(!s.sync().unwrap() && s.is_previewing());
        assert!(!s.leave().unwrap());
        assert_eq!(s.io.ram, outside);
    }

    #[test]
    fn leaving_a_preview_respects_what_another_program_set() {
        let mut s = open();
        (s.io.pre_gain_step, s.io.coefficient_mask) = (128, !0xF);
        s.preview(&bass()).unwrap();
        s.verify().unwrap();
        assert!(!s.leave().unwrap());
        s.preview(&bass()).unwrap();
        s.verify().unwrap();
        s.io.ram.bands[2] = RawBand::encode(2, &Band::peaking(640.0, 3.0, 1.0)).unwrap();
        let outside = s.io.ram.clone();
        assert!(s.leave().unwrap());
        assert_eq!(s.io.ram, outside);
        assert_eq!(s.saved().profile().bands[2].freq, 640.0);
        assert!(!s.is_previewing());
    }

    fn note(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("rays-nota-{name}-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn open_noted(io: SimDevice, path: &std::path::Path) -> Session<SimDevice> {
        Session::open_with(io, Some(path.to_owned())).unwrap()
    }

    #[test]
    fn a_killed_app_gives_back_the_saved_sound() {
        let path = note("muerte");
        for rounding in [false, true] {
            // Cortes en cada punto del envío, y también con todo enviado.
            for cut in (1..14).map(Some).chain([None]) {
                let mut s = open_noted(SimDevice::default(), &path);
                if rounding {
                    (s.io.pre_gain_step, s.io.coefficient_mask) = (128, !0xF);
                }
                s.io.fail_after = cut;
                let done = s.preview(&bass()).is_ok();
                assert!(path.exists());
                if done {
                    s.verify().unwrap();
                }
                s.io.fail_after = None;
                let changed = s.io.ram != s.io.flash;
                let io = std::mem::take(&mut s.io);
                drop(s);
                let s = open_noted(io, &path);
                assert_eq!(s.saved(), &read_snapshot(&mut SimDevice::default()).unwrap(), "{cut:?}");
                assert!(target_of(s.saved()).sounds_like(&ram(&s.io)), "{cut:?}");
                assert!(s.recovered() || !changed || !done, "{cut:?}");
                assert!(!path.exists() && s.io.flash_writes == 0);
            }
        }
    }

    fn ram(io: &SimDevice) -> Target {
        Target { preset: io.ram.preset, bands: io.ram.bands, pre_gain: io.ram.pre_gain }
    }

    #[test]
    fn after_unplugging_or_a_change_elsewhere_the_note_is_ignored() {
        let path = note("ajena");
        let killed = || {
            let mut s = open_noted(SimDevice::default(), &path);
            s.preview(&bass()).unwrap();
            s.verify().unwrap();
            std::mem::take(&mut s.io)
        };
        let mut io = killed();
        io.replug();
        assert!(!open_noted(io, &path).recovered() && !path.exists());
        let mut io = killed();
        io.ram.bands[5] = RawBand::encode(5, &Band::peaking(4000.0, 6.0, 2.0)).unwrap();
        let outside = io.ram.clone();
        let s = open_noted(io, &path);
        assert!(!s.recovered() && !path.exists());
        assert_eq!(s.io.ram, outside);
        assert_eq!(s.saved().profile().bands[5].freq, 4000.0);
        std::fs::write(&path, "{roto").unwrap();
        assert!(!open_noted(SimDevice::default(), &path).recovered() && !path.exists());
    }

    #[test]
    fn a_factory_preset_comes_back_after_a_kill() {
        let path = note("fabrica");
        let mut io = SimDevice::default();
        (io.ram.preset, io.flash.preset) = (3, 3);
        let mut s = open_noted(io, &path);
        s.preview(&bass()).unwrap();
        let s = open_noted(std::mem::take(&mut s.io), &path);
        assert!(s.recovered());
        assert_eq!((s.io.ram.preset, s.io.ram.pre_gain, s.saved().preset), (3, s.io.flash.pre_gain, 3));
    }

    #[test]
    fn the_note_goes_away_when_nothing_is_pending() {
        let path = note("limpia");
        let mut s = open_noted(SimDevice::default(), &path);
        s.preview(&bass()).unwrap();
        s.restore().unwrap();
        assert!(!path.exists());
        s.preview(&bass()).unwrap();
        s.save().unwrap();
        assert!(!path.exists());
        assert!(!open_noted(std::mem::take(&mut s.io), &path).recovered());
    }

    #[test]
    fn a_silent_check_is_not_a_failure() {
        let mut s = open();
        s.preview(&bass()).unwrap();
        s.io.drop_every = 1;
        assert!(s.verify().unwrap().problem.is_some());
    }
}
