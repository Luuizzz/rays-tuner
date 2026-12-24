use std::f64::consts::TAU;

use serde::{Deserialize, Serialize};

/// El DSP de los Rays filtra siempre a 96 kHz, sea cual sea la frecuencia de reproducción.
pub const SAMPLE_RATE: f64 = 96_000.0;

pub const MIN_FREQ: f32 = 20.0;
pub const MAX_FREQ: f32 = 20_000.0;
/// Los límites de la web oficial, para no alterar un preset aplicado desde ella.
pub const MIN_GAIN: f32 = -18.0;
pub const MAX_GAIN: f32 = 12.0;
pub const MIN_Q: f32 = 0.1;
pub const MAX_Q: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    Off,
    LowShelf,
    #[default]
    Peaking,
    HighShelf,
    LowPass,
    HighPass,
}

impl FilterKind {
    pub fn from_wire(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Off,
            1 => Self::LowShelf,
            2 => Self::Peaking,
            3 => Self::HighShelf,
            4 => Self::LowPass,
            5 => Self::HighPass,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Apagado",
            Self::LowShelf => "Low shelf",
            Self::Peaking => "Peaking",
            Self::HighShelf => "High shelf",
            Self::LowPass => "Pasa bajos",
            Self::HighPass => "Pasa altos",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub kind: FilterKind,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

impl Band {
    pub fn peaking(freq: f32, gain: f32, q: f32) -> Self {
        Self { kind: FilterKind::Peaking, freq, gain, q }
    }

    /// Lleva los valores al rango editable. Lo no numérico pasa a un valor neutro.
    pub fn clamped(self) -> Self {
        let fit = |v: f32, lo: f32, hi: f32, neutral: f32| if v.is_finite() { v.clamp(lo, hi) } else { neutral };
        Self {
            kind: self.kind,
            freq: fit(self.freq, MIN_FREQ, MAX_FREQ, 1000.0),
            gain: fit(self.gain, MIN_GAIN, MAX_GAIN, 0.0),
            q: fit(self.q, MIN_Q, MAX_Q, 1.0),
        }
    }

    /// Valores tal como los guarda el DSP: Hz enteros, y ganancia y Q en pasos de 1/256.
    pub fn quantized(self) -> Self {
        let step = |v: f32| (v * 256.0).round() / 256.0;
        Self { kind: self.kind, freq: self.freq.round(), gain: step(self.gain), q: step(self.q) }
    }

    pub fn biquad(&self) -> Biquad {
        Biquad::design(self)
    }
}

/// Coeficientes normalizados con a0 = 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Biquad {
    pub const IDENTITY: Self = Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    /// Fórmulas del Audio EQ Cookbook de Robert Bristow-Johnson.
    /// En los shelves, `q` actúa como pendiente S, igual que en la web oficial.
    fn design(band: &Band) -> Self {
        let (sin, cos) = (TAU * f64::from(band.freq) / SAMPLE_RATE).sin_cos();
        let q = f64::from(band.q);
        let a = 10f64.powf(f64::from(band.gain) / 40.0);
        let alpha = sin / (2.0 * q);

        let shelf = |sign: f64| {
            let slope = ((a + 1.0 / a) * (1.0 / q - 1.0) + 2.0).max(0.0).sqrt();
            let k = a.sqrt() * sin * slope;
            let (up, down) = (a + 1.0, a - 1.0);
            Self::normalized(
                [a * (up - sign * down * cos + k), sign * 2.0 * a * (down - sign * up * cos), a * (up - sign * down * cos - k)],
                [up + sign * down * cos + k, sign * -2.0 * (down + sign * up * cos), up + sign * down * cos - k],
            )
        };

        match band.kind {
            FilterKind::Off => Self::IDENTITY,
            FilterKind::Peaking => {
                Self::normalized([1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a])
            }
            FilterKind::LowShelf => shelf(1.0),
            FilterKind::HighShelf => shelf(-1.0),
            FilterKind::LowPass => {
                Self::normalized([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
            }
            FilterKind::HighPass => {
                Self::normalized([(1.0 + cos) / 2.0, -1.0 - cos, (1.0 + cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
            }
        }
    }

    fn normalized(b: [f64; 3], a: [f64; 3]) -> Self {
        Self { b0: b[0] / a[0], b1: b[1] / a[0], b2: b[2] / a[0], a1: a[1] / a[0], a2: a[2] / a[0] }
    }

    pub fn gain_db(&self, freq: f64) -> f64 {
        let (s1, c1) = (TAU * freq / SAMPLE_RATE).sin_cos();
        let (s2, c2) = (2.0 * TAU * freq / SAMPLE_RATE).sin_cos();
        let power = |x0: f64, x1: f64, x2: f64| {
            let re = x0 + x1 * c1 + x2 * c2;
            let im = x1 * s1 + x2 * s2;
            re * re + im * im
        };
        10.0 * (power(self.b0, self.b1, self.b2) / power(1.0, self.a1, self.a2)).max(1e-30).log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(kind: FilterKind, freq: f32, gain: f32, q: f32) -> Band {
        Band { kind, freq, gain, q }
    }

    #[test]
    fn peaking_reaches_its_gain_at_the_center() {
        for gain in [-12.0, -3.5, 0.0, 6.0, 12.0] {
            let bq = Band::peaking(1000.0, gain, 1.4).biquad();
            assert!((bq.gain_db(1000.0) - f64::from(gain)).abs() < 1e-9);
            assert!(bq.gain_db(0.0).abs() < 1e-9);
        }
    }

    #[test]
    fn shelves_boost_only_their_side() {
        let low = band(FilterKind::LowShelf, 200.0, 6.0, 0.7).biquad();
        assert!((low.gain_db(0.0) - 6.0).abs() < 1e-6);
        assert!(low.gain_db(20_000.0).abs() < 0.01);
        let high = band(FilterKind::HighShelf, 8000.0, 6.0, 0.7).biquad();
        assert!(high.gain_db(0.0).abs() < 1e-6);
        assert!((high.gain_db(48_000.0) - 6.0).abs() < 1e-6);
    }

    #[test]
    fn passes_attenuate_the_other_side() {
        let low = band(FilterKind::LowPass, 1000.0, 0.0, 0.7).biquad();
        assert!(low.gain_db(20.0).abs() < 0.01 && low.gain_db(20_000.0) < -40.0);
        let high = band(FilterKind::HighPass, 1000.0, 0.0, 0.7).biquad();
        assert!(high.gain_db(20_000.0).abs() < 0.1 && high.gain_db(20.0) < -40.0);
    }

    #[test]
    fn clamp_repairs_invalid_numbers() {
        let b = Band::peaking(f32::NAN, 99.0, f32::INFINITY).clamped();
        assert_eq!((b.freq, b.gain, b.q), (1000.0, MAX_GAIN, 1.0));
    }
}
