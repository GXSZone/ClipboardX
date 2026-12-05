//! Analytical second-order spring physics integrator for fluid drawer transitions,
//! elastic pill indicators, and toggle switch motion.

use std::collections::HashMap;
use std::time::Instant;

/// Tuning parameters for a second-order physical spring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    pub stiffness: f32,
    pub damping: f32,
    pub rest_position_eps: f32,
    pub rest_velocity_eps: f32,
}

impl SpringConfig {
    /// Critically damped spring (`zeta = 1.0`) converging rapidly with zero overshoot.
    pub fn critically_damped(stiffness: f32) -> Self {
        let k = stiffness.max(1.0);
        Self {
            stiffness: k,
            damping: 2.0 * k.sqrt(),
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.005,
        }
    }

    /// Spring configured with explicit damping ratio `zeta`.
    pub fn with_damping_ratio(stiffness: f32, damping_ratio: f32) -> Self {
        let k = stiffness.max(1.0);
        let zeta = damping_ratio.max(0.05);
        Self {
            stiffness: k,
            damping: 2.0 * zeta * k.sqrt(),
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.005,
        }
    }

    /// Tuned for slim <-> dual drawer transitions.
    pub fn drawer() -> Self {
        Self {
            rest_position_eps: 0.0015,
            rest_velocity_eps: 0.01,
            ..Self::critically_damped(620.0)
        }
    }

    /// Tuned for panel <-> edge capsule morphing without overshoot clipping.
    pub fn shell_morph() -> Self {
        Self {
            rest_position_eps: 0.003,
            rest_velocity_eps: 0.04,
            ..Self::critically_damped(1050.0)
        }
    }

    /// Tuned for tactile segmented pill indicator sliding.
    pub const fn liquid_pill() -> Self {
        Self {
            stiffness: 380.0,
            damping: 28.0,
            rest_position_eps: 0.05,
            rest_velocity_eps: 0.5,
        }
    }

    /// Tuned for toggle knob slides.
    pub const fn toggle_switch() -> Self {
        Self {
            stiffness: 460.0,
            damping: 29.0,
            rest_position_eps: 0.002,
            rest_velocity_eps: 0.01,
        }
    }
}

/// Real-time 1D second-order spring state supporting velocity-preserving retargeting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState {
    pub position: f32,
    pub velocity: f32,
    pub target: f32,
    pub config: SpringConfig,
}

impl SpringState {
    pub const fn new(initial: f32, target: f32, config: SpringConfig) -> Self {
        Self {
            position: initial,
            velocity: 0.0,
            target,
            config,
        }
    }

    pub fn retarget(&mut self, new_target: f32) {
        self.target = new_target;
    }

    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() <= self.config.rest_position_eps
            && self.velocity.abs() <= self.config.rest_velocity_eps
    }

    /// Analytically advances the damped oscillator by `dt_secs` with unconditional stability.
    pub fn step(&mut self, dt_secs: f32) -> f32 {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return self.position;
        }
        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
            return self.position;
        }

        let dt = dt_secs.min(0.1);
        let k = self.config.stiffness.max(1.0);
        let c = self.config.damping.max(0.0);
        let omega = k.sqrt();
        let zeta = c / (2.0 * omega);

        let x0 = self.position - self.target;
        let v0 = self.velocity;

        let (x_next, v_next) = if (zeta - 1.0).abs() <= 1e-4 {
            let exp = (-omega * dt).exp();
            let b = v0 + omega * x0;
            let x = (x0 + b * dt) * exp;
            let v = (b - omega * (x0 + b * dt)) * exp;
            (x, v)
        } else if zeta < 1.0 {
            let omega_d = omega * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega * dt).exp();
            let cos = (omega_d * dt).cos();
            let sin = (omega_d * dt).sin();
            let a = x0;
            let b = (v0 + zeta * omega * x0) / omega_d;
            let x = decay * (a * cos + b * sin);
            let v = decay
                * ((-zeta * omega * a + omega_d * b) * cos
                    + (-zeta * omega * b - omega_d * a) * sin);
            (x, v)
        } else {
            let root = omega * (zeta * zeta - 1.0).sqrt();
            let r1 = -omega * zeta + root;
            let r2 = -omega * zeta - root;
            let denom = r1 - r2;
            let c1 = (v0 - r2 * x0) / denom;
            let c2 = x0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        };

        self.position = self.target + x_next;
        self.velocity = v_next;
        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
        }
        self.position
    }
}

/// Per-toggle animation snapshot consumed by toggle switch renderers.
#[derive(Clone, Copy, Debug)]
pub struct ToggleMotion {
    pub progress: f32,
    pub velocity: f32,
}

impl ToggleMotion {
    pub const fn settled(enabled: bool) -> Self {
        Self {
            progress: if enabled { 1.0 } else { 0.0 },
            velocity: 0.0,
        }
    }
}

/// Active spring bank for settings toggle switches with zero idle memory or CPU overhead.
#[derive(Default)]
pub struct ToggleSpringBank {
    active: HashMap<&'static str, SpringState>,
    last_tick: Option<Instant>,
}

impl ToggleSpringBank {
    pub fn trigger(&mut self, id: &'static str, new_enabled: bool, smooth_animation: bool) {
        if !smooth_animation {
            self.active.remove(id);
            if self.active.is_empty() {
                self.last_tick = None;
            }
            return;
        }
        let target = if new_enabled { 1.0 } else { 0.0 };
        let initial = if new_enabled { 0.0 } else { 1.0 };
        let entry = self
            .active
            .entry(id)
            .or_insert_with(|| SpringState::new(initial, target, SpringConfig::toggle_switch()));
        entry.retarget(target);
        if self.last_tick.is_none() {
            self.last_tick = Some(Instant::now());
        }
    }

    pub fn motion_for(&self, id: &'static str, enabled: bool) -> ToggleMotion {
        match self.active.get(id) {
            Some(spring) => ToggleMotion {
                progress: spring.position.clamp(0.0, 1.0),
                velocity: spring.velocity,
            },
            None => ToggleMotion::settled(enabled),
        }
    }

    pub fn is_animating(&self) -> bool {
        !self.active.is_empty()
    }

    pub fn tick_now(&mut self) -> bool {
        if self.active.is_empty() {
            self.last_tick = None;
            return false;
        }
        let now = Instant::now();
        let dt = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(1.0 / 240.0, 0.05);
        self.last_tick = Some(now);
        self.active.retain(|_, spring| {
            spring.step(dt);
            !spring.is_settled()
        });
        if self.active.is_empty() {
            self.last_tick = None;
            false
        } else {
            true
        }
    }
}

/// Evaluates `cubic-bezier(0.22, 1.0, 0.36, 1.0)` easing used for smooth panel/theme transitions.
pub fn ease_out_expo_cubic(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let mut u = t;
    for _ in 0..6 {
        let one_m = 1.0 - u;
        let bx = 3.0 * one_m * one_m * u * 0.22 + 3.0 * one_m * u * u * 0.36 + u * u * u;
        let dbx = 3.0 * one_m * one_m * 0.22
            + 6.0 * one_m * u * (0.36 - 0.22)
            + 3.0 * u * u * (1.0 - 0.36);
        if dbx.abs() < 1e-6 {
            break;
        }
        u = (u - (bx - t) / dbx).clamp(0.0, 1.0);
    }
    let one_m = 1.0 - u;
    (1.0 - one_m * one_m * one_m).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critically_damped_spring_converges_cleanly() {
        let mut spring = SpringState::new(0.0, 1.0, SpringConfig::drawer());
        for _ in 0..60 {
            spring.step(1.0 / 120.0);
        }
        assert!(spring.is_settled());
        assert_eq!(spring.position, 1.0);
    }
}
