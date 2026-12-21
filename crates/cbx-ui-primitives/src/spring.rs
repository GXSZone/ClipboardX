//! Second-order spring physics integrator for fluid drawer reversals and tactile capsule bounces.
//!
//! Uses exact analytical integration of the damped harmonic oscillator
//! `x'' + 2 * zeta * omega * x' + omega^2 * (x - target) = 0`, guaranteeing unconditional numerical
//! stability across arbitrary frame deltas (including VSync hiccups) with zero energy drift and
//! exact velocity inheritance on mid-flight target reversals.

/// Tuning parameters for a second-order physical spring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    /// Spring stiffness `k` (equals `omega_0^2` for unit mass `m = 1`).
    pub stiffness: f32,
    /// Viscous damping coefficient `c` (equals `2 * zeta * sqrt(k)`).
    pub damping: f32,
    /// Position tolerance considered settled at target.
    pub rest_position_eps: f32,
    /// Velocity tolerance (units/sec) considered settled at target.
    pub rest_velocity_eps: f32,
}

impl SpringConfig {
    /// Stiffness used when a caller supplies a non-finite value, matching the drawer preset.
    const DEFAULT_STIFFNESS: f32 = 620.0;

    /// Returns `value` when finite, otherwise `fallback`.
    fn finite_or(value: f32, fallback: f32) -> f32 {
        if value.is_finite() { value } else { fallback }
    }

    /// Constructs a critically damped spring (`zeta = 1.0`) that converges rapidly with zero
    /// overshoot. Non-finite stiffness falls back to the drawer stiffness.
    pub fn critically_damped(stiffness: f32) -> Self {
        let k = Self::finite_or(stiffness, Self::DEFAULT_STIFFNESS).max(1.0);
        Self {
            stiffness: k,
            damping: 2.0 * k.sqrt(),
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.005,
        }
    }

    /// Constructs a spring from stiffness and explicit damping ratio `zeta`
    /// (`< 1.0` underdamped bounce, `= 1.0` critically damped, `> 1.0` overdamped). Non-finite
    /// inputs fall back to finite defaults so the integrator can never produce `NaN`.
    pub fn with_damping_ratio(stiffness: f32, damping_ratio: f32) -> Self {
        let k = Self::finite_or(stiffness, Self::DEFAULT_STIFFNESS).max(1.0);
        let zeta = Self::finite_or(damping_ratio, 1.0).max(0.05);
        Self {
            stiffness: k,
            damping: 2.0 * zeta * k.sqrt(),
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.005,
        }
    }

    /// Snappy critically damped preset tuned for `~180ms` slim <-> dual fluid drawer transitions.
    pub fn drawer() -> Self {
        Self {
            rest_position_eps: 0.0015,
            rest_velocity_eps: 0.01,
            ..Self::critically_damped(620.0)
        }
    }

    /// Lightly underdamped preset (`zeta ~ 0.68`) for tactile mini-capsule dock snap and hover bounce.
    pub fn capsule_bounce() -> Self {
        Self {
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.008,
            ..Self::with_damping_ratio(520.0, 0.68)
        }
    }
}

/// Real-time 1D second-order spring state supporting seamless velocity-preserving retargeting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState {
    pub position: f32,
    pub velocity: f32,
    pub target: f32,
    pub config: SpringConfig,
}

impl SpringState {
    /// Creates a spring at rest at `initial`, aiming toward `target`.
    pub const fn new(initial: f32, target: f32, config: SpringConfig) -> Self {
        Self {
            position: initial,
            velocity: 0.0,
            target,
            config,
        }
    }

    /// Creates a spring with an explicit initial velocity (units/sec), useful for impulse bounces
    /// or inheriting momentum when reversing an in-flight animation.
    pub const fn with_velocity(
        initial: f32,
        target: f32,
        velocity: f32,
        config: SpringConfig,
    ) -> Self {
        Self {
            position: initial,
            velocity,
            target,
            config,
        }
    }

    /// Updates the target while preserving current `position` and `velocity` so mid-flight
    /// reversals decelerate smoothly into the opposite direction without discontinuity.
    /// A non-finite target is ignored so it cannot poison the integrator.
    pub fn retarget(&mut self, new_target: f32) {
        if new_target.is_finite() {
            self.target = new_target;
        }
    }

    /// Returns `true` when both displacement and velocity have decayed below the rest thresholds.
    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() <= self.config.rest_position_eps
            && self.velocity.abs() <= self.config.rest_velocity_eps
    }

    /// Homes any non-finite state so a `NaN` position, velocity, or target can never keep the
    /// spring from converging: a bad target collapses onto the current position, a bad position
    /// jumps to the target at rest, and a bad velocity is zeroed.
    fn home_non_finite_state(&mut self) {
        if !self.target.is_finite() {
            self.target = if self.position.is_finite() {
                self.position
            } else {
                0.0
            };
        }
        if !self.position.is_finite() {
            self.position = self.target;
            self.velocity = 0.0;
        }
        if !self.velocity.is_finite() {
            self.velocity = 0.0;
        }
    }

    /// Advances the spring analytically by `dt_secs` seconds and returns the updated position.
    ///
    /// Non-finite or negative deltas are ignored safely; large deltas are clamped to `0.1s` so
    /// thread stalls never teleport animations wildly out of phase.
    pub fn step(&mut self, dt_secs: f32) -> f32 {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return self.position;
        }
        self.home_non_finite_state();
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
            let x = c1 * e1 + c2 * e2;
            let v = c1 * r1 * e1 + c2 * r2 * e2;
            (x, v)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critically_damped_spring_converges_monotonically_without_overshoot() {
        let mut spring = SpringState::new(0.0, 1.0, SpringConfig::drawer());
        let mut prev = 0.0_f32;
        for _ in 0..40 {
            let pos = spring.step(1.0 / 60.0);
            assert!(
                pos >= prev - 1e-5,
                "critically damped spring moved backwards: {pos} < {prev}"
            );
            assert!(
                pos <= 1.0 + 1e-4,
                "critically damped spring overshot target: {pos}"
            );
            prev = pos;
        }
        assert!(spring.is_settled(), "spring did not settle: {spring:?}");
        assert_eq!(spring.position, 1.0);
        assert_eq!(spring.velocity, 0.0);
    }

    #[test]
    fn underdamped_capsule_spring_overshoots_gently_and_settles() {
        let mut spring = SpringState::with_velocity(1.0, 1.0, -2.4, SpringConfig::capsule_bounce());
        let mut min_val = 1.0_f32;
        let mut max_val = 1.0_f32;
        for _ in 0..80 {
            let pos = spring.step(1.0 / 120.0);
            min_val = min_val.min(pos);
            max_val = max_val.max(pos);
        }
        assert!(
            min_val < 0.96,
            "impulse should dip below 1.0 cleanly, got {min_val}"
        );
        assert!(
            max_val > 1.001 && max_val < 1.08,
            "lightly underdamped rebound should overshoot subtly, got {max_val}"
        );
        assert!(spring.is_settled(), "capsule spring should settle cleanly");
        assert_eq!(spring.position, 1.0);
    }

    #[test]
    fn mid_flight_retarget_inherits_velocity_without_position_jump() {
        let mut spring = SpringState::new(0.0, 1.0, SpringConfig::drawer());
        for _ in 0..4 {
            spring.step(1.0 / 60.0);
        }
        let pos_before = spring.position;
        let vel_before = spring.velocity;
        assert!(pos_before > 0.1 && pos_before < 0.9);
        assert!(vel_before > 0.5);

        spring.retarget(0.0);
        assert_eq!(spring.position, pos_before);
        assert_eq!(spring.velocity, vel_before);

        let pos_after_tiny = spring.step(0.004);
        assert!(pos_after_tiny > pos_before);
        assert!(spring.velocity < vel_before);

        for _ in 0..60 {
            spring.step(1.0 / 60.0);
        }
        assert!(spring.is_settled());
        assert_eq!(spring.position, 0.0);
    }

    #[test]
    fn handles_zero_negative_and_large_dt_safely() {
        let mut spring = SpringState::new(0.0, 1.0, SpringConfig::with_damping_ratio(400.0, 1.4));
        assert_eq!(spring.step(0.0), 0.0);
        assert_eq!(spring.step(-0.5), 0.0);
        assert_eq!(spring.step(f32::NAN), 0.0);

        let after_stall = spring.step(5.0);
        assert!(after_stall.is_finite());
        assert!(after_stall > 0.0 && after_stall <= 1.0);
    }

    #[test]
    fn counterexample_non_finite_config_inputs_fall_back_to_finite_converging_springs() {
        for config in [
            SpringConfig::critically_damped(f32::INFINITY),
            SpringConfig::critically_damped(f32::NEG_INFINITY),
            SpringConfig::critically_damped(f32::NAN),
            SpringConfig::with_damping_ratio(f32::INFINITY, f32::NAN),
            SpringConfig::with_damping_ratio(f32::NAN, f32::INFINITY),
        ] {
            assert!(config.stiffness.is_finite(), "stiffness must be finite");
            assert!(config.damping.is_finite(), "damping must be finite");
            let mut spring = SpringState::new(0.0, 1.0, config);
            for _ in 0..180 {
                let pos = spring.step(1.0 / 60.0);
                assert!(pos.is_finite(), "spring position must stay finite: {pos}");
            }
            assert!(
                spring.is_settled(),
                "spring with non-finite config input must still converge: {spring:?}"
            );
            assert_eq!(spring.position, 1.0);
        }
    }

    #[test]
    fn counterexample_non_finite_state_inputs_are_homed_instead_of_poisoning_the_spring() {
        let config = SpringConfig::drawer();

        // A non-finite retarget is ignored and the spring keeps converging to its real target.
        let mut ignored = SpringState::new(0.0, 1.0, config);
        ignored.retarget(f32::NAN);
        assert_eq!(ignored.target, 1.0);

        // A non-finite velocity is zeroed before integrating, so the first step stays finite and
        // moves toward the target from rest.
        let mut bad_velocity = SpringState::with_velocity(0.0, 1.0, f32::NAN, config);
        let pos = bad_velocity.step(1.0 / 60.0);
        assert!(pos.is_finite() && bad_velocity.velocity.is_finite());
        assert!(pos > 0.0 && pos < 1.0);

        // A non-finite position snaps to the target at rest instead of propagating NaN.
        let mut bad_position = SpringState::new(f32::NAN, 1.0, config);
        let pos = bad_position.step(1.0 / 60.0);
        assert!(pos.is_finite());
        assert!(bad_position.is_settled());
        assert_eq!(bad_position.position, 1.0);

        // A non-finite target collapses onto the current position and settles there.
        let mut bad_target = SpringState::new(0.25, f32::NAN, config);
        let pos = bad_target.step(1.0 / 60.0);
        assert!(pos.is_finite());
        assert_eq!(bad_target.target, 0.25);
        assert!(bad_target.is_settled());
    }
}
