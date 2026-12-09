#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringConfig {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
    pub rest_displacement: f64,
    pub rest_velocity: f64,
}

impl Default for SpringConfig {
    fn default() -> Self {
        Self::SNAPPY
    }
}

impl SpringConfig {
    pub const SNAPPY: Self = Self {
        stiffness: 380.0,
        damping: 32.0,
        mass: 1.0,
        rest_displacement: 0.001,
        rest_velocity: 0.001,
    };

    pub const GENTLE: Self = Self {
        stiffness: 170.0,
        damping: 26.0,
        mass: 1.0,
        rest_displacement: 0.001,
        rest_velocity: 0.001,
    };

    pub const BOUNCY: Self = Self {
        stiffness: 300.0,
        damping: 18.0,
        mass: 1.0,
        rest_displacement: 0.001,
        rest_velocity: 0.001,
    };

    pub const fn new(stiffness: f64, damping: f64, mass: f64) -> Self {
        Self {
            stiffness,
            damping,
            mass,
            rest_displacement: 0.001,
            rest_velocity: 0.001,
        }
    }

    pub fn sanitized(self) -> Self {
        let stiffness = if self.stiffness.is_finite() && self.stiffness > 1e-6 {
            self.stiffness
        } else {
            170.0
        };
        let damping = if self.damping.is_finite() && self.damping >= 0.0 {
            self.damping
        } else {
            26.0
        };
        let mass = if self.mass.is_finite() && self.mass > 1e-6 {
            self.mass
        } else {
            1.0
        };
        let rest_displacement =
            if self.rest_displacement.is_finite() && self.rest_displacement > 1e-9 {
                self.rest_displacement
            } else {
                0.001
            };
        let rest_velocity = if self.rest_velocity.is_finite() && self.rest_velocity > 1e-9 {
            self.rest_velocity
        } else {
            0.001
        };
        Self {
            stiffness,
            damping,
            mass,
            rest_displacement,
            rest_velocity,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringSample {
    pub value: f64,
    pub velocity: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SpringRegime {
    Underdamped {
        decay: f64,
        omega_d: f64,
        c1: f64,
        c2: f64,
    },
    CriticallyDamped {
        omega0: f64,
        c1: f64,
        c2: f64,
    },
    Overdamped {
        r1: f64,
        r2: f64,
        c1: f64,
        c2: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticSpring {
    config: SpringConfig,
    target: f64,
    regime: SpringRegime,
    settled_duration: f64,
}

impl AnalyticSpring {
    pub fn new(config: SpringConfig, from: f64, to: f64, initial_velocity: f64) -> Self {
        let config = config.sanitized();
        let x0 = if from.is_finite() { from } else { 0.0 } - if to.is_finite() { to } else { 0.0 };
        let v0 = if initial_velocity.is_finite() {
            initial_velocity
        } else {
            0.0
        };
        let target = if to.is_finite() { to } else { 0.0 };
        let omega0 = (config.stiffness / config.mass).sqrt();
        let zeta = config.damping / (2.0 * (config.stiffness * config.mass).sqrt());

        let regime = if (zeta - 1.0).abs() < 1e-6 {
            let c1 = x0;
            let c2 = v0 + omega0 * x0;
            SpringRegime::CriticallyDamped { omega0, c1, c2 }
        } else if zeta < 1.0 {
            let decay = zeta * omega0;
            let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
            let c1 = x0;
            let c2 = (v0 + decay * x0) / omega_d;
            SpringRegime::Underdamped {
                decay,
                omega_d,
                c1,
                c2,
            }
        } else {
            let root = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega0 * (zeta + root);
            let r2 = (omega0 * omega0) / r1;
            let denom = r1 - r2;
            let c1 = (v0 - r2 * x0) / denom;
            let c2 = (r1 * x0 - v0) / denom;
            SpringRegime::Overdamped { r1, r2, c1, c2 }
        };

        let mut spring = Self {
            config,
            target,
            regime,
            settled_duration: 0.0,
        };
        spring.settled_duration = spring.compute_settle_duration();
        spring
    }

    pub fn sample(&self, time_s: f64) -> SpringSample {
        if !time_s.is_finite() || time_s <= 0.0 {
            return self.sample_raw(0.0);
        }
        if time_s >= self.settled_duration {
            return SpringSample {
                value: self.target,
                velocity: 0.0,
            };
        }
        self.sample_raw(time_s)
    }

    pub fn sample_raw(&self, time_s: f64) -> SpringSample {
        let t = time_s.max(0.0);
        let (disp, vel) = match self.regime {
            SpringRegime::Underdamped {
                decay,
                omega_d,
                c1,
                c2,
            } => {
                let env = (-decay * t).exp();
                let (sin_wt, cos_wt) = (omega_d * t).sin_cos();
                let x = env * (c1 * cos_wt + c2 * sin_wt);
                let v = env
                    * ((omega_d * c2 - decay * c1) * cos_wt - (omega_d * c1 + decay * c2) * sin_wt);
                (x, v)
            }
            SpringRegime::CriticallyDamped { omega0, c1, c2 } => {
                let env = (-omega0 * t).exp();
                let x = env * (c1 + c2 * t);
                let v = env * (c2 - omega0 * (c1 + c2 * t));
                (x, v)
            }
            SpringRegime::Overdamped { r1, r2, c1, c2 } => {
                let e1 = (r1 * t).exp();
                let e2 = (r2 * t).exp();
                let x = c1 * e1 + c2 * e2;
                let v = c1 * r1 * e1 + c2 * r2 * e2;
                (x, v)
            }
        };
        SpringSample {
            value: self.target + disp,
            velocity: vel,
        }
    }

    pub fn settle_duration(&self) -> f64 {
        self.settled_duration
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    fn is_within_rest(&self, sample: SpringSample) -> bool {
        (sample.value - self.target).abs() <= self.config.rest_displacement
            && sample.velocity.abs() <= self.config.rest_velocity
    }

    fn compute_settle_duration(&self) -> f64 {
        if self.is_within_rest(self.sample_raw(0.0)) {
            return 0.0;
        }
        let max_time = 30.0;
        let step = 1.0 / 240.0;
        let confirm_window = match self.regime {
            SpringRegime::Underdamped { omega_d, .. } if omega_d > 1e-6 => {
                (std::f64::consts::PI / omega_d).clamp(0.05, 0.5)
            }
            _ => 0.05,
        };
        let mut t = step;
        while t <= max_time {
            if self.is_within_rest(self.sample_raw(t)) {
                let probe1 = self.sample_raw(t + confirm_window * 0.5);
                let probe2 = self.sample_raw(t + confirm_window);
                if self.is_within_rest(probe1) && self.is_within_rest(probe2) {
                    return t;
                }
            }
            t += step;
        }
        max_time
    }
}
