use serde::{Deserialize, Serialize};

use crate::{Band, Biquad, MAX_FREQ, MIN_FREQ, OutOfRange, pack};

pub const BAND_COUNT: usize = 8;

/// Margen extra del pre-gain automático sobre el pico calculado.
const HEADROOM_DB: f64 = 0.2;

/// Mínimo pre-gain que usa la app. La web oficial llega más abajo.
pub const MIN_PRE_GAIN: f32 = -24.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub pre_gain: f32,
    pub auto_pre_gain: bool,
    pub bands: [Band; BAND_COUNT],
}

impl Profile {
    pub fn flat(name: impl Into<String>) -> Self {
        let freqs = [32.0, 80.0, 200.0, 500.0, 1250.0, 3000.0, 6500.0, 12_000.0];
        Self { name: name.into(), pre_gain: 0.0, auto_pre_gain: true, bands: freqs.map(|f| Band::peaking(f, 0.0, 1.0)) }
    }

    /// Corrige valores fuera de rango, por ejemplo en un archivo editado a mano.
    pub fn sanitized(mut self) -> Self {
        self.bands = self.bands.map(Band::clamped);
        self.pre_gain = if self.pre_gain.is_finite() { self.pre_gain.clamp(MIN_PRE_GAIN, 0.0) } else { 0.0 };
        self.name = self.name.trim().chars().take(60).collect();
        if self.name.is_empty() {
            self.name = "Sin nombre".into();
        }
        self
    }

    pub fn response_db(&self, freq: f64) -> f64 {
        self.bands.iter().map(|b| b.biquad().gain_db(freq)).sum()
    }

    /// Pico de la curva sin pre-gain, en dB. Nunca es menor que 0.
    pub fn peak_db(&self) -> f64 {
        let filters: Vec<Biquad> = self.bands.iter().map(Band::biquad).collect();
        log_frequencies(512)
            .chain(self.bands.iter().map(|b| f64::from(b.freq)))
            .map(|f| filters.iter().map(|b| b.gain_db(f)).sum())
            .fold(0.0, f64::max)
    }

    /// Pre-gain que evita saturar, hasta `MIN_PRE_GAIN`. Si no alcanza, `clipping_db` lo refleja.
    pub fn safe_pre_gain(&self) -> f32 {
        let peak = self.peak_db();
        if peak < 0.05 { 0.0 } else { (-((peak + HEADROOM_DB) * 10.0).ceil() / 10.0).max(MIN_PRE_GAIN.into()) as f32 }
    }

    pub fn effective_pre_gain(&self) -> f32 {
        if self.auto_pre_gain { self.safe_pre_gain() } else { self.pre_gain }
    }

    /// Lo que la curva sobrepasa 0 dBFS con el pre-gain actual.
    pub fn clipping_db(&self) -> f64 {
        (self.peak_db() + f64::from(self.effective_pre_gain())).max(0.0)
    }

    /// Bandas que el DSP no puede representar, con el motivo.
    pub fn rejected(&self) -> Vec<(usize, OutOfRange)> {
        let check = |(i, b): (usize, &Band)| pack(&b.quantized().biquad()).err().map(|e| (i, e));
        self.bands.iter().enumerate().filter_map(check).collect()
    }
}

/// `n` frecuencias (mínimo 2) repartidas en escala logarítmica por todo el rango audible.
pub fn log_frequencies(n: usize) -> impl Iterator<Item = f64> {
    let (lo, hi) = (f64::from(MIN_FREQ).ln(), f64::from(MAX_FREQ).ln());
    (0..n).map(move |i| (lo + (hi - lo) * i as f64 / (n - 1) as f64).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_needs_no_pre_gain() {
        let p = Profile::flat("Plano");
        assert_eq!(p.safe_pre_gain(), 0.0);
        assert!(p.rejected().is_empty());
    }

    #[test]
    fn auto_pre_gain_prevents_clipping_with_overlapping_bands() {
        let mut p = Profile::flat("x");
        p.bands[0] = Band::peaking(60.0, 5.0, 0.7);
        p.bands[1] = Band::peaking(90.0, 5.0, 0.7);
        p.bands[7] = Band::peaking(9137.0, 9.0, 10.0);
        assert!(p.peak_db() > 8.9);
        assert_eq!(p.clipping_db(), 0.0);
        p.auto_pre_gain = false;
        assert!(p.clipping_db() > 8.9);
    }

    #[test]
    fn auto_pre_gain_admits_when_it_is_not_enough() {
        let mut p = Profile::flat("x");
        p.bands[2] = Band::peaking(200.0, 12.0, 0.7);
        p.bands[3] = Band::peaking(210.0, 12.0, 0.7);
        p.bands[4] = Band::peaking(205.0, 12.0, 0.7);
        assert_eq!(p.safe_pre_gain(), MIN_PRE_GAIN);
        assert!(p.clipping_db() > 11.0);
    }

    #[test]
    fn json_round_trip() {
        let p = Profile::flat("Ñandú");
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), p);
    }

    #[test]
    fn reports_the_rejected_band() {
        let mut p = Profile::flat("x");
        p.bands[5] = Band::peaking(20_000.0, 12.0, 0.3);
        assert_eq!(p.rejected()[0].0, 5);
    }
}
