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
    /// Constructs a critically damped spring (`zeta = 1.0`) that converges rapidly with zero
    /// overshoot.
    pub fn critically_damped(stiffness: f32) -> Self {
        let k = stiffness.max(1.0);
        Self {
            stiffness: k,
            damping: 2.0 * k.sqrt(),
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.005,
        }
    }

    /// Constructs a spring from stiffness and explicit damping ratio `zeta`
    /// (`< 1.0` underdamped bounce, `= 1.0` critically damped, `> 1.0` overdamped).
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

    /// Snappy critically damped preset tuned for `~180ms` slim <-> dual fluid drawer transitions.
    pub fn drawer() -> Self {
        Self {
            rest_position_eps: 0.0015,
            rest_velocity_eps: 0.01,
            ..Self::critically_damped(620.0)
        }
    }

    /// Monotonic critically damped preset (`zeta = 1.0`, `k = 1050`, `~230ms`) for floating panel
    /// <-> edge capsule geometry morphs. Guarantees zero overshoot clipping stall and crisp
    /// deceleration into the resting edge capsule or full floating frame.
    pub fn shell_morph() -> Self {
        Self {
            rest_position_eps: 0.003,
            rest_velocity_eps: 0.04,
            ..Self::critically_damped(1050.0)
        }
    }

    /// Lightly underdamped preset (`zeta ~ 0.68`) for tactile mini-capsule dock snap & hover bounce.
    pub fn capsule_bounce() -> Self {
        Self {
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.008,
            ..Self::with_damping_ratio(520.0, 0.68)
        }
    }

    /// Apple Liquid Glass `Snappy Reveal` preset (`k = 380, d = 30`, `zeta ~ 0.77`, 360–420ms).
    /// Used for main floating panel, compact panel, and settings shell reveal transitions.
    pub const fn snappy_reveal() -> Self {
        Self {
            stiffness: 380.0,
            damping: 30.0,
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.01,
        }
    }

    /// Apple Liquid Glass `Popover Bounce` preset (`k = 340, d = 24`, `zeta ~ 0.65`, 420–460ms).
    /// Used for group popovers, desktop stickers, and edge capsule expand/collapse bounces.
    pub const fn popover_bounce() -> Self {
        Self {
            stiffness: 340.0,
            damping: 24.0,
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.01,
        }
    }

    /// Apple Liquid Glass `Fluid Gentle` preset (`k = 420, d = 36`, `zeta ~ 0.88`, 300–380ms).
    /// Used for staggered list entrances and settings content island cross-slides.
    pub const fn fluid_gentle() -> Self {
        Self {
            stiffness: 420.0,
            damping: 36.0,
            rest_position_eps: 0.001,
            rest_velocity_eps: 0.01,
        }
    }

    /// Apple Liquid Glass `Liquid Pill` preset (`k = 380, d = 28`, `zeta ~ 0.72`).
    /// Tuned in logical-pixel coordinates for sliding segmented pill thumbs with elastic stretch.
    pub const fn liquid_pill() -> Self {
        Self {
            stiffness: 380.0,
            damping: 28.0,
            rest_position_eps: 0.05,
            rest_velocity_eps: 0.5,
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
    pub fn retarget(&mut self, new_target: f32) {
        self.target = new_target;
    }

    /// Returns `true` when both displacement and velocity have decayed below the rest thresholds.
    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() <= self.config.rest_position_eps
            && self.velocity.abs() <= self.config.rest_velocity_eps
    }

    /// Advances the spring analytically by `dt_secs` seconds and returns the updated position.
    ///
    /// Non-finite or negative deltas are ignored safely; large deltas are clamped to `0.1s` so
    /// thread stalls never teleport animations wildly out of phase.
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
            // Critically damped: x(t) = (x0 + (v0 + omega * x0) * t) * exp(-omega * t)
            let exp = (-omega * dt).exp();
            let b = v0 + omega * x0;
            let x = (x0 + b * dt) * exp;
            let v = (b - omega * (x0 + b * dt)) * exp;
            (x, v)
        } else if zeta < 1.0 {
            // Underdamped: damped harmonic oscillation with gentle overshoot.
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
            // Overdamped: two real negative exponential roots.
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

        // First tiny step preserves forward momentum while decelerating smoothly.
        let pos_after_tiny = spring.step(0.004);
        assert!(pos_after_tiny > pos_before);
        assert!(spring.velocity < vel_before);

        // Subsequently reverses and converges cleanly back to 0.0.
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
    fn apple_liquid_glass_presets_match_exact_physics_and_converge() {
        let snappy = SpringConfig::snappy_reveal();
        assert_eq!(snappy.stiffness, 380.0);
        assert_eq!(snappy.damping, 30.0);

        let popover = SpringConfig::popover_bounce();
        assert_eq!(popover.stiffness, 340.0);
        assert_eq!(popover.damping, 24.0);

        let gentle = SpringConfig::fluid_gentle();
        assert_eq!(gentle.stiffness, 420.0);
        assert_eq!(gentle.damping, 36.0);

        let pill = SpringConfig::liquid_pill();
        assert_eq!(pill.stiffness, 380.0);
        assert_eq!(pill.damping, 28.0);

        // Normalized [0 -> 1] presets converge cleanly within 0.8s and popover bounces more than gentle.
        let mut s_popover = SpringState::new(0.0, 1.0, popover);
        let mut s_gentle = SpringState::new(0.0, 1.0, gentle);
        let mut s_snappy = SpringState::new(0.0, 1.0, snappy);
        let (mut max_pop, mut max_gen, mut max_snap) = (0.0_f32, 0.0_f32, 0.0_f32);
        for _ in 0..100 {
            max_pop = max_pop.max(s_popover.step(1.0 / 120.0));
            max_gen = max_gen.max(s_gentle.step(1.0 / 120.0));
            max_snap = max_snap.max(s_snappy.step(1.0 / 120.0));
        }
        assert!(max_pop > max_snap && max_snap > max_gen);
        assert!(max_pop > 1.04 && max_pop < 1.15);
        assert!(s_popover.is_settled());
        assert!(s_gentle.is_settled());
        assert!(s_snappy.is_settled());

        // Pixel-coordinate liquid pill spring converges across a 200px jump within 0.8s.
        let mut s_pill = SpringState::new(0.0, 200.0, pill);
        let mut peak_vel = 0.0_f32;
        for _ in 0..100 {
            s_pill.step(1.0 / 120.0);
            peak_vel = peak_vel.max(s_pill.velocity.abs());
        }
        assert!(
            peak_vel > 500.0,
            "expected brisk initial pill velocity, got {peak_vel}"
        );
        assert!(
            s_pill.is_settled(),
            "liquid pill spring did not settle: {s_pill:?}"
        );
        assert_eq!(s_pill.position, 200.0);
    }

    #[test]
    fn shell_morph_spring_is_monotonic_and_settles_swiftly_without_clamp_stall() {
        let mut s = SpringState::new(0.0, 1.0, SpringConfig::shell_morph());
        let mut prev = 0.0_f32;
        let mut frames = 0u32;
        while !s.is_settled() && frames < 120 {
            let pos = s.step(1.0 / 120.0);
            assert!(
                pos >= prev - 1e-5,
                "shell_morph moved backwards: {pos} < {prev}"
            );
            assert!(
                pos <= 1.0 + 1e-4,
                "shell_morph must never overshoot window bounds: {pos}"
            );
            prev = pos;
            frames += 1;
        }
        assert!(s.is_settled(), "shell_morph did not settle cleanly: {s:?}");
        // Must finish swiftly (~200-270ms at 120Hz) instead of stalling for 500ms+.
        assert!(
            (18..=36).contains(&frames),
            "expected shell_morph to settle in 150-300ms (18..=36 frames @ 120Hz), got {frames}"
        );
    }
}
