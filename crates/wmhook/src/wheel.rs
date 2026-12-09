//! A steering wheel with pedals, as the cabinet's three analog channels.
//!
//! Wine and Windows report every joystick through the same few numbers
//! (up to six axes of 0 to 65535 and 32 buttons), without a usable name, so
//! devices are picked by their vendor and product ids. This file is the
//! plain arithmetic: parsing the settings, choosing the devices and turning
//! raw axis values into steering and pedals. `hook.rs` reads the devices.

use crate::controls::Sample;

/// What the joystick API says about one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    pub vendor: u16,
    pub product: u16,
    pub axes: u32,
    pub buttons: u32,
}

/// One reading: the six axes (x, y, z, r, u, v) and the pressed buttons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Raw {
    pub axes: [u32; 6],
    pub buttons: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// No ids given: the device that looks like the part.
    Auto,
    Ids(u16, u16),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub wheel: Pick,
    pub pedals: Pick,
    /// A separate H-pattern gearbox: none unless chosen.
    pub shifter: Pick,
    /// Buttons of gears 1 to 6 on the gearbox; no gear pressed is neutral.
    pub gears: [u8; 6],
    /// Axis index (0 = x ... 5 = v) of the pedals.
    pub accel: usize,
    pub brake: usize,
    pub reverse_steer: bool,
    pub reverse_accel: bool,
    pub reverse_brake: bool,
    /// Button numbers, 1-based; 0 is none.
    pub view: u8,
    pub shift_down: u8,
    pub shift_up: u8,
    pub intrusion: u8,
    /// Force feedback, when wanted.
    pub ffb: Option<crate::ffb::Strengths>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            wheel: Pick::Auto,
            pedals: Pick::Auto,
            shifter: Pick::Auto,
            gears: [0; 6],
            accel: 1,
            brake: 3,
            reverse_steer: false,
            reverse_accel: false,
            reverse_brake: false,
            view: 0,
            shift_down: 0,
            shift_up: 0,
            intrusion: 0,
            ffb: None,
        }
    }
}

fn pick(text: &str) -> Pick {
    let Some((v, p)) = text.trim().split_once(':') else { return Pick::Auto };
    match (u16::from_str_radix(v.trim(), 16), u16::from_str_radix(p.trim(), 16)) {
        (Ok(v), Ok(p)) => Pick::Ids(v, p),
        _ => Pick::Auto,
    }
}

/// `x`, `y`, `z`, `rz` (the API's "r"), `s0` and `s1` ("u" and "v"), as the
/// launcher's axis names; other names are not available through this API.
pub fn axis_index(name: &str) -> Option<usize> {
    Some(match name.trim().to_ascii_uppercase().as_str() {
        "X" => 0,
        "Y" => 1,
        "Z" => 2,
        "RZ" | "R" => 3,
        "S0" | "U" => 4,
        "S1" | "V" => 5,
        _ => return None,
    })
}

impl Config {
    /// `name=value,…` as in `REVLINK_WHEEL`; anything unknown is ignored.
    pub fn parse(text: &str) -> Config {
        let mut c = Config::default();
        for entry in text.split(',') {
            let Some((name, value)) = entry.split_once('=') else { continue };
            let flag = value.trim() == "1";
            let button = value.trim().parse::<u8>().ok();
            match name.trim() {
                "wheel" => c.wheel = pick(value),
                "pedals" => c.pedals = pick(value),
                "shifter" => c.shifter = pick(value),
                g if g.starts_with("gear") && g.len() == 5 => {
                    if let (Some(n @ 1..=6), Some(b)) = (g[4..].parse::<usize>().ok(), button) {
                        c.gears[n - 1] = b;
                    }
                }
                "accel" => c.accel = axis_index(value).unwrap_or(c.accel),
                "brake" => c.brake = axis_index(value).unwrap_or(c.brake),
                "rev_steer" => c.reverse_steer = flag,
                "rev_accel" => c.reverse_accel = flag,
                "rev_brake" => c.reverse_brake = flag,
                "view" => c.view = button.unwrap_or(c.view),
                "shift_down" => c.shift_down = button.unwrap_or(c.shift_down),
                "shift_up" => c.shift_up = button.unwrap_or(c.shift_up),
                "intrusion" => c.intrusion = button.unwrap_or(c.intrusion),
                "ffb" => c.ffb = flag.then(|| c.ffb.unwrap_or_default()),
                "ffb_hits" | "ffb_spring" | "ffb_weight" | "ffb_vibration" => {
                    if let (Some(s), Ok(percent)) = (c.ffb.as_mut(), value.trim().parse::<f32>()) {
                        let v = (percent / 100.0).clamp(0.0, 2.0);
                        match name.trim() {
                            "ffb_hits" => s.collisions = v,
                            "ffb_spring" => s.spring = v,
                            // The game's friction is strong: 100 % is a
                            // third of it.
                            "ffb_weight" => s.friction = v * 0.3,
                            _ => s.vibration = v,
                        }
                    }
                }
                _ => {}
            }
        }
        c
    }
}

/// Which devices are the wheel and the pedals (indexes into `devices`).
/// With no ids, the wheel is the device with the most buttons (a pedal box
/// has none) and the pedals are another device with axes but no buttons,
/// falling back to the wheel's own pedals.
pub fn choose(devices: &[Device], c: &Config) -> Option<(usize, usize)> {
    let find = |pick: Pick| match pick {
        Pick::Ids(v, p) => devices.iter().position(|d| d.vendor == v && d.product == p),
        Pick::Auto => None,
    };
    let wheel = find(c.wheel).or_else(|| {
        let (best, _) = devices.iter().enumerate().filter(|(_, d)| d.axes > 0).max_by_key(|(i, d)| (d.buttons, std::cmp::Reverse(*i)))?;
        Some(best)
    })?;
    let pedals = find(c.pedals)
        .or_else(|| devices.iter().position(|d| d.buttons == 0 && d.axes >= 2 && d != &devices[wheel]))
        .unwrap_or(wheel);
    Some((wheel, pedals))
}

/// The gearbox device, if one was chosen and is plugged in.
pub fn choose_shifter(devices: &[Device], c: &Config) -> Option<usize> {
    match c.shifter {
        Pick::Ids(v, p) => devices.iter().position(|d| d.vendor == v && d.product == p),
        Pick::Auto => None,
    }
}

/// The gear (1 to 6) whose button is down on the gearbox; 0 is neutral.
pub fn h_gear(c: &Config, raw: &Raw) -> u8 {
    (0..6).find(|&i| pressed(raw.buttons, c.gears[i])).map_or(0, |i| i as u8 + 1)
}

/// Wheel position, 0 to 65535 with the centre at 32768, as -1 to 1.
pub fn steer(value: u32, reverse: bool) -> f32 {
    let s = ((value as f32 - 32768.0) / 32768.0).clamp(-1.0, 1.0);
    // A little dead zone so a wheel that rests off centre does not creep.
    let s = if s.abs() < 0.01 { 0.0 } else { s };
    if reverse { -s } else { s }
}

/// A pedal, 0 (released) to 65535 (pressed) as 0 to 1; reversed pedals
/// rest high. The first and last 2 % are cut so noise does not press it.
pub fn pedal(value: u32, reverse: bool) -> f32 {
    let p = (value as f32 / 65535.0).clamp(0.0, 1.0);
    let p = if reverse { 1.0 - p } else { p };
    ((p - 0.02) / 0.96).clamp(0.0, 1.0)
}

fn pressed(buttons: u32, number: u8) -> bool {
    number >= 1 && number <= 32 && buttons >> (number - 1) & 1 == 1
}

/// The controls for a wheel reading and a pedal reading (the same one when
/// the pedals are part of the wheel). `shift_*` are the buttons' states.
pub fn sample(c: &Config, wheel: &Raw, pedals: &Raw) -> (Sample, bool, bool) {
    let sample = Sample {
        steer: steer(wheel.axes[0], c.reverse_steer),
        accel: pedal(pedals.axes[c.accel.min(5)], c.reverse_accel),
        brake: pedal(pedals.axes[c.brake.min(5)], c.reverse_brake),
        intrusion: pressed(wheel.buttons, c.intrusion),
        view: pressed(wheel.buttons, c.view),
        ..Sample::default()
    };
    (sample, pressed(wheel.buttons, c.shift_down), pressed(wheel.buttons, c.shift_up))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMMUS: Device = Device { vendor: 0x3416, product: 0x0301, axes: 6, buttons: 65 };
    const ARDUINO: Device = Device { vendor: 0x2341, product: 0x8036, axes: 3, buttons: 0 };

    #[test]
    fn settings_are_parsed_leniently() {
        let c = Config::parse("wheel=3416:0301, pedals=2341:8036,accel=Z,brake=Y,rev_accel=1,view=5,shift_up=8,bogus=1,intrusion=x,brake=nope");
        assert_eq!(c.wheel, Pick::Ids(0x3416, 0x0301));
        assert_eq!(c.pedals, Pick::Ids(0x2341, 0x8036));
        assert_eq!((c.accel, c.brake), (2, 1));
        assert!(c.reverse_accel && !c.reverse_brake);
        assert_eq!((c.view, c.shift_up, c.intrusion), (5, 8, 0));
        assert_eq!(Config::parse(""), Config::default());
        assert_eq!(Config::parse("wheel=nonsense").wheel, Pick::Auto);
        let f = Config::parse("ffb=1,ffb_hits=50,ffb_spring=80,ffb_weight=100,ffb_vibration=300").ffb.unwrap();
        assert_eq!((f.collisions, f.spring, f.vibration), (0.5, 0.8, 2.0));
        assert!((f.friction - 0.3).abs() < 1e-6);
        assert_eq!(Config::parse("ffb=0,ffb_hits=50").ffb, None);
    }

    #[test]
    fn devices_are_found_by_ids_or_by_what_they_look_like() {
        let both = [ARDUINO, CAMMUS];
        let by_ids = Config::parse("wheel=3416:0301,pedals=2341:8036");
        assert_eq!(choose(&both, &by_ids), Some((1, 0)));
        // No ids: the one with buttons is the wheel, the button-less one the pedals.
        assert_eq!(choose(&both, &Config::default()), Some((1, 0)));
        assert_eq!(choose(&[CAMMUS, ARDUINO], &Config::default()), Some((0, 1)));
        // A lone wheel carries its own pedals.
        assert_eq!(choose(&[CAMMUS], &Config::default()), Some((0, 0)));
        assert_eq!(choose(&[], &Config::default()), None);
        // Ids that are not plugged in fall back to what is there.
        assert_eq!(choose(&both, &Config::parse("wheel=dead:beef")), Some((1, 0)));
    }

    #[test]
    fn steering_and_pedals_are_scaled() {
        assert_eq!(steer(32768, false), 0.0);
        assert_eq!(steer(65535, false), (65535.0 - 32768.0) / 32768.0);
        assert_eq!(steer(0, false), -1.0);
        assert_eq!(steer(0, true), 1.0);
        assert_eq!(pedal(0, false), 0.0);
        assert_eq!(pedal(65535, false), 1.0);
        assert_eq!(pedal(65535, true), 0.0);
        assert_eq!(pedal(0, true), 1.0);
        assert!((pedal(32768, false) - 0.5).abs() < 0.02);
    }

    #[test]
    fn a_reading_becomes_controls() {
        let c = Config::parse("accel=Z,brake=Y,view=3,shift_up=5,shift_down=6,intrusion=2");
        let wheel = Raw { axes: [65535, 0, 0, 0, 0, 0], buttons: 0b00_0110 };
        let pedals = Raw { axes: [0, 65535, 65535, 0, 0, 0], buttons: 0 };
        let (s, down, up) = sample(&c, &wheel, &pedals);
        assert!(s.steer > 0.99 && s.accel == 1.0 && s.brake == 1.0);
        assert!(s.intrusion && s.view && !down && !up);
        let (_, down, up) = sample(&c, &Raw { buttons: 0b11_0000, ..wheel }, &pedals);
        assert!(up && down);
        // Unset buttons (0) and numbers past 32 never fire.
        let (s, _, _) = sample(&Config::default(), &Raw { buttons: u32::MAX, ..wheel }, &pedals);
        assert!(!s.view && !s.intrusion);
    }

    #[test]
    fn a_gearbox_gives_the_gear_of_the_pressed_button() {
        let c = Config::parse("shifter=1234:5678,gear1=1,gear2=2,gear3=3,gear4=4,gear5=5,gear6=6,gear9=1");
        assert_eq!(c.shifter, Pick::Ids(0x1234, 0x5678));
        assert_eq!(c.gears, [1, 2, 3, 4, 5, 6]);
        let gearbox = Device { vendor: 0x1234, product: 0x5678, axes: 0, buttons: 8 };
        assert_eq!(choose_shifter(&[CAMMUS, gearbox], &c), Some(1));
        assert_eq!(choose_shifter(&[CAMMUS], &c), None);
        assert_eq!(choose_shifter(&[gearbox], &Config::default()), None);
        assert_eq!(h_gear(&c, &Raw { axes: [0; 6], buttons: 0b000100 }), 3);
        assert_eq!(h_gear(&c, &Raw { axes: [0; 6], buttons: 0 }), 0);
        assert_eq!(h_gear(&Config::default(), &Raw { axes: [0; 6], buttons: u32::MAX }), 0);
    }
}
