//! A stand-in for the cabinet's ALL.Net authentication service.
//!
//! The game does not talk to the network provider's servers itself: it asks
//! COM for an out-of-process service (`AMAuthd.exe`, class
//! `4603BB03-058D-43D9-B96F-639BE908C1ED`, interface
//! `045A5150-D2B3-4590-A38B-C1158678E1AC`) and reads the answers out of
//! plain structures. Nothing of the real service is available (its servers
//! are gone), so this module answers the way an authorised, online cabinet
//! would, with a game server of the user's choosing.
//!
//! Every field here was found from how the game reads the structures
//! (`sys::am::Auth::Impl`, RVAs 0x9EA20 / 0x9EAD0 / 0x9FA60 / 0x9ED30 /
//! 0xA1060); the semantics of the names are inferred, and the log shows
//! which methods the game really uses.

/// Size of the state structure the game asks for (method +0x48).
pub const STATE_SIZE: usize = 0xC8;
/// Size of the network information structure (method +0x50).
pub const NETWORK_SIZE: usize = 0xB8;
/// Size of the buffer behind method +0x90: the authorisation answer.
pub const ANSWER_SIZE: usize = 0xEE0;

fn put_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_text(buffer: &mut [u8], offset: usize, text: &str) {
    let bytes = text.as_bytes();
    buffer[offset..offset + bytes.len()].copy_from_slice(bytes);
    buffer[offset + bytes.len()] = 0;
}

/// The service's overall state, as the game keeps it at `Impl + 0x1B0`.
pub fn fill_state(buffer: &mut [u8]) {
    buffer.fill(0);
    put_u32(buffer, 0x00, 0xF); // network side ready
    put_u32(buffer, 0x0C, 1); // its revision
    put_u32(buffer, 0x18, 0xF); // authorisation side ready
    put_u32(buffer, 0x1C, 0); // no daemon error
    put_u32(buffer, 0x20, 2); // authorisation progress: 0-1 working, 2 done, more failed
    put_u32(buffer, 0x24, 1); // its revision
    put_u32(buffer, 0xB8, 3); // overall: authorised
}

/// Link information (`Impl + 0x278`): the cabinet's address and gateway.
pub fn fill_network(buffer: &mut [u8], address: &str, gateway: &str) {
    buffer.fill(0);
    put_u32(buffer, 0x94, 1); // link status: good
    put_text(buffer, 0x30, address);
    put_text(buffer, 0x40, gateway);
}

/// What the authorisation answered (`Impl + 0xBD2`): the game server and
/// the identity of the "shop" the cabinet belongs to.
pub struct Answer<'a> {
    pub game_server: &'a str,
    pub host: &'a str,
    pub place_id: &'a str,
    pub shop_name: &'a str,
    pub region: &'a str,
}

pub fn fill_answer(buffer: &mut [u8], answer: &Answer) {
    buffer.fill(0);
    put_text(buffer, 0x200, answer.game_server);
    put_text(buffer, 0x300, answer.game_server);
    put_text(buffer, 0x400, answer.host);
    put_text(buffer, 0x500, answer.place_id);
    put_text(buffer, 0x510, answer.shop_name);
    put_text(buffer, 0xBA0, answer.region);
    put_text(buffer, 0xBE0, answer.region);
    put_text(buffer, 0xC00, answer.shop_name);
    put_text(buffer, 0xC20, answer.shop_name);
    put_text(buffer, 0xC40, answer.shop_name);
    put_text(buffer, 0xC60, answer.shop_name);
    put_text(buffer, 0xE80, "1"); // read as a hexadecimal number
}

/// Whether `path` is the game's own certificate-authority file for its
/// game server (`.../network/certs/<version>-ca-cert.pem`).
pub fn is_game_ca(path: &str) -> bool {
    let lower = path.to_ascii_lowercase().replace('\\', "/");
    lower.ends_with("-ca-cert.pem") && lower.contains("network/certs/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_ca_file_is_recognised() {
        assert!(is_game_ca(r"D:\game\data_jp\network\certs\v388-ca-cert.pem"));
        assert!(is_game_ca("data_jp/network/certs/V388-CA-CERT.PEM"));
        assert!(!is_game_ca(r"data_jp\network\certs\terminal-cert_v388.pem"));
        assert!(!is_game_ca("somewhere/else/v388-ca-cert.pem"));
    }

    #[test]
    fn state_says_authorised() {
        let mut state = [0xFFu8; STATE_SIZE];
        fill_state(&mut state);
        assert_eq!(u32::from_le_bytes(state[0xB8..0xBC].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(state[0x1C..0x20].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(state[0x20..0x24].try_into().unwrap()), 2);
    }

    #[test]
    fn network_reports_addresses() {
        let mut network = [0u8; NETWORK_SIZE];
        fill_network(&mut network, "192.168.92.20", "192.168.92.254");
        assert_eq!(&network[0x30..0x30 + 13], b"192.168.92.20");
        assert_eq!(network[0x30 + 13], 0);
        assert_eq!(&network[0x40..0x40 + 14], b"192.168.92.254");
    }

    #[test]
    fn answer_carries_the_game_server() {
        let mut buffer = vec![0u8; ANSWER_SIZE];
        fill_answer(&mut buffer, &Answer { game_server: "http://127.0.0.1:9002/", host: "127.0.0.1", place_id: "JPN0001", shop_name: "revlink", region: "01" });
        assert_eq!(&buffer[0x200..0x200 + 22], b"http://127.0.0.1:9002/");
        assert_eq!(&buffer[0x300..0x300 + 22], b"http://127.0.0.1:9002/");
    }
}

/// The COM side: a fake object whose methods fill the structures above.
#[cfg(windows)]
pub mod com {
    use super::*;
    use crate::hook::log;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};

    const CLSID: [u8; 16] = guid(0x4603BB03, 0x058D, 0x43D9, [0xB9, 0x6F, 0x63, 0x9B, 0xE9, 0x08, 0xC1, 0xED]);
    const IID: [u8; 16] = guid(0x045A5150, 0xD2B3, 0x4590, [0xA3, 0x8B, 0xC1, 0x15, 0x86, 0x78, 0xE1, 0xAC]);

    const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
        let a = d1.to_le_bytes();
        let b = d2.to_le_bytes();
        let c = d3.to_le_bytes();
        [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]]
    }

    /// The method table (a plain array of function pointers).
    #[repr(transparent)]
    struct Methods([*const (); 32]);
    unsafe impl Sync for Methods {}

    /// An object is a pointer to its method table.
    #[repr(C)]
    struct Object {
        methods: *const *const (),
        references: AtomicU32,
    }
    unsafe impl Sync for Object {}

    static OBJECT: Object = Object { methods: METHODS.0.as_ptr(), references: AtomicU32::new(1) };

    unsafe extern "system" fn query_interface(this: *mut Object, _iid: *const [u8; 16], out: *mut *mut Object) -> i32 {
        unsafe { out.write(this) };
        0
    }
    unsafe extern "system" fn add_ref(this: *mut Object) -> u32 {
        unsafe { (*this).references.fetch_add(1, Ordering::Relaxed) + 1 }
    }
    unsafe extern "system" fn release(this: *mut Object) -> u32 {
        // The one object lives for the whole process.
        unsafe { (*this).references.fetch_sub(1, Ordering::Relaxed).max(2) - 1 }
    }

    fn address() -> &'static str {
        "192.168.92.20"
    }

    /// Slot +0x48: the state structure.
    unsafe extern "system" fn get_state(_this: *mut Object, out: *mut u8) -> i32 {
        fill_state(unsafe { std::slice::from_raw_parts_mut(out, STATE_SIZE) });
        0
    }
    /// Slot +0x50: link information.
    unsafe extern "system" fn get_network(_this: *mut Object, out: *mut u8) -> i32 {
        fill_network(unsafe { std::slice::from_raw_parts_mut(out, NETWORK_SIZE) }, address(), "192.168.92.254");
        0
    }
    /// Slot +0x58: the service's clock.
    unsafe extern "system" fn get_time(_this: *mut Object, out: *mut u8) -> i32 {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        unsafe { GetLocalTime(out.cast()) };
        0
    }
    /// Slot +0x90: the authorisation answer.
    unsafe extern "system" fn get_answer(_this: *mut Object, out: *mut u8) -> i32 {
        let server = std::env::var("REVLINK_GAME_SERVER").unwrap_or_else(|_| "http://127.0.0.1:9002/".into());
        let buffer = unsafe { std::slice::from_raw_parts_mut(out, ANSWER_SIZE) };
        fill_answer(buffer, &Answer { game_server: &server, host: "127.0.0.1", place_id: "JPN0001", shop_name: "revlink", region: "01" });
        log("auth service: answer given");
        0
    }

    macro_rules! logged_slot {
        ($name:ident, $slot:expr) => {
            unsafe extern "system" fn $name(_this: *mut Object, a: usize, b: usize, c: usize) -> i32 {
                log(&format!("auth service: method +{:#x} called ({a:#x}, {b:#x}, {c:#x}) -> 0", $slot * 8));
                0
            }
        };
    }
    logged_slot!(slot_3, 3);
    logged_slot!(slot_4, 4);
    logged_slot!(slot_5, 5);
    logged_slot!(slot_6, 6);
    logged_slot!(slot_7, 7);
    logged_slot!(slot_8, 8);
    logged_slot!(slot_12, 12);
    logged_slot!(slot_13, 13);
    logged_slot!(slot_14, 14);
    logged_slot!(slot_15, 15);
    logged_slot!(slot_16, 16);
    logged_slot!(slot_17, 17);
    logged_slot!(slot_19, 19);
    logged_slot!(slot_20, 20);
    logged_slot!(slot_21, 21);
    logged_slot!(slot_22, 22);
    logged_slot!(slot_23, 23);
    logged_slot!(slot_24, 24);
    logged_slot!(slot_25, 25);
    logged_slot!(slot_26, 26);
    logged_slot!(slot_27, 27);
    logged_slot!(slot_28, 28);
    logged_slot!(slot_29, 29);
    logged_slot!(slot_30, 30);
    logged_slot!(slot_31, 31);

    static METHODS: Methods = Methods([
        query_interface as *const (),
        add_ref as *const (),
        release as *const (),
        slot_3 as *const (),
        slot_4 as *const (),
        slot_5 as *const (),
        slot_6 as *const (),
        slot_7 as *const (),
        slot_8 as *const (),
        get_state as *const (),
        get_network as *const (),
        get_time as *const (),
        slot_12 as *const (),
        slot_13 as *const (),
        slot_14 as *const (),
        slot_15 as *const (),
        slot_16 as *const (),
        slot_17 as *const (),
        get_answer as *const (),
        slot_19 as *const (),
        slot_20 as *const (),
        slot_21 as *const (),
        slot_22 as *const (),
        slot_23 as *const (),
        slot_24 as *const (),
        slot_25 as *const (),
        slot_26 as *const (),
        slot_27 as *const (),
        slot_28 as *const (),
        slot_29 as *const (),
        slot_30 as *const (),
        slot_31 as *const (),
    ]);

    type RealCoCreateInstance = unsafe extern "system" fn(*const [u8; 16], *mut c_void, u32, *const [u8; 16], *mut *mut c_void) -> i32;
    static REAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// `CoCreateInstance`: hands out the stand-in for the authentication
    /// service; anything else goes to the real function.
    pub unsafe extern "system" fn co_create_instance(clsid: *const [u8; 16], outer: *mut c_void, context: u32, iid: *const [u8; 16], out: *mut *mut c_void) -> i32 {
        if !clsid.is_null() && unsafe { clsid.read() } == CLSID {
            let wanted = if iid.is_null() { [0; 16] } else { unsafe { iid.read() } };
            log(&format!("auth service requested (interface match: {})", wanted == IID));
            unsafe { out.write(std::ptr::addr_of!(OBJECT) as *mut c_void) };
            return 0;
        }
        let mut real = REAL.load(Ordering::Relaxed);
        if real == 0 {
            use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
            let library = unsafe { LoadLibraryA(b"ole32.dll\0".as_ptr()) };
            real = unsafe { GetProcAddress(library, b"CoCreateInstance\0".as_ptr()) }.map_or(0, |f| f as usize);
            REAL.store(real, Ordering::Relaxed);
        }
        let real: RealCoCreateInstance = unsafe { std::mem::transmute(real) };
        unsafe { real(clsid, outer, context, iid, out) }
    }
}
