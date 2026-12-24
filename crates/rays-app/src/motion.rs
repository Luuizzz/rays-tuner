/// Muelle con amortiguamiento crítico: llega sin rebotar y conserva la velocidad si cambia
/// el destino a mitad de camino. Usa la solución exacta, así que es estable con cualquier `dt`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Spring {
    pub value: f32,
    velocity: f32,
}

impl Spring {
    pub fn at(value: f32) -> Self {
        Self { value, velocity: 0.0 }
    }

    /// Avanza hacia `target`. Devuelve `true` mientras siga en movimiento.
    pub fn step(&mut self, target: f32, dt: f32, stiffness: f32) -> bool {
        let offset = self.value - target;
        let c = self.velocity + stiffness * offset;
        let decay = (-stiffness * dt).exp();
        self.value = target + (offset + c * dt) * decay;
        self.velocity = (self.velocity - stiffness * c * dt) * decay;
        if (self.value - target).abs() < 5e-4 && self.velocity.abs() < 5e-3 {
            *self = Self::at(target);
            return false;
        }
        true
    }

    pub fn snap(&mut self, value: f32) {
        *self = Self::at(value);
    }
}

pub const SNAPPY: f32 = 26.0;
pub const SOFT: f32 = 14.0;

pub fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_without_overshoot_at_any_frame_rate() {
        for dt in [1.0 / 240.0, 1.0 / 60.0, 0.5] {
            let mut s = Spring::at(0.0);
            let mut frames = 0;
            while s.step(1.0, dt, SNAPPY) {
                assert!(s.value <= 1.0001);
                frames += 1;
                assert!(frames < 2000);
            }
            assert_eq!(s.value, 1.0);
        }
    }

    #[test]
    fn retargeting_keeps_the_velocity() {
        let mut s = Spring::at(0.0);
        for _ in 0..5 {
            s.step(1.0, 0.01, SNAPPY);
        }
        let before = s.value;
        s.step(0.0, 0.001, SNAPPY);
        assert!(s.value > before);
    }
}
