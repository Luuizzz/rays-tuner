use std::fmt;

use crate::{BAND_COUNT, Band, FilterKind, Profile};

#[derive(Debug, Clone, PartialEq)]
pub enum ImportError {
    NoFilters,
    TooManyFilters(usize),
    Unsupported(String),
    BadLine(usize),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFilters => write!(f, "El archivo no contiene filtros"),
            Self::TooManyFilters(n) => {
                write!(f, "Tiene {n} filtros y los Rays admiten {BAND_COUNT}. Expórtalo con {BAND_COUNT} bandas")
            }
            Self::Unsupported(kind) => write!(f, "Usa un filtro {kind}, y los Rays solo admiten peaking (PK)"),
            Self::BadLine(n) => write!(f, "No entiendo la línea {n}"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Lee el formato de texto de AutoEQ, Squiglink y Equalizer APO:
/// `Filter 1: ON PK Fc 105 Hz Gain -3.2 dB Q 0.70`.
/// Los filtros que no caben se rechazan: omitirlos daría otro sonido.
pub fn parse_autoeq(name: &str, text: &str) -> Result<Profile, ImportError> {
    let mut profile = Profile::flat(name);
    let mut bands = Vec::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let bad = || ImportError::BadLine(i + 1);
        let lower = line.trim().to_ascii_lowercase();
        let Some((head, body)) = lower.split_once(':') else { continue };
        let words: Vec<&str> = body.split_whitespace().collect();
        if head == "preamp" {
            profile.pre_gain = words.first().and_then(|w| number(w)).ok_or_else(bad)?;
            profile.auto_pre_gain = false;
        } else if head.starts_with("filter") {
            if words.first() != Some(&"on") {
                continue;
            }
            match words.get(1).copied() {
                Some("pk" | "peq") => {}
                Some("none") => continue,
                Some(kind) => return Err(ImportError::Unsupported(kind.to_uppercase())),
                None => return Err(bad()),
            }
            let after = |key: &str| {
                let at = words.iter().position(|w| *w == key)?;
                number(words.get(at + 1)?)
            };
            let (freq, gain, q) = (after("fc"), after("gain"), after("q"));
            let (Some(freq), Some(gain), Some(q)) = (freq, gain, q) else { return Err(bad()) };
            bands.push(Band::peaking(freq, gain, q).clamped());
        }
    }
    match bands.len() {
        0 => return Err(ImportError::NoFilters),
        n if n > BAND_COUNT => return Err(ImportError::TooManyFilters(n)),
        _ => {}
    }
    for (slot, band) in profile.bands.iter_mut().zip(&bands) {
        *slot = *band;
    }
    for slot in &mut profile.bands[bands.len()..] {
        slot.kind = FilterKind::Off;
    }
    Ok(profile.sanitized())
}

pub fn export_autoeq(profile: &Profile) -> String {
    let mut out = format!("Preamp: {:.1} dB\n", profile.effective_pre_gain());
    for (i, b) in profile.bands.iter().enumerate() {
        let state = if b.kind == FilterKind::Off { "OFF" } else { "ON" };
        let kind = match b.kind {
            FilterKind::Off | FilterKind::Peaking => "PK",
            FilterKind::LowShelf => "LSC",
            FilterKind::HighShelf => "HSC",
            FilterKind::LowPass => "LPQ",
            FilterKind::HighPass => "HPQ",
        };
        out += &format!("Filter {}: {state} {kind} Fc {:.0} Hz Gain {:.1} dB Q {:.2}\n", i + 1, b.freq, b.gain, b.q);
    }
    out
}

fn number(word: &str) -> Option<f32> {
    word.trim_end_matches("db").trim_end_matches("hz").parse().ok().filter(|v: &f32| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Preamp: -6.4 dB\r\nFilter 1: ON PK Fc 105 Hz Gain -3.2 dB Q 0.70\r\nFilter 2: OFF PK Fc 1 Hz Gain 0 dB Q 1\r\nFilter 3: ON PK Fc 8000 Hz Gain 2.5 dB Q 2\r\n";

    #[test]
    fn reads_autoeq_text() {
        let p = parse_autoeq("HD", SAMPLE).unwrap();
        assert_eq!((p.pre_gain, p.auto_pre_gain), (-6.4, false));
        assert_eq!(p.bands[0], Band::peaking(105.0, -3.2, 0.7));
        assert_eq!(p.bands[1], Band::peaking(8000.0, 2.5, 2.0));
        assert_eq!(p.bands[2].kind, FilterKind::Off);
    }

    #[test]
    fn export_can_be_read_back() {
        let p = parse_autoeq("HD", SAMPLE).unwrap();
        assert_eq!(parse_autoeq("HD", &export_autoeq(&p)).unwrap(), p);
    }

    #[test]
    fn refuses_what_would_change_the_sound() {
        let ten = "Filter 1: ON PK Fc 100 Hz Gain 1 dB Q 1\n".repeat(10);
        assert_eq!(parse_autoeq("x", &ten), Err(ImportError::TooManyFilters(10)));
        let shelf = "Filter 1: ON LSC Fc 105 Hz Gain 3 dB Q 0.7";
        assert_eq!(parse_autoeq("x", shelf), Err(ImportError::Unsupported("LSC".into())));
        assert_eq!(parse_autoeq("x", "hola"), Err(ImportError::NoFilters));
        assert_eq!(parse_autoeq("x", "Filter 1: ON PK Fc abc"), Err(ImportError::BadLine(1)));
    }
}
