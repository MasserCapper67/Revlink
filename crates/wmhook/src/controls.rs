//! Turning a game pad or the keyboard into what the cabinet's I/O board
//! reports: three analog channels (wheel, accelerator, brake) and a few
//! switches.
//!
//! The mapping is plain arithmetic on a [`Sample`], so it is tested here
//! without a pad; `hook.rs` reads the devices and calls into this.

use crate::jvs::Inputs;

/// Wheel centre as the I/O board reports it.
pub const CENTRE: u16 = 0x8000;

/// One reading of the controls.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
    /// -1 (full left) to 1 (full right).
    pub steer: f32,
    /// 0 to 1.
    pub accel: f32,
    /// 0 to 1.
    pub brake: f32,
    /// Test switch (opens the cabinet's service screens).
    pub test: bool,
    /// The in-game rival-intrusion switch (the 乱入 welcome/refuse toggle).
    pub intrusion: bool,
    /// The view-change button.
    pub view: bool,
    /// The H-pattern shifter: 0 is neutral, 1 to 6 the gears.
    pub gear: u8,
}

/// A sequential shifter on two buttons: each press moves one gear.
#[derive(Debug, Default)]
pub struct Shifter {
    gear: u8,
    was_down: bool,
    was_up: bool,
}

impl Shifter {
    pub const TOP: u8 = 6;

    /// Feeds the buttons' current state; a gear changes on the press, not
    /// while the button is held. Returns the gear now selected.
    pub fn step(&mut self, down: bool, up: bool) -> u8 {
        if up && !self.was_up {
            self.gear = (self.gear + 1).min(Self::TOP);
        }
        if down && !self.was_down {
            self.gear = self.gear.saturating_sub(1);
        }
        self.was_down = down;
        self.was_up = up;
        self.gear
    }
}

/// A stick position (XInput units) as steering: nothing inside the dead
/// zone, then a straight line out to full lock.
pub fn stick(x: i16, dead_zone: i16) -> f32 {
    let x = i32::from(x);
    let dead = i32::from(dead_zone);
    if x.abs() <= dead {
        return 0.0;
    }
    let span = (32767 - dead) as f32;
    ((x.abs() - dead) as f32 / span).min(1.0).copysign(x as f32)
}

/// A game pad reading: left stick for the wheel, triggers for the pedals.
pub fn pad_sample(stick_x: i16, left_trigger: u8, right_trigger: u8, test: bool) -> Sample {
    Sample { steer: stick(stick_x, 7849), accel: f32::from(right_trigger) / 255.0, brake: f32::from(left_trigger) / 255.0, test, intrusion: false, view: false, gear: 0 }
}

/// Virtual-key codes of the keyboard controls (`REVLINK_KEYMAP`, the same
/// `name=code,…` list the other games use).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keys {
    pub accel: u8,
    pub brake: u8,
    pub steer_left: u8,
    pub steer_right: u8,
    pub test: u8,
    pub intrusion: u8,
    pub view: u8,
    pub shift_down: u8,
    pub shift_up: u8,
}

impl Default for Keys {
    fn default() -> Keys {
        // W / S pedals, A / D wheel, F1 test.
        Keys { accel: b'W', brake: b'S', steer_left: b'A', steer_right: b'D', test: 0x70, intrusion: b'I', view: b'O', shift_down: b'Q', shift_up: b'E' }
    }
}

impl Keys {
    pub fn parse(text: &str) -> Keys {
        let mut keys = Keys::default();
        for entry in text.split(',') {
            let Some((name, code)) = entry.split_once('=') else { continue };
            let Ok(code) = code.trim().parse::<u8>() else { continue };
            match name.trim() {
                "accel" => keys.accel = code,
                "brake" => keys.brake = code,
                "steer_left" => keys.steer_left = code,
                "steer_right" => keys.steer_right = code,
                "test" => keys.test = code,
                "intrusion" => keys.intrusion = code,
                // The launcher's "Back" key changes the view in the car.
                "back" | "view" => keys.view = code,
                "shift_down" => keys.shift_down = code,
                "shift_up" => keys.shift_up = code,
                _ => {}
            }
        }
        keys
    }
}

/// Keys as a wheel: the wheel eases towards full lock while a steering key
/// is held and back to centre when none is, so a tap is a small correction
/// instead of a jump to full lock. `previous` is the steering a moment ago,
/// `dt` the time since in seconds.
pub fn keyboard_sample(down: impl Fn(u8) -> bool, keys: &Keys, previous: f32, dt: f32) -> Sample {
    let target = match (down(keys.steer_left), down(keys.steer_right)) {
        (true, false) => -1.0,
        (false, true) => 1.0,
        _ => 0.0,
    };
    // Full lock in a third of a second; back to centre a little faster.
    let rate = if target == 0.0 { 4.0 } else { 3.0 } * dt;
    let steer = if (target - previous).abs() <= rate { target } else { previous + rate.copysign(target - previous) };
    Sample { steer, accel: f32::from(u8::from(down(keys.accel))), brake: f32::from(u8::from(down(keys.brake))), test: down(keys.test), intrusion: down(keys.intrusion), view: down(keys.view), gear: 0 }
}

/// The shifter switches for a gear (0 = neutral, 1 to 6), as read off the
/// cabinet's own switch-test screen: 1 = 0xA0, 2 = 0x60, 3 = 0x80, 4 = 0x40,
/// 5 = 0x90, 6 = 0x50.
pub fn gear_bits(gear: u8) -> u8 {
    match gear {
        1 => 0xA0,
        2 => 0x60,
        3 => 0x80,
        4 => 0x40,
        5 => 0x90,
        6 => 0x50,
        _ => 0,
    }
}

/// The I/O board's report for a reading.
pub fn to_inputs(sample: Sample, base: Inputs) -> Inputs {
    let wheel = (f32::from(CENTRE) + sample.steer.clamp(-1.0, 1.0) * 32767.0).round() as u16;
    let pedal = |value: f32| (value.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let mut inputs = base;
    inputs.analog[0] = wheel;
    inputs.analog[1] = pedal(sample.accel);
    inputs.analog[2] = pedal(sample.brake);
    // The system byte's top bit is the test switch.
    inputs.switches[1] = if sample.intrusion { base.switches[1] | 1 } else { base.switches[1] & !1 };
    inputs.switches[1] = if sample.view { inputs.switches[1] | 2 } else { inputs.switches[1] & !2 };
    // The shifter's four gate switches (high half of the byte) in the
    // combinations the cabinet's switch test shows for each gear.
    inputs.switches[1] = (inputs.switches[1] & 0x0F) | gear_bits(sample.gear);
    inputs.system = if sample.test { base.system | 0x80 } else { base.system & !0x80 };
    inputs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stick_has_a_dead_zone_and_a_straight_line() {
        assert_eq!(stick(0, 7849), 0.0);
        assert_eq!(stick(7849, 7849), 0.0);
        assert_eq!(stick(-5000, 7849), 0.0);
        assert_eq!(stick(32767, 7849), 1.0);
        assert_eq!(stick(-32768, 7849), -1.0);
        let half = stick(7849 + (32767 - 7849) / 2, 7849);
        assert!((half - 0.5).abs() < 0.001);
    }

    #[test]
    fn pad_reading_fills_the_three_channels() {
        let inputs = to_inputs(pad_sample(0, 0, 255, false), Inputs::default());
        assert_eq!(inputs.analog[..3], [0x8000, 0xFFFF, 0]);
        let inputs = to_inputs(pad_sample(-32768, 255, 0, false), Inputs::default());
        // Full left is the bottom of the range, as the menus expect.
        assert_eq!(inputs.analog[..3], [0x0001, 0, 0xFFFF]);
        let right = to_inputs(pad_sample(32767, 0, 0, false), Inputs::default());
        assert_eq!(right.analog[0], 0xFFFF);
    }

    #[test]
    fn the_test_switch_is_the_top_bit_of_the_system_byte_only() {
        let base = Inputs { system: 0x01, ..Inputs::default() };
        assert_eq!(to_inputs(Sample { test: true, ..Default::default() }, base).system, 0x81);
        // The intrusion key is bit 0 of player 1's second switch byte (the 乱入 toggle).
        assert_eq!(to_inputs(Sample { intrusion: true, ..Default::default() }, base).switches[1] & 1, 1);
        assert_eq!(to_inputs(Sample::default(), base).switches[1] & 1, 0);
        assert_eq!(Keys::parse("intrusion=79").intrusion, 79);
        assert_eq!(Keys::default().intrusion, b'I');
        assert_eq!(to_inputs(Sample::default(), Inputs { system: 0x81, ..base }).system, 0x01);
    }

    #[test]
    fn view_and_gears_have_their_own_switches() {
        let view = to_inputs(Sample { view: true, ..Default::default() }, Inputs::default());
        assert_eq!(view.switches[1], 0x02);
        for (gear, bits) in [(0, 0), (1, 0xA0), (2, 0x60), (3, 0x80), (4, 0x40), (5, 0x90), (6, 0x50)] {
            assert_eq!(to_inputs(Sample { gear, ..Default::default() }, Inputs::default()).switches[1], bits);
        }
        // Gear, view and intrusion share the byte without disturbing each other.
        let all = to_inputs(Sample { gear: 3, view: true, intrusion: true, ..Default::default() }, Inputs::default());
        assert_eq!(all.switches[1], 0x83);
    }

    #[test]
    fn the_shifter_moves_one_gear_per_press() {
        let mut s = Shifter::default();
        assert_eq!(s.step(false, true), 1);
        assert_eq!(s.step(false, true), 1, "held does not repeat");
        assert_eq!(s.step(false, false), 1);
        assert_eq!(s.step(false, true), 2);
        for _ in 0..10 {
            s.step(false, false);
            s.step(false, true);
        }
        assert_eq!(s.step(false, false), Shifter::TOP);
        assert_eq!(s.step(true, false), Shifter::TOP - 1);
        let mut s = Shifter::default();
        assert_eq!(s.step(true, false), 0, "no gear below neutral");
    }

    #[test]
    fn keys_ease_the_wheel() {
        let keys = Keys::default();
        let left = |k: u8| k == b'A';
        let first = keyboard_sample(left, &keys, 0.0, 0.1);
        assert!(first.steer < 0.0 && first.steer > -0.5);
        let held = (0..20).fold(0.0, |s, _| keyboard_sample(left, &keys, s, 0.1).steer);
        assert_eq!(held, -1.0);
        let back = (0..20).fold(-1.0, |s, _| keyboard_sample(|_| false, &keys, s, 0.1).steer);
        assert_eq!(back, 0.0);
        // Both keys cancel out.
        assert_eq!(keyboard_sample(|k| k == b'A' || k == b'D', &keys, 0.0, 0.1).steer, 0.0);
        let pedals = keyboard_sample(|k| k == b'W', &keys, 0.0, 0.016);
        assert_eq!((pedals.accel, pedals.brake), (1.0, 0.0));
    }

    #[test]
    fn keymap_text_is_parsed_leniently() {
        let keys = Keys::parse("accel=38,brake=40,steer_left=37,steer_right=39,bogus=1,start=80,test=x");
        assert_eq!((keys.accel, keys.brake, keys.steer_left, keys.steer_right), (38, 40, 37, 39));
        assert_eq!(keys.test, Keys::default().test);
        assert_eq!(Keys::parse(""), Keys::default());
    }
}
