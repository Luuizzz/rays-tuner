use rays_core::{MAX_FREQ, MIN_FREQ};

/// Respuesta de los Rays sin ecualizar que muestra la web de Moondrop: 64 puntos de 20 Hz a 20 kHz
/// en escala logarítmica, con 0 dB en 500 Hz.
const MEASURED: [f32; 64] = [
    10.85, 10.73, 10.61, 10.44, 10.23, 9.95, 9.68, 9.35, 8.98, 8.57, 8.13, 7.65, 7.16, 6.63, 6.10, 5.55, 5.01, 4.46, 3.94, 3.41,
    2.92, 2.45, 2.02, 1.62, 1.25, 0.93, 0.65, 0.41, 0.20, 0.05, -0.03, -0.06, -0.05, 0.06, 0.32, 0.81, 1.55, 2.56, 3.58, 4.47,
    5.36, 6.37, 7.54, 8.82, 10.02, 10.92, 10.97, 10.46, 9.31, 7.59, 4.97, 2.20, -0.27, -1.55, -0.89, 3.78, 8.67, 1.37, -2.49,
    -2.25, -3.26, -5.81, -3.61, -3.70,
];

/// Une los puntos con curvas monótonas, que no inventan picos entre dos medidas.
pub fn measured_db(freq: f32) -> f32 {
    let last = MEASURED.len() - 1;
    let at = (freq / MIN_FREQ).ln() / (MAX_FREQ / MIN_FREQ).ln() * last as f32;
    let at = at.clamp(0.0, last as f32);
    let i = (at as usize).min(last - 1);
    let t = at - i as f32;
    let slope = |i: usize| {
        if i == 0 || i == last {
            return 0.0;
        }
        let (a, b) = (MEASURED[i] - MEASURED[i - 1], MEASURED[i + 1] - MEASURED[i]);
        if a * b <= 0.0 { 0.0 } else { 2.0 * a * b / (a + b) }
    };
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * MEASURED[i]
        + (t3 - 2.0 * t2 + t) * slope(i)
        + (3.0 * t2 - 2.0 * t3) * MEASURED[i + 1]
        + (t3 - t2) * slope(i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_through_every_point_without_new_peaks() {
        let freq = |at: f32| MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(at / 63.0);
        for (i, db) in MEASURED.iter().enumerate() {
            assert!((measured_db(freq(i as f32)) - db).abs() < 0.01);
        }
        for (i, pair) in MEASURED.windows(2).enumerate() {
            let (lo, hi) = (pair[0].min(pair[1]) - 0.01, pair[0].max(pair[1]) + 0.01);
            for step in 1..8 {
                assert!((lo..=hi).contains(&measured_db(freq(i as f32 + step as f32 / 8.0))));
            }
        }
        assert!(measured_db(500.0).abs() < 0.1);
    }
}
