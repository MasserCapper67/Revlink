//! Rendering at a higher resolution than the cabinet's 1360 x 768
//! (experiment, `REVLINK_RENDER_SIZE=<width>x<height>`).
//!
//! The game's framework start-up (`0x1409E0560`) receives a settings struct
//! whose width (+8) and height (+0xC) choose the display mode
//! (`0x140A29F30`), the swap chain (`0x140CA11E0`) and, through them, the
//! main render targets and depth buffer. Changing the numbers there, before
//! anything is created, makes the whole picture larger (only enlarging the
//! swap chain gave a black screen).

use crate::hook::log;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

/// RVA of the framework start-up.
pub const RVA: usize = 0x9E0560;
/// mov [rsp+10h],rbx; push rdi; sub rsp,30h; mov rax,[rdx]; mov rbx,rdx
pub const PROLOGUE: [u8; 16] = [0x48, 0x89, 0x5C, 0x24, 0x10, 0x57, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8B, 0x02, 0x48, 0x8B, 0xDA];

pub static REAL: AtomicUsize = AtomicUsize::new(0);

/// `WxH` from the environment, within sane bounds.
pub fn wanted() -> Option<(u32, u32)> {
    let text = std::env::var("REVLINK_RENDER_SIZE").ok()?;
    let (w, h) = text.split_once('x')?;
    let (w, h): (u32, u32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    ((640..=7680).contains(&w) && (360..=4320).contains(&h)).then_some((w, h))
}

pub unsafe extern "system" fn startup(this: *mut c_void, settings: *mut u32) -> usize {
    if let Some((w, h)) = wanted()
        && !settings.is_null()
    {
        // Words 2 and 3: width and height.
        let (old_w, old_h) = unsafe { (settings.add(2).read(), settings.add(3).read()) };
        unsafe {
            settings.add(2).write(w);
            settings.add(3).write(h);
        }
        log(&format!("render size: {old_w}x{old_h} made {w}x{h}"));
    }
    let real: unsafe extern "system" fn(*mut c_void, *mut u32) -> usize = unsafe { std::mem::transmute(REAL.load(Ordering::Relaxed)) };
    unsafe { real(this, settings) }
}

/// The final picture: everything drawn into the swap chain's own buffer
/// (the 3D image copied in, the 2D layer of text and menus) is laid out in
/// the cabinet's 1360 x 768 pixels. Its viewports are scaled by the
/// render size / 1360 x 768, so that layout fills the larger picture; the
/// off-screen passes (already sized from the render size) are left alone.
pub mod screen {
    use super::{AtomicUsize, Ordering, c_void, log};
    use std::sync::atomic::AtomicBool;

    /// `ID3D11Device::CreateRenderTargetView`, `ID3D11DeviceContext::
    /// OMSetRenderTargets` and `RSSetViewports`, `IDXGISwapChain::GetBuffer`.
    const CREATE_RTV: usize = 9;
    const OM_SET_RENDER_TARGETS: usize = 33;
    const OM_SET_TARGETS_AND_UAVS: usize = 34;
    const RS_SET_VIEWPORTS: usize = 44;
    const CLEAR_STATE: usize = 110;
    /// `D3D11_KEEP_RENDER_TARGETS_AND_DEPTH_STENCIL`: the targets stay as they are.
    const KEEP_TARGETS: u32 = 0xFFFF_FFFF;
    const GET_BUFFER: usize = 9;
    /// IID_ID3D11Texture2D.
    const IID_TEXTURE_2D: [u8; 16] = [0xf2, 0xaa, 0x15, 0x6f, 0x08, 0xd2, 0x89, 0x4e, 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c];

    static BACK_BUFFER: AtomicUsize = AtomicUsize::new(0);
    static BACK_VIEW: AtomicUsize = AtomicUsize::new(0);
    static ON_SCREEN: AtomicBool = AtomicBool::new(false);
    static SCALE_X: AtomicUsize = AtomicUsize::new(0);
    static SCALE_Y: AtomicUsize = AtomicUsize::new(0);
    static REAL_CREATE_RTV: AtomicUsize = AtomicUsize::new(0);
    static REAL_SET_TARGETS: AtomicUsize = AtomicUsize::new(0);
    static REAL_SET_VIEWPORTS: AtomicUsize = AtomicUsize::new(0);
    static REAL_SET_TARGETS_UAVS: AtomicUsize = AtomicUsize::new(0);
    static REAL_CLEAR_STATE: AtomicUsize = AtomicUsize::new(0);
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    /// The viewports the game set last, as it gave them: re-applied (scaled
    /// or not) when the target changes, whichever the game set first.
    static LAST_VIEWPORTS: std::sync::Mutex<Vec<f32>> = std::sync::Mutex::new(Vec::new());

    unsafe fn method(object: *mut c_void, index: usize) -> usize {
        unsafe { *(*(object as *const *const usize)).add(index) }
    }

    unsafe fn swap(object: *mut c_void, index: usize, hook: usize, real: &AtomicUsize) {
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
        let slot = unsafe { (*(object as *const *mut usize)).add(index) };
        let mut old = 0;
        if unsafe { VirtualProtect(slot.cast(), 8, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
            return;
        }
        let previous = unsafe { slot.read() };
        if previous != hook {
            real.store(previous, Ordering::Relaxed);
            unsafe { slot.write(hook) };
        }
        unsafe { VirtualProtect(slot.cast(), 8, old, &mut old) };
    }

    /// Right after the device and swap chain exist.
    pub unsafe fn install(swap_chain: *mut c_void, device: *mut c_void, context: *mut c_void, size: (u32, u32)) {
        if swap_chain.is_null() || device.is_null() || context.is_null() || INSTALLED.swap(true, Ordering::Relaxed) {
            return;
        }
        SCALE_X.store((size.0 as f32 / 1360.0).to_bits() as usize, Ordering::Relaxed);
        SCALE_Y.store((size.1 as f32 / 768.0).to_bits() as usize, Ordering::Relaxed);
        // The swap chain's buffer, only to recognise views made of it.
        let get_buffer: unsafe extern "system" fn(*mut c_void, u32, *const [u8; 16], *mut *mut c_void) -> i32 = unsafe { std::mem::transmute(method(swap_chain, GET_BUFFER)) };
        let mut buffer: *mut c_void = std::ptr::null_mut();
        if unsafe { get_buffer(swap_chain, 0, &IID_TEXTURE_2D, &mut buffer) } < 0 || buffer.is_null() {
            log("render size: could not get the swap chain's buffer");
            return;
        }
        BACK_BUFFER.store(buffer as usize, Ordering::Relaxed);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { std::mem::transmute(method(buffer, 2)) };
        unsafe { release(buffer) };
        unsafe {
            swap(device, CREATE_RTV, create_rtv as *const () as usize, &REAL_CREATE_RTV);
            swap(context, OM_SET_RENDER_TARGETS, set_targets as *const () as usize, &REAL_SET_TARGETS);
            swap(context, RS_SET_VIEWPORTS, set_viewports as *const () as usize, &REAL_SET_VIEWPORTS);
            swap(context, OM_SET_TARGETS_AND_UAVS, set_targets_and_uavs as *const () as usize, &REAL_SET_TARGETS_UAVS);
            swap(context, CLEAR_STATE, clear_state as *const () as usize, &REAL_CLEAR_STATE);
        }
        log(&format!("render size: on-screen drawing scaled to {}x{}", size.0, size.1));
    }

    unsafe extern "system" fn create_rtv(device: *mut c_void, resource: *mut c_void, desc: *const c_void, view: *mut *mut c_void) -> i32 {
        let real: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> i32 = unsafe { std::mem::transmute(REAL_CREATE_RTV.load(Ordering::Relaxed)) };
        let result = unsafe { real(device, resource, desc, view) };
        if result >= 0 && resource as usize == BACK_BUFFER.load(Ordering::Relaxed) && !view.is_null() {
            BACK_VIEW.store(unsafe { *view } as usize, Ordering::Relaxed);
        }
        result
    }

    fn is_screen(count: u32, views: *const *mut c_void) -> bool {
        let back = BACK_VIEW.load(Ordering::Relaxed);
        back != 0 && count > 0 && !views.is_null() && unsafe { *views } as usize == back
    }

    /// After the target changed: when it switched between the screen and
    /// something else, the last viewport is set again, scaled or as given.
    unsafe fn retarget(context: *mut c_void, on_screen: bool) {
        if ON_SCREEN.swap(on_screen, Ordering::Relaxed) == on_screen {
            return;
        }
        let last = LAST_VIEWPORTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !last.is_empty() {
            unsafe { apply(context, &last) };
        }
    }

    unsafe extern "system" fn set_targets(context: *mut c_void, count: u32, views: *const *mut c_void, depth: *mut c_void) {
        let real: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) = unsafe { std::mem::transmute(REAL_SET_TARGETS.load(Ordering::Relaxed)) };
        unsafe { real(context, count, views, depth) };
        unsafe { retarget(context, is_screen(count, views)) };
    }

    unsafe extern "system" fn set_targets_and_uavs(context: *mut c_void, count: u32, views: *const *mut c_void, depth: *mut c_void, slot: u32, uavs: u32, uav_list: *const *mut c_void, counts: *const u32) {
        let real: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void, u32, u32, *const *mut c_void, *const u32) = unsafe { std::mem::transmute(REAL_SET_TARGETS_UAVS.load(Ordering::Relaxed)) };
        unsafe { real(context, count, views, depth, slot, uavs, uav_list, counts) };
        if count != KEEP_TARGETS {
            unsafe { retarget(context, is_screen(count, views)) };
        }
    }

    unsafe extern "system" fn clear_state(context: *mut c_void) {
        let real: unsafe extern "system" fn(*mut c_void) = unsafe { std::mem::transmute(REAL_CLEAR_STATE.load(Ordering::Relaxed)) };
        unsafe { real(context) };
        // No targets and no viewports any more.
        ON_SCREEN.store(false, Ordering::Relaxed);
        LAST_VIEWPORTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Sets `viewports` (as the game gave them), scaled while on screen.
    unsafe fn apply(context: *mut c_void, viewports: &[f32]) {
        let real: unsafe extern "system" fn(*mut c_void, u32, *const f32) = unsafe { std::mem::transmute(REAL_SET_VIEWPORTS.load(Ordering::Relaxed)) };
        let count = (viewports.len() / 6) as u32;
        if !ON_SCREEN.load(Ordering::Relaxed) {
            return unsafe { real(context, count, viewports.as_ptr()) };
        }
        let (sx, sy) = (f32::from_bits(SCALE_X.load(Ordering::Relaxed) as u32), f32::from_bits(SCALE_Y.load(Ordering::Relaxed) as u32));
        // D3D11_VIEWPORT: x, y, width, height, min depth, max depth.
        let mut scaled = viewports.to_vec();
        for v in scaled.chunks_mut(6) {
            v[0] *= sx;
            v[1] *= sy;
            v[2] *= sx;
            v[3] *= sy;
        }
        unsafe { real(context, count, scaled.as_ptr()) }
    }

    unsafe extern "system" fn set_viewports(context: *mut c_void, count: u32, viewports: *const f32) {
        if viewports.is_null() || count == 0 || count > 16 {
            let real: unsafe extern "system" fn(*mut c_void, u32, *const f32) = unsafe { std::mem::transmute(REAL_SET_VIEWPORTS.load(Ordering::Relaxed)) };
            return unsafe { real(context, count, viewports) };
        }
        let given = unsafe { std::slice::from_raw_parts(viewports, count as usize * 6) }.to_vec();
        *LAST_VIEWPORTS.lock().unwrap_or_else(|e| e.into_inner()) = given.clone();
        unsafe { apply(context, &given) }
    }
}
