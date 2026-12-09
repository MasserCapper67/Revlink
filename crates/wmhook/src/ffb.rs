//! From the physics engine's force feedback values to wheel effects.
//!
//! `yt::CSeq::GetReactiveParam` (in `Wg6Enma`) fills four floats each frame
//! of a race, the values the cabinet turns into motor commands:
//!
//! 0. tyre slip: small (about ±0.06), signed, flipped on mirrored courses;
//! 1. spring: 0 to about 0.53, the centring force, lower as grip goes;
//! 2. friction: about 0.5, the weight of the wheel;
//! 3. collisions: bursts up to ±0.5, signed, flipped on mirrored courses.
//!
//! Names and the overall treatment (collisions push, slip vibrates, joints in
//! the road rumble) follow Boomslangnz's FFBArcadePlugin (GPL-3.0), which
//! reads the same values; the arithmetic here is our own.

/// Strengths, each 0 to 1 (the launcher's percentages).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strengths {
    pub collisions: f32,
    pub spring: f32,
    pub friction: f32,
    pub vibration: f32,
}

impl Default for Strengths {
    fn default() -> Strengths {
        Strengths { collisions: 1.0, spring: 1.0, friction: 0.3, vibration: 1.0 }
    }
}

/// What the wheel is asked to do: `push` -1 (left) to 1 (right), the rest
/// 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Output {
    pub push: f32,
    pub spring: f32,
    pub damper: f32,
    pub vibration: f32,
}

/// Collisions in this band are joints and stripes in the road surface, not
/// hits: they rumble instead of pushing.
const JOINTS: std::ops::RangeInclusive<f32> = 0.209..=0.311;

/// The effects for one set of values; `None` is outside a race (or values
/// that stopped coming), which leaves a gentle centring spring.
pub fn effects(values: Option<[f32; 4]>, s: &Strengths) -> Output {
    let Some([slip, spring, friction, collision]) = values.map(|v| v.map(|x| if x.is_finite() { x } else { 0.0 })) else {
        // A light, damped spring keeps the wheel centred in the menus.
        return Output { spring: 0.3 * s.spring, damper: 0.15, ..Output::default() };
    };
    let mut out = Output { spring: (spring * s.spring).clamp(0.0, 1.0), damper: (friction * s.friction).clamp(0.0, 1.0), ..Output::default() };
    if JOINTS.contains(&collision.abs()) {
        out.vibration = collision.abs() * s.vibration;
    } else {
        // A hit from the right (positive) pushes the wheel to the left.
        out.push = (-collision * s.collisions).clamp(-1.0, 1.0);
    }
    out.vibration = (out.vibration + slip.abs() * s.vibration).clamp(0.0, 1.0);
    out
}

/// Centring at full lock, per unit of spring.
const SPRING_GAIN: f32 = 1.0;
/// Weight per unit of damper, for a turn of one full lock a second.
const DAMPER_GAIN: f32 = 0.3;
/// Fastest believable turn, full locks a second: anything faster is a
/// glitch in the readings, not the player.
const MAX_SPEED: f32 = 4.0;
/// How fast the vibration shakes.
const VIBRATION_HZ: f32 = 15.0;

/// The wheel's movement, followed from one position to the next.
#[derive(Debug, Default, Clone, Copy)]
pub struct Motion {
    last: Option<f32>,
    /// Full locks a second, smoothed.
    pub speed: f32,
    /// Seconds, for the vibration.
    pub clock: f32,
}

impl Motion {
    /// The wheel is at `position` (-1 to 1), `dt` seconds after last time.
    pub fn step(&mut self, position: f32, dt: f32) {
        let dt = dt.clamp(0.001, 0.1);
        if let Some(last) = self.last {
            // Smoothed: one reading's noise must not jolt the wheel.
            self.speed = (0.7 * self.speed + 0.3 * (position - last) / dt).clamp(-MAX_SPEED, MAX_SPEED);
        }
        self.last = Some(position);
        self.clock = (self.clock + dt) % 1000.0;
    }
}

/// The single force to put on the wheel, -1 (left) to 1 (right): the push,
/// a spring back to the centre, weight against turning, and the vibration.
pub fn torque(out: &Output, position: f32, motion: &Motion) -> f32 {
    let centre = -out.spring * SPRING_GAIN * position;
    let weight = -out.damper * DAMPER_GAIN * motion.speed;
    let buzz = out.vibration * (std::f32::consts::TAU * VIBRATION_HZ * motion.clock).sin();
    let total = out.push + centre + weight + buzz;
    if total.is_finite() { total.clamp(-1.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_road_is_spring_and_weight_only() {
        let out = effects(Some([0.0, 0.53, 0.496, 0.0]), &Strengths::default());
        assert_eq!(out.push, 0.0);
        assert_eq!(out.vibration, 0.0);
        assert!((out.spring - 0.53).abs() < 1e-6);
        assert!((out.damper - 0.496 * 0.3).abs() < 1e-6);
    }

    #[test]
    fn hits_push_away_and_joints_rumble() {
        let s = Strengths::default();
        assert_eq!(effects(Some([0.0, 0.5, 0.5, 0.5]), &s).push, -0.5);
        assert_eq!(effects(Some([0.0, 0.5, 0.5, -0.47]), &s).push, 0.47);
        let joint = effects(Some([0.0, 0.5, 0.5, -0.26]), &s);
        assert_eq!(joint.push, 0.0);
        assert!((joint.vibration - 0.26).abs() < 1e-6);
    }

    #[test]
    fn slip_vibrates_and_strengths_scale() {
        let out = effects(Some([-0.05, 0.4, 0.5, 0.0]), &Strengths { collisions: 0.5, spring: 0.5, friction: 0.0, vibration: 2.0 });
        assert!((out.vibration - 0.1).abs() < 1e-6);
        assert!((out.spring - 0.2).abs() < 1e-6);
        assert_eq!(out.damper, 0.0);
        assert_eq!(effects(Some([0.0, 0.0, 0.0, 0.9]), &Strengths { collisions: 2.0, ..Strengths::default() }).push, -1.0);
    }

    #[test]
    fn outside_a_race_and_bad_values_are_safe() {
        assert_eq!(effects(None, &Strengths::default()), Output { spring: 0.3, damper: 0.15, ..Output::default() });
        let out = effects(Some([f32::NAN, f32::INFINITY, 0.5, f32::NEG_INFINITY]), &Strengths::default());
        assert_eq!((out.push, out.spring, out.vibration), (0.0, 0.0, 0.0));
    }

    #[test]
    fn the_spring_pulls_back_the_same_from_both_sides() {
        let out = Output { spring: 0.5, ..Output::default() };
        let still = Motion::default();
        assert_eq!(torque(&out, 0.4, &still), -0.2);
        assert_eq!(torque(&out, -0.4, &still), 0.2);
        assert_eq!(torque(&out, 0.0, &still), 0.0);
    }

    #[test]
    fn weight_resists_turning_and_the_total_is_bounded() {
        let mut m = Motion::default();
        m.step(0.0, 0.01);
        m.step(0.01, 0.01); // turning right
        assert!(m.speed > 0.0);
        let out = Output { damper: 1.0, ..Output::default() };
        assert!(torque(&out, 0.0, &m) < 0.0);
        let hard = Output { push: 0.9, spring: 1.0, ..Output::default() };
        assert_eq!(torque(&hard, -1.0, &Motion::default()), 1.0);
        assert_eq!(torque(&Output { push: f32::NAN, ..Output::default() }, 0.0, &Motion::default()), 0.0);
    }
}
