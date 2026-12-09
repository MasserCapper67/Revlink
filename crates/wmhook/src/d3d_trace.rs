//! Study aid (`REVLINK_D3D_TRACE=1`): logs the render targets and depth
//! buffers the game creates (size, format, bind flags) and each distinct
//! viewport it sets, to see how its 1360 x 768 picture is put together
//! before trying to render it larger. Hooks two methods in the device and
//! context method tables right after `D3D11CreateDeviceAndSwapChain`.

use crate::hook::log;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `ID3D11Device::CreateTexture2D` and `ID3D11DeviceContext::RSSetViewports`.
const CREATE_TEXTURE_2D: usize = 5;
const RS_SET_VIEWPORTS: usize = 44;
const BIND_RENDER_TARGET: u32 = 0x20;
const BIND_DEPTH_STENCIL: u32 = 0x40;

static REAL_CREATE_TEXTURE: AtomicUsize = AtomicUsize::new(0);
static REAL_SET_VIEWPORTS: AtomicUsize = AtomicUsize::new(0);

pub fn wanted() -> bool {
    std::env::var("REVLINK_D3D_TRACE").is_ok_and(|v| v == "1")
}

/// Points method `index` of `object`'s table at `hook`; returns the old one.
unsafe fn swap_method(object: *mut c_void, index: usize, hook: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    if object.is_null() {
        return None;
    }
    let table = unsafe { *(object as *const *mut usize) };
    let slot = unsafe { table.add(index) };
    let mut old = 0;
    if unsafe { VirtualProtect(slot.cast(), 8, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return None;
    }
    let previous = unsafe { slot.read() };
    if previous != hook {
        unsafe { slot.write(hook) };
    }
    unsafe { VirtualProtect(slot.cast(), 8, old, &mut old) };
    (previous != hook).then_some(previous)
}

/// Installs the two hooks on the game's device and immediate context.
pub unsafe fn install(device: *mut c_void, context: *mut c_void) {
    // Once: the method tables are shared, a second install would chain the
    // hooks into each other.
    static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(real) = unsafe { swap_method(device, CREATE_TEXTURE_2D, create_texture_2d as *const () as usize) } {
        REAL_CREATE_TEXTURE.store(real, Ordering::Relaxed);
    }
    if let Some(real) = unsafe { swap_method(context, RS_SET_VIEWPORTS, set_viewports as *const () as usize) } {
        REAL_SET_VIEWPORTS.store(real, Ordering::Relaxed);
    }
    log("d3d trace: render target and viewport logging on");
}

unsafe extern "system" fn create_texture_2d(device: *mut c_void, desc: *const u32, data: *const c_void, texture: *mut *mut c_void) -> i32 {
    // D3D11_TEXTURE2D_DESC as words: width 0, height 1, mips 2, array 3,
    // format 4, samples 5, quality 6, usage 7, bind flags 8.
    if !desc.is_null() {
        let d = unsafe { std::slice::from_raw_parts(desc, 9) };
        if d[8] & (BIND_RENDER_TARGET | BIND_DEPTH_STENCIL) != 0 {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            if COUNT.fetch_add(1, Ordering::Relaxed) < 200 {
                let kind = if d[8] & BIND_DEPTH_STENCIL != 0 { "depth" } else { "target" };
                log(&format!("d3d trace: {kind} {}x{} format {} samples {} bind {:#x}, from {}", d[0], d[1], d[4], d[5], d[8], crate::hook::game_frames_text()));
            }
        }
    }
    let real: unsafe extern "system" fn(*mut c_void, *const u32, *const c_void, *mut *mut c_void) -> i32 = unsafe { std::mem::transmute(REAL_CREATE_TEXTURE.load(Ordering::Relaxed)) };
    unsafe { real(device, desc, data, texture) }
}

unsafe extern "system" fn set_viewports(context: *mut c_void, count: u32, viewports: *const f32) {
    // D3D11_VIEWPORT: x, y, width, height, min depth, max depth.
    if count > 0 && !viewports.is_null() {
        let v = unsafe { std::slice::from_raw_parts(viewports, 4) };
        let key = (v[0] as i32, v[1] as i32, v[2] as i32, v[3] as i32);
        static SEEN: Mutex<Vec<(i32, i32, i32, i32)>> = Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&key) && seen.len() < 100 {
            seen.push(key);
            log(&format!("d3d trace: viewport at {},{} size {}x{}", key.0, key.1, key.2, key.3));
        }
    }
    let real: unsafe extern "system" fn(*mut c_void, u32, *const f32) = unsafe { std::mem::transmute(REAL_SET_VIEWPORTS.load(Ordering::Relaxed)) };
    unsafe { real(context, count, viewports) }
}
