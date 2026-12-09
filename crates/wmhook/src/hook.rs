//! The Windows side: replaces the game's dongle imports and logs the calls.

use crate::dongle;
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use crate::pe;
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const HASP_OK: u32 = 0;

static DONGLE: OnceLock<[u8; dongle::SIZE]> = OnceLock::new();
static CALLS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn log(message: &str) {
    let Some(path) = std::env::var_os("REVLINK_HOOK_LOG") else { return };
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{}] wm: {message}", std::process::id());
    }
}

fn dongle_data() -> &'static [u8; dongle::SIZE] {
    DONGLE.get_or_init(|| dongle::image(&dongle::serial()))
}

unsafe extern "system" fn hasp_login(feature: u32, _vendor_code: *const u8, handle: *mut u32) -> u32 {
    log(&format!("hasp_login(feature {feature})"));
    if !handle.is_null() {
        unsafe { handle.write(1) };
    }
    HASP_OK
}

unsafe extern "system" fn hasp_logout(handle: u32) -> u32 {
    log(&format!("hasp_logout(handle {handle})"));
    HASP_OK
}

unsafe extern "system" fn hasp_get_size(handle: u32, file: u32, size: *mut u32) -> u32 {
    log(&format!("hasp_get_size(handle {handle}, file {file:#x}) -> {:#x}", dongle::SIZE));
    if !size.is_null() {
        unsafe { size.write(dongle::SIZE as u32) };
    }
    HASP_OK
}

unsafe extern "system" fn hasp_read(handle: u32, file: u32, offset: u32, length: u32, buffer: *mut u8) -> u32 {
    let mut copied = 0;
    if !buffer.is_null() {
        let out = unsafe { std::slice::from_raw_parts_mut(buffer, length as usize) };
        out.fill(0);
        copied = dongle::read(dongle_data(), offset as usize, length as usize, out);
    }
    log(&format!("hasp_read(handle {handle}, file {file:#x}, offset {offset:#x}, length {length:#x}) -> {copied:#x} bytes"));
    HASP_OK
}

unsafe extern "system" fn hasp_write(handle: u32, file: u32, offset: u32, length: u32, _buffer: *const u8) -> u32 {
    log(&format!("hasp_write(handle {handle}, file {file:#x}, offset {offset:#x}, length {length:#x}) ignored"));
    HASP_OK
}

/// The game passes data the dongle would decrypt. Without the dongle's key
/// the data is handed back unchanged; the log shows whether the game cares.
unsafe extern "system" fn hasp_decrypt(handle: u32, buffer: *mut u8, length: u32) -> u32 {
    let head = if buffer.is_null() {
        String::new()
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(buffer, (length as usize).min(16)) };
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    log(&format!("hasp_decrypt(handle {handle}, length {length:#x}) unchanged, starts {head}"));
    HASP_OK
}

/// The game prints its own progress and errors with `OutputDebugStringA`;
/// nobody listens on a cabinet, so the text goes to the log instead.
unsafe extern "system" fn output_debug_string_a(text: *const u8) {
    if text.is_null() {
        return;
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(text.cast()) }.to_bytes();
    let line = String::from_utf8_lossy(bytes);
    let line = line.trim_end();
    if !line.is_empty() {
        log(&format!("game: {line}"));
    }
}

/// Serial ports the game opens. There are none here, so each `COMn` the game
/// asks for becomes a named pipe whose far end is a JVS I/O board (see
/// `crate::jvs`), which answers what the game's I/O library sends.
mod serial {
    use super::log;
    use crate::jvs;
    use std::ffi::c_void;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileA, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING, ReadFile, WriteFile};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeA, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT};

    static OPENED: Mutex<Vec<(String, isize)>> = Mutex::new(Vec::new());

    fn port_name(name: &str) -> Option<String> {
        let upper = name.trim_start_matches("\\\\.\\").to_ascii_uppercase();
        (upper.starts_with("COM") && upper[3..].chars().all(|c| c.is_ascii_digit()) && upper.len() > 3).then_some(upper)
    }

    pub unsafe extern "system" fn create_file_a(name: *const u8, access: u32, share: u32, security: *const c_void, disposition: u32, flags: u32, template: isize) -> isize {
        let text = if name.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_string_lossy().into_owned() };
        let Some(port) = port_name(&text) else {
            if let Some(ours) = super::replacement_ca(&text) {
                let mut bytes = ours.into_bytes();
                bytes.push(0);
                return unsafe { CreateFileA(bytes.as_ptr(), access, share, security.cast(), disposition, flags, template as _) } as isize;
            }
            return unsafe { CreateFileA(name, access, share, security.cast(), disposition, flags, template as _) } as isize;
        };
        let mut opened = OPENED.lock().unwrap();
        if let Some((_, handle)) = opened.iter().find(|(p, _)| *p == port) {
            log(&format!("serial {port}: opened again"));
            return *handle;
        }
        let pipe = format!("\\\\.\\pipe\\revlink-{port}-{}\0", std::process::id());
        let server = unsafe { CreateNamedPipeA(pipe.as_ptr(), 3, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, std::ptr::null()) };
        let client = unsafe { CreateFileA(pipe.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut()) };
        if server == INVALID_HANDLE_VALUE || client == INVALID_HANDLE_VALUE {
            log(&format!("serial {port}: could not make the stand-in pipe"));
            return -1;
        }
        unsafe { ConnectNamedPipe(server, std::ptr::null_mut()) };
        if port == ffb_port() {
            log(&format!("serial {port}: opened as the force feedback board"));
            let server = server as usize;
            let _ = std::thread::Builder::new().name("wmhook-ffb".into()).spawn(move || ffb_line(server as *mut c_void));
            opened.push((port, client as isize));
            return client as isize;
        }
        log(&format!("serial {port}: opened as a JVS I/O board"));
        let server = server as usize;
        let _ = std::thread::Builder::new().name("wmhook-jvs".into()).spawn(move || {
            let server = server as *mut c_void;
            let mut board = jvs::Board::new(jvs::CYBER_LEAD);
            let resting = board.inputs;
            let mut reader = super::pad::Reader::new();
            let control_file = std::env::var_os("REVLINK_INPUT_FILE").filter(|p| !p.is_empty());
            let mut last_read = std::time::Instant::now();
            let mut file_inputs: Option<jvs::Inputs> = None;
            let mut buffer = [0u8; 512];
            loop {
                let mut got = 0u32;
                if unsafe { ReadFile(server, buffer.as_mut_ptr(), buffer.len() as u32, &mut got, std::ptr::null_mut()) } == 0 || got == 0 {
                    log("serial: the game closed the I/O board line");
                    return;
                }
                // The pad or the keyboard; a controls file
                // (`REVLINK_INPUT_FILE`, see `jvs::Inputs::parse`) written
                // by a test overrides them.
                let sample = reader.read();
                board.inputs = crate::controls::to_inputs(sample, resting);
                if let Some(path) = control_file.as_ref() {
                    if last_read.elapsed() >= std::time::Duration::from_millis(40) {
                        last_read = std::time::Instant::now();
                        if let Ok(text) = std::fs::read_to_string(path) {
                            file_inputs = Some(jvs::Inputs::parse(&text, resting));
                            super::touch::FORCED.store(usize::from(text.split_whitespace().any(|w| w == "card=1")), std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                if let Some(mut inputs) = file_inputs {
                    // The file stands in for the cabinet, but the buttons the
                    // keyboard or pad presses (gear, view, rival cars) still
                    // add to it, so those can be tried beside a scripted run.
                    inputs.switches[1] |= board.inputs.switches[1];
                    board.inputs = inputs;
                }
                let replies = board.feed(&buffer[..got as usize]);
                for line in board.seen.drain(..) {
                    log(&format!("jvs: {line}"));
                }
                for reply in replies {
                    let mut sent = 0u32;
                    unsafe { WriteFile(server, reply.as_ptr(), reply.len() as u32, &mut sent, std::ptr::null_mut()) };
                }
            }
        });
        opened.push((port, client as isize));
        client as isize
    }

    /// The port of the force feedback board (COM1 on the cabinet).
    fn ffb_port() -> String {
        std::env::var("REVLINK_FFB_PORT").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| "COM1".into()).to_ascii_uppercase()
    }

    /// Study stand-in for the force feedback board: every write is logged
    /// (hex, with the time), nothing is answered yet. Repeats of the same
    /// packet are counted instead of logged again.
    fn ffb_line(server: *mut c_void) {
        let mut buffer = [0u8; 512];
        let (mut last, mut repeats) = (Vec::new(), 0u32);
        let start = std::time::Instant::now();
        loop {
            let mut got = 0u32;
            if unsafe { ReadFile(server, buffer.as_mut_ptr(), buffer.len() as u32, &mut got, std::ptr::null_mut()) } == 0 || got == 0 {
                log("ffb: the game closed the line");
                return;
            }
            let bytes = &buffer[..got as usize];
            if bytes == last.as_slice() {
                repeats += 1;
                if repeats.is_power_of_two() {
                    log(&format!("ffb: same packet x{repeats}"));
                }
                continue;
            }
            let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
            log(&format!("ffb +{:.3}s: {}", start.elapsed().as_secs_f32(), hex.join(" ")));
            last = bytes.to_vec();
            repeats = 0;
        }
    }

    /// The line settings the game asks for, logged once per distinct setting.
    pub unsafe extern "system" fn set_comm_state(_handle: isize, dcb: *const u8) -> i32 {
        if !dcb.is_null() {
            let d = unsafe { std::slice::from_raw_parts(dcb, 28) };
            let baud = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
            let flags = u32::from_le_bytes([d[8], d[9], d[10], d[11]]);
            let line = format!("serial: SetCommState baud {baud}, {} data bits, parity {}, stop bits code {}, flags {flags:#x}", d[18], d[19], d[20]);
            static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
            let mut seen = SEEN.lock().unwrap();
            if !seen.contains(&line) {
                log(&line);
                seen.push(line);
            }
        }
        1
    }

    /// `SetCommState`, `SetCommTimeouts`, `PurgeComm` and friends: nothing to
    /// configure on a pipe, so every one of them succeeds.
    pub unsafe extern "system" fn comm_ok() -> i32 {
        1
    }

    pub unsafe extern "system" fn get_comm_state(_handle: isize, dcb: *mut u32) -> i32 {
        if !dcb.is_null() {
            unsafe { std::ptr::write_bytes(dcb as *mut u8, 0, 28) };
            unsafe { dcb.write(28) };
        }
        1
    }

    pub unsafe extern "system" fn get_comm_modem_status(_handle: isize, status: *mut u32) -> i32 {
        if !status.is_null() {
            unsafe { status.write(0x10 | 0x20) }; // CTS, DSR
        }
        1
    }
}

/// The card reader library (`bngrw.dll`) talks to a reader on a serial
/// port. These stand-ins log each call (name and first four arguments) and
/// report success, so the log shows what the game asks of the reader.
macro_rules! card_reader_stubs {
    ($($name:ident),*) => {
        mod card {
            use super::log;
            $(
                #[allow(non_snake_case)]
                pub unsafe extern "system" fn $name(a: usize, b: usize, c: usize, d: usize) -> i32 {
                    let result = super::card_result(stringify!($name), [a, b, c, d]);
                    log(&format!("{}({a:#x}, {b:#x}, {c:#x}, {d:#x}) -> {result}", stringify!($name)));
                    result
                }
            )*
            pub fn lookup(name: &str) -> Option<usize> {
                match name {
                    $(stringify!($name) => Some($name as *const () as usize),)*
                    _ => None,
                }
            }
        }
    };
}

card_reader_stubs!(BngRwReqBeep, BngRwReqLed, BngRwAttach, BngRwFin, BngRwReqCancel, BngRwIsCmdExec, BngRwReqWaitTouch, BngRwReqSendUrlTo, BngRwInit, BngRwGetVersion, BngRwReqAction);

/// Game pad and keyboard readings for the I/O board.
mod pad {
    use crate::controls::{Keys, Sample, Shifter, keyboard_sample, pad_sample};
    use std::ffi::c_void;
    use std::time::Instant;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    /// The `XINPUT_STATE` layout.
    #[repr(C)]
    #[derive(Default)]
    struct State {
        packet: u32,
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    type GetState = unsafe extern "system" fn(u32, *mut State) -> u32;

    pub struct Reader {
        xinput: Option<GetState>,
        keys: Keys,
        steer: f32,
        shifter: Shifter,
        last: Instant,
        wheel: Option<Wheel>,
        logged: Option<(bool, bool, [bool; 5])>,
    }

    fn xinput() -> Option<GetState> {
        for name in [&b"xinput1_4.dll\0"[..], b"xinput1_3.dll\0", b"xinput9_1_0.dll\0"] {
            let library = unsafe { LoadLibraryA(name.as_ptr()) };
            if !library.is_null()
                && let Some(function) = unsafe { GetProcAddress(library, b"XInputGetState\0".as_ptr()) }
            {
                return Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(function) });
            }
        }
        None
    }

    /// Whether a window of this process has the keyboard focus: keys typed
    /// into other programs must not steer the car.
    fn focused() -> bool {
        let window = unsafe { GetForegroundWindow() };
        if window.is_null() {
            return false;
        }
        let mut process = 0u32;
        unsafe { GetWindowThreadProcessId(window as *mut c_void, &mut process) };
        process == unsafe { GetCurrentProcessId() }
    }

    /// A wheel and pedals read through the joystick API (WinMM), which Wine
    /// and Windows both provide. Devices are looked for again every couple
    /// of seconds until found, so plugging in late works.
    struct Wheel {
        config: crate::wheel::Config,
        ids: Option<(u32, u32, Option<u32>)>,
        searched: Instant,
        logged: bool,
    }

    fn joystick_devices() -> Vec<(u32, crate::wheel::Device)> {
        use windows_sys::Win32::Media::Multimedia::{JOYCAPSW, joyGetDevCapsW, joyGetNumDevs};
        let mut found = Vec::new();
        for id in 0..unsafe { joyGetNumDevs() } {
            let mut caps: JOYCAPSW = unsafe { std::mem::zeroed() };
            if unsafe { joyGetDevCapsW(id as usize, &mut caps, std::mem::size_of::<JOYCAPSW>() as u32) } == 0 {
                found.push((id, crate::wheel::Device { vendor: caps.wMid, product: caps.wPid, axes: caps.wNumAxes, buttons: caps.wNumButtons }));
            }
        }
        found
    }

    fn joystick_raw(id: u32) -> Option<crate::wheel::Raw> {
        use windows_sys::Win32::Media::Multimedia::{JOYINFOEX, joyGetPosEx};
        let mut info: JOYINFOEX = unsafe { std::mem::zeroed() };
        info.dwSize = std::mem::size_of::<JOYINFOEX>() as u32;
        info.dwFlags = 0xFF;
        (unsafe { joyGetPosEx(id, &mut info) } == 0)
            .then_some(crate::wheel::Raw { axes: [info.dwXpos, info.dwYpos, info.dwZpos, info.dwRpos, info.dwUpos, info.dwVpos], buttons: info.dwButtons })
    }

    impl Wheel {
        fn new(config: crate::wheel::Config) -> Wheel {
            Wheel { config, ids: None, searched: Instant::now() - std::time::Duration::from_secs(10), logged: false }
        }

        /// Steering and pedals, and the two shift buttons; `None` without a wheel.
        fn read(&mut self) -> Option<(Sample, bool, bool, Option<u8>)> {
            if self.ids.is_none() && self.searched.elapsed().as_secs() >= 2 {
                self.searched = Instant::now();
                let list = joystick_devices();
                let devices: Vec<_> = list.iter().map(|(_, d)| *d).collect();
                if let Some((w, p)) = crate::wheel::choose(&devices, &self.config) {
                    self.ids = Some((list[w].0, list[p].0, crate::wheel::choose_shifter(&devices, &self.config).map(|i| list[i].0)));
                    if !self.logged {
                        self.logged = true;
                        super::log(&format!("wheel: using {:04x}:{:04x} for steering and {:04x}:{:04x} for pedals", devices[w].vendor, devices[w].product, devices[p].vendor, devices[p].product));
                    }
                }
            }
            let (wheel_id, pedal_id, shifter_id) = self.ids?;
            let (Some(wheel), Some(pedals)) = (joystick_raw(wheel_id), joystick_raw(pedal_id)) else {
                // Unplugged: look again.
                self.ids = None;
                return None;
            };
            let (sample, down, up) = crate::wheel::sample(&self.config, &wheel, &pedals);
            let gear = shifter_id.and_then(joystick_raw).map(|raw| crate::wheel::h_gear(&self.config, &raw));
            Some((sample, down, up, gear))
        }
    }

    impl Reader {
        fn keys_down(&self, listening: bool) -> [bool; 5] {
            let down = |key: u8| listening && unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
            [down(self.keys.accel), down(self.keys.brake), down(self.keys.steer_left), down(self.keys.steer_right), down(self.keys.intrusion)]
        }

        pub fn new() -> Reader {
            let keys = Keys::parse(&std::env::var("REVLINK_KEYMAP").unwrap_or_default());
            let wheel = std::env::var("REVLINK_WHEEL").ok().map(|text| Wheel::new(crate::wheel::Config::parse(&text)));
            Reader { xinput: xinput(), keys, steer: 0.0, shifter: Shifter::default(), last: Instant::now(), wheel, logged: None }
        }

        /// The first connected pad if there is one, else the keyboard.
        pub fn read(&mut self) -> Sample {
            let now = Instant::now();
            let dt = now.duration_since(self.last).as_secs_f32().min(0.1);
            self.last = now;
            if let Some(wheel) = self.wheel.as_mut()
                && let Some((mut sample, down, up, h_gear)) = wheel.read()
            {
                let listening = focused();
                let key = |code: u8| listening && unsafe { GetAsyncKeyState(i32::from(code)) } < 0;
                // The keyboard still works beside the wheel.
                sample.test = key(self.keys.test);
                sample.intrusion |= key(self.keys.intrusion);
                sample.view |= key(self.keys.view);
                sample.gear = self.shifter.step(down || key(self.keys.shift_down), up || key(self.keys.shift_up));
                // A chosen H-pattern gearbox decides the gear itself.
                if let Some(gear) = h_gear {
                    sample.gear = gear;
                }
                self.steer = sample.steer;
                return sample;
            }
            if let Some(get_state) = self.xinput {
                let mut state = State::default();
                if unsafe { get_state(0, &mut state) } == 0 {
                    let test = focused() && unsafe { GetAsyncKeyState(i32::from(self.keys.test)) } < 0;
                    let listening = focused();
                    let key = |code: u8| listening && unsafe { GetAsyncKeyState(i32::from(code)) } < 0;
                    // Pad: X toggles the intrusion switch, Y changes the view,
                    // the bumpers shift; the keyboard works beside it.
                    let button = |mask: u16| state.buttons & mask != 0;
                    let gear = self.shifter.step(button(0x0100) || key(self.keys.shift_down), button(0x0200) || key(self.keys.shift_up));
                    let sample = Sample {
                        intrusion: key(self.keys.intrusion) || button(0x4000),
                        view: key(self.keys.view) || button(0x8000),
                        gear,
                        ..pad_sample(state.thumb_lx, state.left_trigger, state.right_trigger, test)
                    };
                    self.steer = sample.steer;
                    return sample;
                }
            }
            let listening = focused();
            // Study aid: log what the keyboard is doing whenever it changes.
            let enter = listening && unsafe { GetAsyncKeyState(0x0D) } < 0;
            let seen = (listening, enter, self.keys_down(listening));
            if self.logged != Some(seen) {
                self.logged = Some(seen);
                super::log(&format!("input: focus={listening} enter={enter} keys(accel,brake,left,right,intrusion)={:?}", seen.2));
            }
            let down = |key: u8| listening && unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
            let mut sample = keyboard_sample(down, &self.keys, self.steer, dt);
            sample.gear = self.shifter.step(down(self.keys.shift_down), down(self.keys.shift_up));
            self.steer = sample.steer;
            sample
        }
    }
}

/// What each card reader call answers. 1 means "request accepted", after
/// which the game waits for its callback; 0 completes the request at once.
fn card_result(name: &str, _args: [usize; 4]) -> i32 {
    match name {
        "BngRwReqWaitTouch" => 1,
        _ => 0,
    }
}

/// Waiting for a card. The game's touch callback is called once, from its
/// own thread, when a card is configured (`REVLINK_CARD_FILE`, a file
/// with the 20-digit access code) and the player holds Enter (or the test
/// input file says `card=1`). Without a card nothing happens and the game
/// carries on as a guest.
mod touch {
    use super::{AtomicUsize, Ordering, log};
    use std::sync::Mutex;

    type Callback = unsafe extern "system" fn(i32, i32, *const u8, usize);
    static WAITING: Mutex<Option<(i32, usize, usize)>> = Mutex::new(None);
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    /// Set by the test input file.
    pub static FORCED: AtomicUsize = AtomicUsize::new(0);

    fn configured() -> Option<String> {
        let path = std::env::var_os("REVLINK_CARD_FILE").filter(|p| !p.is_empty())?;
        crate::card::access_code(&std::fs::read_to_string(path).ok()?)
    }

    fn held() -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        FORCED.load(Ordering::Relaxed) != 0 || unsafe { GetAsyncKeyState(0x0D) } as u16 & 0x8000 != 0
    }

    pub unsafe extern "system" fn wait(device: i32, timeout: i32, flags: u32, callback: usize, context: usize) -> i32 {
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 4 {
            log(&format!("BngRwReqWaitTouch({device}, {timeout}, {flags:#x}) -> waiting"));
        }
        *WAITING.lock().unwrap() = Some((device, callback, context));
        if STARTED.swap(1, Ordering::Relaxed) == 0 {
            let _ = std::thread::Builder::new().name("wmhook-card".into()).spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                if WAITING.lock().unwrap().is_none() || !held() {
                    continue;
                }
                let Some(code) = configured() else { continue };
                let Some((device, callback, context)) = *WAITING.lock().unwrap() else { continue };
                let record = crate::card::record(&code);
                log(&format!("card reader: card {}...{} touched", &code[..4], &code[16..]));
                let callback: Callback = unsafe { std::mem::transmute(callback) };
                unsafe { callback(device, 0, record.as_ptr(), context) };
                *WAITING.lock().unwrap() = None;
                if std::env::var_os("REVLINK_CARD_STUDY").is_some() {
                    for wait in [0u64, 1500] {
                        std::thread::sleep(std::time::Duration::from_millis(wait));
                        let bytes = unsafe { std::slice::from_raw_parts((context + 0x30) as *const u8, 0xB0) };
                        log(&format!("card study (+{wait} ms): {bytes:02x?}"));
                    }
                }
            });
        }
        1
    }

    /// Non-zero while the reader is still waiting for a card: the game
    /// polls this and reads the card record as soon as it says "done".
    pub unsafe extern "system" fn busy(device: i32) -> i32 {
        i32::from(matches!(*WAITING.lock().unwrap(), Some((waiting, _, _)) if waiting == device))
    }

    pub unsafe extern "system" fn cancel(device: i32) -> i32 {
        if WAITING.lock().unwrap().take().is_some() {
            log(&format!("BngRwReqCancel({device}): stopped waiting"));
        }
        1
    }
}

fn real_iphlpapi(name: &str) -> usize {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    let library = unsafe { LoadLibraryA(b"iphlpapi.dll\0".as_ptr()) };
    let mut text = name.as_bytes().to_vec();
    text.push(0);
    unsafe { GetProcAddress(library, text.as_ptr()) }.map(|f| f as usize).unwrap_or(0)
}


/// The cabinet network the game expects: this machine at 192.168.92.20 and
/// the content router at 192.168.92.254 (the addresses in the game's own
/// network table).
const CABINET_ADDRESS: [u8; 4] = [192, 168, 92, 20];
const CABINET_ROUTER: [u8; 4] = [192, 168, 92, 254];

fn word(octets: [u8; 4]) -> u32 {
    u32::from_le_bytes(octets)
}

/// Writes `rows` (each a list of dwords) after the entry count, or reports
/// the size needed the way the real functions do.
unsafe fn write_table(table: *mut u8, size: *mut u32, rows: &[Vec<u32>]) -> u32 {
    let row_bytes = rows.first().map_or(0, |r| r.len() * 4);
    let needed = (4 + rows.len() * row_bytes) as u32;
    if size.is_null() {
        return 87;
    }
    unsafe {
        let have = size.read();
        size.write(needed);
        if table.is_null() || have < needed {
            return 122;
        }
        (table as *mut u32).write(rows.len() as u32);
        for (i, row) in rows.iter().enumerate() {
            for (j, value) in row.iter().enumerate() {
                (table.add(4 + i * row_bytes + j * 4) as *mut u32).write(*value);
            }
        }
    }
    0
}

pub(crate) fn net_mode(part: &str) -> bool {
    std::env::var("REVLINK_NET").map(|v| v.split(',').any(|p| p == part)).unwrap_or(false)
}

unsafe extern "system" fn get_ip_addr_table(table: *mut u8, size: *mut u32, order: i32) -> u32 {
    if !net_mode("addr") {
        let real: unsafe extern "system" fn(*mut u8, *mut u32, i32) -> u32 = unsafe { std::mem::transmute(real_iphlpapi("GetIpAddrTable")) };
        return unsafe { real(table, size, order) };
    }
    // MIB_IPADDRROW (20 bytes): addr, index, mask, broadcast bit, reassembly size (u16) + unused (u16)
    let rows = vec![
        vec![word([127, 0, 0, 1]), 1, word([255, 0, 0, 0]), 1, 0xFFFF],
        vec![word(CABINET_ADDRESS), 2, word([255, 255, 255, 0]), 1, 0xFFFF],
    ];
    let have = if size.is_null() { 0 } else { unsafe { size.read() } };
    let result = unsafe { write_table(table, size, &rows) };
    log(&format!("GetIpAddrTable(synthetic): buffer {table:p}, size given {have} -> {result}"));
    result
}

unsafe extern "system" fn get_ip_forward_table(table: *mut u8, size: *mut u32, order: i32) -> u32 {
    if !net_mode("fwd") {
        let real: unsafe extern "system" fn(*mut u8, *mut u32, i32) -> u32 = unsafe { std::mem::transmute(real_iphlpapi("GetIpForwardTable")) };
        return unsafe { real(table, size, order) };
    }
    // MIB_IPFORWARDROW: dest, mask, policy, next hop, interface, type, protocol, age, next hop AS, metrics 1-5
    let row = |dest: [u8; 4], mask: [u8; 4], hop: [u8; 4], interface: u32, kind: u32| {
        vec![word(dest), word(mask), 0, word(hop), interface, kind, 3, 0, 0, 10, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF]
    };
    let rows = vec![
        row([0, 0, 0, 0], [0, 0, 0, 0], CABINET_ROUTER, 2, 4),
        row([127, 0, 0, 0], [255, 0, 0, 0], [127, 0, 0, 1], 1, 3),
        row([192, 168, 92, 0], [255, 255, 255, 0], CABINET_ADDRESS, 2, 3),
    ];
    unsafe { write_table(table, size, &rows) }
}

unsafe extern "system" fn get_network_params(info: *mut u8, size: *mut u32) -> u32 {
    let real: unsafe extern "system" fn(*mut u8, *mut u32) -> u32 = unsafe { std::mem::transmute(real_iphlpapi("GetNetworkParams")) };
    let result = unsafe { real(info, size) };
    log(&format!("GetNetworkParams -> {result}"));
    result
}

/// The synthetic adapter's name, as `GetInterfaceInfo` reports it.
const ADAPTER_NAME: &str = "\\DEVICE\\TCPIP_{7C1B2A6E-0000-4000-8000-54454B4E4F4C}";

fn adapter_name_utf16() -> Vec<u16> {
    ADAPTER_NAME.encode_utf16().collect()
}

/// [`game_frames`] for the other modules.
pub(crate) fn game_frames_text() -> String {
    game_frames()
}

/// Game code addresses (as RVAs) found on the current thread's stack: a
/// rough "who called me" for study logging.
#[inline(never)]
fn game_frames() -> String {
    let marker = 0usize;
    let sp = std::ptr::addr_of!(marker) as usize;
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let mut frames = Vec::new();
    for i in 0..256usize {
        let word = unsafe { ((sp + i * 8) as *const usize).read_volatile() };
        if word >= base + 0x1000 && word < base + 0x107a000 {
            frames.push(format!("{:#x}", word - base));
        }
        if frames.len() >= 8 {
            break;
        }
    }
    frames.join(" ")
}

/// `GetInterfaceInfo`: one adapter (index 2, the one the synthetic address
/// table uses) so the game's interface scan finds the cabinet's network card.
unsafe extern "system" fn get_interface_info(info: *mut u8, size: *mut u32) -> u32 {
    const NEEDED: u32 = 4 + 4 + 256;
    if !net_mode("addr") {
        let real: unsafe extern "system" fn(*mut u8, *mut u32) -> u32 = unsafe { std::mem::transmute(real_iphlpapi("GetInterfaceInfo")) };
        return unsafe { real(info, size) };
    }
    unsafe {
        if info.is_null() || size.read() < NEEDED {
            log(&format!("GetInterfaceInfo(synthetic): buffer {info:p}, size given {} -> 122, from {}", if size.is_null() { 0 } else { size.read() }, game_frames()));
            if !size.is_null() {
                size.write(NEEDED);
            }
            return 122;
        }
        std::ptr::write_bytes(info, 0, NEEDED as usize);
        (info as *mut i32).write_unaligned(1);
        (info.add(4) as *mut u32).write_unaligned(2);
        for (i, unit) in adapter_name_utf16().iter().take(127).enumerate() {
            (info.add(8 + i * 2) as *mut u16).write_unaligned(*unit);
        }
        size.write(NEEDED);
    }
    log("GetInterfaceInfo(synthetic) -> 0, one adapter (index 2)");
    0
}

/// `IpRenewAddress`: the synthetic adapter's address is static; renewing
/// it always works.
unsafe extern "system" fn ip_renew_address(_map: *mut u8) -> u32 {
    if !net_mode("addr") {
        let real: unsafe extern "system" fn(*mut u8) -> u32 = unsafe { std::mem::transmute(real_iphlpapi("IpRenewAddress")) };
        return unsafe { real(_map) };
    }
    log("IpRenewAddress(synthetic) -> 0");
    0
}

/// `GetIfEntry`: for the synthetic adapter, an ethernet port that is up.
unsafe extern "system" fn get_if_entry(row: *mut u8) -> u32 {
    if !net_mode("addr") || row.is_null() || !matches!(unsafe { (row.add(512) as *const u32).read_unaligned() }, 0 | 2) {
        let real: unsafe extern "system" fn(*mut u8) -> u32 = unsafe { std::mem::transmute(real_iphlpapi("GetIfEntry")) };
        let index = if row.is_null() { 0 } else { unsafe { (row.add(512) as *const u32).read_unaligned() } };
        let result = unsafe { real(row) };
        log(&format!("GetIfEntry(real): index {index} -> {result}"));
        return result;
    }
    unsafe {
        std::ptr::write_bytes(row, 0, 860);
        for (i, unit) in adapter_name_utf16().iter().take(255).enumerate() {
            (row.add(i * 2) as *mut u16).write_unaligned(*unit);
        }
        let put = |offset: usize, value: u32| (row.add(offset) as *mut u32).write_unaligned(value);
        put(512, 2); // index
        put(516, 6); // ethernet
        put(520, 1500); // MTU
        put(524, 1_000_000_000); // speed
        put(528, 6); // hardware address length
        std::ptr::copy_nonoverlapping([0x02u8, 0x54, 0x4B, 0x4E, 0x4F, 0x4C].as_ptr(), row.add(532), 6);
        put(540, 1); // admin: up
        put(544, 5); // oper: operational
    }
    log("GetIfEntry(synthetic) -> 0, adapter up");
    0
}

static REAL_CREATE_FILE_W: AtomicUsize = AtomicUsize::new(0);

/// The certificate authority the game trusts for its game server comes from
/// a file in its data. The stand-in server has a certificate from this
/// machine's own authority instead, so that file is the one the game gets
/// (`REVLINK_GAME_CA`, a Windows path) when it opens its own.
fn replacement_ca(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    if lower.contains(".pem") || lower.contains("network") {
        log(&format!("game opens {path:?}"));
    }
    if !crate::amauth::is_game_ca(path) {
        return None;
    }
    let ours = std::env::var("REVLINK_GAME_CA").ok().filter(|p| !p.is_empty())?;
    log(&format!("game opens its server authority {path:?}; given {ours:?}"));
    Some(ours)
}

static REAL_CREATE_FILE_A: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn runtime_create_file_a(name: *const u8, access: u32, share: u32, security: *const c_void, disposition: u32, flags: u32, template: usize) -> usize {
    let real: unsafe extern "system" fn(*const u8, u32, u32, *const c_void, u32, u32, usize) -> usize = unsafe { std::mem::transmute(REAL_CREATE_FILE_A.load(Ordering::Relaxed)) };
    if !name.is_null() {
        let path = unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_string_lossy();
        if let Some(ours) = replacement_ca(&path) {
            let mut bytes = ours.into_bytes();
            bytes.push(0);
            return unsafe { real(bytes.as_ptr(), access, share, security, disposition, flags, template) };
        }
    }
    unsafe { real(name, access, share, security, disposition, flags, template) }
}

/// The game's movies are WMV and it asks the reader for RGB frames, which
/// the Windows decoder gives directly. Wine's reader only converts when
/// video processing is switched on for the reader, so that is done here.
mod movie {
    use super::{AtomicUsize, Ordering, c_void, log};

    pub static REAL_FROM_URL: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_FROM_SOURCE: AtomicUsize = AtomicUsize::new(0);

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    /// MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING
    const VIDEO_PROCESSING: Guid = Guid(0xFB39_4F3D, 0xCCF1, 0x42EE, [0xBB, 0xB3, 0xF9, 0xB8, 0x45, 0xD5, 0x68, 0x1D]);
    /// MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING
    const ADVANCED_VIDEO_PROCESSING: Guid = Guid(0x0F81_DA2C, 0xB537, 0x4672, [0xA8, 0xB2, 0xA6, 0x81, 0xB1, 0x73, 0x07, 0xA3]);

    /// `IMFAttributes::SetUINT32` is the 22nd method.
    unsafe fn enable_processing(attributes: *mut c_void) {
        if attributes.is_null() {
            return;
        }
        let vtable = unsafe { attributes.cast::<*const usize>().read() };
        let set_uint32: unsafe extern "system" fn(*mut c_void, *const Guid, u32) -> i32 = unsafe { std::mem::transmute(vtable.add(21).read()) };
        let first = unsafe { set_uint32(attributes, &VIDEO_PROCESSING, 1) };
        let second = unsafe { set_uint32(attributes, &ADVANCED_VIDEO_PROCESSING, 1) };
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 3 {
            log(&format!("movie reader: video processing switched on ({first:#x}, {second:#x})"));
        }
    }

    pub unsafe extern "system" fn from_url(url: *const u16, attributes: *mut c_void, reader: *mut *mut c_void) -> i32 {
        unsafe { enable_processing(attributes) };
        let real: unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut c_void) -> i32 = unsafe { std::mem::transmute(REAL_FROM_URL.load(Ordering::Relaxed)) };
        unsafe { real(url, attributes, reader) }
    }

    pub unsafe extern "system" fn from_source(source: *mut c_void, attributes: *mut c_void, reader: *mut *mut c_void) -> i32 {
        unsafe { enable_processing(attributes) };
        let real: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32 = unsafe { std::mem::transmute(REAL_FROM_SOURCE.load(Ordering::Relaxed)) };
        unsafe { real(source, attributes, reader) }
    }
}

static REAL_FOPEN: AtomicUsize = AtomicUsize::new(0);

/// The physics engine's force feedback values (`yt::CSeq::GetReactiveParam`
/// in `Wg6Enma`), what the cabinet turns into motor commands, played on a
/// DirectInput wheel by a thread of its own (see `crate::ffb`).
mod reactive {
    use super::{AtomicUsize, Ordering, log};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    pub static REAL: AtomicUsize = AtomicUsize::new(0);
    /// The last values and when they came.
    static LATEST: Mutex<Option<([f32; 4], Instant)>> = Mutex::new(None);

    /// Whether the last call filled the struct (the game only uses it then).
    static LAST_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub unsafe extern "system" fn get(param: *mut f32) -> u8 {
        // The game fills the struct and then flips two values for mirrored
        // courses: what is there before this call is last frame's final
        // answer, the one the wheel must feel, provided last frame's call
        // succeeded. A failed call leaves old values the game ignores.
        if !param.is_null() && LAST_OK.load(Ordering::Relaxed) {
            let values: [f32; 4] = unsafe { std::ptr::read_unaligned(param.cast()) };
            *LATEST.lock().unwrap_or_else(|e| e.into_inner()) = Some((values, Instant::now()));
        }
        let real: unsafe extern "system" fn(*mut f32) -> u8 = unsafe { std::mem::transmute(REAL.load(Ordering::Relaxed)) };
        let ok = unsafe { real(param) };
        LAST_OK.store(ok != 0, Ordering::Relaxed);
        ok
    }

    /// Values, or `None` when the game stopped asking (not racing).
    fn fresh() -> Option<[f32; 4]> {
        let latest = *LATEST.lock().unwrap_or_else(|e| e.into_inner());
        latest.filter(|(_, at)| at.elapsed() < Duration::from_millis(150)).map(|(v, _)| v)
    }

    /// Starts the force feedback thread when the wheel settings ask for it.
    pub fn start() {
        // The hook can be installed more than once (the module scan runs
        // again); one thread must own the wheel.
        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if STARTED.swap(true, Ordering::Relaxed) {
            return;
        }
        let config = crate::wheel::Config::parse(&std::env::var("REVLINK_WHEEL").unwrap_or_default());
        let Some(strengths) = config.ffb else { return };
        let want = match config.wheel {
            crate::wheel::Pick::Ids(v, p) => Some((v, p)),
            crate::wheel::Pick::Auto => None,
        };
        let _ = std::thread::Builder::new().name("wmhook-ffb-out".into()).spawn(move || {
            let mut wheel = None;
            let mut tried: Option<Instant> = None;
            let mut logged_error = false;
            let mut motion = crate::ffb::Motion::default();
            let mut last_tick = Instant::now();
            loop {
                if wheel.is_none() && tried.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                    tried = Some(Instant::now());
                    match crate::dinput_ffb::Wheel::open(want) {
                        Ok(w) => {
                            log(&format!("force feedback: on, wheel {:04x}:{:04x}", w.name_ids.0, w.name_ids.1));
                            wheel = Some(w);
                        }
                        Err(e) if !logged_error => {
                            logged_error = true;
                            log(&format!("force feedback: no wheel yet ({e})"));
                        }
                        Err(_) => {}
                    }
                }
                if let Some(w) = wheel.as_mut() {
                    let now = Instant::now();
                    let dt = now.duration_since(last_tick).as_secs_f32();
                    last_tick = now;
                    let values = fresh();
                    let out = crate::ffb::effects(values, &strengths);
                    match w.position() {
                        Some(position) => {
                            motion.step(position, dt);
                            w.set(crate::ffb::torque(&out, position, &motion));
                        }
                        None => {
                            // Lost the wheel for a moment: start the movement afresh,
                            // so the jump to wherever it is now is not taken as speed.
                            motion = crate::ffb::Motion::default();
                            w.set(0.0);
                        }
                    }
                }
                // About 100 updates a second: the spring is worked out here.
                std::thread::sleep(Duration::from_millis(10));
            }
        });
    }
}

unsafe extern "C" fn fopen(name: *const u8, mode: *const u8) -> *mut c_void {
    let real: unsafe extern "C" fn(*const u8, *const u8) -> *mut c_void = unsafe { std::mem::transmute(REAL_FOPEN.load(Ordering::Relaxed)) };
    if !name.is_null() {
        let path = unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_string_lossy();
        if let Some(ours) = replacement_ca(&path) {
            let mut bytes = ours.into_bytes();
            bytes.push(0);
            return unsafe { real(bytes.as_ptr(), mode) };
        }
    }
    unsafe { real(name, mode) }
}

unsafe extern "system" fn create_file_w(name: *const u16, access: u32, share: u32, security: *const c_void, disposition: u32, flags: u32, template: usize) -> usize {
    let real: unsafe extern "system" fn(*const u16, u32, u32, *const c_void, u32, u32, usize) -> usize = unsafe { std::mem::transmute(REAL_CREATE_FILE_W.load(Ordering::Relaxed)) };
    if !name.is_null() {
        let mut length = 0;
        while unsafe { name.add(length).read() } != 0 && length < 1024 {
            length += 1;
        }
        let path = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(name, length) });
        if let Some(ours) = replacement_ca(&path) {
            let wide: Vec<u16> = ours.encode_utf16().chain(std::iter::once(0)).collect();
            return unsafe { real(wide.as_ptr(), access, share, security, disposition, flags, template) };
        }
    }
    unsafe { real(name, access, share, security, disposition, flags, template) }
}

unsafe fn patch(slot: *mut usize, replacement: usize) -> Option<bool> {
    let mut old = 0;
    unsafe {
        if slot.read() == replacement {
            return None;
        }
        if VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
            return Some(false);
        }
        slot.write(replacement);
        VirtualProtect(slot.cast(), 8, old, &mut old);
    }
    Some(true)
}

/// The dongle library's exports by ordinal (its imports in the game carry
/// no names): see `hasp_windows_x64_*.dll`.
fn hasp_function(ordinal: u16) -> Option<(&'static str, usize)> {
    Some(match ordinal {
        13 => ("hasp_login", hasp_login as *const () as usize),
        14 => ("hasp_logout", hasp_logout as *const () as usize),
        7 => ("hasp_get_size", hasp_get_size as *const () as usize),
        15 => ("hasp_read", hasp_read as *const () as usize),
        17 => ("hasp_write", hasp_write as *const () as usize),
        2 => ("hasp_decrypt", hasp_decrypt as *const () as usize),
        _ => return None,
    })
}

/// Whether `len` bytes at `address` can be read right now. Modules can be
/// loaded or unloaded by other threads while the list is being walked.
fn readable(address: *const u8, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery};
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { VirtualQuery(address.cast(), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return false;
    }
    let end = info.BaseAddress as usize + info.RegionSize;
    info.State == MEM_COMMIT && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0 && address as usize + len <= end
}

unsafe fn patch_module(base: *mut u8, label: &str) {
    if !readable(base, 0x1000) {
        log(&format!("hook {label}: header not readable, skipped"));
        return;
    }
    let Some(size) = pe::image_size(unsafe { std::slice::from_raw_parts(base, 0x1000) }) else { return };
    let image = unsafe { std::slice::from_raw_parts(base, size) };
    for import in pe::imports(image) {
        if import.dll == "kernel32.dll" && import.name.as_deref() == Some("GetQueuedCompletionStatus") && label.starts_with("wmn6r") && net_mode("term") {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            let replacement = crate::winsock::completion_hook(unsafe { slot.read() });
            if let Some(ok) = unsafe { patch(slot, replacement) } {
                log(&format!("hook {label}: GetQueuedCompletionStatus {}", if ok { "installed" } else { "FAILED" }));
            }
            continue;
        }
        if (label.starts_with("msvcr") || label.starts_with("msvcp") || label.starts_with("ucrtbase")) && (import.dll == "kernel32.dll" || import.dll == "kernelbase.dll") {
            // The C and C++ runtimes open files for the game.
            let replacement = match import.name.as_deref() {
                Some("CreateFileA") => Some((runtime_create_file_a as *const () as usize, &REAL_CREATE_FILE_A)),
                Some("CreateFileW") => Some((create_file_w as *const () as usize, &REAL_CREATE_FILE_W)),
                _ => None,
            };
            if let Some((replacement, real)) = replacement {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                let current = unsafe { slot.read() };
                if current != replacement {
                    real.store(current, Ordering::Relaxed);
                    if unsafe { patch(slot, replacement) } == Some(true) {
                        log(&format!("hook {label}: {} installed", import.name.as_deref().unwrap_or("")));
                    }
                }
            }
            continue;
        }
        // Wine has no direct WMV3 -> RGB32 decoder, so the movie readers need
        // video processing switched on there; real Windows decodes the
        // movies itself and the same change breaks them (the game then
        // crashes on the attract screen).
        if import.dll == "mfreadwrite.dll" && label.starts_with("wmn6r") && on_wine() {
            let replacement = match import.name.as_deref() {
                Some("MFCreateSourceReaderFromURL") => Some((movie::from_url as *const () as usize, &movie::REAL_FROM_URL)),
                Some("MFCreateSourceReaderFromMediaSource") => Some((movie::from_source as *const () as usize, &movie::REAL_FROM_SOURCE)),
                _ => None,
            };
            if let Some((replacement, real)) = replacement {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                let current = unsafe { slot.read() };
                if current != replacement {
                    real.store(current, Ordering::Relaxed);
                    if unsafe { patch(slot, replacement) } == Some(true) {
                        log(&format!("hook {label}: {} installed", import.name.as_deref().unwrap_or("")));
                    }
                }
            }
            continue;
        }
        // The game's own libraries free (and grow) memory the game may have
        // taken from the low block, so their release calls are routed too.
        let game_library = ["wg6enma", "nbam_qr_code", "lua5.1", "bngrw"].iter().any(|l| label.to_ascii_lowercase().starts_with(l));
        let releases = ["free", "_aligned_free", "??3@YAXPEAX@Z", "??_V@YAXPEAX@Z", "realloc"];
        if (label.starts_with("wmn6r") || (game_library && import.name.as_deref().is_some_and(|n| releases.contains(&n))))
            && let Some((_, _, ours, real)) = low_memory::replacements().into_iter().find(|(dll, name, _, _)| import.dll.eq_ignore_ascii_case(dll) && import.name.as_deref() == Some(*name))
        {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            let current = unsafe { slot.read() };
            if current != ours {
                real.store(current, Ordering::Relaxed);
                if unsafe { patch(slot, ours) } == Some(true) {
                    log(&format!("hook {label}: {} kept below 4 GB", import.name.as_deref().unwrap_or("")));
                }
            }
            continue;
        }
        if import.dll == "msvcr100.dll" && import.name.as_deref() == Some("fopen") && label.starts_with("wmn6r") {
            // The game's (statically linked) OpenSSL reads the authority
            // file with the C runtime's fopen.
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            let current = unsafe { slot.read() };
            if current != fopen as *const () as usize {
                REAL_FOPEN.store(current, Ordering::Relaxed);
                if unsafe { patch(slot, fopen as *const () as usize) } == Some(true) {
                    log(&format!("hook {label}: fopen installed"));
                }
            }
            continue;
        }
        if import.dll == "kernel32.dll" && label.starts_with("wmn6r") {
            let replacement = match import.name.as_deref() {
                Some("CreateFileW") => Some((create_file_w as *const () as usize, &REAL_CREATE_FILE_W)),
                _ => None,
            };
            if let Some((replacement, real)) = replacement {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                let current = unsafe { slot.read() };
                if current != replacement {
                    real.store(current, Ordering::Relaxed);
                    if unsafe { patch(slot, replacement) } == Some(true) {
                        log(&format!("hook {label}: {} installed", import.name.as_deref().unwrap_or("")));
                    }
                }
                continue;
            }
        }
        if import.dll == "kernel32.dll" && import.name.as_deref() == Some("OutputDebugStringA") && label.starts_with("wmn6r") {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            if let Some(ok) = unsafe { patch(slot, output_debug_string_a as *const () as usize) } {
                log(&format!("hook {label}: OutputDebugStringA {}", if ok { "installed" } else { "FAILED" }));
            }
            continue;
        }
        if import.dll.eq_ignore_ascii_case("kernel32.dll") && label.starts_with("wmn6r") {
            let replacement = match import.name.as_deref() {
                Some("CreateFileA") => serial::create_file_a as *const () as usize,
                Some("SetCommState") => serial::set_comm_state as *const () as usize,
                Some("SetCommTimeouts") | Some("PurgeComm") => serial::comm_ok as *const () as usize,
                Some("GetCommState") => serial::get_comm_state as *const () as usize,
                Some("GetCommModemStatus") => serial::get_comm_modem_status as *const () as usize,
                _ => 0,
            };
            if replacement != 0 {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                unsafe { patch(slot, replacement) };
            }
        }
        if import.dll.eq_ignore_ascii_case("ws2_32.dll") && label.starts_with("wmn6r") {
            let name = import.name.as_deref().or_else(|| import.ordinal.and_then(crate::winsock::ordinal_name));
            if let Some(replacement) = name.and_then(crate::winsock::lookup) {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                if unsafe { patch(slot, replacement) } == Some(true) {
                    log(&format!("hook {label}: ws2_32 {name:?} logged"));
                }
            }
            continue;
        }
        if import.dll.eq_ignore_ascii_case("ole32.dll") && label.starts_with("wmn6r") && import.name.as_deref() == Some("CoCreateInstance") {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            if let Some(ok) = unsafe { patch(slot, crate::amauth::com::co_create_instance as *const () as usize) } {
                log(&format!("hook {label}: CoCreateInstance {}", if ok { "installed" } else { "FAILED" }));
            }
            continue;
        }
        if import.dll.to_ascii_lowercase().starts_with("wg6enma") && import.name.as_deref() == Some("?GetReactiveParam@CSeq@yt@@SA_NAEAUSReactiveParam@@@Z") && label.starts_with("wmn6r") {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            let current = unsafe { slot.read() };
            if current != reactive::get as *const () as usize {
                reactive::REAL.store(current, Ordering::Relaxed);
                if let Some(ok) = unsafe { patch(slot, reactive::get as *const () as usize) } {
                    log(&format!("hook {label}: GetReactiveParam {}", if ok { "installed" } else { "FAILED" }));
                    if ok {
                        reactive::start();
                    }
                }
            }
            continue;
        }
        if import.dll.eq_ignore_ascii_case("d3d11.dll") && import.name.as_deref() == Some("D3D11CreateDeviceAndSwapChain") && label.starts_with("wmn6r") {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            let current = unsafe { slot.read() };
            if current != resolution::create as *const () as usize {
                resolution::REAL.store(current, Ordering::Relaxed);
                if let Some(ok) = unsafe { patch(slot, resolution::create as *const () as usize) } {
                    log(&format!("hook {label}: D3D11CreateDeviceAndSwapChain {}", if ok { "installed" } else { "FAILED" }));
                }
            }
            continue;
        }
        if import.dll.eq_ignore_ascii_case("bngrw.dll") && label.starts_with("wmn6r") {
            let custom = match import.name.as_deref() {
                Some("BngRwReqWaitTouch") => Some(touch::wait as *const () as usize),
                Some("BngRwReqCancel") => Some(touch::cancel as *const () as usize),
                Some("BngRwIsCmdExec") => Some(touch::busy as *const () as usize),
                _ => None,
            };
            if let Some(replacement) = custom.or_else(|| import.name.as_deref().and_then(card::lookup)) {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                unsafe { patch(slot, replacement) };
            }
            continue;
        }
        if import.dll.eq_ignore_ascii_case("iphlpapi.dll") && label.starts_with("wmn6r") {
            let replacement = match import.name.as_deref() {
                Some("GetIpAddrTable") => get_ip_addr_table as *const () as usize,
                Some("GetIpForwardTable") => get_ip_forward_table as *const () as usize,
                Some("GetNetworkParams") => get_network_params as *const () as usize,
                Some("GetInterfaceInfo") => get_interface_info as *const () as usize,
                Some("GetIfEntry") => get_if_entry as *const () as usize,
                Some("IpRenewAddress") => ip_renew_address as *const () as usize,
                _ => continue,
            };
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            let done = unsafe { patch(slot, replacement) };
            if done == Some(true) {
                log(&format!("hook {label}: iphlpapi {:?} patched", import.name));
            }
            continue;
        }
        if !import.dll.starts_with("hasp_windows") {
            continue;
        }
        let target = match (&import.name, import.ordinal) {
            (_, Some(ordinal)) => hasp_function(ordinal),
            (Some(name), None) => match name.as_str() {
                "hasp_login" => hasp_function(13),
                "hasp_logout" => hasp_function(14),
                "hasp_get_size" => hasp_function(7),
                "hasp_read" => hasp_function(15),
                "hasp_write" => hasp_function(17),
                "hasp_decrypt" => hasp_function(2),
                _ => None,
            },
            _ => None,
        };
        match target {
            Some((function, replacement)) => {
                let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
                if let Some(ok) = unsafe { patch(slot, replacement) } {
                    log(&format!("hook {label}: {function} {}", if ok { "installed" } else { "FAILED" }));
                }
            }
            None => log(&format!("hook {label}: dongle import {:?}/{:?} has no stand-in", import.name, import.ordinal)),
        }
    }
}

/// Replaces a whole function (which may be shorter than a jump, in a code
/// block that the original never needs again) after checking its first
/// bytes. The original is no longer callable afterwards.
unsafe fn replace_function(target: usize, expected: &[u8], hook: usize) -> bool {
    let found = unsafe { std::slice::from_raw_parts(target as *const u8, expected.len()) };
    if found != expected {
        return false;
    }
    use windows_sys::Win32::System::Memory::PAGE_EXECUTE_READWRITE;
    let mut code = vec![0xFF, 0x25, 0, 0, 0, 0];
    code.extend_from_slice(&hook.to_le_bytes());
    unsafe {
        let mut old = 0;
        if VirtualProtect(target as *const c_void, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), target as *mut u8, code.len());
        VirtualProtect(target as *const c_void, code.len(), old, &mut old);
    }
    true
}

/// Whether this runs under Wine (its ntdll exports `wine_get_version`).
fn on_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    static WINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WINE.get_or_init(|| unsafe {
        let ntdll = GetModuleHandleA(b"ntdll.dll\0".as_ptr());
        !ntdll.is_null() && GetProcAddress(ntdll, b"wine_get_version\0".as_ptr()).is_some()
    })
}

/// Writes `code` over the game's code at `target` when the bytes there are
/// `expected` (so a different build is left alone).
unsafe fn overwrite(target: usize, expected: &[u8], code: &[u8]) -> bool {
    use windows_sys::Win32::System::Memory::PAGE_EXECUTE_READWRITE;
    let found = unsafe { std::slice::from_raw_parts(target as *const u8, expected.len()) };
    if found != expected || code.len() > expected.len() {
        return false;
    }
    unsafe {
        let mut old = 0;
        if VirtualProtect(target as *const c_void, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), target as *mut u8, code.len());
        VirtualProtect(target as *const c_void, code.len(), old, &mut old);
    }
    true
}

static OWN_MODULE: AtomicUsize = AtomicUsize::new(0);

/// Replaces the start of a function in the game's own code with a jump to
/// `hook`, keeping the replaced instructions (which must not depend on
/// where they sit) in a trampoline. Returns the trampoline, or `None` when
/// the bytes found are not the ones expected (a different build).
unsafe fn inline_hook(target: usize, expected: &[u8], hook: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    const JUMP: usize = 14; // jmp qword ptr [rip+0] followed by the address
    let found = unsafe { std::slice::from_raw_parts(target as *const u8, expected.len()) };
    if found != expected || expected.len() < JUMP {
        return None;
    }
    let jump_to = |to: usize| {
        let mut code = vec![0xFF, 0x25, 0, 0, 0, 0];
        code.extend_from_slice(&to.to_le_bytes());
        code
    };
    unsafe {
        let trampoline = VirtualAlloc(std::ptr::null(), 64, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
        if trampoline.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(expected.as_ptr(), trampoline, expected.len());
        let back = jump_to(target + expected.len());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(expected.len()), back.len());
        let mut old = 0;
        if VirtualProtect(target as *const c_void, expected.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return None;
        }
        let entry = jump_to(hook);
        std::ptr::copy_nonoverlapping(entry.as_ptr(), target as *mut u8, entry.len());
        // Pad any remaining replaced bytes with int3 so stale code cannot run.
        for i in entry.len()..expected.len() {
            (target as *mut u8).add(i).write(0xCC);
        }
        VirtualProtect(target as *const c_void, expected.len(), old, &mut old);
        Some(trampoline as usize)
    }
}

static REAL_MAP_ERROR: AtomicUsize = AtomicUsize::new(0);

/// The game's `status -> error` mapper (RVA 0x733200 in this build): logs
/// each status it is asked to turn into an error code, with where the
/// result goes (which identifies the check), then lets it run.
unsafe extern "system" fn map_error(out: *mut u8, status: *const u32) -> *mut u8 {
    let code = if status.is_null() { u32::MAX } else { unsafe { status.read() } };
    log(&format!("error mapper: output slot {:#x} (low bits identify the check), status {code}", out as usize & 0xfff));
    let real: unsafe extern "system" fn(*mut u8, *const u32) -> *mut u8 =
        unsafe { std::mem::transmute(REAL_MAP_ERROR.load(Ordering::Relaxed)) };
    unsafe { real(out, status) }
}

static REAL_LINK_OPEN: AtomicUsize = AtomicUsize::new(0);

/// The cabinet link's `open(this, own node, group)` (RVA 0xB1CD70): the game
/// takes its node from its own settings, which are the same on every copy
/// of the dump. `REVLINK_LINK_NODE` (0 to 3) picks another one so two
/// cabinets can share a link; without it the game's own choice stands.
unsafe extern "system" fn link_open(this: usize, node: u32, group: u32) -> u8 {
    let chosen = chosen_link_node();
    log(&format!("link open: node {node}{} group {group}", chosen.map_or(String::new(), |n| format!(" -> {n}"))));
    let real: unsafe extern "system" fn(usize, u32, u32) -> u8 = unsafe { std::mem::transmute(REAL_LINK_OPEN.load(Ordering::Relaxed)) };
    unsafe { real(this, chosen.unwrap_or(node), group) }
}

static REAL_LINK_NODE: AtomicUsize = AtomicUsize::new(0);

/// The node set with `REVLINK_LINK_NODE` (0 to 3), if any.
fn chosen_link_node() -> Option<u32> {
    static CHOSEN: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *CHOSEN.get_or_init(|| {
        let text = std::env::var("REVLINK_LINK_NODE").ok()?;
        let node = text.trim().parse::<u32>().ok().filter(|n| *n < 4);
        if node.is_none() {
            log(&format!("REVLINK_LINK_NODE={text:?} ignored: expected 0 to 3"));
        }
        node
    })
}

/// The settings' "link node" getter (RVA 0x7319F0): the cabinet's number
/// in the shop's link, read from its backup settings in a dozen places (the
/// socket, the matching logic's own-node field, the race...). Every copy of
/// the dump has the same value, so two cabinets would each think they are
/// node 0 and take the other's packets for their own echo; answering with
/// `REVLINK_LINK_NODE` makes the whole game agree on the chosen node.
unsafe extern "system" fn link_node(settings: usize) -> u32 {
    let real: unsafe extern "system" fn(usize) -> u32 = unsafe { std::mem::transmute(REAL_LINK_NODE.load(Ordering::Relaxed)) };
    let own = unsafe { real(settings) };
    match chosen_link_node() {
        // Also over the getter's u32::MAX ("settings not readable yet"): the
        // matching logic caches the first answer as its own node, and a -1
        // there makes it skip the per-frame peer update, so the configured
        // node always wins.
        Some(node) => {
            static LOGGED: std::sync::Once = std::sync::Once::new();
            LOGGED.call_once(|| log(&format!("link node setting: {own} -> {node}")));
            node
        }
        None => own,
    }
}

static REAL_SET_MATCHING: AtomicUsize = AtomicUsize::new(0);

/// The link manager's `set_matching_state(this, state)` (RVA 0x7705B0): the
/// state the cabinet announces in the intrusion field of its link packets.
/// Logged so the matching hand-shake can be followed.
unsafe extern "system" fn set_matching_state(this: usize, state: u32) {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
    if LAST.swap(state, Ordering::Relaxed) != state {
        log(&format!("link: matching state -> {state}"));
    }
    let real: unsafe extern "system" fn(usize, u32) = unsafe { std::mem::transmute(REAL_SET_MATCHING.load(Ordering::Relaxed)) };
    unsafe { real(this, state) }
}

static REAL_GAME_LOG: AtomicUsize = AtomicUsize::new(0);

/// `readable` for a pointer the game handed over as a number.
fn readable_at(address: u64, len: usize) -> bool {
    address >= 0x10000 && readable(address as *const u8, len)
}

/// The bytes of a C string (up to 400), or `None` when it is not readable.
fn read_c_bytes(address: u64) -> Option<Vec<u8>> {
    if !readable_at(address, 1) {
        return None;
    }
    let mut bytes = Vec::new();
    while bytes.len() < 400 && readable_at(address + bytes.len() as u64, 1) {
        let b = unsafe { ((address + bytes.len() as u64) as *const u8).read() };
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    Some(bytes)
}

fn read_c_string(address: u64) -> String {
    match read_c_bytes(address) {
        Some(bytes) => String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect()),
        None => format!("<bad {address:#x}>"),
    }
}

fn read_wide_string(address: u64) -> String {
    let mut units = Vec::new();
    while units.len() < 400 && readable_at(address + 2 * units.len() as u64, 2) {
        let u = unsafe { ((address + 2 * units.len() as u64) as *const u16).read_unaligned() };
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

/// The game's debug logger (RVA 0x9BD150): `log(context, level, format, ...)`.
/// Its text is written to the game trace, then the logger runs as usual.
/// Extra slots beyond the real arguments hold caller stack garbage; they are
/// only read when the format asks for them, as the real logger does.
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn game_log(context: usize, level: u32, format: *const u8, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64, a7: u64, a8: u64, a9: u64, a10: u64, a11: u64, a12: u64, a13: u64, a14: u64, a15: u64) -> usize {
    // The raw bytes, so the formatter can tell UTF-8 from the game's Shift-JIS.
    if let Some(fmt) = read_c_bytes(format as u64) {
        let args = [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15];
        let mut next = args.iter().copied();
        let text = crate::gamelog::format(&fmt, || next.next().unwrap_or(0), read_c_string, read_wide_string);
        crate::gamelog::write(level, &text);
    }
    // Sixteen slots: the logger reads its va_list from the caller's stack,
    // which the hook must copy far enough (one call site passes ten).
    let real: unsafe extern "system" fn(usize, u32, *const u8, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> usize =
        unsafe { std::mem::transmute(REAL_GAME_LOG.load(Ordering::Relaxed)) };
    unsafe { real(context, level, format, a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15) }
}

static REAL_TRANSITION: AtomicUsize = AtomicUsize::new(0);
static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);

/// The class name of a C++ object, from the MSVC RTTI its vtable points to
/// (`vtable[-1]` is the complete-object locator; its type descriptor's name
/// is `.?AVName@namespace@@`). Cached per vtable.
fn class_name(object: usize) -> String {
    use std::collections::HashMap;
    static CACHE: std::sync::Mutex<Option<HashMap<usize, String>>> = std::sync::Mutex::new(None);
    if object == 0 || !readable_at(object as u64, 8) {
        return format!("<{object:#x}>");
    }
    let vtable = unsafe { (object as *const usize).read() };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(name) = cache.get(&vtable) {
        return name.clone();
    }
    let base = IMAGE_BASE.load(Ordering::Relaxed);
    let name = (|| {
        if !readable_at(vtable as u64 - 8, 8) {
            return None;
        }
        let locator = unsafe { ((vtable - 8) as *const usize).read() };
        if !readable_at(locator as u64 + 12, 4) {
            return None;
        }
        let descriptor = base + unsafe { ((locator + 12) as *const u32).read() } as usize;
        let raw = read_c_string(descriptor as u64 + 16);
        let raw = raw.strip_prefix(".?AV").or_else(|| raw.strip_prefix(".?AU"))?;
        // Name@Scope@Outer@@ -> Outer::Scope::Name, anonymous namespaces shortened.
        let parts: Vec<&str> = raw.trim_end_matches('@').split('@').filter(|p| !p.is_empty()).map(|p| if p.starts_with("?A0x") { "anon" } else { p }).collect();
        Some(parts.into_iter().rev().collect::<Vec<_>>().join("::"))
    })()
    .unwrap_or_else(|| format!("<vtable {:#x}>", vtable.wrapping_sub(base)));
    cache.insert(vtable, name.clone());
    name
}

/// The game's state-machine transition (RVA 0x2D1980): `change(machine,
/// target)`, the current state being at `machine + 0x28`. Every change is
/// written to the game trace as `state: Old -> New`.
unsafe extern "system" fn state_transition(machine: usize, target: usize) -> usize {
    let current = if readable_at(machine as u64 + 0x28, 8) { unsafe { ((machine + 0x28) as *const usize).read() } } else { 0 };
    let real: unsafe extern "system" fn(usize, usize) -> usize = unsafe { std::mem::transmute(REAL_TRANSITION.load(Ordering::Relaxed)) };
    let result = unsafe { real(machine, target) };
    if current != target {
        let refused = if result as u8 == 0 { " (refused)" } else { "" };
        crate::gamelog::write(9, &format!("state: {} -> {}{refused}", class_name(current), class_name(target)));
    }
    result
}

static REAL_SET_SYNC: AtomicUsize = AtomicUsize::new(0);

/// Up to `count` stack words that point into the game's code, nearest
/// first: the callers of the current function, give or take stale words.
fn code_addresses(count: usize) -> Vec<usize> {
    let base = IMAGE_BASE.load(Ordering::Relaxed);
    let text_end = base + 0x107_A14C; // end of .text in this build
    let (mut low, mut high) = (0usize, 0usize);
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high) };
    let marker = 0u8;
    let mut at = &marker as *const u8 as usize & !7;
    let mut out = Vec::new();
    while out.len() < count && at + 8 <= high {
        let word = unsafe { (at as *const usize).read_volatile() };
        if word > base + 0x1000 && word < text_end {
            out.push(word - base);
        }
        at += 8;
    }
    out
}

/// The cabinet link's `SetSyncId(link, id)` (RVA 0x71E3B0): the hand-shake
/// step this cabinet announces to the others (GID_SYNC_*). Traced with the
/// callers so each id can be tied to the code that sets it.
unsafe extern "system" fn set_sync_id(link: usize, id: i32) -> usize {
    static LAST: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(i32::MIN);
    let real: unsafe extern "system" fn(usize, i32) -> usize = unsafe { std::mem::transmute(REAL_SET_SYNC.load(Ordering::Relaxed)) };
    let result = unsafe { real(link, id) };
    // The link refuses some changes (it returns false); only log real ones.
    let accepted = result as u8 != 0;
    if accepted && LAST.swap(id, Ordering::Relaxed) != id {
        let callers: Vec<String> = code_addresses(4).iter().map(|a| format!("{a:#x}")).collect();
        crate::gamelog::write(9, &format!("sync: SetSyncId({id}) from {}", callers.join(" ")));
    }
    result
}

static REAL_PEER_SYNC: AtomicUsize = AtomicUsize::new(0);

/// What the link keeps about a peer (its last `Message`, 0x70 bytes, in a
/// vector at `link + 0x70`): the has-bits and the two fields the peer
/// checks use, `drive_cabinet_state.event_mode` and `information`.
fn peer_summary(link: usize, node: usize) -> String {
    let read32 = |a: usize| if readable_at(a as u64, 4) { Some(unsafe { (a as *const u32).read() }) } else { None };
    let read64 = |a: usize| if readable_at(a as u64, 8) { Some(unsafe { (a as *const usize).read() }) } else { None };
    let Some(first) = read64(link + 0x70) else { return "no table".into() };
    let entry = first + node * 0x70;
    let bits = read32(entry + 0x10).unwrap_or(0);
    let cabinet = if bits & (1 << 6) != 0 { read64(entry + 0x40).and_then(|d| Some((read32(d + 0x10)?, read32(d + 0x40)?))) } else { None };
    let info = if bits & (1 << 8) != 0 { read64(entry + 0x50).and_then(|d| Some((read32(d + 0x10)?, read32(d + 0x18)?, read32(d + 0x1c)? as i32))) } else { None };
    format!("bits={bits:#x} cabinet(bits,event_mode)={cabinet:?} info(bits,mode,sync)={info:?}")
}

/// `GetPeerSyncId(link, node)` (RVA 0x715AE0): a peer's hand-shake step, or
/// -1 when the peer does not count. Logged on change per node.
unsafe extern "system" fn peer_sync_id(link: usize, node: i32) -> i32 {
    static LAST: [std::sync::atomic::AtomicI32; 5] = [const { std::sync::atomic::AtomicI32::new(i32::MIN) }; 5];
    let real: unsafe extern "system" fn(usize, i32) -> i32 = unsafe { std::mem::transmute(REAL_PEER_SYNC.load(Ordering::Relaxed)) };
    let result = unsafe { real(link, node) };
    if let Some(last) = LAST.get(node as usize)
        && last.swap(result, Ordering::Relaxed) != result
    {
        crate::gamelog::write(9, &format!("sync: peer {node} -> {result}  [{}]", peer_summary(link, node as usize)));
    }
    result
}

static REAL_MATCH_PHASE: AtomicUsize = AtomicUsize::new(0);

/// The intrusion hand-shake's "what are the other cabinets doing" check
/// (RVA 0x7711C0): 0 none, 1/5 nobody waiting, 2/3/4 a peer in the matching
/// states. The client keeps waiting while it answers 3. Logged on change.
unsafe extern "system" fn match_phase(this: usize) -> u32 {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
    let real: unsafe extern "system" fn(usize) -> u32 = unsafe { std::mem::transmute(REAL_MATCH_PHASE.load(Ordering::Relaxed)) };
    let result = unsafe { real(this) };
    if LAST.swap(result, Ordering::Relaxed) != result {
        log(&format!("link: matching phase -> {result}"));
    }
    result
}

static REAL_STATE_MACHINE: AtomicUsize = AtomicUsize::new(0);
static LAST_STATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

/// The start-up check state machine (RVA 0x741500): called over and over
/// with the check's object in rcx. Logs whenever its state changes.
unsafe extern "system" fn state_machine(object: usize) -> usize {
    let field = |offset: usize| unsafe { ((object + offset) as *const u32).read() };
    let (state, mode, result) = (field(0x430), field(0x3b0), field(0x6f0));
    // Study aid: REVLINK_WATCH_FIELD=<hex offset>[,...] watches fields of
    // this object (the start-up check) once its address is known.
    static FIELD_WATCH: std::sync::Once = std::sync::Once::new();
    FIELD_WATCH.call_once(|| {
        log(&format!("start-up check object at {object:#x}"));
        if let Some(text) = std::env::var_os("REVLINK_WATCH_FIELD") {
            let addresses = text.to_string_lossy().split(',').filter_map(|a| usize::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).map(|o| object + o).collect();
            unsafe { watch::begin(addresses) };
        }
    });
    let results: Vec<u32> = (0..0x18usize).map(|i| field(0x6e0 + i * 16)).collect();
    let result_hash = results.iter().fold(0u64, |h, r| h.wrapping_mul(31).wrapping_add(u64::from(*r)));
    let key = (u64::from(state) << 48) ^ (u64::from(mode) << 40) ^ u64::from(result & 0xffff) ^ (result_hash << 8);
    if LAST_STATE.swap(key, Ordering::Relaxed) != key {
        // The dongle serial the game copied to +0x280 (for the comparison
        // that once ended in E1905).
        let bytes = unsafe { std::slice::from_raw_parts((object + 0x280) as *const u8, 12) };
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(12);
        log(&format!("start-up check: state {state:#x}, mode {mode}, result {result}, dongle serial {:?}, check results {results:?}, +0x438 {}, +0x7c0 {}", String::from_utf8_lossy(&bytes[..end]), field(0x438), field(0x7c0)));
        static MAPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if state == 0x1e && !MAPPED.swap(true, Ordering::Relaxed) {
            low_memory::log_map("start-up done");
        }
    }
    // The link's node table (one 0x30-byte record per node), as the E2403
    // check reads it.
    static LAST_NODES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let table = unsafe { ((object + 0x598) as *const usize).read() };
    let table_end = unsafe { ((object + 0x5a0) as *const usize).read() };
    if table > 0x10000 && table_end > table && table_end - table <= 0x30 * 16 {
        let words = unsafe { std::slice::from_raw_parts(table as *const u32, (table_end - table) / 4) };
        let hash = words.iter().fold(7u64, |h, w| h.wrapping_mul(131).wrapping_add(u64::from(*w)));
        if LAST_NODES.swap(hash, Ordering::Relaxed) != hash {
            for (index, node) in words.chunks(12).enumerate() {
                log(&format!("link node {index}: {node:x?}"));
            }
        }
    }
    static DEVICES_LOGGED: AtomicUsize = AtomicUsize::new(0);
    if DEVICES_LOGGED.swap(1, Ordering::Relaxed) == 0 {
        // The error sources the check polls, each an object embedded in it.
        for offset in [0x778usize, 0x788, 0x798] {
            let name = unsafe { rtti_name(object + offset) };
            log(&format!("error source at +{offset:#x}: {name}"));
        }
    }
    let real: unsafe extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(REAL_STATE_MACHINE.load(Ordering::Relaxed)) };
    unsafe { real(object) }
}

/// Logs access violations with the stack words that point into the game's
/// own code, so a crash can be traced back to the call that led to it.
unsafe extern "system" fn crash_logger(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let record = unsafe { &*(*info).ExceptionRecord };
    if record.ExceptionCode != 0xC000_0005u32 as i32 {
        return 0;
    }
    let context = unsafe { &*(*info).ContextRecord };
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let mut frames = Vec::new();
    for i in 0..256usize {
        let word = unsafe { ((context.Rsp as usize + i * 8) as *const usize).read_volatile() };
        if word >= base + 0x1000 && word < base + 0x107a000 {
            frames.push(format!("{:#x}", word - base));
        }
        if frames.len() >= 14 {
            break;
        }
    }
    log(&format!("crash: access violation at {:#x} (rip {:#x}), game frames on the stack: {}", record.ExceptionInformation[1], context.Rip, frames.join(" ")));
    static MAPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !MAPPED.swap(true, Ordering::Relaxed) {
        low_memory::log_map("at the crash");
    }
    0
}

/// The low 4 GB of the address space. Parts of the game keep 32-bit
/// pointers to its data (the effect files, for one), which only works while
/// that data sits below 4 GB: true on the cabinet and under Wine, not always
/// on a Windows PC where drivers and other programs take part of it.
mod low_memory {
    use super::{AtomicUsize, Ordering, log};
    use std::ffi::c_void;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_DECOMMIT, MEM_FREE, MEM_IMAGE, MEM_MAPPED, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualQuery};

    const FOUR_GB: usize = 1 << 32;

    /// Free space below 4 GB, the largest free block, and the biggest
    /// allocations there, logged as one block.
    pub fn log_map(reason: &str) {
        let mut address = 0x10000usize;
        let mut free = 0usize;
        let mut largest_free = 0usize;
        let mut blocks: Vec<(usize, usize, u32)> = Vec::new(); // allocation base, size, type
        while address < FOUR_GB {
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { VirtualQuery(address as *const c_void, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
                break;
            }
            let size = info.RegionSize.min(FOUR_GB - address);
            if info.State == MEM_FREE {
                free += size;
                largest_free = largest_free.max(size);
            } else {
                let base = info.AllocationBase as usize;
                match blocks.last_mut() {
                    Some(last) if last.0 == base => last.1 += size,
                    _ => blocks.push((base, size, info.Type)),
                }
            }
            address += info.RegionSize.max(0x1000);
        }
        blocks.sort_by(|a, b| b.1.cmp(&a.1));
        let top: Vec<String> = blocks
            .iter()
            .take(15)
            .map(|(base, size, kind)| {
                let kind = match *kind {
                    MEM_IMAGE => "image",
                    MEM_MAPPED => "mapped",
                    _ => "private",
                };
                format!("{base:#x} {} MB {kind}", size >> 20)
            })
            .collect();
        log(&format!("low memory ({reason}): {} MB free below 4 GB, largest free block {} MB; biggest: {}", free >> 20, largest_free >> 20, top.join(", ")));
    }

    /// Test aid: `REVLINK_SQUEEZE_LOW=<MB>` takes all but that much of
    /// the free space below 4 GB before the game starts, to reproduce a PC
    /// where the game's data has to go above 4 GB.
    pub fn squeeze() {
        let Some(keep) = std::env::var("REVLINK_SQUEEZE_LOW").ok().and_then(|v| v.parse::<usize>().ok()) else { return };
        let mut keep = keep << 20;
        let mut taken = 0usize;
        let mut address = 0x10000usize;
        while address < FOUR_GB {
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { VirtualQuery(address as *const c_void, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
                break;
            }
            let size = info.RegionSize.min(FOUR_GB - address);
            if info.State == MEM_FREE && size >= 0x10000 {
                // Leave the first `keep` bytes of free space, take the rest.
                let leave = keep.min(size) & !0xFFFF;
                keep -= leave;
                let start = (address + leave + 0xFFFF) & !0xFFFF;
                let end = (address + size) & !0xFFFF;
                if end > start && !unsafe { VirtualAlloc(start as *const c_void, end - start, MEM_RESERVE, PAGE_NOACCESS) }.is_null() {
                    taken += end - start;
                }
            }
            address += info.RegionSize.max(0x1000);
        }
        log(&format!("low memory: squeezed, {} MB taken", taken >> 20));
    }

    /// How many allocations above 4 GB have been logged.
    static HIGH_LOGGED: AtomicUsize = AtomicUsize::new(0);

    /// Logs the first allocations the game gets above 4 GB, with who asked.
    pub fn note(what: &str, size: usize, result: usize) {
        if result >= FOUR_GB && HIGH_LOGGED.fetch_add(1, Ordering::Relaxed) < 20 {
            log(&format!("low memory: {what}({size:#x}) gave {result:#x}, above 4 GB, from {}", super::game_frames()));
        }
    }

    /// The game's large allocations are served from one block reserved
    /// below 4 GB as soon as the hook loads, before drivers and overlays
    /// can take the space. On Windows by default; under Wine (where the
    /// game's data stays low anyway) only with `REVLINK_LOW_ARENA=1`.
    static ARENA: std::sync::Mutex<Option<crate::arena::Arena>> = std::sync::Mutex::new(None);
    /// The block's range, fixed once reserved: checked without the lock.
    static BLOCK_START: AtomicUsize = AtomicUsize::new(0);
    static BLOCK_END: AtomicUsize = AtomicUsize::new(0);

    fn in_block(pointer: *mut c_void) -> bool {
        let p = pointer as usize;
        p >= BLOCK_START.load(Ordering::Relaxed) && p < BLOCK_END.load(Ordering::Relaxed)
    }
    /// Requests from this size up go to the block (the pools and the data
    /// files); small ones stay with the C runtime.
    const LARGE: usize = 64 * 1024;
    /// At most this much is reserved.
    const MOST: usize = 2560 << 20;

    pub fn reserve() {
        let wanted = match std::env::var("REVLINK_LOW_ARENA").as_deref() {
            Ok("1") => true,
            Ok("0") => false,
            _ => !super::on_wine(),
        };
        if !wanted {
            return;
        }
        // The largest free block below 4 GB, less some room for the rest.
        let (mut best, mut best_size) = (0usize, 0usize);
        let mut address = 0x10000usize;
        while address < FOUR_GB {
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { VirtualQuery(address as *const c_void, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
                break;
            }
            let size = info.RegionSize.min(FOUR_GB - address);
            if info.State == MEM_FREE && size > best_size {
                (best, best_size) = (address, size);
            }
            address += info.RegionSize.max(0x1000);
        }
        let start = (best + 0xFFFF) & !0xFFFF;
        let size = best_size.saturating_sub(start - best).saturating_sub(256 << 20).min(MOST) & !0xFFFF;
        if size < (512 << 20) || unsafe { VirtualAlloc(start as *const c_void, size, MEM_RESERVE, PAGE_NOACCESS) }.is_null() {
            log(&format!("low memory: could not reserve a block below 4 GB (largest free {} MB)", best_size >> 20));
            return;
        }
        *ARENA.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::arena::Arena::new(start, size));
        BLOCK_START.store(start, Ordering::Relaxed);
        BLOCK_END.store(start + size, Ordering::Relaxed);
        log(&format!("low memory: {} MB reserved at {start:#x} for the game's large allocations", size >> 20));
    }

    /// Memory from the block, committed, or `None` (too small a request,
    /// no block, or no room left).
    fn take(size: usize) -> Option<*mut c_void> {
        if size < LARGE {
            return None;
        }
        let mut guard = ARENA.lock().unwrap_or_else(|e| e.into_inner());
        let arena = guard.as_mut()?;
        let (at, length) = arena.alloc(size)?;
        if unsafe { VirtualAlloc(at as *const c_void, length, MEM_COMMIT, PAGE_READWRITE) }.is_null() {
            arena.free(at);
            return None;
        }
        Some(at as *mut c_void)
    }

    /// Gives back memory from the block; `false` when it was not from it.
    fn give_back(pointer: *mut c_void) -> bool {
        if !in_block(pointer) {
            return false;
        }
        let mut guard = ARENA.lock().unwrap_or_else(|e| e.into_inner());
        let Some(arena) = guard.as_mut() else { return false };
        if !arena.contains(pointer as usize) {
            return false;
        }
        if let Some(length) = arena.free(pointer as usize) {
            unsafe { VirtualFree(pointer, length, MEM_DECOMMIT) };
        }
        true
    }

    fn size_in_block(pointer: *mut c_void) -> Option<usize> {
        if !in_block(pointer) {
            return None;
        }
        let guard = ARENA.lock().unwrap_or_else(|e| e.into_inner());
        let arena = guard.as_ref()?;
        if arena.contains(pointer as usize) { arena.size_of(pointer as usize) } else { None }
    }

    pub static REAL_MALLOC: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_REALLOC: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_ALIGNED_MALLOC: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_NEW: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_NEW_ARRAY: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_FREE: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_ALIGNED_FREE: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_DELETE: AtomicUsize = AtomicUsize::new(0);
    pub static REAL_DELETE_ARRAY: AtomicUsize = AtomicUsize::new(0);

    /// `C-unwind`: the real `operator new` throws when memory runs out, and
    /// the game must be able to catch that through these hooks.
    type Alloc = unsafe extern "C-unwind" fn(usize) -> *mut c_void;
    type Release = unsafe extern "C" fn(*mut c_void);

    unsafe fn real_alloc(slot: &AtomicUsize, size: usize, what: &str) -> *mut c_void {
        let real: Alloc = unsafe { std::mem::transmute(slot.load(Ordering::Relaxed)) };
        let result = unsafe { real(size) };
        note(what, size, result as usize);
        result
    }

    unsafe fn real_release(slot: &AtomicUsize, pointer: *mut c_void) {
        let real: Release = unsafe { std::mem::transmute(slot.load(Ordering::Relaxed)) };
        unsafe { real(pointer) }
    }

    pub unsafe extern "C-unwind" fn malloc(size: usize) -> *mut c_void {
        take(size).unwrap_or_else(|| unsafe { real_alloc(&REAL_MALLOC, size, "malloc") })
    }
    pub unsafe extern "C-unwind" fn new(size: usize) -> *mut c_void {
        take(size).unwrap_or_else(|| unsafe { real_alloc(&REAL_NEW, size, "operator new") })
    }
    pub unsafe extern "C-unwind" fn new_array(size: usize) -> *mut c_void {
        take(size).unwrap_or_else(|| unsafe { real_alloc(&REAL_NEW_ARRAY, size, "operator new[]") })
    }
    pub unsafe extern "C" fn aligned_malloc(size: usize, align: usize) -> *mut c_void {
        if align <= crate::arena::PAGE
            && let Some(p) = take(size)
        {
            return p;
        }
        let real: unsafe extern "C" fn(usize, usize) -> *mut c_void = unsafe { std::mem::transmute(REAL_ALIGNED_MALLOC.load(Ordering::Relaxed)) };
        let result = unsafe { real(size, align) };
        note("_aligned_malloc", size, result as usize);
        result
    }
    pub unsafe extern "C-unwind" fn realloc(pointer: *mut c_void, size: usize) -> *mut c_void {
        if pointer.is_null() {
            return unsafe { malloc(size) };
        }
        if let Some(old) = size_in_block(pointer) {
            if size == 0 {
                give_back(pointer);
                return std::ptr::null_mut();
            }
            if size <= old {
                return pointer;
            }
            let moved = unsafe { malloc(size) };
            if !moved.is_null() {
                unsafe { std::ptr::copy_nonoverlapping(pointer as *const u8, moved as *mut u8, old) };
                give_back(pointer);
            }
            return moved;
        }
        let real: unsafe extern "C-unwind" fn(*mut c_void, usize) -> *mut c_void = unsafe { std::mem::transmute(REAL_REALLOC.load(Ordering::Relaxed)) };
        let result = unsafe { real(pointer, size) };
        note("realloc", size, result as usize);
        result
    }
    pub unsafe extern "C" fn free(pointer: *mut c_void) {
        if !give_back(pointer) {
            unsafe { real_release(&REAL_FREE, pointer) }
        }
    }
    pub unsafe extern "C" fn aligned_free(pointer: *mut c_void) {
        if !give_back(pointer) {
            unsafe { real_release(&REAL_ALIGNED_FREE, pointer) }
        }
    }
    pub unsafe extern "C" fn delete(pointer: *mut c_void) {
        if !give_back(pointer) {
            unsafe { real_release(&REAL_DELETE, pointer) }
        }
    }
    pub unsafe extern "C" fn delete_array(pointer: *mut c_void) {
        if !give_back(pointer) {
            unsafe { real_release(&REAL_DELETE_ARRAY, pointer) }
        }
    }

    pub static REAL_HEAP_ALLOC: AtomicUsize = AtomicUsize::new(0);
    pub unsafe extern "system" fn heap_alloc(heap: *mut c_void, flags: u32, size: usize) -> *mut c_void {
        let real: unsafe extern "system" fn(*mut c_void, u32, usize) -> *mut c_void = unsafe { std::mem::transmute(REAL_HEAP_ALLOC.load(Ordering::Relaxed)) };
        let result = unsafe { real(heap, flags, size) };
        note("HeapAlloc", size, result as usize);
        result
    }

    pub static REAL_MAP_VIEW: AtomicUsize = AtomicUsize::new(0);
    pub unsafe extern "system" fn map_view(mapping: *mut c_void, access: u32, high: u32, low: u32, size: usize) -> *mut c_void {
        let real: unsafe extern "system" fn(*mut c_void, u32, u32, u32, usize) -> *mut c_void = unsafe { std::mem::transmute(REAL_MAP_VIEW.load(Ordering::Relaxed)) };
        let result = unsafe { real(mapping, access, high, low, size) };
        note("MapViewOfFile", size, result as usize);
        result
    }

    /// The import replacements for `wmn6r.exe`: (dll, name, ours, slot for the real one).
    pub fn replacements() -> [(&'static str, &'static str, usize, &'static AtomicUsize); 11] {
        [
            ("msvcr100.dll", "malloc", malloc as *const () as usize, &REAL_MALLOC),
            ("msvcr100.dll", "realloc", realloc as *const () as usize, &REAL_REALLOC),
            ("msvcr100.dll", "_aligned_malloc", aligned_malloc as *const () as usize, &REAL_ALIGNED_MALLOC),
            ("msvcr100.dll", "??2@YAPEAX_K@Z", new as *const () as usize, &REAL_NEW),
            ("msvcr100.dll", "??_U@YAPEAX_K@Z", new_array as *const () as usize, &REAL_NEW_ARRAY),
            ("msvcr100.dll", "free", free as *const () as usize, &REAL_FREE),
            ("msvcr100.dll", "_aligned_free", aligned_free as *const () as usize, &REAL_ALIGNED_FREE),
            ("msvcr100.dll", "??3@YAXPEAX@Z", delete as *const () as usize, &REAL_DELETE),
            ("msvcr100.dll", "??_V@YAXPEAX@Z", delete_array as *const () as usize, &REAL_DELETE_ARRAY),
            ("kernel32.dll", "HeapAlloc", heap_alloc as *const () as usize, &REAL_HEAP_ALLOC),
            ("kernel32.dll", "MapViewOfFile", map_view as *const () as usize, &REAL_MAP_VIEW),
        ]
    }
}

/// Study aid: with `REVLINK_WATCH=<hex address>[,<hex>...]` set, every
/// write to those addresses (8 bytes each) is logged with the address of
/// the instruction that made it. Uses the CPU's debug registers on every
/// thread, so it costs nothing while nothing writes.
mod watch {
    use super::log;
    use windows_sys::Win32::Foundation::CloseHandle;
    const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, EXCEPTION_POINTERS, GetThreadContext, SetThreadContext,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_ALL_ACCESS};

    static ADDRESSES: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    static DONE_THREADS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

    unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
        let record = unsafe { &*(*info).ExceptionRecord };
        if record.ExceptionCode != 0x8000_0004u32 as i32 {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let context = unsafe { &*(*info).ContextRecord };
        let base = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
        let rip = context.Rip as usize;
        let (module, offset) = if rip >= base && rip < base + 0x4000000 { ("wmn6r.exe", rip - base) } else { ("other", rip) };
        log(&format!("watch: write seen by {module}+{offset:#x} (thread {}, dr6 {:#x})", unsafe { GetCurrentThreadId() }, context.Dr6));
        EXCEPTION_CONTINUE_EXECUTION
    }

    unsafe fn arm_thread(id: u32, addresses: &[usize]) {
        let handle = unsafe { OpenThread(THREAD_ALL_ACCESS, 0, id) };
        if handle.is_null() {
            return;
        }
        unsafe {
            if SuspendThread(handle) != u32::MAX {
                let mut context: CONTEXT = std::mem::zeroed();
                context.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
                if GetThreadContext(handle, &mut context) != 0 {
                    let mut dr7 = 0u64;
                    for (i, address) in addresses.iter().take(4).enumerate() {
                        match i {
                            0 => context.Dr0 = *address as u64,
                            1 => context.Dr1 = *address as u64,
                            2 => context.Dr2 = *address as u64,
                            _ => context.Dr3 = *address as u64,
                        }
                        // local enable, break on write (01), 8 bytes (10)
                        dr7 |= 1 << (i * 2);
                        dr7 |= (0b01 | (0b10 << 2)) << (16 + i * 4);
                    }
                    context.Dr7 = dr7;
                    SetThreadContext(handle, &context);
                }
                ResumeThread(handle);
            }
            CloseHandle(handle);
        }
    }

    pub unsafe fn start() {
        let Some(text) = std::env::var_os("REVLINK_WATCH") else { return };
        let addresses: Vec<usize> = text.to_string_lossy().split(',').filter_map(|a| usize::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).collect();
        unsafe { begin(addresses) };
    }

    /// Arms the watch for `addresses` on every thread (now and later).
    pub unsafe fn begin(addresses: Vec<usize>) {
        if addresses.is_empty() || ADDRESSES.set(addresses.clone()).is_err() {
            return;
        }
        unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        log(&format!("watch: armed for {addresses:x?}"));
        let _ = std::thread::Builder::new().name("wmhook-watch".into()).spawn(move || {
            let me = unsafe { GetCurrentThreadId() };
            for _ in 0..4000 {
                unsafe {
                    let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                    if !snapshot.is_null() && snapshot as isize != -1 {
                        let mut entry: THREADENTRY32 = std::mem::zeroed();
                        entry.dwSize = size_of::<THREADENTRY32>() as u32;
                        let pid = GetCurrentProcessId();
                        let mut more = Thread32First(snapshot, &mut entry);
                        while more != 0 {
                            if entry.th32OwnerProcessID == pid && entry.th32ThreadID != me {
                                let mut done = DONE_THREADS.lock().unwrap();
                                if !done.contains(&entry.th32ThreadID) {
                                    done.push(entry.th32ThreadID);
                                    drop(done);
                                    arm_thread(entry.th32ThreadID, &addresses);
                                }
                            }
                            more = Thread32Next(snapshot, &mut entry);
                        }
                        CloseHandle(snapshot);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });

    }
}

/// The C++ class name of `object`, read from the compiler's run-time type
/// information (vtable, complete object locator, type descriptor).
unsafe fn rtti_name(object: usize) -> String {
    unsafe {
        let vtable = (object as *const usize).read();
        let locator = ((vtable - 8) as *const usize).read();
        let self_rva = ((locator + 0x14) as *const u32).read() as usize;
        let base = locator - self_rva;
        let descriptor = base + ((locator + 0xC) as *const u32).read() as usize;
        let name = std::ffi::CStr::from_ptr((descriptor + 0x10) as *const std::ffi::c_char);
        format!("{}, vtable {:#x}", name.to_string_lossy(), vtable - base)
    }
}

static REAL_GET_IDENTITY: AtomicUsize = AtomicUsize::new(0);
static IDENTITY_LOGS: AtomicUsize = AtomicUsize::new(0);

/// The getter (RVA 0x9E9A0) the start-up check uses to read the cabinet
/// identity string stored at `object + 0x298`.
unsafe extern "system" fn get_identity(object: usize, out: usize) -> usize {
    if IDENTITY_LOGS.fetch_add(1, Ordering::Relaxed) < 12 {
        let bytes = unsafe { std::slice::from_raw_parts((object + 0x298) as *const u8, 48) };
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(48);
        log(&format!("identity getter: object {object:#x} ({}), string {:?}", unsafe { rtti_name(object) }, String::from_utf8_lossy(&bytes[..end])));
    }
    // The authentication helper that fills this in is not running; the
    // start-up check wants it to equal the dongle's serial.
    unsafe {
        let slot = (object + 0x298) as *mut u8;
        if slot.read() == 0 {
            let serial = dongle::serial();
            std::ptr::copy_nonoverlapping(serial.as_ptr(), slot, serial.len());
            slot.add(serial.len()).write(0);
            log("identity getter: string was empty, set to the dongle serial");
        }
    }
    let real: unsafe extern "system" fn(usize, usize) -> usize = unsafe { std::mem::transmute(REAL_GET_IDENTITY.load(Ordering::Relaxed)) };
    unsafe { real(object, out) }
}

/// The statically linked JVIO library's "configure serial port" function
/// (RVA 0x17980: port, parity, data bits, baud). There is no I/O board to
/// configure, so report success.
unsafe extern "system" fn jvio_configure(port: usize, parity: usize, bits: usize, baud: usize) -> i32 {
    log(&format!("jvio configure: port {}, parity {}, bits {}, baud {}", port as u8, parity as u8, bits as u8, baud as u16));
    0
}

static REAL_UPDATE_ERROR: AtomicUsize = AtomicUsize::new(0);

/// Errors the game raised for the first time, handed from the hook (which
/// must stay light: the game calls it on a thread with little stack left)
/// to a thread that formats and logs them.
const SEEN_SLOTS: usize = 64;
const FRAME_SLOTS: usize = 12;
static SEEN_ERRORS: [AtomicUsize; SEEN_SLOTS] = [const { AtomicUsize::new(0) }; SEEN_SLOTS];
static PENDING: [[AtomicUsize; FRAME_SLOTS + 1]; SEEN_SLOTS] = [const { [const { AtomicUsize::new(0) }; FRAME_SLOTS + 1] }; SEEN_SLOTS];

fn start_error_reporter() {
    let _ = std::thread::Builder::new().name("wmhook-errors".into()).spawn(|| {
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        loop {
            for slot in 0..SEEN_SLOTS {
                let code = PENDING[slot][0].swap(0, Ordering::Acquire);
                if code != 0 {
                    let frames: Vec<String> = (1..=FRAME_SLOTS).map(|i| PENDING[slot][i].load(Ordering::Relaxed)).filter(|w| *w != 0).map(|w| format!("{:#x}", w - base)).collect();
                    log(&format!("error E{code:04} first raised from: {}", frames.join(" ")));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    });
}

/// The information system's error stacker (RVA 0x73E620): `incoming` points
/// at the error being raised, whose first dword is the E-number.
unsafe extern "system" fn update_error(system: usize, current: usize, incoming: usize) -> usize {
    let new = unsafe { (incoming as *const u32).read() } as usize;
    if new != 0 {
        // First time this error is raised? Claim a slot and record where
        // the game was (stack words that point into its own code).
        let mut slot = 0;
        while slot < SEEN_SLOTS {
            let seen = SEEN_ERRORS[slot].load(Ordering::Relaxed);
            if seen == new {
                slot = SEEN_SLOTS;
                break;
            }
            if seen == 0 && SEEN_ERRORS[slot].compare_exchange(0, new, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
                break;
            }
            slot += 1;
        }
        if slot < SEEN_SLOTS {
            let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
            let (mut low, mut high) = (0usize, 0usize);
            unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high) };
            let marker = 0u8;
            let mut at = &marker as *const u8 as usize & !7;
            let mut found = 0;
            while found < FRAME_SLOTS && at + 8 <= high {
                let word = unsafe { (at as *const usize).read_volatile() };
                if word >= base + 0x1000 && word < base + 0x107a000 {
                    found += 1;
                    PENDING[slot][found].store(word, Ordering::Relaxed);
                }
                at += 8;
            }
            PENDING[slot][0].store(new, Ordering::Release);
        }
    }
    let real: unsafe extern "system" fn(usize, usize, usize) -> usize = unsafe { std::mem::transmute(REAL_UPDATE_ERROR.load(Ordering::Relaxed)) };
    unsafe { real(system, current, incoming) }
}

static REAL_JVIO_POLL: AtomicUsize = AtomicUsize::new(0);
static JVIO_STATE: AtomicUsize = AtomicUsize::new(usize::MAX);

/// The JVIO handler's periodic update (RVA 0x9DA3D0): state at +0x10
/// (1 = starting, 2 = running, 3 = ?, 4 = failed), tick counter at +0x28.
unsafe extern "system" fn jvio_poll(handler: usize) -> usize {
    let state = unsafe { ((handler + 0x10) as *const u32).read() } as usize;
    if JVIO_STATE.swap(state, Ordering::Relaxed) != state {
        log(&format!("jvio handler state {state} (ticks {})", unsafe { ((handler + 0x28) as *const u32).read() }));
    }
    let real: unsafe extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(REAL_JVIO_POLL.load(Ordering::Relaxed)) };
    let result = unsafe { real(handler) };
    let after = unsafe { ((handler + 0x10) as *const u32).read() } as usize;
    if JVIO_STATE.swap(after, Ordering::Relaxed) != after {
        log(&format!("jvio handler state {after} (after update)"));
    }
    result
}

static REAL_SYSTEM_INFO: AtomicUsize = AtomicUsize::new(0);
static LAST_INFO: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

/// Reads the system information record the game keeps from its game server
/// (RVA 0xC4D170: `out` receives it). It is logged when it changes and, for
/// now, the "card dispenser used" flag the start-up check tests is forced on.
unsafe extern "system" fn get_system_info(source: usize, out: usize) -> usize {
    let real: unsafe extern "system" fn(usize, usize) -> usize = unsafe { std::mem::transmute(REAL_SYSTEM_INFO.load(Ordering::Relaxed)) };
    let result = unsafe { real(source, out) };
    let bytes = unsafe { std::slice::from_raw_parts(out as *const u8, 0x40) }.to_vec();
    let mut last = LAST_INFO.lock().unwrap();
    if *last != bytes {
        log(&format!("system info record: {}", bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")));
        *last = bytes;
    }
    unsafe { ((out + 0x28) as *mut u8).write(1) };
    result
}

static REAL_ALLNET_POLL: AtomicUsize = AtomicUsize::new(0);
static ALLNET_STATE: AtomicUsize = AtomicUsize::new(usize::MAX);

/// The task (RVA 0x9BED50) that raises 2301 after waiting too long: logs
/// its class once and each change of its state (at +4).
unsafe extern "system" fn allnet_poll(task: usize) -> usize {
    let state = unsafe { ((task + 4) as *const u32).read() } as usize;
    if ALLNET_STATE.swap(state, Ordering::Relaxed) != state {
        let words: Vec<String> = (0..12).map(|i| format!("{:x}", unsafe { ((task + i * 4) as *const u32).read() })).collect();
        log(&format!("allnet task {task:#x} state {state}, first words {}", words.join(" ")));
    }
    let real: unsafe extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(REAL_ALLNET_POLL.load(Ordering::Relaxed)) };
    unsafe { real(task) }
}

static DISPENSER: std::sync::Mutex<Option<crate::dispenser::Dispenser>> = std::sync::Mutex::new(None);

fn with_dispenser<R>(action: impl FnOnce(&mut crate::dispenser::Dispenser) -> R) -> R {
    let mut guard = DISPENSER.lock().unwrap();
    let dispenser = guard.get_or_insert_with(crate::dispenser::Dispenser::new);
    let result = action(dispenser);
    for line in dispenser.seen.drain(..) {
        log(&line);
    }
    result
}

/// The game's "write to the I/O board's serial line" wrapper (RVA 0x9D9700),
/// which feeds the device on that line (a card dispenser).
unsafe extern "system" fn sio_write(_handler: usize, buffer: *const u8, length: u32) -> i32 {
    if !buffer.is_null() && length > 0 {
        let bytes = unsafe { std::slice::from_raw_parts(buffer, length as usize) };
        with_dispenser(|d| d.write(bytes));
    }
    length as i32
}

/// The matching read wrapper (RVA 0x9D96E0).
unsafe extern "system" fn sio_read(_handler: usize, buffer: *mut u8, length: u32) -> i32 {
    if buffer.is_null() {
        return 0;
    }
    let bytes = with_dispenser(|d| d.read(length as usize));
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len()) };
    bytes.len() as i32
}

static REAL_NET_CHECK: AtomicUsize = AtomicUsize::new(0);
static NET_CHECK_STATE: AtomicUsize = AtomicUsize::new(usize::MAX);

/// The local network check task (RVA 0xB49950): content router, gateway
/// and shop router tests. Its state is at +0x620 (0 or 8 = idle).
unsafe extern "system" fn net_check(task: usize, arg: usize) -> usize {
    let state = unsafe { ((task + 0x620) as *const u32).read() } as usize;
    // The game's interface object learns its adapter (name, index) in
    // `renew` (RVA 0xB22090 is the thunk); nothing calls it on this setup
    // before the first check, which then ends in "interface not found".
    static RENEWED: std::sync::Once = std::sync::Once::new();
    if net_mode("addr") {
        RENEWED.call_once(|| unsafe {
            let base = GetModuleHandleW(std::ptr::null()) as usize;
            let renew: unsafe extern "system" fn(usize) -> u8 = std::mem::transmute(base + 0xB22090);
            let ok = renew(task + 0xa0);
            let obj = ((task + 0xa0) as *const usize).read();
            // `renew` fails here (it ends before it renews anything), so the
            // interface is described by hand: a one-letter name and index 2.
            if ((obj + 0x20) as *const usize).read() == 0 {
                ((obj + 0x10) as *mut u16).write_unaligned(u16::from(b'e'));
                ((obj + 0x12) as *mut u16).write_unaligned(0);
                ((obj + 0x20) as *mut usize).write_unaligned(1);
                ((obj + 0x90) as *mut u32).write_unaligned(2);
            }
            log(&format!("interface renew -> {ok}; interface described by hand"));
        });
    }
    static NET_WATCH: std::sync::Once = std::sync::Once::new();
    NET_WATCH.call_once(|| {
        log(&format!("network check object at {task:#x}"));
        if let Some(text) = std::env::var_os("REVLINK_WATCH_NET") {
            let addresses = text.to_string_lossy().split(',').filter_map(|a| usize::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).map(|o| task + o).collect();
            unsafe { watch::begin(addresses) };
        }
    });
    if NET_CHECK_STATE.swap(state, Ordering::Relaxed) != state {
        log(&format!("network check state {state} (+0x5a0 {}, +0x5a4 {}, +0x5a8 {}, +0x5b8 {}, +0x5bc {}, +0xb0 {}, +0x390 {}, +0x2c8 {:#x}, +0x2b8 {:#x})", unsafe { ((task + 0x5a0) as *const u32).read() }, unsafe { ((task + 0x5a4) as *const u32).read() }, unsafe { ((task + 0x5a8) as *const u32).read() }, unsafe { ((task + 0x5b8) as *const u32).read() }, unsafe { ((task + 0x5bc) as *const u32).read() }, unsafe { ((task + 0xb0) as *const u32).read() }, unsafe { ((task + 0x390) as *const u32).read() }, unsafe { ((task + 0x2c8) as *const usize).read() }, unsafe { ((task + 0x2b8) as *const usize).read() }));
    }
    static IFACE_DUMP: std::sync::Once = std::sync::Once::new();
    { IFACE_DUMP.call_once(|| unsafe {
        let outer = ((task + 0xa0) as *const usize).read();
        let obj = outer;
        if readable(obj as *const u8, 96) {
            let q: Vec<String> = (0..12).map(|i| format!("{:#x}", ((obj + i * 8) as *const usize).read())).collect();
            log(&format!("network check +0xa0: handle {outer:#x}, object {obj:#x}: {q:?}"));
            if std::env::var_os("REVLINK_WATCH_IFACE").is_some_and(|v| !v.is_empty()) {
                watch::begin(vec![obj + 0x20, obj + 0x28]);
            }
        } else {
            log(&format!("network check +0xa0: handle {outer:#x}, no object"));
        }
    }); }
    // The `sys::am::Auth::Impl` behind the task's handle at +0x2c8.
    let handle = unsafe { ((task + 0x2c8) as *const usize).read() };
    if handle != 0 {
        let auth = unsafe { (handle as *const usize).read() };
        if auth > 0x10000 {
            let d = |o: usize| unsafe { ((auth + o) as *const u32).read() };
            let summary = format!("auth impl {auth:#x}: +0x18 {:#x}, +0x22 {}, +0x23 {}, +0x40 {}, +0x58 {}, +0x1c8 {}, +0x1d4 {}, +0x268 {}, +0x270 {}", unsafe { ((auth + 0x18) as *const usize).read() }, d(0x22) & 0xff, (d(0x20) >> 24) & 0xff, d(0x40), d(0x58), d(0x1c8), d(0x1d4), d(0x268), d(0x270));
            static LAST_AUTH: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
            let mut last = LAST_AUTH.lock().unwrap();
            if *last != summary {
                log(&summary);
                *last = summary;
            }
        }
    }
    let real: unsafe extern "system" fn(usize, usize) -> usize = unsafe { std::mem::transmute(REAL_NET_CHECK.load(Ordering::Relaxed)) };
    unsafe { real(task, arg) }
}

unsafe fn install_game_patches() {
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    if base == 0 {
        return;
    }
    // mov [rsp+8],rbx; mov [rsp+10h],rbp; mov [rsp+18h],rsi
    let prologue = [0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18];
    match unsafe { inline_hook(base + 0x733200, &prologue, map_error as *const () as usize) } {
        Some(trampoline) => {
            REAL_MAP_ERROR.store(trampoline, Ordering::Relaxed);
            log("hook: error mapper installed");
        }
        None => log("hook: error mapper NOT installed (different build?)"),
    }
    // The dongle check also looks at the real USB devices: it counts HID
    // devices that present themselves like a HASP key (usage page 0xFF00,
    // usage 1) and looks for one named "SafeNet Inc. USB Key"; more than one
    // such device, or the named one, fails it with E1911 ("insert only the
    // correct dongle"). Plenty of ordinary gear (wheels, pedals, RGB
    // keyboards) looks like that on Windows. The dongle is ours: both
    // searches are made to find nothing (xor eax,eax; ret).
    for (rva, expected, what) in [
        (0x9C26B0usize, &[0x48u8, 0x8B, 0xC4, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56][..], "HID key count"),
        (0x9C1A40, &[0x48, 0x89, 0x74, 0x24, 0x20, 0x57, 0x41, 0x54, 0x41][..], "SafeNet key search"),
    ] {
        let done = unsafe { overwrite(base + rva, expected, &[0x31, 0xC0, 0xC3]) };
        log(&format!("hook: dongle {what} {}", if done { "answers none" } else { "NOT patched (different build?)" }));
    }
    if crate::render_size::wanted().is_some() {
        match unsafe { inline_hook(base + crate::render_size::RVA, &crate::render_size::PROLOGUE, crate::render_size::startup as *const () as usize) } {
            Some(trampoline) => {
                crate::render_size::REAL.store(trampoline, Ordering::Relaxed);
                log("hook: render size installed");
            }
            None => log("hook: render size NOT installed (different build?)"),
        }
    }
    // push rbp; push rbx; push rsi; push rdi; push r12; lea rbp,[rsp-37h]; sub rsp,0D0h
    let jvio_poll_prologue = [0x40, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x48, 0x8D, 0x6C, 0x24, 0xC9, 0x48, 0x81, 0xEC, 0xD0, 0x00, 0x00, 0x00];
    match unsafe { inline_hook(base + 0x9DA3D0, &jvio_poll_prologue, jvio_poll as *const () as usize) } {
        Some(trampoline) => {
            REAL_JVIO_POLL.store(trampoline, Ordering::Relaxed);
            log("hook: jvio poll installed");
        }
        None => log("hook: jvio poll NOT installed"),
    }
    // push rbp; push rsi; push rdi; push r12; push r13; lea rbp,[rsp-190h]
    let update_error_prologue = [0x40, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x48, 0x8D, 0xAC, 0x24, 0x70, 0xFE, 0xFF, 0xFF];
    match unsafe { inline_hook(base + 0x73E620, &update_error_prologue, update_error as *const () as usize) } {
        Some(trampoline) => {
            REAL_UPDATE_ERROR.store(trampoline, Ordering::Relaxed);
            log("hook: error stacker installed");
        }
        None => log("hook: error stacker NOT installed"),
    }
    // push rbx; sub rsp,20h; mov rcx,[rcx]; mov rbx,rdx; mov dword [rsp+30h],0
    let system_info_prologue = [0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x09, 0x48, 0x8B, 0xDA, 0xC7, 0x44, 0x24, 0x30, 0x00, 0x00, 0x00, 0x00];
    match unsafe { inline_hook(base + 0xC4D170, &system_info_prologue, get_system_info as *const () as usize) } {
        Some(trampoline) => {
            REAL_SYSTEM_INFO.store(trampoline, Ordering::Relaxed);
            log("hook: system info installed");
        }
        None => log("hook: system info NOT installed"),
    }
    // push rbp; push rbx; push rsi; push rdi; push r12; push r13; lea rbp,[rsp-5D8h]
    let allnet_prologue = [0x40, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x48, 0x8D, 0xAC, 0x24, 0x28, 0xFA, 0xFF, 0xFF];
    match unsafe { inline_hook(base + 0x9BED50, &allnet_prologue, allnet_poll as *const () as usize) } {
        Some(trampoline) => {
            REAL_ALLNET_POLL.store(trampoline, Ordering::Relaxed);
            log("hook: allnet task installed");
        }
        None => log("hook: allnet task NOT installed"),
    }
    // mov rax,[rcx]; mov r9,rdx; mov eax,[rax+10h]; cmp eax,2; jl +0Bh
    let sio_prologue = [0x48, 0x8B, 0x01, 0x4C, 0x8B, 0xCA, 0x8B, 0x40, 0x10, 0x83, 0xF8, 0x02, 0x7C, 0x0B];
    for (rva, hook, name) in [(0x9D9700usize, sio_write as *const () as usize, "sio write"), (0x9D96E0, sio_read as *const () as usize, "sio read")] {
        if unsafe { replace_function(base + rva, &sio_prologue, hook) } {
            log(&format!("hook: {name} installed"));
        } else {
            log(&format!("hook: {name} NOT installed"));
        }
    }
    // push rbp,rsi,rdi,r12-r15; lea rbp,[rsp-280h]
    let net_check_prologue = [0x40, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0xFD, 0xFF, 0xFF];
    match unsafe { inline_hook(base + 0xB49950, &net_check_prologue, net_check as *const () as usize) } {
        Some(trampoline) => {
            REAL_NET_CHECK.store(trampoline, Ordering::Relaxed);
            log("hook: network check installed");
        }
        None => log("hook: network check NOT installed"),
    }
    // movzx ecx,cl; xor r11b,r11b; xor r10d,r10d
    let configure_prologue = [0x0F, 0xB6, 0xC9, 0x45, 0x32, 0xDB, 0x45, 0x33, 0xD2];
    if unsafe { replace_function(base + 0x17980, &configure_prologue, jvio_configure as *const () as usize) } {
        log("hook: jvio configure installed");
    } else {
        log("hook: jvio configure NOT installed");
    }
    // mov [rsp+10h],rbx; push rdi; sub rsp,20h; mov rbx,rdx; lea rdx,[rcx+298h]
    let identity_prologue = [0x48, 0x89, 0x5C, 0x24, 0x10, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0xDA, 0x48, 0x8D, 0x91, 0x98, 0x02, 0x00, 0x00];
    match unsafe { inline_hook(base + 0x9E9A0, &identity_prologue, get_identity as *const () as usize) } {
        Some(trampoline) => {
            REAL_GET_IDENTITY.store(trampoline, Ordering::Relaxed);
            log("hook: identity getter installed");
        }
        None => log("hook: identity getter NOT installed (different build?)"),
    }
    // push rbp; push r12; push r13; push r14; push r15; lea rbp,[rsp-12D0h]
    let state_prologue = [0x40, 0x55, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x48, 0x8D, 0xAC, 0x24, 0x30, 0xED, 0xFF, 0xFF];
    match unsafe { inline_hook(base + 0x741500, &state_prologue, state_machine as *const () as usize) } {
        Some(trampoline) => {
            REAL_STATE_MACHINE.store(trampoline, Ordering::Relaxed);
            log("hook: start-up state machine installed");
        }
        None => log("hook: start-up state machine NOT installed (different build?)"),
    }
    if std::env::var_os("REVLINK_GAME_TRACE").is_some() {
        // mov [rsp+18h],r8; mov [rsp+20h],r9; push rbx; push rbp; push rsi; push rdi; push r12
        let log_prologue = [0x4C, 0x89, 0x44, 0x24, 0x18, 0x4C, 0x89, 0x4C, 0x24, 0x20, 0x53, 0x55, 0x56, 0x57, 0x41, 0x54];
        if let Some(trampoline) = unsafe { inline_hook(base + 0x9BD150, &log_prologue, game_log as *const () as usize) } {
            REAL_GAME_LOG.store(trampoline, Ordering::Relaxed);
            log("hook: game debug log installed");
        }
        IMAGE_BASE.store(base, Ordering::Relaxed);
        // mov [rsp+8],rcx; push rbp; push rsi; push rdi; push r12; push r13; push r14; push r15
        let transition_prologue = [0x48, 0x89, 0x4C, 0x24, 0x08, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57];
        if let Some(trampoline) = unsafe { inline_hook(base + 0x2D1980, &transition_prologue, state_transition as *const () as usize) } {
            REAL_TRANSITION.store(trampoline, Ordering::Relaxed);
            log("hook: state transitions traced");
        }
        // push rdi; sub rsp,40h; mov qword ptr [rsp+20h],-2
        let sync_prologue = [0x40, 0x57, 0x48, 0x83, 0xEC, 0x40, 0x48, 0xC7, 0x44, 0x24, 0x20, 0xFE, 0xFF, 0xFF, 0xFF];
        if let Some(trampoline) = unsafe { inline_hook(base + 0x71E3B0, &sync_prologue, set_sync_id as *const () as usize) } {
            REAL_SET_SYNC.store(trampoline, Ordering::Relaxed);
            log("hook: sync ids traced");
        }
        // push rdi; sub rsp,40h; mov qword ptr [rsp+20h],-2
        if let Some(trampoline) = unsafe { inline_hook(base + 0x715AE0, &sync_prologue, peer_sync_id as *const () as usize) } {
            REAL_PEER_SYNC.store(trampoline, Ordering::Relaxed);
            log("hook: peer sync ids traced");
        }
        // mov rax,[rcx+8]; mov [rax+68h],edx
        // (the function is 8 bytes; the int3 padding after it makes room for the jump)
        let matching_prologue = [0x48, 0x8B, 0x41, 0x08, 0x89, 0x50, 0x68, 0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC];
        if let Some(trampoline) = unsafe { inline_hook(base + 0x7705B0, &matching_prologue, set_matching_state as *const () as usize) } {
            REAL_SET_MATCHING.store(trampoline, Ordering::Relaxed);
            log("hook: matching state setter installed");
        }
        // mov rax,rsp; push rdi; push r12; push r13; push r14; push r15; sub rsp,80h
        let phase_prologue = [0x48, 0x8B, 0xC4, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x48, 0x81, 0xEC, 0x80, 0x00, 0x00, 0x00];
        if let Some(trampoline) = unsafe { inline_hook(base + 0x7711C0, &phase_prologue, match_phase as *const () as usize) } {
            REAL_MATCH_PHASE.store(trampoline, Ordering::Relaxed);
            log("hook: matching phase check installed");
        }
    }
    // push rbx; sub rsp,0C0h; mov rbx,[rcx+8]; mov rcx,rbx
    let node_prologue = [0x40, 0x53, 0x48, 0x81, 0xEC, 0xC0, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x59, 0x08, 0x48, 0x8B, 0xCB];
    match unsafe { inline_hook(base + 0x7319F0, &node_prologue, link_node as *const () as usize) } {
        Some(trampoline) => {
            REAL_LINK_NODE.store(trampoline, Ordering::Relaxed);
            log("hook: link node setting installed");
        }
        None => log("hook: link node setting NOT installed (different build?)"),
    }
    // mov [rsp+8],rbx; mov [rsp+10h],rsi; push rdi; sub rsp,20h
    let link_prologue = [0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x74, 0x24, 0x10, 0x57, 0x48, 0x83, 0xEC, 0x20];
    match unsafe { inline_hook(base + 0xB1CD70, &link_prologue, link_open as *const () as usize) } {
        Some(trampoline) => {
            REAL_LINK_OPEN.store(trampoline, Ordering::Relaxed);
            log("hook: cabinet link open installed");
        }
        None => log("hook: cabinet link open NOT installed (different build?)"),
    }
}

unsafe fn patch_loaded_modules() {
    let own = OWN_MODULE.load(Ordering::Relaxed) as *mut c_void;
    let mut modules = [std::ptr::null_mut::<c_void>(); 512];
    let mut needed = 0u32;
    let listed = unsafe { K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size_of_val(&modules) as u32, &mut needed) };
    let count = if listed == 0 { 0 } else { (needed as usize / size_of::<*mut c_void>()).min(modules.len()) };
    if count == 0 {
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as *mut u8;
        if !base.is_null() {
            unsafe { patch_module(base, "main executable") };
        }
    }
    for &module in &modules[..count] {
        if module.is_null() || module == own {
            continue;
        }
        let mut path = [0u16; 1024];
        let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
        let path = String::from_utf16_lossy(&path[..len.min(path.len())]).to_ascii_lowercase();
        let label = path.rsplit('\\').next().unwrap_or(&path).to_owned();
        // System libraries are left alone, except the C/C++ runtimes that
        // open files on the game's behalf.
        let runtime = label.starts_with("msvcr") || label.starts_with("msvcp") || label.starts_with("ucrtbase");
        if path.contains("\\windows\\") && !runtime {
            continue;
        }
        unsafe { patch_module(module.cast(), &label) };
    }
}

/// The game stops on a breakpoint when something it wanted failed (for
/// example a movie it cannot decode) and expects a debugger to be there. On
/// a cabinet nobody is, so this steps over the breakpoint the way a
/// debugger's "continue" would and lets the game carry on.
unsafe extern "system" fn step_over_breakpoints(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    const EXCEPTION_BREAKPOINT: i32 = 0x8000_0003u32 as i32;
    const CONTINUE_EXECUTION: i32 = -1;
    const CONTINUE_SEARCH: i32 = 0;
    let (record, context) = unsafe { ((*info).ExceptionRecord, (*info).ContextRecord) };
    if record.is_null() || context.is_null() || unsafe { (*record).ExceptionCode } != EXCEPTION_BREAKPOINT {
        return CONTINUE_SEARCH;
    }
    let at = unsafe { (*context).Rip } as *const u8;
    if !readable(at.cast_mut(), 1) || unsafe { at.read() } != 0xCC {
        return CONTINUE_SEARCH;
    }
    static SEEN: AtomicUsize = AtomicUsize::new(0);
    if SEEN.fetch_add(1, Ordering::Relaxed) < 20 {
        log(&format!("breakpoint at {:#x} stepped over (the game reported a failure just before)", at as usize));
    }
    unsafe { (*context).Rip += 1 };
    CONTINUE_EXECUTION
}

unsafe fn install(own: *mut c_void) {
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(step_over_breakpoints)) };
    OWN_MODULE.store(own as usize, Ordering::Relaxed);
    log(&format!("wmhook loaded (at {:#x})", own as usize));
    // First the game's own block, then (test aid) the squeeze, which plays
    // the drivers and overlays that take the rest.
    low_memory::reserve();
    low_memory::squeeze();
    unsafe { patch_loaded_modules() };
    unsafe { install_game_patches() };
    unsafe { watch::start() };
    if net_mode("term") {
        let node = std::env::var("REVLINK_TERMINAL_NODE").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
        let board = std::env::var("REVLINK_TERMINAL_BOARD").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
        crate::terminal::start(std::env::var("REVLINK_TERMINAL_SERIAL").unwrap_or_else(|_| "285001500002".into()), node, board);
    }
    start_error_reporter();
    fill_screen::start();
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(crash_logger)) };
    // Libraries arrive while the game starts; look again for a while.
    let _ = std::thread::Builder::new().name("wmhook-scan".into()).spawn(|| {
        for round in 0u32..1200 {
            std::thread::sleep(std::time::Duration::from_millis(if round < 600 { 50 } else { 1000 }));
            unsafe { patch_loaded_modules() };
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
    });
}

/// The swap chain. The game asks for exclusive full screen at its arcade
/// resolution (1360 x 768); where the screen cannot switch to that mode
/// (Wine on Wayland, most monitors) the picture lands unscaled in a corner.
/// Asked for as a window instead, it is stretched to the window, which
/// `fill_screen` makes the size of the screen (as OpenParrot's "Windowed"
/// option does). Rendering at a larger size is `render_size`'s job (only
/// enlarging the swap chain here gave a black screen).
/// `REVLINK_FILL_SCREEN=0` keeps the game's own choice.
mod resolution {
    use super::{AtomicUsize, Ordering, log};
    use std::ffi::c_void;
    pub static REAL: AtomicUsize = AtomicUsize::new(0);

    type Create = unsafe extern "system" fn(*mut c_void, i32, *mut c_void, u32, *const u32, u32, u32, *mut u32, *mut *mut c_void, *mut *mut c_void, *mut u32, *mut *mut c_void) -> i32;

    #[allow(clippy::too_many_arguments)]
    pub unsafe extern "system" fn create(
        adapter: *mut c_void, driver: i32, software: *mut c_void, flags: u32, levels: *const u32, count: u32, sdk: u32,
        desc: *mut u32, swap: *mut *mut c_void, device: *mut *mut c_void, level: *mut u32, context: *mut *mut c_void,
    ) -> i32 {
        if !desc.is_null() {
            // DXGI_SWAP_CHAIN_DESC as 32-bit words: width 0, height 1, windowed 14.
            let d = unsafe { std::slice::from_raw_parts_mut(desc, 17) };
            log(&format!("swap chain: {}x{}, windowed {}", d[0], d[1], d[14]));
            // OutputWindow, the window the picture goes to (bytes 48-55).
            let window = u64::from(d[12]) | u64::from(d[13]) << 32;
            super::fill_screen::WINDOW.store(window as usize, Ordering::Relaxed);
            if super::fill_screen::wanted() && d[14] == 0 {
                d[14] = 1;
                log("swap chain: asked for as a window, to be stretched to the screen");
            }
        }
        let real: Create = unsafe { std::mem::transmute(REAL.load(Ordering::Relaxed)) };
        let result = unsafe { real(adapter, driver, software, flags, levels, count, sdk, desc, swap, device, level, context) };
        if result >= 0 && let Some(size) = crate::render_size::wanted() && !swap.is_null() && !device.is_null() && !context.is_null() {
            unsafe { crate::render_size::screen::install(*swap, *device, *context, size) };
        }
        if result >= 0 && crate::d3d_trace::wanted() && !device.is_null() && !context.is_null() {
            unsafe { crate::d3d_trace::install(*device, *context) };
        }
        result
    }
}

/// The game opens a window of its arcade resolution (1360 x 768), which
/// leaves a border on a larger screen. Its window is made borderless and the
/// size of the screen it is on (or of the virtual desktop it runs in); the
/// picture is stretched to it (see `resolution`). `REVLINK_FILL_SCREEN=0` leaves it alone.
mod fill_screen {
    use super::log;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowRect, HWND_TOP, IsWindowVisible, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, WS_POPUP, WS_VISIBLE,
    };

    /// The window the game renders to, from its swap chain; 0 until made.
    pub static WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    pub fn wanted() -> bool {
        !std::env::var("REVLINK_FILL_SCREEN").is_ok_and(|v| v == "0")
    }

    pub fn start() {
        if !wanted() {
            return;
        }
        let _ = std::thread::Builder::new().name("wmhook-fill".into()).spawn(|| {
            let mut logged = false;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                // Only the game's own render window, once it exists and shows.
                let window = WINDOW.load(std::sync::atomic::Ordering::Relaxed) as HWND;
                if window.is_null() || unsafe { IsWindowVisible(window) } == 0 {
                    continue;
                }
                let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
                let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
                    continue;
                }
                let screen = info.rcMonitor;
                let mut rect: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetWindowRect(window, &mut rect) };
                if (rect.left, rect.top, rect.right, rect.bottom) == (screen.left, screen.top, screen.right, screen.bottom) {
                    continue;
                }
                let (width, height) = (screen.right - screen.left, screen.bottom - screen.top);
                if !logged {
                    logged = true;
                    log(&format!("fill screen: game window {}x{} made {width}x{height}", rect.right - rect.left, rect.bottom - rect.top));
                }
                unsafe {
                    SetWindowLongPtrW(window, GWL_STYLE, (WS_POPUP | WS_VISIBLE) as isize);
                    SetWindowPos(window, HWND_TOP, screen.left, screen.top, width, height, SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_NOACTIVATE);
                }
            }
        });
    }
}

const DLL_PROCESS_ATTACH: u32 = 1;

#[unsafe(no_mangle)]
unsafe extern "system" fn DllMain(module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { install(module) };
    }
    1
}
