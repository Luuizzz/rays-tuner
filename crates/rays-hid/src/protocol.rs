use rays_core::{BAND_COUNT, Band, Biquad, FilterKind, pack, unpack};

pub const VENDOR_ID: u16 = 0x35D8;
pub const PRODUCT_ID: u16 = 0x011B;
pub const REPORT_ID: u8 = 0x4B;
pub const REPORT_LEN: usize = 64;
pub const RAW_BAND_LEN: usize = 33;

const OP_READ: u8 = 0x80;

/// Lecturas disponibles. No existe equivalente para escribir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    Firmware,
    ActivePreset,
    Band(u8),
    PreGain,
    GlobalGain,
}

impl Read {
    fn command(self) -> u8 {
        match self {
            Self::GlobalGain => 0x03,
            Self::Band(_) => 0x09,
            Self::Firmware => 0x0C,
            Self::ActivePreset => 0x0F,
            Self::PreGain => 0x23,
        }
    }

    /// Trama completa: `[report id, operación, comando, longitud, datos...]`.
    pub fn frame(self) -> [u8; REPORT_LEN] {
        let mut out = [0; REPORT_LEN];
        out[..3].copy_from_slice(&[REPORT_ID, OP_READ, self.command()]);
        if let Self::Band(index) = self {
            out[3] = 2;
            out[5] = index;
        }
        out
    }

    /// Datos de la respuesta, o `None` si el informe responde a otra cosa.
    pub fn payload(self, report: &[u8]) -> Option<&[u8]> {
        let data = report.strip_prefix(&[REPORT_ID]).unwrap_or(report);
        let [OP_READ, command, _, payload @ ..] = data else { return None };
        if *command != self.command() {
            return None;
        }
        match self {
            Self::Band(index) => (payload.len() >= RAW_BAND_LEN && payload[1] == index).then(|| &payload[..RAW_BAND_LEN]),
            Self::ActivePreset => payload.get(..1),
            Self::PreGain | Self::GlobalGain => payload.get(..2),
            Self::Firmware => Some(payload),
        }
    }
}

pub fn decode_gain(payload: &[u8]) -> f32 {
    f32::from(i16::from_le_bytes([payload[0], payload[1]])) / 256.0
}

pub fn decode_firmware(payload: &[u8]) -> Option<String> {
    let text: String = payload.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect();
    let text = text.trim();
    (!text.is_empty() && text.chars().all(|c| c.is_ascii_graphic())).then(|| text.to_owned())
}

/// Compara versiones con puntos. Una versión ilegible nunca cumple.
pub fn firmware_at_least(version: &str, minimum: [u32; 2]) -> bool {
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    parts.is_some_and(|p| [p[0], p.get(1).copied().unwrap_or(0)] >= minimum)
}

/// Los 33 bytes de una banda, tal como los entrega el DSP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawBand(pub [u8; RAW_BAND_LEN]);

impl RawBand {
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn u16_at(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    pub fn band(&self) -> Option<Band> {
        Some(Band {
            kind: FilterKind::from_wire(self.0[30])?,
            freq: f32::from(self.u16_at(24)),
            q: f32::from(self.u16_at(26)) / 256.0,
            gain: f32::from(self.u16_at(28) as i16) / 256.0,
        })
    }

    fn coefficients(&self) -> [i32; 5] {
        std::array::from_fn(|i| {
            let at = 4 + i * 4;
            i32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
        })
    }

    pub fn biquad(&self) -> Biquad {
        unpack(self.coefficients())
    }

    /// Si nuestro cálculo reproduce los coeficientes guardados en el DSP.
    /// Tolera el redondeo del último bit.
    pub fn matches_our_math(&self) -> bool {
        let Some(band) = self.band() else { return false };
        if band.kind == FilterKind::Off {
            return true;
        }
        let stored = self.coefficients();
        pack(&band.biquad()).is_ok_and(|ours| ours.iter().zip(stored).all(|(a, b)| a.abs_diff(b) <= 2))
    }
}

pub const BANDS: std::ops::Range<u8> = 0..BAND_COUNT as u8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_is_a_read() {
        let mut all = vec![Read::Firmware, Read::ActivePreset, Read::PreGain, Read::GlobalGain];
        all.extend(BANDS.map(Read::Band));
        for read in all {
            assert_eq!(read.frame()[..2], [REPORT_ID, OP_READ]);
        }
        assert_eq!(Read::Band(5).frame()[..6], [0x4B, 0x80, 0x09, 2, 0, 5]);
    }

    #[test]
    fn ignores_replies_to_other_commands_and_short_ones() {
        assert_eq!(Read::ActivePreset.payload(&[0x4B, 0x80, 0x0F, 1, 7]), Some(&[7][..]));
        assert_eq!(Read::ActivePreset.payload(&[0x80, 0x0F, 1, 7]), Some(&[7][..]));
        assert_eq!(Read::ActivePreset.payload(&[0x4B, 0x80, 0x03, 2, 7, 0]), None);
        assert_eq!(Read::ActivePreset.payload(&[0x4B, 0x01, 0x0F, 1, 7]), None);
        assert_eq!(Read::Band(0).payload(&[0x4B, 0x80, 0x09, 33, 0, 0]), None);
        assert_eq!(Read::PreGain.payload(&[]), None);
    }

    #[test]
    fn a_reply_for_another_band_is_not_accepted() {
        let mut report = [0; REPORT_LEN];
        report[..6].copy_from_slice(&[0x4B, 0x80, 0x09, 33, 0, 3]);
        assert!(Read::Band(3).payload(&report).is_some());
        assert!(Read::Band(4).payload(&report).is_none());
    }

    #[test]
    fn versions() {
        assert!(firmware_at_least("0.2", [0, 2]) && firmware_at_least("1", [0, 2]) && firmware_at_least("0.10.1", [0, 2]));
        assert!(!firmware_at_least("0.1", [0, 2]) && !firmware_at_least("beta", [0, 2]) && !firmware_at_least("", [0, 2]));
    }

    #[test]
    fn gains_are_signed() {
        assert_eq!(decode_gain(&(-3 * 256_i16).to_le_bytes()), -3.0);
    }
}
