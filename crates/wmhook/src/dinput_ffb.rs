//! Force feedback on a wheel through DirectInput 8, the API both Windows and
//! Wine (through SDL on Linux) drive force feedback wheels with. Only the few
//! COM calls needed are declared here, by their place in the interfaces'
//! method tables.
//!
//! One effect runs on the steering axis: a constant force (its sign is the
//! direction); centring, weight and vibration are added to it in software
//! (`crate::ffb::torque`). The constant force is given a short duration and
//! restarted with every update, so if updates stop (the game hangs or dies)
//! the wheel goes slack by itself instead of pushing forever.

use std::ffi::c_void;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryA};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, WS_POPUP};

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid(u32, u16, u16, [u8; 8]);

const IID_IDIRECTINPUT8W: Guid = Guid(0xBF798031, 0x483A, 0x4DA2, [0xAA, 0x99, 0x5D, 0x64, 0xED, 0x36, 0x97, 0x00]);
const GUID_CONSTANT_FORCE: Guid = Guid(0x13541C20, 0x8E33, 0x11D0, [0x9A, 0xD0, 0x00, 0xA0, 0xC9, 0xA0, 0x6E, 0x35]);

const DI8DEVCLASS_GAMECTRL: u32 = 4;
const DIEDFL_ATTACHEDONLY: u32 = 0x1;
const DIEDFL_FORCEFEEDBACK: u32 = 0x100;
const DISCL_EXCLUSIVE: u32 = 0x1;
const DISCL_BACKGROUND: u32 = 0x8;
const DISFFC_RESET: u32 = 0x1;
const DISFFC_SETACTUATORSON: u32 = 0x10;
const DIEFF_OBJECTOFFSETS: u32 = 0x2;
const DIEFF_CARTESIAN: u32 = 0x10;
const DIEP_DURATION: u32 = 0x1;
const DIEP_TYPESPECIFICPARAMS: u32 = 0x100;
const DIEP_START: u32 = 0x2000_0000;
const INFINITE: u32 = 0xFFFF_FFFF;
/// How long one constant force update lasts, in microseconds.
const PUSH_LIFETIME_US: u32 = 200_000;

#[repr(C)]
struct DiEffect {
    size: u32,
    flags: u32,
    duration: u32,
    sample_period: u32,
    gain: u32,
    trigger_button: u32,
    trigger_repeat: u32,
    axes_count: u32,
    axes: *mut u32,
    direction: *mut i32,
    envelope: *mut c_void,
    type_size: u32,
    type_params: *mut c_void,
    start_delay: u32,
}

const GUID_XAXIS: Guid = Guid(0xA36D02E0, 0xC9F3, 0x11CF, [0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00]);

/// One object of a data format (`DIOBJECTDATAFORMAT`).
#[repr(C)]
struct ObjectFormat {
    guid: *const Guid,
    offset: u32,
    kind: u32,
    flags: u32,
}

/// `DIDATAFORMAT`: what the device's state reads as. Only the steering axis
/// is asked for: the inputs themselves are read elsewhere.
#[repr(C)]
struct DataFormat {
    size: u32,
    object_size: u32,
    flags: u32,
    data_size: u32,
    count: u32,
    objects: *const ObjectFormat,
}

#[repr(C)]
struct PropDword {
    size: u32,
    header_size: u32,
    object: u32,
    how: u32,
    data: u32,
}

type Com = *mut *const usize;

/// Method `index` of a COM object's table.
unsafe fn method<F: Copy>(object: Com, index: usize) -> F {
    let table = unsafe { *object };
    let entry = unsafe { *table.add(index) };
    unsafe { std::mem::transmute_copy(&entry) }
}

unsafe fn release(object: Com) {
    if !object.is_null() {
        let f: unsafe extern "system" fn(Com) -> u32 = unsafe { method(object, 2) };
        unsafe { f(object) };
    }
}

/// One force feedback wheel, open and acquired.
pub struct Wheel {
    input: Com,
    device: Com,
    constant: Com,
    _window: HWND,
    pub name_ids: (u16, u16),
}

unsafe impl Send for Wheel {}

struct Found {
    want: Option<(u16, u16)>,
    instance: Option<(Guid, u16, u16)>,
}

unsafe extern "system" fn each_device(instance: *const u8, context: *mut c_void) -> i32 {
    let found = unsafe { &mut *(context as *mut Found) };
    let guid: Guid = unsafe { std::ptr::read_unaligned(instance.add(4).cast()) };
    let product: u32 = unsafe { std::ptr::read_unaligned(instance.add(20).cast()) };
    let (vendor, product_id) = (product as u16, (product >> 16) as u16);
    if found.want.is_none_or(|w| w == (vendor, product_id)) {
        found.instance = Some((guid, vendor, product_id));
        return 0; // stop
    }
    1
}

fn check(hr: i32, what: &str) -> Result<(), String> {
    if hr < 0 { Err(format!("{what} failed ({:#x})", hr as u32)) } else { Ok(()) }
}

impl Wheel {
    /// The force feedback wheel with these ids, or the first one found.
    pub fn open(want: Option<(u16, u16)>) -> Result<Wheel, String> {
        unsafe { Self::open_inner(want) }
    }

    unsafe fn open_inner(want: Option<(u16, u16)>) -> Result<Wheel, String> {
        let library = unsafe { LoadLibraryA(c"dinput8.dll".as_ptr().cast()) };
        if library.is_null() {
            return Err("dinput8.dll not found".into());
        }
        let create = unsafe { GetProcAddress(library, c"DirectInput8Create".as_ptr().cast()) }.ok_or("no DirectInput8Create")?;
        let create: unsafe extern "system" fn(*mut c_void, u32, *const Guid, *mut Com, *mut c_void) -> i32 = unsafe { std::mem::transmute(create) };
        let mut input: Com = std::ptr::null_mut();
        check(unsafe { create(GetModuleHandleW(std::ptr::null()), 0x0800, &IID_IDIRECTINPUT8W, &mut input, std::ptr::null_mut()) }, "DirectInput8Create")?;

        let mut found = Found { want, instance: None };
        let enum_devices: unsafe extern "system" fn(Com, u32, unsafe extern "system" fn(*const u8, *mut c_void) -> i32, *mut c_void, u32) -> i32 = unsafe { method(input, 4) };
        let hr = unsafe { enum_devices(input, DI8DEVCLASS_GAMECTRL, each_device, (&mut found as *mut Found).cast(), DIEDFL_ATTACHEDONLY | DIEDFL_FORCEFEEDBACK) };
        if let Err(e) = check(hr, "EnumDevices") {
            unsafe { release(input) };
            return Err(e);
        }
        let Some((guid, vendor, product)) = found.instance else {
            unsafe { release(input) };
            return Err("no force feedback wheel found".into());
        };

        let mut device: Com = std::ptr::null_mut();
        let create_device: unsafe extern "system" fn(Com, *const Guid, *mut Com, *mut c_void) -> i32 = unsafe { method(input, 3) };
        if let Err(e) = check(unsafe { create_device(input, &guid, &mut device, std::ptr::null_mut()) }, "CreateDevice") {
            unsafe { release(input) };
            return Err(e);
        }
        let mut wheel = Wheel {
            input,
            device,
            constant: std::ptr::null_mut(),
            _window: std::ptr::null_mut(),
            name_ids: (vendor, product),
        };
        // Exclusive access, which force feedback needs, wants a top-level
        // window of the process: a hidden one of our own.
        // Made once and kept: opening is retried while no wheel answers.
        static WINDOW: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let window = *WINDOW.get_or_init(|| {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            (unsafe { CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 1, 1, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) }) as usize
        }) as HWND;
        wheel._window = window;
        let set_format: unsafe extern "system" fn(Com, *const c_void) -> i32 = unsafe { method(device, 11) };
        // An axis, any instance (DIDFT_AXIS | DIDFT_ANYINSTANCE), as an absolute value.
        let objects = [ObjectFormat { guid: &GUID_XAXIS, offset: 0, kind: 0x00FF_FF03, flags: 0 }];
        let format = DataFormat { size: std::mem::size_of::<DataFormat>() as u32, object_size: std::mem::size_of::<ObjectFormat>() as u32, flags: 1, data_size: 4, count: 1, objects: objects.as_ptr() };
        check(unsafe { set_format(device, (&format as *const DataFormat).cast()) }, "SetDataFormat")?;
        let set_level: unsafe extern "system" fn(Com, HWND, u32) -> i32 = unsafe { method(device, 13) };
        check(unsafe { set_level(device, window, DISCL_EXCLUSIVE | DISCL_BACKGROUND) }, "SetCooperativeLevel")?;
        // The wheel's own centring spring off: the game's spring replaces it.
        let auto_centre = PropDword { size: 20, header_size: 16, object: 0, how: 0, data: 0 };
        let set_property: unsafe extern "system" fn(Com, usize, *const PropDword) -> i32 = unsafe { method(device, 6) };
        unsafe { set_property(device, 9, &auto_centre) };
        let acquire: unsafe extern "system" fn(Com) -> i32 = unsafe { method(device, 7) };
        check(unsafe { acquire(device) }, "Acquire")?;
        wheel.command(DISFFC_RESET);
        wheel.command(DISFFC_SETACTUATORSON);

        wheel.constant = wheel.create(&GUID_CONSTANT_FORCE, PUSH_LIFETIME_US, &mut [0i32])?;
        Ok(wheel)
    }

    fn command(&self, command: u32) {
        let send: unsafe extern "system" fn(Com, u32) -> i32 = unsafe { method(self.device, 22) };
        unsafe { send(self.device, command) };
    }

    fn create<T>(&self, guid: &Guid, duration: u32, params: &mut [T]) -> Result<Com, String> {
        let mut axes = [0u32]; // the X axis (DIJOFS_X)
        let mut direction = [0i32];
        let effect = DiEffect {
            size: std::mem::size_of::<DiEffect>() as u32,
            flags: DIEFF_CARTESIAN | DIEFF_OBJECTOFFSETS,
            duration,
            sample_period: 0,
            gain: 10000,
            trigger_button: INFINITE,
            trigger_repeat: 0,
            axes_count: 1,
            axes: axes.as_mut_ptr(),
            direction: direction.as_mut_ptr(),
            envelope: std::ptr::null_mut(),
            type_size: std::mem::size_of_val(params) as u32,
            type_params: params.as_mut_ptr().cast(),
            start_delay: 0,
        };
        let mut out: Com = std::ptr::null_mut();
        let create_effect: unsafe extern "system" fn(Com, *const Guid, *const DiEffect, *mut Com, *mut c_void) -> i32 = unsafe { method(self.device, 18) };
        check(unsafe { create_effect(self.device, guid, &effect, &mut out, std::ptr::null_mut()) }, "CreateEffect")?;
        Ok(out)
    }

    fn update<T>(effect: Com, flags: u32, params: &mut [T]) {
        if effect.is_null() {
            return;
        }
        let mut axes = [0u32];
        let mut direction = [0i32];
        let e = DiEffect {
            size: std::mem::size_of::<DiEffect>() as u32,
            flags: DIEFF_CARTESIAN | DIEFF_OBJECTOFFSETS,
            duration: PUSH_LIFETIME_US,
            sample_period: 0,
            gain: 10000,
            trigger_button: INFINITE,
            trigger_repeat: 0,
            axes_count: 1,
            axes: axes.as_mut_ptr(),
            direction: direction.as_mut_ptr(),
            envelope: std::ptr::null_mut(),
            type_size: std::mem::size_of_val(params) as u32,
            type_params: params.as_mut_ptr().cast(),
            start_delay: 0,
        };
        let set: unsafe extern "system" fn(Com, *const DiEffect, u32) -> i32 = unsafe { method(effect, 6) };
        unsafe { set(effect, &e, flags) };
    }

    /// The one force on the wheel: -1 (full left) to 1 (full right).
    ///
    /// Only a constant force is used: spring and damper effects did nothing
    /// (or pulled one way only) through Wine, so centring, weight and
    /// vibration are worked out from the wheel's position instead (see
    /// `crate::ffb::torque`).
    pub fn set(&mut self, force: f32) {
        let scale = |v: f32| (v.clamp(-1.0, 1.0) * 10000.0) as i32;
        // On the wheels tried a positive force pushes left, so the sign is turned.
        Self::update(self.constant, DIEP_TYPESPECIFICPARAMS | DIEP_DURATION | DIEP_START, &mut [-scale(force)]);
        // Keep the hidden window's queue empty.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe { DispatchMessageW(&msg) };
        }
    }
}

impl Wheel {
    /// Where the wheel is: -1 (full left) to 1 (full right).
    pub fn position(&mut self) -> Option<f32> {
        let poll: unsafe extern "system" fn(Com) -> i32 = unsafe { method(self.device, 25) };
        unsafe { poll(self.device) };
        let mut x = 0i32;
        let get_state: unsafe extern "system" fn(Com, u32, *mut c_void) -> i32 = unsafe { method(self.device, 9) };
        if unsafe { get_state(self.device, 4, (&mut x as *mut i32).cast()) } < 0 {
            // Lost the device (for example to another program): take it back.
            let acquire: unsafe extern "system" fn(Com) -> i32 = unsafe { method(self.device, 7) };
            unsafe { acquire(self.device) };
            return None;
        }
        Some(((x as f32 - 32767.5) / 32767.5).clamp(-1.0, 1.0))
    }
}

impl Drop for Wheel {
    fn drop(&mut self) {
        if !self.device.is_null() {
            self.command(DISFFC_RESET);
        }
        unsafe {
            release(self.constant);
            if !self.device.is_null() {
                let unacquire: unsafe extern "system" fn(Com) -> i32 = method(self.device, 8);
                unacquire(self.device);
            }
            release(self.device);
            release(self.input);
        }
    }
}
