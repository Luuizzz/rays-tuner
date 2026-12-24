//! Cálculo de filtros, límites del DSP y perfiles. No conoce ni el USB ni la interfaz.

mod filter;
mod fixed;
mod import;
mod profile;

pub use filter::{Band, Biquad, FilterKind, MAX_FREQ, MAX_GAIN, MAX_Q, MIN_FREQ, MIN_GAIN, MIN_Q, SAMPLE_RATE};
pub use fixed::{OutOfRange, pack, unpack};
pub use import::{ImportError, export_autoeq, parse_autoeq};
pub use profile::{BAND_COUNT, MIN_PRE_GAIN, Profile, log_frequencies};
