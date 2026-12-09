//! Joysticks, wheels and pedals as the game's joystick API sees them: axes
//! numbered in order (x, y, z, r, u, v) with values 0 to 65535, and
//! buttons from 1. On Linux the kernel's `/dev/input/js*` devices are read
//! directly, whose numbering is the one Wine uses; on Windows the same
//! WinMM calls as the game. Devices are told apart by vendor and product id.

use std::time::{Duration, Instant};

pub struct Dev {
    pub name: String,
    pub vendor: u16,
    pub product: u16,
    /// 0 to 65535 each; the game reads at most the first six.
    pub axes: Vec<u32>,
    pub buttons: Vec<bool>,
    #[cfg(unix)]
    file: std::fs::File,
    #[cfg(unix)]
    path: String,
    #[cfg(windows)]
    id: u32,
}

impl Dev {
    pub fn ids(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.product)
    }

    pub fn label(&self) -> String {
        format!("{}  ({}, {} axes, {} buttons)", self.name, self.ids(), self.axes.len().min(6), self.buttons.len().min(32))
    }

    pub fn as_device(&self) -> revlink_wmhook::wheel::Device {
        revlink_wmhook::wheel::Device { vendor: self.vendor, product: self.product, axes: self.axes.len().min(6) as u32, buttons: self.buttons.len().min(32) as u32 }
    }
}

#[derive(Default)]
pub struct Joy {
    pub devs: Vec<Dev>,
    scanned: Option<Instant>,
}

impl Joy {
    /// Reads pending input, and looks for plugged-in devices every 2 s.
    pub fn poll(&mut self) {
        if self.scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.scanned = Some(Instant::now());
            self.scan();
        }
        for dev in &mut self.devs {
            dev.update();
        }
    }
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::io::Read;

    fn sysfs(n: u32, file: &str) -> Option<String> {
        Some(std::fs::read_to_string(format!("/sys/class/input/js{n}/device/{file}")).ok()?.trim().to_owned())
    }

    impl Joy {
        pub(super) fn scan(&mut self) {
            let mut devs = Vec::new();
            for n in 0..32 {
                let path = format!("/dev/input/js{n}");
                // Keep devices already open.
                if let Some(at) = self.devs.iter().position(|d| d.name_path() == path) {
                    devs.push(self.devs.remove(at));
                    continue;
                }
                let Ok(file) = std::fs::File::open(&path) else { continue };
                let hex = |name: &str| sysfs(n, name).and_then(|t| u16::from_str_radix(&t, 16).ok()).unwrap_or(0);
                devs.push(Dev {
                    name: sysfs(n, "name").unwrap_or_else(|| format!("Joystick {n}")),
                    vendor: hex("id/vendor"),
                    product: hex("id/product"),
                    axes: Vec::new(),
                    buttons: Vec::new(),
                    file,
                    path,
                });
                set_nonblocking(&devs.last().unwrap().file);
            }
            self.devs = devs;
        }
    }

    fn set_nonblocking(file: &std::fs::File) {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        let fd = file.as_raw_fd();
        // F_GETFL = 3, F_SETFL = 4, O_NONBLOCK = 0o4000 on Linux.
        unsafe {
            let flags = fcntl(fd, 3);
            fcntl(fd, 4, flags | 0o4000);
        }
    }

    impl Dev {
        pub(super) fn name_path(&self) -> &str {
            &self.path
        }

        /// The driver first sends the state of every axis and button, then changes.
        pub(super) fn update(&mut self) {
            let mut buf = [0u8; 8 * 64];
            loop {
                let Ok(n) = (&self.file).read(&mut buf) else { break };
                if n == 0 {
                    break;
                }
                for event in buf[..n].chunks_exact(8) {
                    let value = i16::from_le_bytes([event[4], event[5]]);
                    let (kind, number) = (event[6] & 0x7F, event[7] as usize);
                    match kind {
                        1 => {
                            if self.buttons.len() <= number {
                                self.buttons.resize(number + 1, false);
                            }
                            self.buttons[number] = value != 0;
                        }
                        2 => {
                            if self.axes.len() <= number {
                                self.axes.resize(number + 1, 32768);
                            }
                            self.axes[number] = (value as i32 + 32768) as u32;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use windows_sys::Win32::Media::Multimedia::{JOYCAPSW, JOYINFOEX, joyGetDevCapsW, joyGetNumDevs, joyGetPosEx};

    impl Joy {
        pub(super) fn scan(&mut self) {
            let mut devs = Vec::new();
            for id in 0..unsafe { joyGetNumDevs() } {
                let mut caps: JOYCAPSW = unsafe { std::mem::zeroed() };
                if unsafe { joyGetDevCapsW(id as usize, &mut caps, std::mem::size_of::<JOYCAPSW>() as u32) } != 0 {
                    continue;
                }
                if let Some(at) = self.devs.iter().position(|d| d.id == id) {
                    devs.push(self.devs.remove(at));
                    continue;
                }
                let name = String::from_utf16_lossy(&{ caps.szPname }).trim_end_matches('\0').to_owned();
                devs.push(Dev {
                    name: format!("{name} {}", id + 1),
                    vendor: caps.wMid,
                    product: caps.wPid,
                    axes: vec![32768; caps.wNumAxes as usize],
                    buttons: vec![false; caps.wNumButtons as usize],
                    id,
                });
            }
            self.devs = devs;
        }
    }

    impl Dev {
        pub(super) fn update(&mut self) {
            let mut info: JOYINFOEX = unsafe { std::mem::zeroed() };
            info.dwSize = std::mem::size_of::<JOYINFOEX>() as u32;
            info.dwFlags = 0xFF;
            if unsafe { joyGetPosEx(self.id, &mut info) } != 0 {
                return;
            }
            let raw = [info.dwXpos, info.dwYpos, info.dwZpos, info.dwRpos, info.dwUpos, info.dwVpos];
            for (slot, value) in self.axes.iter_mut().zip(raw) {
                *slot = value;
            }
            for (n, pressed) in self.buttons.iter_mut().enumerate().take(32) {
                *pressed = info.dwButtons >> n & 1 == 1;
            }
        }
    }
}
