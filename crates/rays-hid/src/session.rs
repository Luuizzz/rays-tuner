use std::time::Duration;

use rays_core::{BAND_COUNT, Profile};

use crate::device::{Error, Snapshot, Transport, read_snapshot};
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
struct Target {
    preset: u8,
    bands: [RawBand; BAND_COUNT],
    pre_gain: i16,
}

/// Conexión abierta. Recuerda lo guardado para poder volver a ello.
pub struct Session<T> {
    io: T,
    saved: Snapshot,
    now: Target,
    /// `now` coincide con lo que hay en los auriculares. Si no, se reenvía todo.
    sure: bool,
}

fn target_of(saved: &Snapshot) -> Target {
    Target { preset: saved.preset, bands: saved.bands, pre_gain: encode_gain(saved.pre_gain.unwrap_or(0.0)) }
}

impl<T: Transport> Session<T> {
    pub fn open(mut io: T) -> Result<Self, Error> {
        let saved = read_snapshot(&mut io)?;
        Ok(Self { now: target_of(&saved), saved, io, sure: true })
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
        self.go_to(&Target { preset: CUSTOM_PRESET, bands, pre_gain: encode_gain(profile.effective_pre_gain()) })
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
                Ok(read) => self.compare(&read),
                Err(Error::Protocol(what)) => Check { problem: Some(what.into()), detail: what.into() },
                Err(e) => return Err(e),
            };
            if check.problem.is_none() {
                break;
            }
        }
        self.sure &= check.problem.is_none();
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

    /// Relee por si otro programa, como la web, cambió los auriculares. Devuelve `true` si cambiaron.
    /// Durante una vista previa no hace nada: lo que suena es nuestro.
    pub fn sync(&mut self) -> Result<bool, Error> {
        if self.is_previewing() || !self.sure {
            return Ok(false);
        }
        let mut read = || match read_snapshot(&mut self.io) {
            Err(Error::Protocol(_)) => Ok(None),
            other => other.map(Some),
        };
        let first = read()?;
        // Dos lecturas iguales, para no quedarse con una a medio cambiar.
        if first.as_ref() == Some(&self.saved) || first != read()? {
            return Ok(false);
        }
        let Some(snapshot) = first else { return Ok(false) };
        self.now = target_of(&snapshot);
        self.saved = snapshot;
        Ok(true)
    }

    /// Vuelve a lo guardado en flash.
    pub fn restore(&mut self) -> Result<(), Error> {
        self.go_to(&target_of(&self.saved))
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
        s.restore().unwrap();
        assert_eq!(s.io.ram, outside);
    }

    #[test]
    fn a_silent_check_is_not_a_failure() {
        let mut s = open();
        s.preview(&bass()).unwrap();
        s.io.drop_every = 1;
        assert!(s.verify().unwrap().problem.is_some());
    }
}
