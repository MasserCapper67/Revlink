//! F-Zero AX (Sega Triforce) on our own build of Dolphin (`tools/dolphin`).
//!
//! Everything here is about files Dolphin reads from its user folder: its
//! settings, the pad mapping, the per-game patch that sets the cabinet number
//! and how many cabinets are linked, and the Sega boot image. The disc image
//! is only read.
//!
//! The link protocol facts (the patch offsets and instruction words) are the
//! ones documented by jurulz/fzero-ax-lan (GPL-2.0-or-later) for Rev E; the
//! code below is written fresh, and the words around each site are checked against the image.

use crate::input::{Device, InputConfig, PadButton, WheelConfig};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The id in the disc header of the Japanese arcade disc.
pub const DISC_ID: &[u8] = b"GFZJ8P";
/// The id Dolphin gives the game: per-game settings use it.
pub const DOLPHIN_GAME_ID: &str = "GGGE6E";
/// Bytes of `main.dol` of Rev E, the only revision these patches know.
const DOL_SIZE: usize = 3_402_368;
/// File offsets, in `main.dol`, of the three places that set the cabinet
/// number and the number of linked cabinets.
const PATCH_SITES: [usize; 3] = [0x1786C8, 0x1787C4, 0x1788AC];
/// Most cabinets of one link group.
pub const MAX_LINKS: u8 = 4;
/// The loopback address of cabinet `n` (1 based) is `127.0.0.(BASE + n)`.
/// Matches the bridge's seat addresses (`127.0.0.(10 + slot)` for 0 based
/// slots) plus one: cabinet 1 is slot 0 on `.10`'s next neighbour.
pub const LOOPBACK_BASE: u8 = 10;
/// Proxy addresses start here (+ 1 + slot); see `proxy_address`.
pub const PROXY_BASE: u8 = 30;

#[derive(Debug, thiserror::Error)]
pub enum TriforceError {
    #[error("{0} is not an F-Zero AX (GFZJ8P) disc image")]
    NotAnImage(PathBuf),
    #[error("{0} is truncated")]
    Truncated(PathBuf),
    #[error("this disc image is not F-Zero AX Rev E, the only one the cabinet link patch knows")]
    UnknownRevision,
    #[error("{0} to {1} cabinets can be linked")]
    LinkCount(u8, u8),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> TriforceError + '_ {
    move |source| TriforceError::Io { path: path.to_owned(), source }
}

/// Whether `path` starts with the F-Zero AX disc header.
pub fn is_image(path: &Path) -> bool {
    let mut id = [0u8; 6];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut id)).is_ok() && id == DISC_ID
}

/// The F-Zero AX disc image in `dir`, whatever it is called: dumps come
/// under many file names.
pub fn find_image(dir: &Path) -> Option<PathBuf> {
    let mut images: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso") || e.eq_ignore_ascii_case("gcm")))
        .collect();
    images.sort();
    images.into_iter().find(|p| is_image(p))
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// The `main.dol` of the disc image, which sits where the header says.
pub fn read_dol(image: &Path) -> Result<Vec<u8>, TriforceError> {
    let mut file = fs::File::open(image).map_err(io_err(image))?;
    let mut header = [0u8; 0x440];
    if file.read_exact(&mut header).is_err() || !header.starts_with(DISC_ID) {
        return Err(TriforceError::NotAnImage(image.to_owned()));
    }
    file.seek(SeekFrom::Start(u64::from(word(&header, 0x420)))).map_err(io_err(image))?;
    let mut dol = vec![0u8; DOL_SIZE];
    file.read_exact(&mut dol).map_err(|_| TriforceError::Truncated(image.to_owned()))?;
    Ok(dol)
}

/// Where the game keeps `offset` of the file once loaded.
fn ram_address(dol: &[u8], offset: usize) -> Option<u32> {
    (0..18).find_map(|i| {
        let start = word(dol, 4 * i) as usize;
        let address = word(dol, 0x48 + 4 * i);
        let size = word(dol, 0x90 + 4 * i) as usize;
        (size != 0 && (start..start + size).contains(&offset)).then(|| address + (offset - start) as u32)
    })
}

/// `stb rS, disp(r7)`.
fn stb_r7(register: u32, disp: u32) -> u32 {
    0x9807_0000 | register << 21 | disp
}

/// The `[OnFrame]` lines of the game's Dolphin settings that make this
/// cabinet number `number` (0 based) of `links`, as the game's own
/// defaults. They only count while the cabinet has no saved settings.
pub fn cabinet_patch(dol: &[u8], number: u8, links: u8) -> Result<Vec<String>, TriforceError> {
    if !(2..=MAX_LINKS).contains(&links) || number >= links {
        return Err(TriforceError::LinkCount(2, MAX_LINKS));
    }
    if dol.len() != DOL_SIZE {
        return Err(TriforceError::UnknownRevision);
    }
    // The registers the game happens to hold 1 and 2 in; 3 needs a new load.
    let register = |n: u8| u32::from(4 + n.min(2));
    let last = links - 1;
    let needs_three = number == 3 || last == 3;
    let words = [
        if needs_three { 0x3800_0003 } else { 0x9887_0002 },
        stb_r7(if number == 3 { 0 } else { register(number) }, 3),
        stb_r7(if last == 3 { 0 } else { register(last) }, 4),
    ];
    let mut lines = Vec::new();
    for site in PATCH_SITES {
        if site < 4 || site + 16 > dol.len() || word(dol, site - 4) != 0x3880_0000 || word(dol, site + 12) != 0x3860_005F {
            return Err(TriforceError::UnknownRevision);
        }
        for (i, w) in words.iter().enumerate() {
            let at = ram_address(dol, site + 4 * i).ok_or(TriforceError::UnknownRevision)?;
            lines.push(format!("0x{at:08X}:dword:0x{w:08X}"));
        }
    }
    Ok(lines)
}

/// The loopback address of cabinet `number` (0 based).
pub fn cabinet_address(number: u8) -> String {
    format!("127.0.0.{}", LOOPBACK_BASE + 1 + number)
}

/// `[Core] TriforceIPRedirections`: the addresses the game uses between
/// cabinets (`192.168.11.n`) on this PC's loopback addresses.
pub fn redirections(links: u8) -> String {
    (0..links).map(|n| format!("192.168.11.{}={}", n + 1, cabinet_address(n))).collect::<Vec<_>>().join(",")
}

/// Online, the other cabinets are on other PCs. This cabinet keeps its own
/// loopback address; each other cabinet `n` is the address revlink's link
/// proxy listens on (`proxy_address`), which carries what the game sends it.
pub fn online_redirections(own: u8, links: u8) -> String {
    (0..links)
        .map(|n| format!("192.168.11.{}={}", n + 1, if n == own { cabinet_address(n) } else { proxy_address(own, n) }))
        .collect::<Vec<_>>()
        .join(",")
}

/// The address the link proxy of the player in slot `own` listens on for
/// the cabinet in slot `target` (`127.0.0.31` and up, four per player), apart
/// from every cabinet's own address and from the other players' proxies, so
/// that several players can share a PC.
pub fn proxy_address(own: u8, target: u8) -> String {
    format!("127.0.0.{}", PROXY_BASE + 1 + own * 4 + target)
}

/// The link's UDP port.
pub const LINK_PORT: u16 = 58505;

/// Dolphin's `Dolphin.ini` for one cabinet. Written on every start. `online`
/// says the other cabinets are reached through the link proxy.
pub fn dolphin_ini(links: u8, number: u8, fullscreen: bool, online: bool) -> String {
    let mut ini = String::from("[Core]\n");
    if links >= 2 {
        let table = if online { online_redirections(number, links) } else { redirections(links) };
        ini += &format!("TriforceIPRedirections = {table}\n");
    }
    // SI device 11 is the Triforce's media board.
    ini += "SIDevice0 = 11\nSIDevice1 = 0\nSIDevice2 = 0\nSIDevice3 = 0\nSkipIPL = True\n";
    ini += &format!("[Display]\nFullscreen = {}\n", if fullscreen { "True" } else { "False" });
    if !fullscreen && links >= 2 && !online {
        // Windows side by side, one per cabinet, so that they can be told apart.
        ini += &format!(
            "RenderWindowAutoSize = False\nRenderWindowWidth = 640\nRenderWindowHeight = 480\nRenderWindowXPos = {}\nRenderWindowYPos = 60\n",
            20 + 660 * i32::from(number)
        );
    }
    // No usage statistics and no first-run question.
    ini += "[Analytics]\nEnabled = False\nPermissionAsked = True\n";
    ini += "[Interface]\nConfirmStop = False\nUsePanicHandlers = False\n";
    // Two cabinets on one PC must not both react to the same keys.
    ini += "[Input]\nBackgroundInput = False\n";
    ini += "[DSP]\nDSPThread = True\n";
    ini
}

/// The game's own Dolphin settings: the cabinet number patch, when linked.
pub fn game_settings(patch: &[String]) -> String {
    if patch.is_empty() {
        return String::new();
    }
    format!("[OnFrame]\n$Revlink cabinet\n{}\n[OnFrame_Enabled]\n$Revlink cabinet\n", patch.join("\n"))
}

/// Which of Dolphin's input back ends the pad mapping is written for. The
/// same device and control have different names in each.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Api {
    /// Windows: everything through DirectInput (`DInput/0/<name>`, axes
    /// `Axis X`, keys `LEFT`).
    #[default]
    DInput,
    /// Linux: the keyboard through XInput2 (keys named as X keysyms, `Left`),
    /// wheels and pedals through evdev (`evdev/0/<kernel name>`, axes and
    /// buttons numbered: `Axis 0`, `Button 3`). Names checked against the
    /// device list our build logs (category `CI`).
    Linux,
}

impl Api {
    /// The back end of the system the launcher runs on.
    pub const HOST: Api = if cfg!(windows) { Api::DInput } else { Api::Linux };

    fn keyboard(self) -> &'static str {
        match self {
            Api::DInput => "DInput/0/Keyboard Mouse",
            // The X server's master keyboard and pointer pair.
            Api::Linux => "XInput2/0/Virtual core pointer",
        }
    }

    /// Dolphin's device for a wheel or pedals known by `name`.
    fn device(self, name: &str) -> String {
        match self {
            Api::DInput => format!("DInput/0/{name}"),
            Api::Linux => format!("evdev/0/{name}"),
        }
    }

    /// Dolphin's name for a key bound with one of the launcher's key codes
    /// (Windows virtual-key codes).
    fn key(self, vk: u8) -> Option<String> {
        let (dinput, x11) = match vk {
            b'A'..=b'Z' | b'0'..=b'9' => return Some((vk as char).to_string()),
            0x20 => ("SPACE", "space"),
            0x0D => ("RETURN", "Return"),
            0x09 => ("TAB", "Tab"),
            0x10 => ("LSHIFT", "Shift_L"),
            0x11 => ("LCONTROL", "Control_L"),
            0x12 => ("LMENU", "Alt_L"),
            0x25 => ("LEFT", "Left"),
            0x26 => ("UP", "Up"),
            0x27 => ("RIGHT", "Right"),
            0x28 => ("DOWN", "Down"),
            0x21 => ("PRIOR", "Prior"),
            0x22 => ("NEXT", "Next"),
            0x24 => ("HOME", "Home"),
            0x23 => ("END", "End"),
            0xBC => ("COMMA", "comma"),
            0xBE => ("PERIOD", "period"),
            _ => return None,
        };
        Some(match self {
            Api::DInput => dinput,
            Api::Linux => x11,
        }
        .to_owned())
    }

    /// Dolphin's name, without the `+`/`-` half, for the axis a wheel setting
    /// names.
    fn axis(self, axis: &str) -> Option<String> {
        let axis = axis.to_ascii_uppercase();
        match self {
            Api::DInput => dinput_axis(&axis).map(str::to_owned),
            // The launcher's slots are the joystick axes in the kernel's
            // order (`/dev/input/js*`), which is also the order evdev axes
            // are numbered in Dolphin (both count the axes the device has,
            // lowest event code first). Dolphin skips codes from ABS_MISC
            // (0x28) up, which the kernel gives HID usages it does not
            // know; a pedal there has no Dolphin axis.
            Api::Linux => JOYSTICK_AXES.iter().position(|a| *a == axis).map(|n| format!("Axis {n}")),
        }
    }
}

/// The launcher's names for the first six joystick axes, in order (the
/// wheel settings' slots, `crates/app/src/wheel_ui.rs`).
const JOYSTICK_AXES: [&str; 6] = ["X", "Y", "Z", "RZ", "S0", "S1"];

/// What the player's pad, wheel or keyboard is called to Dolphin.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceNames {
    pub api: Api,
    /// Name of the wheel base (DirectInput's on Windows, the kernel's on Linux).
    pub wheel: Option<String>,
    /// Name of the pedals, when they are a separate device.
    pub pedals: Option<String>,
    /// Dolphin's number for the launcher's wheel button `n` (from 1) at
    /// `n - 1`, when it is not simply `n - 1` (Linux: the kernel's joystick
    /// numbers the buttons in another order than evdev).
    pub buttons: Vec<u16>,
    /// Separate pedals were picked but are not plugged in: their axes are
    /// left out, so they never fall back to the wheel's own axes (one
    /// resting at its centre would read as half throttle).
    pub pedals_missing: bool,
    /// What the lookup could not find, for the launch log.
    pub notes: Vec<String>,
    /// Linux: the game pad, with the event codes it has.
    pub pad: Option<KernelPad>,
}

/// A game pad as the kernel offers it (Linux): its name, and the key and
/// axis codes it has, from which evdev's (and so Dolphin's) numbering
/// follows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KernelPad {
    pub name: String,
    pub keys: Vec<u16>,
    pub abs: Vec<u16>,
}

/// One input of a pad that the mapping uses.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PadInput {
    Button(PadButton),
    SteerLeft,
    SteerRight,
    StickUp,
    StickDown,
    TriggerL,
    TriggerR,
}

impl KernelPad {
    /// Dolphin's number for a key code: evdev counts every key code the
    /// device has, lowest first.
    fn button(&self, code: u16) -> Option<usize> {
        let mut keys = self.keys.clone();
        keys.sort_unstable();
        keys.dedup();
        keys.iter().position(|k| *k == code)
    }

    /// Dolphin's number for an axis code: evdev counts the axis codes below
    /// ABS_MISC the device has, lowest first.
    fn axis(&self, code: u16) -> Option<usize> {
        let mut abs: Vec<u16> = self.abs.iter().copied().filter(|a| *a < 0x28).collect();
        abs.sort_unstable();
        abs.dedup();
        abs.iter().position(|a| *a == code)
    }

    /// Dolphin's evdev name for an input. Buttons by the codes the kernel's
    /// Xbox driver (`xpad`) reports: X is BTN_X (0x133) and Y is BTN_Y
    /// (0x134), whatever their BTN_NORTH/WEST aliases suggest. The D-pad is
    /// four buttons on some pads and two hat axes on others (xpad).
    fn evdev(&self, input: PadInput) -> Option<String> {
        const ABS_X: u16 = 0x00;
        const ABS_Y: u16 = 0x01;
        const ABS_Z: u16 = 0x02;
        const ABS_RZ: u16 = 0x05;
        const ABS_HAT0X: u16 = 0x10;
        const ABS_HAT0Y: u16 = 0x11;
        let axis = |code: u16, sign: char| self.axis(code).map(|n| format!("Axis {n}{sign}"));
        let trigger = |code: u16, button: u16| self.axis(code).map(|n| format!("Full Axis {n}+")).or_else(|| self.button(button).map(|n| format!("Button {n}")));
        match input {
            PadInput::Button(b) => {
                let (code, hat) = match b {
                    PadButton::None => return None,
                    PadButton::A => (0x130, None),
                    PadButton::B => (0x131, None),
                    PadButton::X => (0x133, None),
                    PadButton::Y => (0x134, None),
                    PadButton::Lb => (0x136, None),
                    PadButton::Rb => (0x137, None),
                    PadButton::Back => (0x13A, None),
                    PadButton::Start => (0x13B, None),
                    PadButton::LeftStick => (0x13D, None),
                    PadButton::RightStick => (0x13E, None),
                    PadButton::Up => (0x220, Some((ABS_HAT0Y, '-'))),
                    PadButton::Down => (0x221, Some((ABS_HAT0Y, '+'))),
                    PadButton::Left => (0x222, Some((ABS_HAT0X, '-'))),
                    PadButton::Right => (0x223, Some((ABS_HAT0X, '+'))),
                };
                self.button(code).map(|n| format!("Button {n}")).or_else(|| hat.and_then(|(a, sign)| axis(a, sign)))
            }
            PadInput::SteerLeft => axis(ABS_X, '-'),
            PadInput::SteerRight => axis(ABS_X, '+'),
            // evdev's Y grows downwards.
            PadInput::StickUp => axis(ABS_Y, '-'),
            PadInput::StickDown => axis(ABS_Y, '+'),
            PadInput::TriggerL => trigger(ABS_Z, 0x138),
            PadInput::TriggerR => trigger(ABS_RZ, 0x139),
        }
    }
}

/// Dolphin's name for a pad input, relative to the pad's device: XInput's
/// on Windows, evdev's (from the pad's codes) on Linux.
fn pad_input(api: Api, pad: Option<&KernelPad>, input: PadInput) -> Option<String> {
    let name = match api {
        Api::DInput => match input {
            PadInput::Button(b) => match b {
                PadButton::None => return None,
                PadButton::A => "Button A",
                PadButton::B => "Button B",
                PadButton::X => "Button X",
                PadButton::Y => "Button Y",
                PadButton::Lb => "Shoulder L",
                PadButton::Rb => "Shoulder R",
                PadButton::Back => "Back",
                PadButton::Start => "Start",
                PadButton::LeftStick => "Thumb L",
                PadButton::RightStick => "Thumb R",
                PadButton::Up => "Pad N",
                PadButton::Down => "Pad S",
                PadButton::Left => "Pad W",
                PadButton::Right => "Pad E",
            }
            .to_owned(),
            PadInput::SteerLeft => "Left X-".to_owned(),
            PadInput::SteerRight => "Left X+".to_owned(),
            PadInput::StickUp => "Left Y+".to_owned(),
            PadInput::StickDown => "Left Y-".to_owned(),
            PadInput::TriggerL => "Trigger L".to_owned(),
            PadInput::TriggerR => "Trigger R".to_owned(),
        },
        Api::Linux => pad?.evdev(input)?,
    };
    Some(format!("`{name}`"))
}

impl DeviceNames {
    /// Dolphin's number for the launcher's wheel button `n` (from 1).
    fn button(&self, n: u8) -> u16 {
        let n = u16::from(n) - 1;
        self.buttons.get(usize::from(n)).copied().unwrap_or(n)
    }
}

/// Joins alternatives into one Dolphin expression.
fn any(parts: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" | "))
}

/// DirectInput's name for the axis a wheel setting names.
fn dinput_axis(axis: &str) -> Option<&'static str> {
    Some(match axis {
        "X" => "Axis X",
        "Y" => "Axis Y",
        "Z" => "Axis Z",
        "RX" => "Axis Xr",
        "RY" => "Axis Yr",
        "RZ" => "Axis Zr",
        "S0" => "Slider 0",
        "S1" => "Slider 1",
        _ => return None,
    })
}

/// `GCPadNew.ini` for the player's controls. A control left out is simply
/// not mapped. The second value says what had to be left out, for the log.
pub fn pad_ini(input: &InputConfig, names: &DeviceNames) -> (String, Vec<String>) {
    let mut notes = names.notes.clone();
    let mut lines: Vec<(&str, Option<String>)> = Vec::new();
    let api = names.api;
    let keyboard = api.keyboard();
    // An expression for a key of the keyboard, whatever the pad's own device.
    let kb = |vk: u8| api.key(vk).map(|n| format!("`{keyboard}:{n}`"));
    let mut device = keyboard.to_owned();

    // The cabinet's own controls: a key in every mode, and a wheel button
    // when a wheel drives (0 = none).
    let arc = &input.arcade;
    let wheel_button = |n: u8| -> Option<String> {
        match (input.device, &names.wheel) {
            (Device::Wheel, Some(wheel)) if n > 0 => Some(format!("`{}:Button {}`", api.device(wheel), names.button(n))),
            _ => None,
        }
    };
    // With a pad, the pad button the player picked (`ArcadeConfig::pads`,
    // in the order of `fields_mut`).
    let pads = arc.pads();
    let pad = names.pad.as_ref();
    let pad_button = |i: usize| match input.device {
        Device::Controller => pad_input(api, pad, PadInput::Button(pads[i])),
        _ => None,
    };
    let bind = |i: usize, b: crate::input::Binding| any([wheel_button(b.button), pad_button(i), kb(b.key)]);
    let switches = [
        ("Triforce/Test", bind(1, arc.test)),
        ("Triforce/Service", bind(2, arc.service)),
        ("Triforce/Coin", bind(0, arc.coin)),
    ];
    let boost = bind(3, arc.boost);
    let views = [bind(6, arc.view1), bind(7, arc.view2), bind(8, arc.view3), bind(9, arc.view4)];
    let handle = [bind(4, arc.handle_up), bind(5, arc.handle_down)];

    match input.device {
        Device::Keyboard => {
            let k = &input.keyboard;
            lines.extend([
                    ("Main Stick/Left", kb(k.steer_left)),
                    ("Main Stick/Right", kb(k.steer_right)),
                    ("Triggers/R", kb(k.accel)),
                    ("Triggers/R-Analog", kb(k.accel)),
                    ("Triggers/L", kb(k.brake)),
                    ("Triggers/L-Analog", kb(k.brake)),
                    ("Buttons/Start", kb(k.start)),
                    ("Buttons/A", boost.clone()),
                    ("Buttons/X", kb(k.shift_down)),
                    ("Buttons/Y", kb(k.shift_up)),
                    ("D-Pad/Right", views[0].clone()),
                    ("D-Pad/Left", views[1].clone()),
                ]);
            lines.push(("D-Pad/Up", views[2].clone()));
            lines.push(("D-Pad/Down", views[3].clone()));
            lines.push(("Main Stick/Up", handle[0].clone()));
            lines.push(("Main Stick/Down", handle[1].clone()));
        }
        Device::Controller if api == Api::Linux && pad.is_none() => {
            notes.push("no game pad is plugged in, so the keyboard keys are used instead".to_owned());
            return pad_ini(&InputConfig { device: Device::Keyboard, ..input.clone() }, names).with_notes(notes);
        }
        Device::Controller => {
            device = match pad {
                Some(p) if api == Api::Linux => api.device(&p.name),
                _ => "XInput/0/Gamepad".to_owned(),
            };
            // Fixed: the left stick steers (and tilts the handle), the
            // triggers are gas and brake, the bumpers the paddles.
            let p = |i: PadInput| pad_input(api, pad, i);
            lines.extend([
                    ("Main Stick/Left", any([p(PadInput::SteerLeft), kb(input.keyboard.steer_left)])),
                    ("Main Stick/Right", any([p(PadInput::SteerRight), kb(input.keyboard.steer_right)])),
                    ("Triggers/R", p(PadInput::TriggerR)),
                    ("Triggers/R-Analog", p(PadInput::TriggerR)),
                    ("Triggers/L", p(PadInput::TriggerL)),
                    ("Triggers/L-Analog", p(PadInput::TriggerL)),
                    ("Buttons/Start", p(PadInput::Button(PadButton::Start))),
                    ("Buttons/A", boost.clone()),
                    ("Buttons/X", p(PadInput::Button(PadButton::Lb))),
                    ("Buttons/Y", p(PadInput::Button(PadButton::Rb))),
                    ("D-Pad/Right", views[0].clone()),
                    ("D-Pad/Left", views[1].clone()),
                ]);
            lines.push(("D-Pad/Up", views[2].clone()));
            lines.push(("D-Pad/Down", views[3].clone()));
            lines.push(("Main Stick/Up", any([p(PadInput::StickUp), handle[0].clone()])));
            lines.push(("Main Stick/Down", any([p(PadInput::StickDown), handle[1].clone()])));
        }
        Device::Wheel => {
            let w: &WheelConfig = &input.wheel;
            match &names.wheel {
                None => {
                    notes.push("the wheel's name for Dolphin is unknown, so the keyboard keys are used instead".to_owned());
                    return pad_ini(&InputConfig { device: Device::Keyboard, ..input.clone() }, names).with_notes(notes);
                }
                Some(wheel) => {
                    device = api.device(wheel);
                    let pedals = names.pedals.as_ref().unwrap_or(wheel);
                    let pedal_expr = |axis: &str, reversed: bool, what: &str, notes: &mut Vec<String>| -> Option<String> {
                        if names.pedals_missing {
                            notes.push(format!("{what}: the pedals are not plugged in, so only its key works"));
                            return None;
                        }
                        let Some(name) = api.axis(axis) else {
                            notes.push(format!("{what}: Dolphin has no name for the axis {axis:?}"));
                            return None;
                        };
                        // The whole travel of the axis, 0 to 1. A reversed
                        // pedal rests at the other end.
                        let sign = if reversed { '-' } else { '+' };
                        Some(format!("`{}:Full {name}{sign}`", api.device(pedals)))
                    };
                    let accel = pedal_expr(&w.accel_axis, w.reverse_accel, "accelerator", &mut notes);
                    let brake = pedal_expr(&w.brake_axis, w.reverse_brake, "brake", &mut notes);
                    let button = |n: u8| wheel_button(n);
                    let steer = api.axis("X").map(|x| format!("`{}:{x}", api.device(wheel)));
                    lines.extend([
                            // Each control also answers to its key, so a wheel that
                            // is unplugged (or that Dolphin names differently from
                            // Windows) still leaves the game playable.
                            ("Main Stick/Left", any([steer.as_ref().map(|s| format!("{s}-`")), kb(input.keyboard.steer_left)])),
                            ("Main Stick/Right", any([steer.as_ref().map(|s| format!("{s}+`")), kb(input.keyboard.steer_right)])),
                            ("Triggers/R", any([accel.clone(), kb(input.keyboard.accel)])),
                            ("Triggers/R-Analog", any([accel, kb(input.keyboard.accel)])),
                            ("Triggers/L", any([brake.clone(), kb(input.keyboard.brake)])),
                            ("Triggers/L-Analog", any([brake, kb(input.keyboard.brake)])),
                            ("Buttons/Start", any([button(w.start), kb(input.keyboard.start)])),
                            ("Buttons/A", boost.clone()),
                            ("Buttons/X", any([button(w.shift_down), kb(input.keyboard.shift_down)])),
                            ("Buttons/Y", any([button(w.shift_up), kb(input.keyboard.shift_up)])),
                            ("D-Pad/Right", views[0].clone()),
                            ("D-Pad/Left", views[1].clone()),
                        ]);
                    lines.push(("D-Pad/Up", views[2].clone()));
                    lines.push(("D-Pad/Down", views[3].clone()));
                    // The cabinet's handle tilts up and down; the calibration
                    // asks for both. A wheel has no such control, so buttons
                    // stand in for it.
                    lines.push(("Main Stick/Up", handle[0].clone()));
                    lines.push(("Main Stick/Down", handle[1].clone()));
                }
            }
        }
    }
    lines.extend(switches);

    // Two controls on the same key or button would both fire.
    let mut owners: std::collections::BTreeMap<String, Vec<&str>> = Default::default();
    for (name, expr) in lines.iter().map(|(n, e)| (*n, e)) {
        let control = name.trim_end_matches("-Analog");
        for token in expr.iter().flat_map(|e| e.split(" | ")) {
            let list = owners.entry(token.to_owned()).or_default();
            if !list.contains(&control) {
                list.push(control);
            }
        }
    }
    for (token, controls) in owners.iter().filter(|(_, c)| c.len() > 1) {
        notes.push(format!("{token} is used by more than one control: {}", controls.join(", ")));
    }

    let mut ini = format!("[GCPad1]\nDevice = {device}\n");
    for (name, expr) in lines {
        match expr {
            Some(e) => ini += &format!("{name} = {e}\n"),
            None => notes.push(format!("{name} is not mapped")),
        }
    }
    (ini, notes)
}

trait WithNotes {
    fn with_notes(self, more: Vec<String>) -> Self;
}

impl WithNotes for (String, Vec<String>) {
    fn with_notes(mut self, mut more: Vec<String>) -> Self {
        more.append(&mut self.1);
        self.1 = more;
        self
    }
}

/// The product name Windows has registered for a USB game device with
/// `vendor:product` ids in hex (for example `3416:0301`), which is the name
/// DirectInput, and so Dolphin, shows for it.
#[cfg(windows)]
pub fn oem_name(ids: &str) -> Option<String> {
    let (vendor, product) = split_ids(ids)?;
    let key = format!(r"HKCU\System\CurrentControlSet\Control\MediaProperties\PrivateProperties\Joystick\OEM\VID_{vendor}&PID_{product}");
    let out = std::process::Command::new("reg").args(["query", &key, "/v", "OEMName"]).output().ok()?;
    parse_reg_value(&String::from_utf8_lossy(&out.stdout))
}

/// `vendor:product` in hex as two upper-case 4 digit strings.
fn split_ids(ids: &str) -> Option<(String, String)> {
    let (vendor, product) = ids.trim().split_once(':')?;
    let ok = |s: &str| s.len() == 4 && s.chars().all(|c| c.is_ascii_hexdigit());
    (ok(vendor) && ok(product)).then(|| (vendor.to_ascii_uppercase(), product.to_ascii_uppercase()))
}

/// The value of `OEMName` in the output of `reg query`.
#[cfg(any(windows, test))]
fn parse_reg_value(text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.trim_start().starts_with("OEMName"))?;
    let (_, value) = line.trim().split_once("REG_SZ")?;
    Some(value.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Bits in the kernel's `long`, the word of sysfs capability bitmaps.
#[cfg(any(target_os = "linux", test))]
const LONG_BITS: usize = if cfg!(target_os = "linux") { std::ffi::c_ulong::BITS as usize } else { 64 };

/// The event codes set in a capability bitmap from sysfs
/// (`capabilities/key`): hex words of the kernel's `long`, most significant
/// first, with leading zero words left out.
#[cfg(any(target_os = "linux", test))]
fn parse_caps(text: &str) -> Vec<u16> {
    let mut codes = Vec::new();
    for (n, word) in text.split_whitespace().rev().enumerate() {
        let Ok(bits) = u64::from_str_radix(word, 16) else { return Vec::new() };
        codes.extend((0..LONG_BITS).filter(|b| bits >> b & 1 == 1).map(|b| (n * LONG_BITS + b) as u16));
    }
    codes
}

/// Dolphin's evdev button number for each of the kernel joystick's buttons
/// (the launcher's numbering), given every key code the device has. The
/// joystick driver (`drivers/input/joydev.c`) counts the codes from
/// `BTN_JOYSTICK` up first, then those from `BTN_MISC` to below it; Dolphin
/// counts every key code, lowest first (`evdev.cpp`).
#[cfg(any(target_os = "linux", test))]
fn joystick_to_evdev_buttons(keys: &[u16]) -> Vec<u16> {
    const BTN_MISC: u16 = 0x100;
    const BTN_JOYSTICK: u16 = 0x120;
    let mut all = keys.to_vec();
    all.sort_unstable();
    all.dedup();
    let joystick = all.iter().filter(|&&k| k >= BTN_JOYSTICK).chain(all.iter().filter(|&&k| (BTN_MISC..BTN_JOYSTICK).contains(&k)));
    joystick.filter_map(|k| all.iter().position(|a| a == k).map(|n| n as u16)).collect()
}

/// A game device the kernel offers as a joystick: its name (the one evdev,
/// and so Dolphin, shows) and its key codes.
#[cfg(target_os = "linux")]
fn kernel_device(ids: &str) -> Option<(String, Vec<u16>)> {
    let (vendor, product) = split_ids(ids)?;
    let read = |dir: &Path, file: &str| fs::read_to_string(dir.join(file)).ok().map(|t| t.trim().to_owned());
    fs::read_dir("/sys/class/input").ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("js")).find_map(|e| {
        let dir = e.path().join("device");
        let same = |file: &str, want: &str| read(&dir, file).is_some_and(|v| v.eq_ignore_ascii_case(want));
        if !(same("id/vendor", &vendor) && same("id/product", &product)) {
            return None;
        }
        Some((read(&dir, "name")?, parse_caps(&read(&dir, "capabilities/key").unwrap_or_default())))
    })
}

/// The first game pad the kernel offers (a joystick with BTN_SOUTH, the
/// "A" button), with its key and axis codes.
#[cfg(target_os = "linux")]
fn kernel_pad() -> Option<KernelPad> {
    let read = |dir: &Path, file: &str| fs::read_to_string(dir.join(file)).ok().map(|t| t.trim().to_owned());
    let mut nodes: Vec<PathBuf> = fs::read_dir("/sys/class/input").ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("js")).map(|e| e.path().join("device")).collect();
    // js0 before js1 (and js2 before js10).
    nodes.sort_by_key(|d| d.parent().and_then(|p| p.file_name()).and_then(|n| n.to_string_lossy()[2..].parse::<u32>().ok()));
    nodes.iter().find_map(|dir| {
        let keys = parse_caps(&read(dir, "capabilities/key")?);
        keys.contains(&0x130).then(|| KernelPad { name: read(dir, "name").unwrap_or_default(), keys, abs: parse_caps(&read(dir, "capabilities/abs").unwrap_or_default()) })
    })
}

/// The names of the wheel and pedals to give Dolphin. On Windows the name
/// Windows registered for the ids; on Linux the kernel's name for the
/// plugged-in device with those ids, and its button numbering. The name
/// typed in the launcher's settings is a last resort, as it is often only
/// part of a name.
pub fn device_names(input: &InputConfig) -> DeviceNames {
    let mut names = DeviceNames { api: Api::HOST, ..Default::default() };
    #[cfg(target_os = "linux")]
    if input.device == Device::Controller {
        names.pad = kernel_pad();
    }
    if input.device != Device::Wheel {
        return names;
    }
    let w = &input.wheel;
    let typed = |name: &str| Some(name.trim().to_owned()).filter(|n| !n.is_empty());
    #[cfg(windows)]
    {
        names.wheel = oem_name(&w.wheel_ids).or_else(|| typed(&w.device_name));
        names.pedals = oem_name(&w.pedals_ids).or_else(|| typed(&w.pedals_name));
    }
    #[cfg(target_os = "linux")]
    {
        let wheel = kernel_device(&w.wheel_ids);
        names.buttons = wheel.as_ref().map(|(_, keys)| joystick_to_evdev_buttons(keys)).unwrap_or_default();
        names.wheel = wheel.map(|(name, _)| name).or_else(|| typed(&w.device_name));
        names.pedals = kernel_device(&w.pedals_ids).map(|(name, _)| name).or_else(|| typed(&w.pedals_name));
        names.pedals_missing = names.pedals.is_none() && split_ids(&w.pedals_ids).is_some() && split_ids(&w.pedals_ids) != split_ids(&w.wheel_ids);
        if names.wheel.is_some() && split_ids(&w.wheel_ids).is_some() && kernel_device(&w.wheel_ids).is_none() {
            names.notes.push(format!("the wheel {} is not plugged in; its typed name is used", w.wheel_ids.trim()));
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        names.wheel = typed(&w.device_name);
        names.pedals = typed(&w.pedals_name);
    }
    if names.pedals == names.wheel {
        names.pedals = None;
    }
    names
}

/// The launcher's own folders, and those of a development checkout: the
/// launcher's executable folder and up to three above it.
fn near_launcher() -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else { return Vec::new() };
    exe.ancestors().skip(1).take(4).map(Path::to_path_buf).collect()
}

/// A segaboot image (Sega's firmware, supplied by the player): named by
/// `REVLINK_SEGABOOT`, else `bios/segaboot.gcm` in the launcher's data
/// folder or next to the launcher.
pub fn find_segaboot(data_root: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("REVLINK_SEGABOOT").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    std::iter::once(data_root.to_path_buf()).chain(near_launcher()).map(|d| d.join("bios").join("segaboot.gcm")).find(|p| p.is_file())
}

/// Dolphin's executable on this system.
const DOLPHIN_EXE: &str = if cfg!(windows) { "Dolphin.exe" } else { "dolphin-emu" };

/// Dolphin's executable: `$REVLINK_DOLPHIN` (the file, or the folder that
/// holds it), else `dolphin/Dolphin.exe` (Linux: `dolphin/dolphin-emu`)
/// next to the launcher. Dolphin finds its `Sys` folder beside the
/// executable (on Linux through `/proc/self/exe`, so a link to the
/// executable alone would not do; link the folder).
pub fn find_dolphin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("REVLINK_DOLPHIN").map(PathBuf::from) {
        return if p.is_dir() { dolphin_in(&p) } else { p.parent().and_then(exe_in).filter(|e| *e == p || p.is_file()).map(|_| p) };
    }
    near_launcher().iter().find_map(|d| dolphin_in(&d.join("dolphin")).or_else(|| exe_in(&d.join("win64").join("dolphin"))))
}

/// Dolphin's executable in `dir` when `Sys` is beside it.
fn exe_in(dir: &Path) -> Option<PathBuf> {
    Some(dir.join(DOLPHIN_EXE)).filter(|p| p.is_file() && dir.join("Sys").is_dir())
}

/// Dolphin in a `dolphin` folder: the build's own folder, or the
/// self-contained Linux folder of the release packages (`usr/bin` with
/// `Sys`, Qt and the other libraries beside it in `usr/lib`).
fn dolphin_in(dir: &Path) -> Option<PathBuf> {
    exe_in(dir).or_else(|| exe_in(&dir.join("usr").join("bin")))
}

/// Dolphin's user folder for one cabinet. Each (cabinets linked, number)
/// pair has its own: the cabinet number and link count only take effect
/// while the cabinet has no saved settings.
pub fn user_dir(data_root: &Path, number: u8, links: u8) -> PathBuf {
    let name = if links < 2 { "solo".to_owned() } else { format!("link{links}-cabinet{}", number + 1) };
    data_root.join("games").join(crate::games::FZERO_AX).join("dolphin").join(name)
}

/// Writes the files Dolphin reads from `user`, creating it on first use.
/// Returns what had to be left out of the control mapping.
pub fn prepare_user_dir(
    user: &Path,
    image: &Path,
    segaboot: &Path,
    input: &InputConfig,
    number: u8,
    links: u8,
    fullscreen: bool,
    online: bool,
) -> Result<Vec<String>, TriforceError> {
    let patch = if links >= 2 { cabinet_patch(&read_dol(image)?, number, links)? } else { Vec::new() };
    for sub in ["Config", "GameSettings", "Triforce"] {
        fs::create_dir_all(user.join(sub)).map_err(io_err(&user.join(sub)))?;
    }
    let write = |rel: &str, text: String| {
        let path = user.join(rel);
        fs::write(&path, text).map_err(io_err(&path))
    };
    write("Config/Dolphin.ini", dolphin_ini(links, number, fullscreen, online))?;
    let (pad, notes) = pad_ini(input, &device_names(input));
    write("Config/GCPadNew.ini", pad)?;
    write(&format!("GameSettings/{DOLPHIN_GAME_ID}.ini"), game_settings(&patch))?;
    // Developer aid: Dolphin's own log of the cabinet link, in `Logs/dolphin.log`.
    if std::env::var_os("REVLINK_DOLPHIN_LOG").is_some_and(|v| v == "1") {
        write("Config/Logger.ini", "[Logs]\nAMMB_NET = True\nCI = True\n[Options]\nWriteToFile = True\nVerbosity = 4\n".to_owned())?;
    } else {
        // Left over from a start with the log on.
        let _ = fs::remove_file(user.join("Config/Logger.ini"));
    }
    let boot = user.join("Triforce").join("segaboot.gcm");
    let same = fs::read(&boot).ok().zip(fs::read(segaboot).ok()).is_some_and(|(a, b)| a == b);
    if !same {
        fs::copy(segaboot, &boot).map_err(io_err(&boot))?;
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dolphin_is_found_in_a_build_folder_and_in_a_self_contained_one() {
        let dir = std::env::temp_dir().join(format!("revlink-dolphin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let build = dir.join("build");
        fs::create_dir_all(build.join("Sys")).unwrap();
        assert_eq!(dolphin_in(&build), None, "no executable yet");
        fs::write(build.join(DOLPHIN_EXE), b"").unwrap();
        assert_eq!(dolphin_in(&build), Some(build.join(DOLPHIN_EXE)));
        let packed = dir.join("packed");
        fs::create_dir_all(packed.join("usr/bin/Sys")).unwrap();
        fs::write(packed.join("usr/bin").join(DOLPHIN_EXE), b"").unwrap();
        assert_eq!(dolphin_in(&packed), Some(packed.join("usr/bin").join(DOLPHIN_EXE)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A stand-in `main.dol`: one section that loads like the real one, with
    /// the words the patch expects around each site.
    fn fake_dol() -> Vec<u8> {
        let mut dol = vec![0u8; DOL_SIZE];
        let put = |dol: &mut Vec<u8>, at: usize, v: u32| dol[at..at + 4].copy_from_slice(&v.to_be_bytes());
        put(&mut dol, 0, 0x100); // section 0 starts in the file here
        put(&mut dol, 0x48, 0x8000_3100); // and loads here
        put(&mut dol, 0x90, (DOL_SIZE - 0x100) as u32);
        for site in PATCH_SITES {
            put(&mut dol, site - 4, 0x3880_0000);
            put(&mut dol, site + 12, 0x3860_005F);
        }
        dol
    }

    #[test]
    fn patch_for_two_cabinets() {
        let dol = fake_dol();
        let first = cabinet_patch(&dol, 0, 2).unwrap();
        assert_eq!(first.len(), 9);
        // 0x1786C8 loads at 0x8000_3100 + (0x1786C8 - 0x100).
        assert_eq!(first[0], "0x8017B6C8:dword:0x98870002");
        assert_eq!(first[1], "0x8017B6CC:dword:0x98870003");
        assert_eq!(first[2], "0x8017B6D0:dword:0x98A70004");
        let second = cabinet_patch(&dol, 1, 2).unwrap();
        assert_eq!(second[1], "0x8017B6CC:dword:0x98A70003");
    }

    #[test]
    fn patch_for_the_fourth_cabinet_loads_a_register() {
        let dol = fake_dol();
        let lines = cabinet_patch(&dol, 3, 4).unwrap();
        assert!(lines[0].ends_with("0x38000003"));
        assert!(lines[1].ends_with(&format!("0x{:08X}", 0x9807_0003u32)));
        assert!(lines[2].ends_with(&format!("0x{:08X}", 0x9807_0004u32)));
        // Three cabinets: cabinet 3 (number 2) uses r6, the last link index 2.
        let three = cabinet_patch(&dol, 2, 3).unwrap();
        assert!(three[1].ends_with("0x98C70003") && three[2].ends_with("0x98C70004"));
    }

    #[test]
    fn patch_refuses_what_it_does_not_know() {
        let mut dol = fake_dol();
        assert!(matches!(cabinet_patch(&dol, 0, 1), Err(TriforceError::LinkCount(..))));
        assert!(matches!(cabinet_patch(&dol, 2, 2), Err(TriforceError::LinkCount(..))));
        assert!(matches!(cabinet_patch(&dol, 0, 5), Err(TriforceError::LinkCount(..))));
        dol[PATCH_SITES[1] + 12] ^= 1;
        assert!(matches!(cabinet_patch(&dol, 0, 2), Err(TriforceError::UnknownRevision)));
        assert!(matches!(cabinet_patch(&dol[..100], 0, 2), Err(TriforceError::UnknownRevision)));
    }

    #[test]
    fn redirections_use_the_cabinet_addresses() {
        assert_eq!(redirections(2), "192.168.11.1=127.0.0.11,192.168.11.2=127.0.0.12");
        assert_eq!(cabinet_address(3), "127.0.0.14");
        assert!(dolphin_ini(2, 0, false, false).contains("TriforceIPRedirections = 192.168.11.1=127.0.0.11,"));
        assert!(!dolphin_ini(1, 0, false, false).contains("TriforceIPRedirections"));
        assert!(dolphin_ini(1, 0, true, false).contains("Fullscreen = True"));
        assert!(dolphin_ini(1, 0, true, false).contains("BackgroundInput = False"));
        assert!(dolphin_ini(2, 1, false, false).contains("RenderWindowXPos = 680"));
        assert!(!dolphin_ini(1, 0, false, false).contains("RenderWindowXPos"));
    }

    #[test]
    fn game_settings_only_when_linked() {
        assert_eq!(game_settings(&[]), "");
        let text = game_settings(&["0x80000000:dword:0x00000001".to_owned()]);
        assert!(text.starts_with("[OnFrame]\n") && text.contains("[OnFrame_Enabled]"));
    }

    #[test]
    fn user_folders_differ_by_cabinet() {
        let root = Path::new("/d");
        assert_ne!(user_dir(root, 0, 2), user_dir(root, 1, 2));
        assert_ne!(user_dir(root, 0, 2), user_dir(root, 0, 3));
        assert!(user_dir(root, 0, 1).ends_with("solo"));
        assert_eq!(user_dir(root, 0, 1), user_dir(root, 0, 0));
    }

    #[test]
    fn keyboard_mapping_uses_the_players_keys() {
        let mut input = InputConfig { device: Device::Keyboard, ..Default::default() };
        input.keyboard.accel = b'I';
        input.keyboard.steer_left = 0x25;
        let (ini, notes) = pad_ini(&input, &DeviceNames::default());
        assert!(ini.starts_with("[GCPad1]\nDevice = DInput/0/Keyboard Mouse\n"));
        assert!(ini.contains("Triggers/R-Analog = `DInput/0/Keyboard Mouse:I`\n"));
        assert!(ini.contains("Main Stick/Left = `DInput/0/Keyboard Mouse:LEFT`\n"));
        assert!(ini.contains("Triforce/Coin = `DInput/0/Keyboard Mouse:3`\n"));
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn wheel_mapping_uses_the_whole_pedal_travel() {
        let mut input = InputConfig { device: Device::Wheel, ..Default::default() };
        input.wheel.accel_axis = "X".into();
        input.wheel.brake_axis = "Y".into();
        input.wheel.reverse_brake = true;
        input.wheel.start = 18;
        let names = DeviceNames { wheel: Some("Some Wheel Base".into()), pedals: Some("Some Pedals".into()), ..Default::default() };
        let (ini, _) = pad_ini(&input, &names);
        assert!(ini.contains("Device = DInput/0/Some Wheel Base\n"));
        assert!(ini.contains("Main Stick/Left = `DInput/0/Some Wheel Base:Axis X-` | `DInput/0/Keyboard Mouse:A`\n"));
        assert!(ini.contains("Triggers/R-Analog = `DInput/0/Some Pedals:Full Axis X+` | `DInput/0/Keyboard Mouse:W`\n"));
        assert!(ini.contains("Triggers/L-Analog = `DInput/0/Some Pedals:Full Axis Y-` | `DInput/0/Keyboard Mouse:S`\n"));
        // Buttons are 1 based in the launcher and 0 based in Dolphin.
        assert!(ini.contains("Buttons/Start = `DInput/0/Some Wheel Base:Button 17` | `DInput/0/Keyboard Mouse:P`\n"));
        // No force feedback output is written.
        assert!(!ini.to_lowercase().contains("rumble") && !ini.to_lowercase().contains("motor"));
    }

    #[test]
    fn online_cabinets_reach_the_others_through_proxy_addresses() {
        assert_eq!(online_redirections(1, 3), "192.168.11.1=127.0.0.35,192.168.11.2=127.0.0.12,192.168.11.3=127.0.0.37");
        let ini = dolphin_ini(3, 1, true, true);
        assert!(ini.contains("TriforceIPRedirections = 192.168.11.1=127.0.0.35,192.168.11.2=127.0.0.12,"));
        // The local table and the window layout are what they were.
        assert!(dolphin_ini(2, 0, false, false).contains("TriforceIPRedirections = 192.168.11.1=127.0.0.11,192.168.11.2=127.0.0.12
"));
        assert!(!dolphin_ini(2, 1, false, true).contains("RenderWindowXPos"));
        // Every address a player binds differs from every other player's, so
        // players can share a PC (a player's own cabinet address included).
        let mut bound = std::collections::HashSet::new();
        for own in 0..4u8 {
            assert!(bound.insert(cabinet_address(own)));
            for target in (0..4u8).filter(|t| *t != own) {
                assert!(bound.insert(proxy_address(own, target)), "{own} {target}");
            }
        }
    }

    #[test]
    fn arcade_controls_answer_to_a_wheel_button_and_a_key() {
        let mut input = InputConfig { device: Device::Wheel, ..Default::default() };
        input.arcade.coin.button = 20;
        input.arcade.handle_up.button = 3;
        input.arcade.view2.key = 0;
        let names = DeviceNames { wheel: Some("W".into()), ..Default::default() };
        let (ini, _) = pad_ini(&input, &names);
        assert!(ini.contains("Triforce/Coin = `DInput/0/W:Button 19` | `DInput/0/Keyboard Mouse:3`
"));
        assert!(ini.contains("Main Stick/Up = `DInput/0/W:Button 2` | `DInput/0/Keyboard Mouse:R`
"));
        // Test has no button, only its key; a view without a key or button is left out.
        assert!(ini.contains("Triforce/Test = `DInput/0/Keyboard Mouse:1`
"));
        assert!(!ini.contains("D-Pad/Left"));
        // The same keys serve a keyboard and a pad.
        for device in [Device::Keyboard, Device::Controller] {
            let (ini, _) = pad_ini(&InputConfig { device, ..input.clone() }, &DeviceNames::default());
            assert!(ini.contains("Triforce/Coin = `DInput/0/Keyboard Mouse:3`
"), "{device:?}");
        }
    }

    #[test]
    fn two_controls_on_one_button_are_reported() {
        let mut input = InputConfig { device: Device::Wheel, ..Default::default() };
        input.arcade.coin.button = 5;
        input.arcade.test.button = 5;
        let names = DeviceNames { wheel: Some("W".into()), ..Default::default() };
        let (_, notes) = pad_ini(&input, &names);
        assert!(notes.iter().any(|n| n.contains("Button 4") && n.contains("Triforce/Coin") && n.contains("Triforce/Test")), "{notes:?}");
        let (_, notes) = pad_ini(&InputConfig { device: Device::Wheel, ..Default::default() }, &names);
        assert!(!notes.iter().any(|n| n.contains("more than one")), "{notes:?}");
    }

    #[test]
    fn a_wheel_without_a_name_falls_back_to_the_keyboard() {
        let input = InputConfig { device: Device::Wheel, ..Default::default() };
        let (ini, notes) = pad_ini(&input, &DeviceNames::default());
        assert!(ini.contains("Device = DInput/0/Keyboard Mouse"));
        assert!(notes[0].contains("wheel's name"));
    }

    #[test]
    fn linux_names_keys_as_x_does_and_wheels_as_evdev_does() {
        let linux = DeviceNames { api: Api::Linux, ..Default::default() };
        let mut input = InputConfig { device: Device::Keyboard, ..Default::default() };
        input.keyboard.steer_left = 0x25;
        let (ini, notes) = pad_ini(&input, &linux);
        assert!(ini.starts_with("[GCPad1]\nDevice = XInput2/0/Virtual core pointer\n"));
        assert!(ini.contains("Main Stick/Left = `XInput2/0/Virtual core pointer:Left`\n"));
        assert!(ini.contains("Buttons/A = `XInput2/0/Virtual core pointer:space`\n"));
        assert!(ini.contains("Triforce/Coin = `XInput2/0/Virtual core pointer:3`\n"));
        assert!(notes.is_empty(), "{notes:?}");

        let mut input = InputConfig { device: Device::Wheel, ..Default::default() };
        input.wheel.accel_axis = "Z".into();
        input.wheel.brake_axis = "RZ".into();
        input.wheel.reverse_brake = true;
        input.wheel.start = 3;
        // The kernel's joystick button 3 is evdev's button 7 on this device.
        let names = DeviceNames { api: Api::Linux, wheel: Some("Wheel".into()), pedals: Some("Pedals".into()), buttons: vec![4, 5, 7], ..Default::default() };
        let (ini, _) = pad_ini(&input, &names);
        assert!(ini.contains("Device = evdev/0/Wheel\n"));
        assert!(ini.contains("Main Stick/Left = `evdev/0/Wheel:Axis 0-` | `XInput2/0/Virtual core pointer:A`\n"));
        assert!(ini.contains("Triggers/R-Analog = `evdev/0/Pedals:Full Axis 2+` | `XInput2/0/Virtual core pointer:W`\n"));
        assert!(ini.contains("Triggers/L-Analog = `evdev/0/Pedals:Full Axis 3-` | `XInput2/0/Virtual core pointer:S`\n"));
        assert!(ini.contains("Buttons/Start = `evdev/0/Wheel:Button 7` | `XInput2/0/Virtual core pointer:P`\n"));
        // Past the known numbering, the button keeps its own number.
        assert_eq!(names.button(5), 4);
    }

    #[test]
    fn missing_pedals_never_fall_back_to_the_wheel_axes() {
        let input = InputConfig { device: Device::Wheel, ..Default::default() };
        let names = DeviceNames { api: Api::Linux, wheel: Some("Wheel".into()), pedals_missing: true, ..Default::default() };
        let (ini, notes) = pad_ini(&input, &names);
        assert!(ini.contains("Triggers/R-Analog = `XInput2/0/Virtual core pointer:W`\n"));
        assert!(ini.contains("Triggers/L-Analog = `XInput2/0/Virtual core pointer:S`\n"));
        assert!(!ini.contains("Full Axis"));
        assert!(notes.iter().any(|n| n.contains("accelerator") && n.contains("not plugged in")), "{notes:?}");
    }

    /// The GameSir G7 SE of the Linux PC (kernel driver xpad), with the
    /// bitmaps its sysfs node shows.
    fn gamesir() -> KernelPad {
        KernelPad { name: "GameSir G7 SE".into(), keys: parse_caps("7cdb000000000000 0 0 0 0"), abs: parse_caps("3003f") }
    }

    #[test]
    fn a_linux_pad_is_mapped_by_its_evdev_numbers() {
        let mut input = InputConfig { device: Device::Controller, ..Default::default() };
        input.arcade.coin.pad = Some(PadButton::Up);
        input.arcade.view4.pad = Some(PadButton::None);
        let names = DeviceNames { api: Api::Linux, pad: Some(gamesir()), ..Default::default() };
        let (ini, notes) = pad_ini(&input, &names);
        let kb = "XInput2/0/Virtual core pointer";
        assert!(ini.contains("Device = evdev/0/GameSir G7 SE\n"));
        assert!(ini.contains(&format!("Main Stick/Left = `Axis 0-` | `{kb}:A`\n")));
        assert!(ini.contains(&format!("Main Stick/Up = `Axis 1-` | `{kb}:R`\n")));
        assert!(ini.contains("Triggers/R-Analog = `Full Axis 5+`\n"));
        assert!(ini.contains("Triggers/L-Analog = `Full Axis 2+`\n"));
        // SOUTH, EAST, X (0x133), Y (0x134), TL, TR, SELECT, START, ...
        assert!(ini.contains("Buttons/Start = `Button 7`\n"));
        assert!(ini.contains(&format!("Buttons/A = `Button 0` | `{kb}:space`\n")));
        assert!(ini.contains("Buttons/X = `Button 4`\n") && ini.contains("Buttons/Y = `Button 5`\n"));
        assert!(ini.contains(&format!("D-Pad/Right = `Button 1` | `{kb}:C`\n")));
        assert!(ini.contains(&format!("D-Pad/Left = `Button 2` | `{kb}:Z`\n")));
        assert!(ini.contains(&format!("D-Pad/Up = `Button 3` | `{kb}:X`\n")));
        // A view whose pad button was cleared keeps only its key.
        assert!(ini.contains(&format!("D-Pad/Down = `{kb}:V`\n")));
        // This pad's D-pad is a hat: up is HAT0Y's low half, axis 7.
        assert!(ini.contains(&format!("Triforce/Coin = `Axis 7-` | `{kb}:3`\n")));
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn pad_buttons_on_windows_use_xinput_names() {
        let mut input = InputConfig { device: Device::Controller, ..Default::default() };
        input.arcade.coin.pad = Some(PadButton::Up);
        input.arcade.boost.pad = Some(PadButton::Rb);
        let (ini, notes) = pad_ini(&input, &DeviceNames::default());
        assert!(ini.contains("Device = XInput/0/Gamepad\n"));
        assert!(ini.contains("Triforce/Coin = `Pad N` | `DInput/0/Keyboard Mouse:3`\n"));
        assert!(ini.contains("Buttons/A = `Shoulder R` | `DInput/0/Keyboard Mouse:SPACE`\n"));
        // The default layout is the one F-Zero AX always had.
        assert!(ini.contains("D-Pad/Right = `Button B` | `DInput/0/Keyboard Mouse:C`\n"));
        assert!(ini.contains("D-Pad/Down = `Back` | `DInput/0/Keyboard Mouse:V`\n"));
        // RB is also the right paddle: the log says so.
        assert!(notes.iter().any(|n| n.contains("`Shoulder R`") && n.contains("more than one")), "{notes:?}");
    }

    #[test]
    fn a_linux_controller_without_a_pad_falls_back_to_the_keyboard() {
        let input = InputConfig { device: Device::Controller, ..Default::default() };
        let (ini, notes) = pad_ini(&input, &DeviceNames { api: Api::Linux, ..Default::default() });
        assert!(ini.contains("Device = XInput2/0/Virtual core pointer\n"));
        assert!(notes[0].contains("no game pad"));
    }

    #[test]
    fn reads_capability_bitmaps_as_sysfs_writes_them() {
        // The Arduino Leonardo pedals of the Linux PC: ABS_Z, ABS_RX, ABS_RY.
        assert_eq!(parse_caps("1c"), vec![2, 3, 4]);
        assert!(parse_caps("0").is_empty());
        // Words are 64 bits, the lowest last; leading zero words are left out.
        let codes = parse_caps("1 0 0 0 ffff00000000 0 0 0 0");
        assert_eq!(codes.first(), Some(&0x120));
        assert_eq!(codes.iter().filter(|&&c| (0x120..0x130).contains(&c)).count(), 16);
        assert_eq!(codes.last(), Some(&(8 * 64)));
        assert!(parse_caps("zz").is_empty());
    }

    #[test]
    fn joystick_buttons_are_renumbered_as_evdev_counts_them() {
        // KEY_A, BTN_0 (below BTN_JOYSTICK), BTN_TRIGGER, BTN_THUMB, BTN_TRIGGER_HAPPY1.
        let keys = [0x1E, 0x100, 0x120, 0x121, 0x2C0];
        // The joystick driver: 0x120, 0x121, 0x2C0, then 0x100 (KEY_A is not a button to it).
        // evdev counts all five in order: KEY_A is 0, BTN_0 is 1, ...
        assert_eq!(joystick_to_evdev_buttons(&keys), vec![2, 3, 4, 1]);
        // A plain wheel: the same numbers.
        assert_eq!(joystick_to_evdev_buttons(&[0x120, 0x121, 0x122]), vec![0, 1, 2]);
    }

    #[test]
    fn reads_the_registered_product_name() {
        let out = "\r\nHKEY_CURRENT_USER\\...\\VID_3416&PID_0301\r\n    OEMName    REG_SZ    CAMMUS C5 Wheel Base\r\n";
        assert_eq!(parse_reg_value(out).as_deref(), Some("CAMMUS C5 Wheel Base"));
        assert_eq!(parse_reg_value("nothing"), None);
    }

    #[test]
    fn finds_the_image_by_its_header_not_its_name() {
        let dir = std::env::temp_dir().join(format!("revlink-triforce-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("other.iso"), b"GFZE01 retail game cube disc").unwrap();
        assert_eq!(find_image(&dir), None);
        fs::write(dir.join("whatever.ISO"), b"GFZJ8P  arcade disc").unwrap();
        assert_eq!(find_image(&dir), Some(dir.join("whatever.ISO")));
        let _ = fs::remove_dir_all(&dir);
    }
}
