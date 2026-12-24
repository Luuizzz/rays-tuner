use std::fmt;

use crate::Biquad;

const SCALE: f64 = (1u32 << 30) as f64;
const NAMES: [&str; 5] = ["b0", "b1", "b2", "-a1", "-a2"];

/// Un coeficiente no cabe en Q2.30, que solo cubre [-2, 2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutOfRange {
    pub coefficient: &'static str,
    pub value: f64,
}

impl fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} = {:.3} no cabe en el DSP (rango -2 a 2)", self.coefficient, self.value)
    }
}

impl std::error::Error for OutOfRange {}

/// Empaqueta en el orden del DSP: `[b0, b1, b2, -a1, -a2]`.
/// Rechaza lo que no cabe: recortarlo cambiaría el sonido sin avisar.
pub fn pack(bq: &Biquad) -> Result<[i32; 5], OutOfRange> {
    let values = [bq.b0, bq.b1, bq.b2, -bq.a1, -bq.a2];
    let mut out = [0; 5];
    for (i, value) in values.into_iter().enumerate() {
        let scaled = (value * SCALE).round();
        if !(scaled >= f64::from(i32::MIN) && scaled <= f64::from(i32::MAX)) {
            return Err(OutOfRange { coefficient: NAMES[i], value });
        }
        out[i] = scaled as i32;
    }
    Ok(out)
}

pub fn unpack(raw: [i32; 5]) -> Biquad {
    let v = raw.map(|x| f64::from(x) / SCALE);
    Biquad { b0: v[0], b1: v[1], b2: v[2], a1: -v[3], a2: -v[4] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Band, FilterKind};

    #[test]
    fn flat_band_is_exact_unity() {
        assert_eq!(pack(&Biquad::IDENTITY), Ok([1 << 30, 0, 0, 0, 0]));
    }

    #[test]
    fn round_trip_keeps_the_response() {
        let bq = Band::peaking(60.0, 5.0, 0.8).biquad();
        let back = unpack(pack(&bq).unwrap());
        for f in [20.0, 60.0, 500.0, 10_000.0] {
            assert!((bq.gain_db(f) - back.gain_db(f)).abs() < 0.01);
        }
    }

    #[test]
    fn rejects_instead_of_clamping() {
        let shelf = Band { kind: FilterKind::HighShelf, freq: 8000.0, gain: 6.0, q: 0.7 };
        assert_eq!(pack(&shelf.biquad()).unwrap_err().coefficient, "b1");
        let wide = Band::peaking(20_000.0, 12.0, 0.3);
        assert_eq!(pack(&wide.biquad()).unwrap_err().coefficient, "b0");
    }

    #[test]
    fn rejects_nan() {
        assert!(pack(&Biquad { b0: f64::NAN, ..Biquad::IDENTITY }).is_err());
    }
}
