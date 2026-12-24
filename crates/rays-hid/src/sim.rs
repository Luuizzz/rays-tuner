use std::collections::VecDeque;
use std::time::Duration;

use rays_core::{Band, Profile, pack};

use crate::device::{Error, Transport};
use crate::protocol::{REPORT_ID, REPORT_LEN};

/// Unos Rays simulados que hablan el mismo protocolo, byte a byte.
pub struct SimDevice {
    pub profile: Profile,
    /// Pierde una de cada N respuestas (0 = ninguna).
    pub drop_every: usize,
    /// Mezcla informes ajenos entre las respuestas.
    pub noise: bool,
    pub(crate) asked: usize,
    pub(crate) replies: VecDeque<[u8; REPORT_LEN]>,
}

impl Default for SimDevice {
    fn default() -> Self {
        let mut profile = Profile::flat("Simulado");
        profile.bands = [
            Band::peaking(38.0, 3.5, 0.2),
            Band::peaking(120.0, -1.5, 0.9),
            Band::peaking(260.0, -2.0, 1.1),
            Band::peaking(700.0, 0.8, 1.2),
            Band::peaking(1800.0, 1.5, 1.4),
            Band::peaking(3200.0, -2.4, 2.0),
            Band::peaking(5600.0, 2.0, 2.4),
            Band::peaking(11_000.0, 1.8, 1.0),
        ];
        Self { profile, drop_every: 0, noise: false, asked: 0, replies: VecDeque::new() }
    }
}

impl SimDevice {
    fn band_payload(&self, index: u8) -> Option<Vec<u8>> {
        // Como la web oficial: coeficientes con los valores originales y parámetros redondeados.
        let exact = self.profile.bands.get(usize::from(index))?;
        let band = exact.quantized();
        let mut out = vec![0, index, 0, 0];
        for c in pack(&exact.biquad()).ok()? {
            out.extend(c.to_le_bytes());
        }
        out.extend((band.freq as u16).to_le_bytes());
        out.extend(((band.q * 256.0) as u16).to_le_bytes());
        out.extend(((band.gain * 256.0) as i16).to_le_bytes());
        out.extend([band.kind as u8, 0, 7]);
        Some(out)
    }

    fn push(&mut self, command: u8, payload: &[u8]) {
        let mut report = [0; REPORT_LEN];
        report[..4].copy_from_slice(&[REPORT_ID, 0x80, command, payload.len() as u8]);
        report[4..4 + payload.len()].copy_from_slice(payload);
        self.replies.push_back(report);
    }
}

impl Transport for SimDevice {
    fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        self.asked += 1;
        if self.drop_every > 0 && self.asked.is_multiple_of(self.drop_every) {
            return Ok(());
        }
        if self.noise {
            self.push(0x7F, &[1, 2, 3]);
        }
        let payload = match (frame[1], frame[2]) {
            (0x80, 0x03) => Some(vec![0, 0]),
            (0x80, 0x09) => self.band_payload(frame[5]),
            (0x80, 0x0C) => Some(b"0.6\0".to_vec()),
            (0x80, 0x0F) => Some(vec![7]),
            (0x80, 0x23) => Some(((-3.8 * 256.0) as i16).to_le_bytes().to_vec()),
            _ => None,
        };
        if let Some(payload) = payload {
            self.push(frame[2], &payload);
        }
        Ok(())
    }

    fn receive(&mut self, buf: &mut [u8], _timeout: Duration) -> Result<usize, Error> {
        let Some(report) = self.replies.pop_front() else { return Ok(0) };
        buf[..REPORT_LEN].copy_from_slice(&report);
        Ok(REPORT_LEN)
    }
}
