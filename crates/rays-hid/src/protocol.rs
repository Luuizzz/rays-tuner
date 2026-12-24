use rays_core::{BAND_COUNT, Band, Biquad, FilterKind, OutOfRange, log_frequencies, pack, unpack};

pub const VENDOR_ID: u16 = 0x35D8;
pub const PRODUCT_ID: u16 = 0x011B;
pub const REPORT_ID: u8 = 0x4B;
pub const REPORT_LEN: usize = 64;
pub const RAW_BAND_LEN: usize = 33;

const OP_WRITE: u8 = 0x01;
const OP_READ: u8 = 0x80;

/// Ranura del ecualizador personalizado. Las 0 a 4 son los presets de fábrica.
pub const CUSTOM_PRESET: u8 = 7;

/// Cubre el redondeo de Q y ganancia a 1/256, muy por debajo de lo audible.
const TOLERANCE_DB: f64 = 0.1;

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

/// Escrituras disponibles. Los comandos de firmware y de borrado total no están a propósito.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    Preset(u8),
    Band(RawBand),
    /// Activa las bandas enviadas. Sin esto no se oyen.
    Commit,
    PreGain(i16),
    /// Guarda en flash el preset activo y sus bandas.
    SaveEq,
    /// Guarda en flash el pre-gain.
    SaveGains,
}

impl Write {
    pub fn frame(&self) -> [u8; REPORT_LEN] {
        let gain;
        let (command, payload): (u8, &[u8]) = match self {
            Self::SaveEq => (0x01, &[]),
            Self::SaveGains => (0x04, &[]),
            Self::Band(raw) => (0x09, &raw.0),
            Self::Commit => (0x0A, &[0, 0, 0xFF, 0xFF]),
            Self::Preset(index) => (0x0F, std::slice::from_ref(index)),
            Self::PreGain(value) => {
                gain = value.to_le_bytes();
                (0x23, &gain)
            }
        };
        let mut out = [0; REPORT_LEN];
        out[..4].copy_from_slice(&[REPORT_ID, OP_WRITE, command, payload.len() as u8]);
        out[4..4 + payload.len()].copy_from_slice(payload);
        out
    }

    /// Lo que queda guardado al desconectar los auriculares.
    pub fn is_permanent(&self) -> bool {
        matches!(self, Self::SaveEq | Self::SaveGains)
    }
}

pub fn encode_gain(db: f32) -> i16 {
    (db * 256.0).round() as i16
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
    /// Codifica como la web oficial: coeficientes con los valores exactos y parámetros redondeados.
    /// Una banda apagada se envía plana, que suena igual.
    pub fn encode(index: usize, band: &Band) -> Result<Self, OutOfRange> {
        let mut exact = band.clamped();
        exact.freq = exact.freq.round();
        if exact.kind == FilterKind::Off {
            (exact.kind, exact.gain) = (FilterKind::Peaking, 0.0);
        }
        let rounded = exact.quantized();
        let mut raw = [0; RAW_BAND_LEN];
        for (slot, value) in raw[4..24].chunks_exact_mut(4).zip(pack(&exact.biquad())?) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        raw[24..26].copy_from_slice(&(rounded.freq as u16).to_le_bytes());
        raw[26..28].copy_from_slice(&((rounded.q * 256.0) as u16).to_le_bytes());
        raw[28..30].copy_from_slice(&encode_gain(rounded.gain).to_le_bytes());
        raw[30] = rounded.kind as u8;
        Ok(Self(raw).addressed(index))
    }

    /// Los mismos datos, dirigidos a una banda de la ranura personalizada.
    pub fn addressed(mut self, index: usize) -> Self {
        self.0[..4].copy_from_slice(&[0, index as u8, 0, 0]);
        self.0[31..].copy_from_slice(&[0, CUSTOM_PRESET]);
        self
    }

    /// Compara coeficientes y parámetros, sin contar a qué ranura van dirigidos.
    pub fn same_filter(&self, other: &Self) -> bool {
        self.0[4..31] == other.0[4..31]
    }

    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let mut raw = [0; RAW_BAND_LEN];
        if text.len() != RAW_BAND_LEN * 2 || !text.is_ascii() {
            return None;
        }
        for (i, byte) in raw.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self(raw))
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

    /// Mayor diferencia audible, en dB, entre los coeficientes del DSP y los nuestros.
    /// `None` si la banda es ilegible.
    ///
    /// No se comparan los coeficientes bit a bit: la web los calcula con los valores originales
    /// (Q = 0.2) y guarda al lado una copia redondeada a 1/256 (Q = 0.1992), que es la que leemos.
    pub fn deviation_db(&self) -> Option<f64> {
        let band = self.band()?;
        if band.kind == FilterKind::Off {
            return Some(0.0);
        }
        let (stored, ours) = (self.biquad(), band.biquad());
        Some(log_frequencies(256).map(|f| (stored.gain_db(f) - ours.gain_db(f)).abs()).fold(0.0, f64::max))
    }

    /// Mayor diferencia, en dB, entre dos bandas: tanto en lo que filtran como en los parámetros
    /// que declaran. `None` si alguna es ilegible.
    pub fn difference_db(&self, other: &Self) -> Option<f64> {
        let worst = |a: Biquad, b: Biquad| log_frequencies(256).map(|f| (a.gain_db(f) - b.gain_db(f)).abs()).fold(0.0, f64::max);
        let declared = worst(self.band()?.biquad(), other.band()?.biquad());
        Some(declared.max(worst(self.biquad(), other.biquad())))
    }

    pub fn sounds_like(&self, other: &Self) -> bool {
        self.difference_db(other).is_some_and(|d| d <= TOLERANCE_DB)
    }

    pub fn matches_our_math(&self) -> bool {
        self.deviation_db().is_some_and(|d| d <= TOLERANCE_DB)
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
    fn write_frames_match_the_official_app() {
        assert_eq!(Write::Preset(7).frame()[..5], [0x4B, 1, 0x0F, 1, 7]);
        assert_eq!(Write::Commit.frame()[..8], [0x4B, 1, 0x0A, 4, 0, 0, 0xFF, 0xFF]);
        assert_eq!(Write::PreGain(encode_gain(-9.0)).frame()[..6], [0x4B, 1, 0x23, 2, 0, 0xF7]);
        assert_eq!(Write::SaveEq.frame()[..4], [0x4B, 1, 0x01, 0]);
        assert_eq!(Write::SaveGains.frame()[..4], [0x4B, 1, 0x04, 0]);
        let raw = RawBand::encode(3, &Band::peaking(1000.0, -2.5, 0.2)).unwrap();
        let frame = Write::Band(raw).frame();
        assert_eq!(frame[..8], [0x4B, 1, 0x09, 33, 0, 3, 0, 0]);
        assert_eq!(frame[28..37], [0xE8, 0x03, 51, 0, 0x80, 0xFD, 2, 0, 7]);
    }

    #[test]
    fn encoding_keeps_exact_coefficients_and_refuses_overflow() {
        let band = Band::peaking(37.0, -5.0, 0.2);
        let raw = RawBand::encode(0, &band).unwrap();
        assert_eq!(raw.coefficients(), pack(&band.biquad()).unwrap());
        assert!(raw.matches_our_math());
        assert!(RawBand::encode(0, &Band::peaking(20_000.0, 12.0, 0.3)).is_err());
        let off = RawBand::encode(0, &Band { kind: FilterKind::Off, ..band }).unwrap();
        assert!(off.biquad().gain_db(37.0).abs() < 1e-6);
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
    fn rounding_stays_within_tolerance_but_real_errors_do_not() {
        for freq in [20.0, 37.0, 1000.0, 20_000.0] {
            for gain in [-12.0, -4.9, 0.3, 12.0] {
                for q in [0.1, 0.2, 0.71, 3.3, 10.0] {
                    let exact = Band::peaking(freq, gain, q);
                    let difference = |other: Band| {
                        let (a, b) = (exact.biquad(), other.biquad());
                        log_frequencies(256).map(|f| (a.gain_db(f) - b.gain_db(f)).abs()).fold(0.0, f64::max)
                    };
                    assert!(difference(exact.quantized()) < TOLERANCE_DB, "{exact:?}");
                    assert!(difference(Band { gain: gain + 0.2, ..exact }) > TOLERANCE_DB, "{exact:?}");
                }
            }
        }
    }

    #[test]
    fn gains_are_signed() {
        assert_eq!(decode_gain(&(-3 * 256_i16).to_le_bytes()), -3.0);
    }
}
