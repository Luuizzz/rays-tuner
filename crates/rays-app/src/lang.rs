use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use rays_core::{BAND_COUNT, ImportError, OutOfRange};
use rays_hid::Error;
use serde::{Deserialize, Serialize};

/// Los textos están en español en el código. La traducción usa ese texto como clave.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "en")]
    English,
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set(language: Language) {
    ENGLISH.store(language == Language::English, Ordering::Relaxed);
}

/// Un texto fijo, o una plantilla con un `{}` por cada argumento.
macro_rules! t {
    ($text:literal) => { $crate::lang::get($text) };
    ($text:literal, $($arg:expr),+ $(,)?) => { $crate::lang::fill($crate::lang::get($text), &[$(&$arg as &dyn std::fmt::Display),+]) };
}
pub(crate) use t;

fn english() -> &'static HashMap<String, String> {
    static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(include_str!("../assets/en.json")).expect("traducción incluida"))
}

/// El texto en el idioma elegido. Si no tiene traducción queda en español.
pub fn get(text: &str) -> &str {
    if ENGLISH.load(Ordering::Relaxed) { english().get(text).map_or(text, String::as_str) } else { text }
}

pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::new();
    let mut args = args.iter();
    for (i, piece) in template.split("{}").enumerate() {
        if i > 0
            && let Some(arg) = args.next()
        {
            out += &arg.to_string();
        }
        out += piece;
    }
    out
}

pub fn error(e: &Error) -> String {
    match e {
        Error::Io(e) => t!("Error de USB: {}", e),
        Error::Protocol(what) => t!("Respuesta inesperada: {}", get(what)),
        Error::Rejected(band) => t!("La banda {} no cabe en el DSP", band + 1),
    }
}

pub fn out_of_range(e: &OutOfRange) -> String {
    t!("{} = {} no cabe en el DSP (rango -2 a 2)", e.coefficient, format_args!("{:.3}", e.value))
}

pub fn import_error(e: &ImportError) -> String {
    match e {
        ImportError::NoFilters => t!("El archivo no contiene filtros").to_owned(),
        ImportError::TooManyFilters(n) => {
            t!("Tiene {} filtros y los Rays admiten {}. Expórtalo con {} bandas", n, BAND_COUNT, BAND_COUNT)
        }
        ImportError::Unsupported(kind) => t!("Usa un filtro {}, y los Rays solo admiten peaking (PK)", kind),
        ImportError::BadLine(n) => t!("No entiendo la línea {}", n),
    }
}

/// Diferencias al releer los auriculares, que llegan ya redactadas con sus bytes.
pub fn check(text: &str) -> String {
    if ENGLISH.load(Ordering::Relaxed) { check_in_english(get(text)) } else { text.to_owned() }
}

fn check_in_english(text: &str) -> String {
    const WORDS: [(&str, &str); 7] = [
        ("banda ", "band "),
        ("difiere ", "differs by "),
        ("ilegible", "unreadable"),
        ("enviado", "sent"),
        ("nada leído", "nothing read"),
        ("leído", "read"),
        ("firmware desconocido", "firmware unknown"),
    ];
    WORDS.iter().fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    /// Literales que siguen a `marker` en un código, sin contar sus pruebas.
    fn literals(code: &str, marker: &str) -> Vec<String> {
        let code = code.split("#[cfg(test)]").next().unwrap();
        let starts = code.match_indices(marker).filter(|(at, _)| !code[..*at].ends_with(char::is_alphanumeric));
        let after = starts.filter_map(|(at, _)| code[at + marker.len()..].trim_start().strip_prefix('"'));
        after.map(|rest| rest.split('"').next().unwrap().replace("\\n", "\n")).collect()
    }

    #[test]
    fn every_text_has_a_translation() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut used = Vec::new();
        for entry in fs::read_dir(root.join("src")).unwrap().flatten() {
            used.extend(literals(&fs::read_to_string(entry.path()).unwrap(), "t!("));
        }
        assert!(used.len() > 150);
        for file in ["device.rs", "session.rs"] {
            let code = fs::read_to_string(root.join("../rays-hid/src").join(file)).unwrap();
            for marker in ["Some(", "Protocol(", "then_some(", "=> "] {
                used.extend(literals(&code, marker).into_iter().filter(|t| t.contains(' ') && !t.contains('{')));
            }
        }
        let same = ["FPS 1", "FPS 2"];
        let missing: Vec<_> = used.iter().filter(|t| !same.contains(&t.as_str()) && !english().contains_key(*t)).collect();
        assert!(missing.is_empty(), "{missing:#?}");
        for (from, to) in english() {
            assert_eq!(from.matches("{}").count(), to.matches("{}").count(), "{from}");
            assert!(!to.trim().is_empty());
        }
    }

    #[test]
    fn templates_and_checks() {
        assert_eq!(fill("«{}» por {}", &[&"a{}", &2]), "«a{}» por 2");
        let text = "banda 3 difiere 0.200 dB\n  enviado 00ff\n  leído   00fe";
        assert_eq!(check_in_english(text), "band 3 differs by 0.200 dB\n  sent 00ff\n  read   00fe");
        assert_eq!(check_in_english("pre-gain -5.00 dB enviado, nada leído"), "pre-gain -5.00 dB sent, nothing read");
    }
}
