//! How the player drives the game: a game pad, a wheel or the keyboard.
//! Saved with the launcher's settings and written into the game's
//! `segatools.ini` (pad and wheel) or handed to `rlhook.dll` (keyboard).

use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    /// An XInput game pad (Xbox-style, most pads under Proton).
    #[default]
    Controller,
    /// A steering wheel with pedals, read through DirectInput.
    Wheel,
    /// The keyboard.
    Keyboard,
}

impl Device {
    pub const ALL: [Device; 3] = [Device::Controller, Device::Wheel, Device::Keyboard];

    pub fn label(self) -> &'static str {
        match self {
            Device::Controller => "Controller",
            Device::Wheel => "Wheel",
            Device::Keyboard => "Keyboard",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerConfig {
    /// Steer with the left stick only (otherwise both sticks are averaged).
    pub single_stick_steering: bool,
    /// Steering follows the stick linearly instead of a gentle curve.
    pub linear_steering: bool,
    pub left_deadzone: u16,
    pub right_deadzone: u16,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        ControllerConfig { single_stick_steering: true, linear_steering: false, left_deadzone: 7849, right_deadzone: 8689 }
    }
}

impl ControllerConfig {
    /// The steering the game receives, -1 (full left) to 1 (full right), for
    /// stick positions in XInput units (-32768 to 32767). Mirrors
    /// `calculate_norm_steering` in segatools' `idzio/xi.c`: only the stick's
    /// horizontal axis counts, outside a dead zone, with a cubic curve unless
    /// steering is linear.
    pub fn steering(&self, left_x: i32, right_x: i32) -> f32 {
        let one = |axis: i32, deadzone: u16| -> f32 {
            let magnitude = axis.unsigned_abs().min(32767) as f32;
            let deadzone = deadzone as f32;
            if axis == 0 || magnitude <= deadzone {
                return 0.0;
            }
            let norm = (magnitude - deadzone) / (32767.0 - deadzone).max(1.0);
            let curved = if self.linear_steering { norm } else { norm.powi(3) };
            curved.copysign(axis as f32)
        };
        let left = one(left_x, self.left_deadzone);
        if self.single_stick_steering { left } else { (left + one(right_x, self.right_deadzone)) / 2.0 }
    }
}

/// DirectInput axis names the wheel drivers accept.
pub const AXES: [&str; 8] = ["X", "Y", "Z", "RX", "RY", "RZ", "S0", "S1"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WheelConfig {
    /// Part of the wheel's name as the system reports it; empty takes the
    /// first wheel found.
    pub device_name: String,
    /// Separate pedal set, when the pedals are not part of the wheel.
    pub pedals_name: String,
    /// Separate shifter, if any.
    pub shifter_name: String,
    /// Wangan only: the wheel's and the pedals' `vendor:product` ids in hex
    /// (for example `3416:0301`); empty finds them by what they look like.
    pub wheel_ids: String,
    pub pedals_ids: String,
    /// Wangan only: the gearbox's `vendor:product` id; empty means none.
    pub shifter_ids: String,
    pub accel_axis: String,
    pub brake_axis: String,
    pub reverse_accel: bool,
    pub reverse_brake: bool,
    /// Button numbers (1-based; 0 = none).
    pub start: u8,
    pub view_change: u8,
    pub up: u8,
    pub down: u8,
    pub left: u8,
    pub right: u8,
    pub shift_down: u8,
    pub shift_up: u8,
    /// Wangan only: the rival cars welcome / refuse switch.
    pub intrusion: u8,
    /// Buttons of an H-pattern shifter, gears 1 to 6.
    pub gears: [u8; 6],
    /// Force feedback, in percent.
    pub force_feedback: bool,
    /// Wangan: the centring spring.
    pub spring: u8,
    pub constant_force: u8,
    pub rumble: u8,
    pub damper: u8,
    pub rumble_ms: u16,
    pub base_damper: u8,
    pub deadband: u8,
}

impl Default for WheelConfig {
    fn default() -> Self {
        WheelConfig {
            device_name: String::new(),
            pedals_name: String::new(),
            shifter_name: String::new(),
            wheel_ids: String::new(),
            pedals_ids: String::new(),
            shifter_ids: String::new(),
            accel_axis: "Y".to_owned(),
            brake_axis: "RZ".to_owned(),
            reverse_accel: false,
            reverse_brake: false,
            start: 0,
            view_change: 0,
            up: 0,
            down: 0,
            left: 0,
            right: 0,
            shift_down: 0,
            shift_up: 0,
            intrusion: 0,
            gears: [1, 2, 3, 4, 5, 6],
            force_feedback: true,
            spring: 100,
            constant_force: 100,
            rumble: 100,
            damper: 100,
            rumble_ms: 1000,
            base_damper: 20,
            deadband: 2,
        }
    }
}

/// Windows virtual-key codes for the keyboard controls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyboardConfig {
    pub up: u8,
    pub down: u8,
    pub left: u8,
    pub right: u8,
    pub accel: u8,
    pub brake: u8,
    pub steer_left: u8,
    pub steer_right: u8,
    pub start: u8,
    pub back: u8,
    /// Wangan Midnight: welcome or refuse rival cars.
    pub intrusion: u8,
    pub shift_down: u8,
    pub shift_up: u8,
}

impl Default for KeyboardConfig {
    fn default() -> Self {
        KeyboardConfig {
            up: b'W',
            down: b'S',
            left: b'A',
            right: b'D',
            accel: b'W',
            brake: b'S',
            steer_left: b'A',
            steer_right: b'D',
            start: b'P',
            back: b'O',
            intrusion: b'I',
            shift_down: b'Q',
            shift_up: b'E',
        }
    }
}

/// A button of an Xbox-style pad, by its Xbox name (as the launcher's pad
/// picture reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PadButton {
    None,
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    Back,
    Start,
    LeftStick,
    RightStick,
    Up,
    Down,
    Left,
    Right,
}

impl PadButton {
    pub const ALL: [PadButton; 15] = [
        PadButton::None,
        PadButton::A,
        PadButton::B,
        PadButton::X,
        PadButton::Y,
        PadButton::Lb,
        PadButton::Rb,
        PadButton::Back,
        PadButton::Start,
        PadButton::LeftStick,
        PadButton::RightStick,
        PadButton::Up,
        PadButton::Down,
        PadButton::Left,
        PadButton::Right,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PadButton::None => "—",
            PadButton::A => "A",
            PadButton::B => "B",
            PadButton::X => "X",
            PadButton::Y => "Y",
            PadButton::Lb => "LB",
            PadButton::Rb => "RB",
            PadButton::Back => "Back",
            PadButton::Start => "Start",
            PadButton::LeftStick => "Left stick click",
            PadButton::RightStick => "Right stick click",
            PadButton::Up => "D-pad up",
            PadButton::Down => "D-pad down",
            PadButton::Left => "D-pad left",
            PadButton::Right => "D-pad right",
        }
    }
}

/// One arcade control: a keyboard key (Windows virtual-key code, 0 = none),
/// a wheel button (1-based, 0 = none) and a pad button (unset = the
/// control's default, see `ArcadeConfig::pads`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Binding {
    pub key: u8,
    pub button: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad: Option<PadButton>,
}

impl Binding {
    const fn key(key: u8) -> Binding {
        Binding { key, button: 0, pad: None }
    }
}

/// The cabinet's own controls, for games that have them (F-Zero AX): the
/// coin slot, the test and service switches, boost, the handle's tilt and
/// the four views. Each works from the keyboard and from a wheel button.
/// Shift paddles use the wheel's and the keyboard's "Shift down / up".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArcadeConfig {
    pub coin: Binding,
    pub test: Binding,
    pub service: Binding,
    pub boost: Binding,
    pub handle_up: Binding,
    pub handle_down: Binding,
    pub view1: Binding,
    pub view2: Binding,
    pub view3: Binding,
    pub view4: Binding,
}

impl Default for ArcadeConfig {
    fn default() -> Self {
        ArcadeConfig {
            coin: Binding::key(b'3'),
            test: Binding::key(b'1'),
            service: Binding::key(b'2'),
            boost: Binding::key(0x20),
            handle_up: Binding::key(b'R'),
            handle_down: Binding::key(b'F'),
            view1: Binding::key(b'C'),
            view2: Binding::key(b'Z'),
            view3: Binding::key(b'X'),
            view4: Binding::key(b'V'),
        }
    }
}

impl ArcadeConfig {
    /// Every control with its label, in the order the settings list them.
    pub fn fields_mut(&mut self) -> [(&'static str, &mut Binding); 10] {
        [
            ("Insert coin", &mut self.coin),
            ("Test switch", &mut self.test),
            ("Service switch", &mut self.service),
            ("Boost", &mut self.boost),
            ("Handle up", &mut self.handle_up),
            ("Handle down", &mut self.handle_down),
            ("View 1", &mut self.view1),
            ("View 2", &mut self.view2),
            ("View 3", &mut self.view3),
            ("View 4", &mut self.view4),
        ]
    }

    /// The pad button of every control, in the order of `fields_mut`. A
    /// control the player has not set keeps the layout F-Zero AX had before
    /// pad buttons could be chosen: A boosts, B, X, Y and Back are the views.
    pub fn pads(&self) -> [PadButton; 10] {
        use PadButton::*;
        let defaults = [None, None, None, A, None, None, B, X, Y, Back];
        let set = [self.coin, self.test, self.service, self.boost, self.handle_up, self.handle_down, self.view1, self.view2, self.view3, self.view4];
        std::array::from_fn(|i| set[i].pad.unwrap_or(defaults[i]))
    }
}

/// Which controls a game reads, so the settings show only those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameControls {
    /// The cabinet's own controls (coin, test, service, boost, handle, views).
    pub arcade: bool,
    /// Menu up, down, left and right.
    pub menu: bool,
    /// The "Back / change view" button and key.
    pub back_view: bool,
    /// Wangan's rival cars switch.
    pub rival_cars: bool,
    /// The H-pattern gearbox page.
    pub gearbox: bool,
    /// The wheel, pedals and shifter names typed by hand.
    pub device_names: bool,
    /// Force feedback sliders.
    pub force_feedback: bool,
    /// How far the wheel turns, and the pad's dead zones (segatools).
    pub steering_range: bool,
}

impl GameControls {
    /// The controls of the game with this id (`games.rs`).
    pub fn of(game_id: &str) -> GameControls {
        if game_id == crate::games::FZERO_AX {
            GameControls { arcade: true, menu: false, back_view: false, rival_cars: false, gearbox: false, device_names: true, force_feedback: false, steering_range: false }
        } else {
            GameControls { arcade: false, menu: true, back_view: true, rival_cars: true, gearbox: true, device_names: true, force_feedback: true, steering_range: true }
        }
    }
}

impl InputConfig {
    /// A game's first settings, made from the older general ones. F-Zero AX
    /// used to read its boost, handle and first view from the wheel's menu
    /// and view buttons; those become its own buttons.
    pub fn seeded_for(&self, game_id: &str) -> InputConfig {
        let mut input = self.clone();
        input.move_old_arcade_buttons(game_id);
        input
    }

    /// For a game with cabinet controls, makes the wheel's menu and view
    /// buttons its own boost, handle and first view buttons, and clears
    /// them from the wheel (the game does not show them). Safe to repeat.
    pub fn move_old_arcade_buttons(&mut self, game_id: &str) {
        if !GameControls::of(game_id).arcade {
            return;
        }
        let w = &mut self.wheel;
        let a = &mut self.arcade;
        for (binding, old) in [(&mut a.boost, &mut w.up), (&mut a.handle_up, &mut w.right), (&mut a.handle_down, &mut w.left), (&mut a.view1, &mut w.view_change)] {
            if binding.button == 0 {
                binding.button = *old;
            }
            *old = 0;
        }
    }
}

impl WheelConfig {
    /// Fills empty segatools device names from the devices picked by id.
    /// segatools finds devices by a part of their name, and an empty name
    /// matches the first device of all, so separate pedals would be read
    /// from the wheel. `lookup` turns `vendor:product` into a name; a picked
    /// device that is not plugged in gets a name nothing matches, so the
    /// game sees no device instead of the wrong one. Returns what was not
    /// found, for the log.
    pub fn fill_names_from_ids(&mut self, lookup: impl Fn(&str) -> Option<String>) -> Vec<String> {
        let mut missing = Vec::new();
        for (name, ids) in [(&mut self.device_name, &self.wheel_ids), (&mut self.pedals_name, &self.pedals_ids), (&mut self.shifter_name, &self.shifter_ids)] {
            let ids = ids.trim();
            if !name.trim().is_empty() || ids.is_empty() {
                continue;
            }
            *name = lookup(ids).unwrap_or_else(|| {
                missing.push(ids.to_owned());
                format!("(not connected: {ids})")
            });
        }
        missing
    }

    /// `name=value,…` as read by `wmhook.dll` from `REVLINK_WHEEL`.
    pub fn to_wangan_env(&self) -> String {
        let mut parts = Vec::new();
        for (key, ids) in [("wheel", &self.wheel_ids), ("pedals", &self.pedals_ids)] {
            if !ids.trim().is_empty() {
                parts.push(format!("{key}={}", ids.trim()));
            }
        }
        if !self.shifter_ids.trim().is_empty() {
            parts.push(format!("shifter={}", self.shifter_ids.trim()));
            for (i, g) in self.gears.iter().enumerate() {
                parts.push(format!("gear{}={g}", i + 1));
            }
        }
        parts.push(format!("accel={}", self.accel_axis));
        parts.push(format!("brake={}", self.brake_axis));
        parts.push(format!("rev_steer=0,rev_accel={},rev_brake={}", self.reverse_accel as u8, self.reverse_brake as u8));
        parts.push(format!("view={},shift_down={},shift_up={},intrusion={}", self.view_change, self.shift_down, self.shift_up, self.intrusion));
        if self.force_feedback {
            parts.push(format!(
                "ffb=1,ffb_hits={},ffb_spring={},ffb_weight={},ffb_vibration={}",
                self.constant_force.min(200),
                self.spring.min(200),
                self.damper.min(200),
                self.rumble.min(200)
            ));
        }
        parts.join(",")
    }
}

impl KeyboardConfig {
    /// `name=code,…` as read by `rlhook.dll` from `REVLINK_KEYMAP`.
    pub fn to_env(&self) -> String {
        let pairs = [
            ("up", self.up),
            ("down", self.down),
            ("left", self.left),
            ("right", self.right),
            ("accel", self.accel),
            ("brake", self.brake),
            ("steer_left", self.steer_left),
            ("steer_right", self.steer_right),
            ("start", self.start),
            ("back", self.back),
            ("intrusion", self.intrusion),
            ("shift_down", self.shift_down),
            ("shift_up", self.shift_up),
        ];
        pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputConfig {
    pub device: Device,
    /// How far the wheel turns, as a percentage of the cabinet's range
    /// (`[io3] restrict`).
    pub wheel_restrict: u8,
    pub controller: ControllerConfig,
    pub wheel: WheelConfig,
    pub keyboard: KeyboardConfig,
    /// Cabinet controls, read only by games that have them.
    pub arcade: ArcadeConfig,
}

impl Default for InputConfig {
    fn default() -> Self {
        InputConfig {
            device: Device::Controller,
            wheel_restrict: 97,
            controller: ControllerConfig::default(),
            wheel: WheelConfig::default(),
            keyboard: KeyboardConfig::default(),
            arcade: ArcadeConfig::default(),
        }
    }
}

impl InputConfig {
    /// The segatools input mode: wheels use DirectInput, everything else
    /// XInput (the keyboard is read by our own hook instead).
    pub fn mode(&self) -> &'static str {
        if self.device == Device::Wheel { "dinput" } else { "xinput" }
    }

    /// The `[io3]`, `[xinput]` and `[dinput]` sections of `segatools.ini`.
    pub fn render_ini(&self) -> String {
        let mut s = String::new();
        let restrict = self.wheel_restrict.clamp(1, 100);
        let _ = write!(s, "[io3]\r\nmode={}\r\nrestrict={restrict}\r\n\r\n", self.mode());
        let c = &self.controller;
        let _ = write!(
            s,
            "[xinput]\r\nautoNeutral=1\r\nsingleStickSteering={}\r\nlinearSteering={}\r\nleftStickDeadzone={}\r\nrightStickDeadzone={}\r\n",
            c.single_stick_steering as u8,
            c.linear_steering as u8,
            c.left_deadzone.min(32767),
            c.right_deadzone.min(32767),
        );
        if self.device == Device::Wheel {
            let w = &self.wheel;
            let axis = |a: &str| if AXES.contains(&a) { a.to_owned() } else { "Y".to_owned() };
            // Names go into an ini value: no line breaks.
            let name = |n: &str| n.replace(['\r', '\n'], " ");
            let _ = write!(
                s,
                "\r\n[dinput]\r\ndeviceName={}\r\npedalsName={}\r\nshifterName={}\r\naccelAxis={}\r\nbrakeAxis={}\r\n\
                 reverseAccelAxis={}\r\nreverseBrakeAxis={}\r\nstart={}\r\nviewChg={}\r\nup={}\r\ndown={}\r\nleft={}\r\nright={}\r\n\
                 shiftDn={}\r\nshiftUp={}\r\n",
                name(&w.device_name),
                name(&w.pedals_name),
                name(&w.shifter_name),
                axis(&w.accel_axis),
                axis(&w.brake_axis),
                w.reverse_accel as u8,
                w.reverse_brake as u8,
                w.start,
                w.view_change,
                w.up,
                w.down,
                w.left,
                w.right,
                w.shift_down,
                w.shift_up,
            );
            for (i, g) in w.gears.iter().enumerate() {
                let _ = write!(s, "gear{}={g}\r\n", i + 1);
            }
            let _ = write!(
                s,
                "constantForceStrength={}\r\nrumbleStrength={}\r\ndamperStrength={}\r\nrumbleDuration={}\r\nbaseDamperFraction={}\r\ndeadband={}\r\n",
                // Force feedback off: every effect at zero strength.
                if w.force_feedback { w.constant_force.min(100) } else { 0 },
                if w.force_feedback { w.rumble.min(100) } else { 0 },
                if w.force_feedback { w.damper.min(100) } else { 0 },
                w.rumble_ms,
                if w.force_feedback { w.base_damper.min(100) } else { 0 },
                w.deadband.min(100),
            );
        }
        s
    }
}

/// The Windows virtual-key code of the keys a player may bind. Letters and
/// digits map to themselves; the rest are the keys that make sense in a
/// racing game.
pub fn virtual_key(name: &str) -> Option<u8> {
    let n = name.to_ascii_uppercase();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c);
        }
    }
    Some(match n.as_str() {
        "SPACE" => 0x20,
        "ENTER" => 0x0D,
        "TAB" => 0x09,
        "SHIFT" => 0x10,
        "CTRL" => 0x11,
        "ALT" => 0x12,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "HOME" => 0x24,
        "END" => 0x23,
        "COMMA" => 0xBC,
        "PERIOD" => 0xBE,
        _ => return None,
    })
}

/// The reverse of [`virtual_key`], for showing a binding.
pub fn key_name(vk: u8) -> String {
    match vk {
        b'A'..=b'Z' | b'0'..=b'9' => (vk as char).to_string(),
        0x20 => "Space".into(),
        0x0D => "Enter".into(),
        0x09 => "Tab".into(),
        0x10 => "Shift".into(),
        0x11 => "Ctrl".into(),
        0x12 => "Alt".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0xBC => "Comma".into(),
        0xBE => "Period".into(),
        other => format!("key {other}"),
    }
}

/// The USB product string of a plugged-in device with `vendor:product`
/// ids (hex), from sysfs. Wine's DirectInput names contain it ("Arduino
/// Leonardo"; the input layer's own name adds the maker in front).
#[cfg(target_os = "linux")]
pub fn usb_product_name(ids: &str) -> Option<String> {
    let (vendor, product) = ids.trim().split_once(':')?;
    std::fs::read_dir("/sys/bus/usb/devices").ok()?.flatten().find_map(|entry| {
        let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).ok().map(|t| t.trim().to_owned());
        let matches = read("idVendor")?.eq_ignore_ascii_case(vendor.trim()) && read("idProduct")?.eq_ignore_ascii_case(product.trim());
        matches.then(|| read("product")).flatten().filter(|n| !n.is_empty())
    })
}

/// Elsewhere segatools' names are typed in the wheel settings.
#[cfg(not(target_os = "linux"))]
pub fn usb_product_name(_ids: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_come_from_the_picked_ids() {
        let mut w = WheelConfig { wheel_ids: "3416:0301".into(), pedals_ids: "2341:8036".into(), shifter_name: "My Shifter".into(), ..WheelConfig::default() };
        let missing = w.fill_names_from_ids(|ids| (ids == "2341:8036").then(|| "Arduino Leonardo".to_owned()));
        assert_eq!(w.pedals_name, "Arduino Leonardo");
        // Not plugged in: a name nothing matches, never "" (the first device).
        assert_eq!(w.device_name, "(not connected: 3416:0301)");
        assert_eq!(missing, ["3416:0301"]);
        assert_eq!(w.shifter_name, "My Shifter");
        // A typed name wins.
        let mut typed = WheelConfig { device_name: "CAMMUS".into(), wheel_ids: "3416:0301".into(), ..WheelConfig::default() };
        assert!(typed.fill_names_from_ids(|_| Some("other".into())).is_empty());
        assert_eq!(typed.device_name, "CAMMUS");
    }

    #[test]
    fn wangan_wheel_settings_reach_the_hook() {
        let mut w = WheelConfig { wheel_ids: "3416:0301".into(), pedals_ids: " 2341:8036 ".into(), accel_axis: "Z".into(), brake_axis: "Y".into(), view_change: 4, intrusion: 9, ..WheelConfig::default() };
        w.reverse_brake = true;
        w.force_feedback = false;
        assert_eq!(w.to_wangan_env(), "wheel=3416:0301,pedals=2341:8036,accel=Z,brake=Y,rev_steer=0,rev_accel=0,rev_brake=1,view=4,shift_down=0,shift_up=0,intrusion=9");
        w.force_feedback = true;
        assert!(w.to_wangan_env().ends_with(",ffb=1,ffb_hits=100,ffb_spring=100,ffb_weight=100,ffb_vibration=100"));
        assert!(WheelConfig::default().to_wangan_env().starts_with("accel="));
        let g = WheelConfig { shifter_ids: "1234:5678".into(), gears: [7, 8, 9, 10, 11, 12], ..WheelConfig::default() };
        assert!(g.to_wangan_env().starts_with("shifter=1234:5678,gear1=7,gear2=8,gear3=9,gear4=10,gear5=11,gear6=12,accel="));
    }

    #[test]
    fn pad_steering_follows_the_segatools_curve() {
        let c = super::ControllerConfig { single_stick_steering: true, linear_steering: false, left_deadzone: 8000, right_deadzone: 8000 };
        assert_eq!(c.steering(0, 0), 0.0);
        assert_eq!(c.steering(8000, 0), 0.0, "inside the dead zone");
        assert!((c.steering(32767, 0) - 1.0).abs() < 1e-6);
        assert!((c.steering(-32767, 0) + 1.0).abs() < 1e-6);
        let half = (8000.0 + (32767.0 - 8000.0) / 2.0) as i32;
        assert!((c.steering(half, 0) - 0.125).abs() < 1e-3, "cubic: half the travel is an eighth");
        let lin = super::ControllerConfig { linear_steering: true, ..c.clone() };
        assert!((lin.steering(half, 0) - 0.5).abs() < 1e-3);
        let both = super::ControllerConfig { single_stick_steering: false, ..c };
        assert!((both.steering(32767, 0) - 0.5).abs() < 1e-6, "both sticks are averaged");
    }


    #[test]
    fn controller_is_the_default_and_uses_xinput() {
        let input = InputConfig::default();
        assert_eq!(input.mode(), "xinput");
        let ini = input.render_ini();
        assert!(ini.contains("[io3]\r\nmode=xinput\r\nrestrict=97"));
        assert!(ini.contains("singleStickSteering=1"));
        assert!(!ini.contains("[dinput]"));
    }

    #[test]
    fn wheel_writes_dinput_with_sanitised_values() {
        let mut input = InputConfig::default();
        input.device = Device::Wheel;
        input.wheel.device_name = "My\r\nWheel".to_owned();
        input.wheel.accel_axis = "bogus".to_owned();
        input.wheel.constant_force = 250;
        let ini = input.render_ini();
        assert!(ini.contains("mode=dinput"));
        assert!(ini.contains("deviceName=My  Wheel\r\n"));
        assert!(ini.contains("accelAxis=Y\r\n"));
        assert!(ini.contains("constantForceStrength=100\r\n"));
        assert!(ini.contains("gear6=6"));
    }

    #[test]
    fn keyboard_keymap_round_trips_through_the_environment_format() {
        let keys = KeyboardConfig::default();
        let env = keys.to_env();
        assert!(env.starts_with("up=87,down=83,left=65,right=68"));
        assert_eq!(virtual_key("w"), Some(b'W'));
        assert_eq!(virtual_key("Space"), Some(0x20));
        assert_eq!(virtual_key("nonsense"), None);
        assert_eq!(key_name(0x20), "Space");
        assert_eq!(key_name(b'P'), "P");
    }

    #[test]
    fn missing_fields_in_saved_settings_take_defaults() {
        let parsed: InputConfig = toml::from_str("device = \"wheel\"\n[wheel]\ndevice_name = \"G29\"\n").unwrap();
        assert_eq!(parsed.device, Device::Wheel);
        assert_eq!(parsed.wheel.device_name, "G29");
        assert_eq!(parsed.wheel.accel_axis, "Y");
        assert_eq!(parsed.wheel_restrict, 97);
    }

    #[test]
    fn restrict_stays_in_range() {
        let mut input = InputConfig::default();
        input.wheel_restrict = 0;
        assert!(input.render_ini().contains("restrict=1\r\n"));
        input.wheel_restrict = 200;
        assert!(input.render_ini().contains("restrict=100\r\n"));
    }

    #[test]
    fn only_f_zero_ax_has_cabinet_controls_and_it_hides_the_rest() {
        let f = GameControls::of("FZeroAX");
        assert!(f.arcade && f.device_names && !f.menu && !f.gearbox && !f.force_feedback && !f.steering_range && !f.rival_cars);
        let w = GameControls::of("anything else");
        assert!(!w.arcade && w.menu && w.gearbox && w.force_feedback && w.steering_range && w.rival_cars);
    }
}
