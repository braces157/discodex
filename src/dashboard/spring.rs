//! Small motion helpers shared by the window and the HUD.

/// Analytical closed-form spring state (inspired by Detent UI's `springStep`).
///
/// Exact continuous-time integration avoids Euler instability at any frame delta,
/// settling cleanly to the target so `window.request_animation_frame()` stops at rest.
#[derive(Clone, Copy, Debug)]
pub struct SpringState {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub initialized: bool,
}

impl Default for SpringState {
    fn default() -> Self {
        Self {
            value: 0.0,
            velocity: 0.0,
            target: 0.0,
            initialized: false,
        }
    }
}

impl SpringState {
    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.velocity = 0.0;
        self.target = value;
        self.initialized = true;
    }

    pub fn set_target(&mut self, target: f32) {
        if !self.initialized {
            self.snap_to(target);
        } else {
            self.target = target;
        }
    }

    /// Advances the spring by `dt` seconds with angular frequency `omega` and damping `zeta`.
    /// Returns `true` if still animating (another frame should be requested).
    pub fn step(&mut self, dt: f32, omega: f32, zeta: f32) -> bool {
        if !self.initialized {
            return false;
        }
        let dt = dt.clamp(0.0, 0.05);
        let x0 = self.value - self.target;
        let v0 = self.velocity;
        if x0.abs() < 0.0008 && v0.abs() < 0.002 {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let (x, v) = if zeta >= 1.0 - 1e-4 {
            // Critically damped closed form
            let e = (-omega * dt).exp();
            let c1 = x0;
            let c2 = v0 + omega * x0;
            let x = (c1 + c2 * dt) * e;
            let v = (c2 - omega * (c1 + c2 * dt)) * e;
            (x, v)
        } else {
            // Underdamped closed form
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let e = (-zeta * omega * dt).exp();
            let cos_t = (wd * dt).cos();
            let sin_t = (wd * dt).sin();
            let a = x0;
            let b = (v0 + zeta * omega * x0) / wd;
            let x = e * (a * cos_t + b * sin_t);
            let v =
                e * ((-zeta * omega * a + wd * b) * cos_t - (wd * a + zeta * omega * b) * sin_t);
            (x, v)
        };

        self.value = self.target + x;
        self.velocity = v;
        if x.abs() < 0.0008 && v.abs() < 0.002 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// Smooth `easeOutQuart` curve.
#[inline]
pub fn ease_out_quart(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv * inv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_cleanly_to_target() {
        let mut s = SpringState::default();
        s.snap_to(0.0);
        s.set_target(100.0);
        let mut running = true;
        for _ in 0..120 {
            running = s.step(1.0 / 60.0, 22.0, 0.96);
            if !running {
                break;
            }
        }
        assert!(!running);
        assert!((s.value - 100.0).abs() < 1e-3);
    }
}
