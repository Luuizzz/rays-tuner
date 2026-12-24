use std::time::Duration;

use rays_core::{BAND_COUNT, Profile};

use crate::device::{Error, Snapshot, Transport, read_snapshot};
use crate::protocol::{CUSTOM_PRESET, RawBand, Write, encode_gain};

/// Pausas de la web oficial, con algo de margen.
const AFTER_WRITE: Duration = Duration::from_millis(30);
const AFTER_PRESET: Duration = Duration::from_millis(150);
const AFTER_SAVE: Duration = Duration::from_millis(300);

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
}

fn target_of(saved: &Snapshot) -> Target {
    Target { preset: saved.preset, bands: saved.bands, pre_gain: encode_gain(saved.pre_gain.unwrap_or(0.0)) }
}

impl<T: Transport> Session<T> {
    pub fn open(mut io: T) -> Result<Self, Error> {
        let saved = read_snapshot(&mut io)?;
        Ok(Self { now: target_of(&saved), saved, io })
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

    fn write_pre_gain(&mut self, value: i16) -> Result<(), Error> {
        if value != self.now.pre_gain {
            self.write(Write::PreGain(value), AFTER_WRITE)?;
            self.now.pre_gain = value;
        }
        Ok(())
    }

    /// Lleva la RAM a `target`. Baja el volumen antes de cambiar las bandas y lo sube después,
    /// para que nunca suene más fuerte de lo previsto a mitad del cambio.
    fn go_to(&mut self, target: &Target) -> Result<(), Error> {
        self.write_pre_gain(target.pre_gain.min(self.now.pre_gain))?;
        let entering = self.now.preset != target.preset;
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
        self.write_pre_gain(target.pre_gain)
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

    /// Relee el dispositivo y comprueba que tiene lo que enviamos.
    pub fn verify(&mut self) -> Result<(), Error> {
        let read = read_snapshot(&mut self.io)?;
        let bands = self.now.preset != CUSTOM_PRESET || read.bands.iter().zip(&self.now.bands).all(|(a, b)| a.same_filter(b));
        let gain = read.pre_gain.map(encode_gain) == Some(self.now.pre_gain);
        if read.preset == self.now.preset && bands && gain {
            Ok(())
        } else {
            Err(Error::Protocol("los Rays no tienen lo que enviamos"))
        }
    }

    /// Vuelve a lo guardado en flash.
    pub fn restore(&mut self) -> Result<(), Error> {
        self.go_to(&target_of(&self.saved))
    }

    /// Guarda en flash lo que suena ahora. Primero verifica que sea correcto.
    pub fn save(&mut self) -> Result<(), Error> {
        self.verify()?;
        self.write(Write::SaveEq, AFTER_SAVE)?;
        self.write(Write::SaveGains, AFTER_SAVE)?;
        self.verify()?;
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
        s.verify().unwrap();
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
        s.verify().unwrap();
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
}
