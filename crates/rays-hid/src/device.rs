use std::fmt;
use std::time::{Duration, Instant};

use rays_core::{BAND_COUNT, FilterKind, Profile};

use crate::protocol::{self, BANDS, CUSTOM_PRESET, RawBand, Read};

const REPLY_TIMEOUT: Duration = Duration::from_millis(250);
const ATTEMPTS: usize = 3;
const LAST_FACTORY_PRESET: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// El dispositivo ya no responde o se desconectó.
    Io(String),
    /// Contesta, pero no como esperamos de unos Rays.
    Protocol(&'static str),
    /// No se envió nada porque una banda no cabe en el DSP.
    Rejected(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "Error de USB: {e}"),
            Self::Protocol(what) => write!(f, "Respuesta inesperada: {what}"),
            Self::Rejected(band) => write!(f, "La banda {} no cabe en el DSP", band + 1),
        }
    }
}

impl std::error::Error for Error {}

pub trait Transport {
    fn send(&mut self, frame: &[u8]) -> Result<(), Error>;
    /// Devuelve 0 si no llega nada dentro del plazo.
    fn receive(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, Error>;
    /// Espera a que el dispositivo procese una escritura.
    fn settle(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        (**self).send(frame)
    }

    fn receive(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        (**self).receive(buf, timeout)
    }

    fn settle(&mut self, time: Duration) {
        (**self).settle(time);
    }
}

/// Todo lo leído del dispositivo en un momento dado.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub firmware: Option<String>,
    pub preset: u8,
    pub pre_gain: Option<f32>,
    pub global_gain: Option<f32>,
    pub bands: [RawBand; BAND_COUNT],
}

impl Snapshot {
    pub fn preset_name(&self) -> &'static str {
        match self.preset {
            0 => "Default",
            1 => "Juegos musicales",
            2 => "Juegos 3A",
            3 => "FPS 1",
            4 => "FPS 2",
            7 => "PEQ personalizado",
            _ => "Desconocido",
        }
    }

    pub fn has_factory_preset(&self) -> bool {
        self.preset <= LAST_FACTORY_PRESET
    }

    /// La web oficial solo activa el pre-gain a partir del firmware 0.2.
    pub fn supports_pre_gain(&self) -> bool {
        self.firmware.as_deref().is_some_and(|v| protocol::firmware_at_least(v, [0, 2]))
    }

    /// Motivo por el que no se debe escribir, si lo hay.
    pub fn write_blocker(&self) -> Option<&'static str> {
        if !self.supports_pre_gain() || self.pre_gain.is_none() {
            Some("este firmware no admite pre-gain")
        } else if self.preset == CUSTOM_PRESET && self.verified_bands() < BAND_COUNT {
            Some("lo leído no coincide con nuestro cálculo")
        } else {
            None
        }
    }

    /// Motivo por el que lo leído no se puede copiar a un perfil sin cambiar el sonido.
    pub fn copy_blocker(&self) -> Option<&'static str> {
        // Con un preset de fábrica activo, los Rays entregan las bandas de ese preset, igual que en la web.
        if !self.has_factory_preset() && self.preset != CUSTOM_PRESET {
            return Some("no conozco este preset");
        }
        let profile = self.profile();
        let same = |(i, raw): (usize, &RawBand)| RawBand::encode(i, &profile.bands[i]).is_ok_and(|ours| ours.sounds_like(raw));
        let gain = self.pre_gain.is_none_or(|g| (g - profile.pre_gain).abs() < 0.05);
        (!gain || !self.bands.iter().enumerate().all(same)).then_some("hay valores que un perfil no puede representar")
    }

    pub fn verified_bands(&self) -> usize {
        self.bands.iter().filter(|b| b.matches_our_math()).count()
    }

    /// Diferencia de la banda que peor coincide, en dB.
    pub fn worst_deviation_db(&self) -> Option<f64> {
        self.bands.iter().map(|b| b.deviation_db()).try_fold(0.0, |worst: f64, d| Some(worst.max(d?)))
    }

    pub fn profile(&self) -> Profile {
        let mut profile = Profile::flat(if self.has_factory_preset() { self.preset_name() } else { "Mi preset" });
        for (slot, raw) in profile.bands.iter_mut().zip(&self.bands) {
            match raw.band() {
                Some(band) => *slot = band,
                None => slot.kind = FilterKind::Off,
            }
        }
        profile.auto_pre_gain = false;
        profile.pre_gain = self.pre_gain.unwrap_or(0.0);
        profile.sanitized()
    }

    /// Copia legible con los bytes originales, para poder restaurarlos tal cual.
    pub fn backup_json(&self) -> String {
        let bands: Vec<_> = self
            .bands
            .iter()
            .map(|raw| serde_json::json!({ "raw": raw.hex(), "decoded": raw.band(), "deviation_db": raw.deviation_db() }))
            .collect();
        let doc = serde_json::json!({
            "format": 1,
            "device": { "vendor_id": protocol::VENDOR_ID, "product_id": protocol::PRODUCT_ID, "firmware": self.firmware },
            "preset": self.preset,
            "pre_gain_db": self.pre_gain,
            "global_gain_db": self.global_gain,
            "bands": bands,
        });
        format!("{doc:#}\n")
    }
}

fn query(io: &mut dyn Transport, read: Read) -> Result<Option<Vec<u8>>, Error> {
    let mut buf = [0; 256];
    for _ in 0..ATTEMPTS {
        for _ in 0..32 {
            if io.receive(&mut buf, Duration::ZERO)? == 0 {
                break;
            }
        }
        io.send(&read.frame())?;
        let deadline = Instant::now() + REPLY_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let n = io.receive(&mut buf, left)?;
            if let Some(payload) = read.payload(&buf[..n]) {
                return Ok(Some(payload.to_vec()));
            }
            if n == 0 || left.is_zero() {
                break;
            }
        }
    }
    Ok(None)
}

pub fn read_snapshot(io: &mut dyn Transport) -> Result<Snapshot, Error> {
    let preset = query(io, Read::ActivePreset)?.ok_or(Error::Protocol("no indica el preset activo"))?[0];
    let firmware = query(io, Read::Firmware)?.and_then(|p| protocol::decode_firmware(&p));
    let mut bands = [RawBand([0; protocol::RAW_BAND_LEN]); BAND_COUNT];
    for index in BANDS {
        let payload = query(io, Read::Band(index))?.ok_or(Error::Protocol("falta una banda del ecualizador"))?;
        bands[usize::from(index)].0.copy_from_slice(&payload);
    }
    let mut gain = |read| query(io, read).map(|p| p.map(|p| protocol::decode_gain(&p)));
    Ok(Snapshot { firmware, preset, pre_gain: gain(Read::PreGain)?, global_gain: gain(Read::GlobalGain)?, bands })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SimDevice;

    #[test]
    fn reads_everything_from_the_simulated_device() {
        let snap = read_snapshot(&mut SimDevice::default()).unwrap();
        assert_eq!((snap.firmware.as_deref(), snap.preset), (Some("0.6"), 7));
        assert_eq!(snap.verified_bands(), BAND_COUNT);
        assert!(snap.supports_pre_gain());
        assert_eq!((snap.profile().bands[1].freq, snap.profile().bands[1].gain), (120.0, -1.5));
        assert_eq!(snap.write_blocker(), None);
    }

    #[test]
    fn copies_only_what_a_profile_can_represent() {
        let mut snap = read_snapshot(&mut SimDevice::default()).unwrap();
        snap.bands[4] = RawBand::encode(4, &rays_core::Band::peaking(900.0, -17.5, 3.0)).unwrap();
        assert_eq!(snap.copy_blocker(), None);
        assert_eq!(snap.profile().bands[4].gain, -17.5);
        assert!(Snapshot { pre_gain: Some(-60.0), ..snap.clone() }.copy_blocker().is_some());
        assert!(Snapshot { preset: 6, ..snap.clone() }.copy_blocker().is_some());
        let factory = Snapshot { preset: 3, ..snap };
        assert_eq!((factory.copy_blocker(), factory.profile().name.as_str()), (None, "FPS 1"));
    }

    #[test]
    fn survives_lost_replies_and_noise() {
        let mut sim = SimDevice { drop_every: 3, noise: true, ..SimDevice::default() };
        assert_eq!(read_snapshot(&mut sim).unwrap(), read_snapshot(&mut SimDevice::default()).unwrap());
    }

    #[test]
    fn a_silent_device_is_an_error() {
        let mut sim = SimDevice { drop_every: 1, ..SimDevice::default() };
        assert!(matches!(read_snapshot(&mut sim), Err(Error::Protocol(_))));
    }

    #[test]
    fn detects_coefficients_that_do_not_match() {
        let mut snap = read_snapshot(&mut SimDevice::default()).unwrap();
        snap.bands[2].0[7] ^= 0x08;
        assert_eq!(snap.verified_bands(), BAND_COUNT - 1);
    }

    #[test]
    fn backup_keeps_the_original_bytes() {
        let snap = read_snapshot(&mut SimDevice::default()).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&snap.backup_json()).unwrap();
        assert_eq!(doc["bands"][3]["raw"], snap.bands[3].hex());
        assert_eq!(doc["preset"], 7);
    }
}
