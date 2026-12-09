//! Windows side: patches the main executable's import table.

use crate::{parse_port_map, pe, remap};
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, FreeLibrary};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualProtect};
use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateRemoteThread, GetCurrentProcess, GetExitCodeThread, INFINITE, PROCESS_INFORMATION,
    ResumeThread, WaitForSingleObject,
};

static PORTS: OnceLock<Vec<(u16, u16)>> = OnceLock::new();
/// The address the game believes its network services live at. The game
/// refuses loopback there, so it is given a placeholder and connections to
/// the placeholder are steered to 127.0.0.1 here.
static SERVICE_IP: OnceLock<[u8; 4]> = OnceLock::new();
static REAL_WINHTTP_CONNECT: AtomicUsize = AtomicUsize::new(0);
static REAL_CONNECT: AtomicUsize = AtomicUsize::new(0);
static REAL_WSA_CONNECT: AtomicUsize = AtomicUsize::new(0);
static REAL_ADJUST_TOKEN_PRIVILEGES: AtomicUsize = AtomicUsize::new(0);
static REAL_BIND: AtomicUsize = AtomicUsize::new(0);
static REAL_SENDTO: AtomicUsize = AtomicUsize::new(0);
static REAL_RECVFROM: AtomicUsize = AtomicUsize::new(0);
static REAL_SEND: AtomicUsize = AtomicUsize::new(0);
static REAL_RECV: AtomicUsize = AtomicUsize::new(0);
static REAL_GETADDRINFO: AtomicUsize = AtomicUsize::new(0);
static REAL_GETADDRINFOW: AtomicUsize = AtomicUsize::new(0);

/// Appends to the file named by `REVLINK_HOOK_LOG`, if set. Console
/// output from inside the game is not reliably visible, a file is.
fn log(message: &str) {
    let Some(path) = std::env::var_os("REVLINK_HOOK_LOG") else { return };
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{}] {message}", std::process::id());
    }
}

/// Study aid: with `REVLINK_CAPTURE_LOG` set, every datagram this process
/// sends or receives (other than the echo test) is written there whole, as
/// `[pid] dir ip:port len hex`, so the store-server protocol can be read
/// from real traffic. Capped so a long session cannot fill the disk.
fn capture(direction: &str, addr: &[u8], data: *const u8, len: i32) {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let Some(path) = std::env::var_os("REVLINK_CAPTURE_LOG") else { return };
    if addr.len() < 8 || len <= 0 || data.is_null() || u16::from_le_bytes([addr[0], addr[1]]) != 2 {
        return;
    }
    let port = u16::from_be_bytes([addr[2], addr[3]]);
    if matches!(port, 10001 | 10003) || COUNT.fetch_add(1, Ordering::Relaxed) >= 3000 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) };
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() % 86_400_000).unwrap_or(0);
        let _ = writeln!(file, "[{}] {ms} {direction} {}.{}.{}.{}:{port} len {len} {hex}", std::process::id(), addr[4], addr[5], addr[6], addr[7]);
    }
}

fn ports() -> &'static [(u16, u16)] {
    PORTS.get().map_or(&[], Vec::as_slice)
}

type WinHttpConnectFn = unsafe extern "system" fn(*mut c_void, *const u16, u16, u32) -> *mut c_void;
type ConnectFn = unsafe extern "system" fn(usize, *const u8, i32) -> i32;
type WsaConnectFn =
    unsafe extern "system" fn(usize, *const u8, i32, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> i32;

/// Reads a NUL-terminated UTF-16 string of sane length.
unsafe fn wide_to_string(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let len = (0..512).find(|i| unsafe { *text.add(*i) } == 0).unwrap_or(0);
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) })
}

unsafe extern "system" fn winhttp_connect(
    session: *mut c_void,
    server: *const u16,
    port: u16,
    reserved: u32,
) -> *mut c_void {
    let real: WinHttpConnectFn = unsafe { std::mem::transmute(REAL_WINHTTP_CONNECT.load(Ordering::Relaxed)) };
    let host = unsafe { wide_to_string(server) };
    let to_service = SERVICE_IP.get().is_some_and(|ip| host.parse() == Ok(std::net::Ipv4Addr::from(*ip)));
    let target = remap(ports(), port);
    log(&format!("WinHttpConnect {host}:{port} -> {}:{target}", if to_service { "127.0.0.1" } else { &host }));
    if to_service {
        let loopback: Vec<u16> = "127.0.0.1".encode_utf16().chain(Some(0)).collect();
        return unsafe { real(session, loopback.as_ptr(), target, reserved) };
    }
    unsafe { real(session, server, target, reserved) }
}

/// Returns a copy of an IPv4 loopback `sockaddr_in` with its port remapped,
/// or `None` when the address should be passed through untouched.
unsafe fn rewritten(name: *const u8, len: i32) -> Option<[u8; 16]> {
    unsafe { rewritten_quiet(name, len, true) }
}

/// `verbose` controls the "not redirected" line, which is only useful for
/// connections, not for every datagram.
unsafe fn rewritten_quiet(name: *const u8, len: i32, verbose: bool) -> Option<[u8; 16]> {
    if name.is_null() || len < 16 {
        return None;
    }
    let mut addr = [0u8; 16];
    unsafe { std::ptr::copy_nonoverlapping(name, addr.as_mut_ptr(), 16) };
    let family = u16::from_le_bytes([addr[0], addr[1]]);
    let port = u16::from_be_bytes([addr[2], addr[3]]);
    // Only AF_INET to loopback or to the service placeholder: LAN traffic
    // between cabinets is not ours to redirect here.
    let to_service = SERVICE_IP.get().is_some_and(|ip| addr[4..8] == *ip);
    if family != 2 || !(addr[4] == 127 || to_service) {
        return None;
    }
    let target = remap(ports(), port);
    if target == port && !to_service {
        // Not redirected, but worth a line: a refused loopback connection
        // usually means the game wants a service nothing provides yet.
        if verbose {
            log(&format!("connect {}.{}.{}.{}:{port} (not redirected)", addr[4], addr[5], addr[6], addr[7]));
        }
        return None;
    }
    if verbose {
        log(&format!("connect {}.{}.{}.{}:{port} -> 127.0.0.1:{target}", addr[4], addr[5], addr[6], addr[7]));
    }
    addr[2..4].copy_from_slice(&target.to_be_bytes());
    addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
    Some(addr)
}

unsafe extern "system" fn connect(socket: usize, name: *const u8, len: i32) -> i32 {
    let real: ConnectFn = unsafe { std::mem::transmute(REAL_CONNECT.load(Ordering::Relaxed)) };
    match unsafe { rewritten(name, len) } {
        Some(addr) => unsafe { real(socket, addr.as_ptr(), 16) },
        None => {
            let result = unsafe { real(socket, name, len) };
            unsafe { note_server_box_connect(name, len, result) };
            result
        }
    }
}

/// Diagnostics: how the game's first connections to the store server's
/// port (51783) end, since the "not redirected" line alone does not say.
/// A non-blocking connect normally reports "would block" first.
unsafe fn note_server_box_connect(name: *const u8, len: i32, result: i32) {
    static NOTED: AtomicUsize = AtomicUsize::new(0);
    if name.is_null() || len < 16 || !diagnostics_on() {
        return;
    }
    let mut addr = [0u8; 8];
    unsafe { std::ptr::copy_nonoverlapping(name, addr.as_mut_ptr(), 8) };
    if u16::from_le_bytes([addr[0], addr[1]]) != 2 || u16::from_be_bytes([addr[2], addr[3]]) != 51783 || addr[4] != 127 {
        return;
    }
    if NOTED.fetch_add(1, Ordering::Relaxed) < 8 {
        // Logging must not disturb the error the game reads next.
        let saved = unsafe { wsa_error() };
        log(&format!("connect to the store server (51783) returned {result} (wsa error {saved})"));
        unsafe { windows_sys::Win32::Foundation::SetLastError(saved as u32) };
    }
}

unsafe extern "system" fn wsa_connect(
    socket: usize,
    name: *const u8,
    len: i32,
    caller: *mut c_void,
    callee: *mut c_void,
    sqos: *mut c_void,
    gqos: *mut c_void,
) -> i32 {
    let real: WsaConnectFn = unsafe { std::mem::transmute(REAL_WSA_CONNECT.load(Ordering::Relaxed)) };
    match unsafe { rewritten(name, len) } {
        Some(addr) => unsafe { real(socket, addr.as_ptr(), 16, caller, callee, sqos, gqos) },
        None => unsafe { real(socket, name, len, caller, callee, sqos, gqos) },
    }
}

/// Diagnostics: the local port a socket is bound to (0 when unknown).
unsafe fn local_port(socket: usize) -> u16 {
    type GetSockName = unsafe extern "system" fn(usize, *mut u8, *mut i32) -> i32;
    static GETSOCKNAME: OnceLock<usize> = OnceLock::new();
    let f = *GETSOCKNAME.get_or_init(|| {
        let ws2: Vec<u16> = "ws2_32.dll".encode_utf16().chain(Some(0)).collect();
        let module = unsafe { GetModuleHandleW(ws2.as_ptr()) };
        if module.is_null() {
            return 0;
        }
        unsafe { GetProcAddress(module, c"getsockname".as_ptr().cast()) }.map_or(0, |f| f as usize)
    });
    if f == 0 {
        return 0;
    }
    let f: GetSockName = unsafe { std::mem::transmute(f) };
    let mut addr = [0u8; 16];
    let mut len = 16i32;
    if unsafe { f(socket, addr.as_mut_ptr(), &mut len) } != 0 { 0 } else { u16::from_be_bytes([addr[2], addr[3]]) }
}

/// Diagnostics are only worth their cost when a hook log is configured.
fn diagnostics_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("REVLINK_HOOK_LOG").is_some())
}

/// Diagnostics: `WSAGetLastError`.
unsafe fn wsa_error() -> i32 {
    type Err = unsafe extern "system" fn() -> i32;
    let ws2: Vec<u16> = "ws2_32.dll".encode_utf16().chain(Some(0)).collect();
    let module = unsafe { GetModuleHandleW(ws2.as_ptr()) };
    if module.is_null() {
        return -1;
    }
    match unsafe { GetProcAddress(module, c"WSAGetLastError".as_ptr().cast()) } {
        Some(f) => unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Err>(f)() },
        None => -1,
    }
}

type SendToFn = unsafe extern "system" fn(usize, *const u8, i32, i32, *const u8, i32) -> i32;

/// Datagram sockets whose traffic is steered: (socket, address the game
/// used, port the game used, port really used). Replies are made to look
/// as if they came from the address the game used, as it checks.
static STEERED_SOCKETS: std::sync::Mutex<Vec<(usize, [u8; 4], u16, u16)>> = std::sync::Mutex::new(Vec::new());

static SEEN_REDIRECTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Datagram destinations already reported, so each is logged once.
static SEEN_DATAGRAMS: std::sync::Mutex<Vec<([u8; 4], u16)>> = std::sync::Mutex::new(Vec::new());

/// Where datagrams for the partner cabinet go.
enum Partner {
    /// Straight to the partner's address (two cabinets on one network).
    Direct([u8; 4]),
    /// Wrapped for a local bridge program that carries them over the lobby
    /// tunnel: `REVLINK_BRIDGE=127.0.0.1:<port>`.
    Bridge([u8; 4], u16),
}

fn partner() -> Option<&'static Partner> {
    static PARTNER: OnceLock<Option<Partner>> = OnceLock::new();
    PARTNER
        .get_or_init(|| {
            if let Some(v) = std::env::var("REVLINK_BRIDGE").ok() {
                let (ip, port) = v.rsplit_once(':')?;
                return Some(Partner::Bridge(ip.parse::<std::net::Ipv4Addr>().ok()?.octets(), port.parse().ok()?));
            }
            std::env::var("REVLINK_PARTNER_ADDR").ok()?.parse::<std::net::Ipv4Addr>().ok().map(|ip| Partner::Direct(ip.octets()))
        })
        .as_ref()
}

/// Sends `data` on behalf of the game to port `port` of the partner. Through
/// a bridge the datagram is prefixed with `b"TL"` and the target port, sent
/// from the game's own socket so the bridge learns that socket's port too.
/// Returns what the game's own `sendto` should return.
unsafe fn send_to_partner(real: SendToFn, partner: &Partner, socket: usize, data: *const u8, len: i32, flags: i32, port: u16) -> i32 {
    let mut addr = [0u8; 16];
    addr[0] = 2;
    match partner {
        Partner::Direct(ip) => {
            addr[2..4].copy_from_slice(&port.to_be_bytes());
            addr[4..8].copy_from_slice(ip);
            unsafe { real(socket, data, len, flags, addr.as_ptr(), 16) }
        }
        Partner::Bridge(ip, bridge_port) => {
            addr[2..4].copy_from_slice(&bridge_port.to_be_bytes());
            addr[4..8].copy_from_slice(ip);
            let mut wrapped = Vec::with_capacity(len.max(0) as usize + 4);
            wrapped.extend_from_slice(b"TL");
            wrapped.extend_from_slice(&port.to_be_bytes());
            wrapped.extend_from_slice(unsafe { std::slice::from_raw_parts(data, len.max(0) as usize) });
            let result = unsafe { real(socket, wrapped.as_ptr(), wrapped.len() as i32, flags, addr.as_ptr(), 16) };
            if result >= 4 { result - 4 } else { result }
        }
    }
}

/// Diagnostics only: notes where the game sends datagrams (store server
/// discovery, echo tests), with the first bytes of the first one.
unsafe extern "system" fn sendto(socket: usize, data: *const u8, len: i32, flags: i32, to: *const u8, to_len: i32) -> i32 {
    let real: SendToFn = unsafe { std::mem::transmute(REAL_SENDTO.load(Ordering::Relaxed)) };
    if !to.is_null() && to_len >= 8 && len >= 0 && !data.is_null() {
        let mut addr = [0u8; 8];
        unsafe { std::ptr::copy_nonoverlapping(to, addr.as_mut_ptr(), 8) };
        capture("send", &addr, data, len);
        if u16::from_le_bytes([addr[0], addr[1]]) == 2 {
            let key = ([addr[4], addr[5], addr[6], addr[7]], u16::from_be_bytes([addr[2], addr[3]]));
            let mut seen = SEEN_DATAGRAMS.lock().unwrap_or_else(|e| e.into_inner());
            if !seen.contains(&key) && seen.len() < 64 {
                seen.push(key);
                let head = unsafe { std::slice::from_raw_parts(data, (len as usize).min(24)) };
                let hex: String = head.iter().map(|b| format!("{b:02x}")).collect();
                log(&format!(
                    "sendto {}.{}.{}.{}:{} len {len}: {hex}",
                    key.0[0], key.0[1], key.0[2], key.0[3], key.1
                ));
            }
        }
    }
    // Pair link between two cabinets (opt-in: `REVLINK_PARTNER_ADDR=<ip>`).
    // A cabinet only reaches link status 3 ("partner connected", which clears
    // error 8402 and enables in-store versus) after it receives the partner's
    // type-4 and type-0x11 packets from port 51448. A real store's ServerBox
    // relays them; ours does not, so they are sent to the partner directly.
    if !to.is_null() && to_len >= 16 {
        if let Some(partner) = partner() {
            let mut addr = [0u8; 16];
            unsafe { std::ptr::copy_nonoverlapping(to, addr.as_mut_ptr(), 16) };
            // Copy the cabinet's type-4 / type-0x11 packets for its ServerBox to
            // the partner's pair-link port.
            if u16::from_le_bytes([addr[0], addr[1]]) == 2 && u16::from_be_bytes([addr[2], addr[3]]) == 51457
                && !data.is_null() && len >= 8 && matches!(unsafe { *data.add(4) }, 4 | 0x11) && unsafe { *data.add(5) } == 0
            {
                unsafe { send_to_partner(real, partner, socket, data, len, flags, 51448) };
            }
            // Packets the game addresses to 0.0.0.0 (it has no partner address:
            // pair link on 51448, match data on 12222, race data on 32349)
            // go to the partner.
            if u16::from_le_bytes([addr[0], addr[1]]) == 2 && u16::from_be_bytes([addr[2], addr[3]]) != 0 && addr[4..8] == [0, 0, 0, 0] && !data.is_null() && len >= 0 {
                let port = u16::from_be_bytes([addr[2], addr[3]]);
                let result = if port == 12222 && hosts_match_port() {
                    // The host's own client: its server is this process.
                    addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
                    unsafe { real(socket, data, len, flags, addr.as_ptr(), 16) }
                } else {
                    unsafe { send_to_partner(real, partner, socket, data, len, flags, port) }
                };
                static LOGGED: AtomicUsize = AtomicUsize::new(0);
                if LOGGED.fetch_add(1, Ordering::Relaxed) < 4 {
                    log(&format!("sendto 0.0.0.0:{port} redirected to the partner (result {result})"));
                }
                if diagnostics_on() {
                    static REPORTED: AtomicUsize = AtomicUsize::new(0);
                    if (port == 12222 || result < 0) && REPORTED.fetch_add(1, Ordering::Relaxed) < 24 {
                        // Logging must not disturb the error the game reads next.
                        let saved = unsafe { wsa_error() };
                        let local = unsafe { local_port(socket) };
                        log(&format!("sendto partner:{port} from local port {local} len {len} -> {result} (wsa error {saved})"));
                        unsafe { windows_sys::Win32::Foundation::SetLastError(saved as u32) };
                    }
                }
                return result;
            }
        }
    }
    // Broadcasts (store server discovery) are not delivered to programs on
    // the sending machine, and the store server runs right here. Send a
    // copy to the loopback address as well.
    if !to.is_null() && to_len >= 16 {
        let mut addr = [0u8; 16];
        unsafe { std::ptr::copy_nonoverlapping(to, addr.as_mut_ptr(), 16) };
        if u16::from_le_bytes([addr[0], addr[1]]) == 2 && addr[7] == 255 {
            addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
            unsafe { real(socket, data, len, flags, addr.as_ptr(), 16) };
        }
    }
    // Datagrams to the services (the echo test) are steered like
    // connections are.
    match unsafe { rewritten_quiet(to, to_len, false) } {
        Some(addr) => {
            let from = unsafe { u16::from_be_bytes([*to.add(2), *to.add(3)]) };
            let target = u16::from_be_bytes([addr[2], addr[3]]);
            let original_ip = unsafe { [*to.add(4), *to.add(5), *to.add(6), *to.add(7)] };
            {
                let mut steered = STEERED_SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
                let entry = (socket, original_ip, from, target);
                if !steered.contains(&entry) && steered.len() < 256 {
                    steered.push(entry);
                }
            }
            if !SEEN_REDIRECTS.swap(true, Ordering::Relaxed) {
                log(&format!("sendto port {from} -> 127.0.0.1:{target} (further datagrams are steered silently)"));
            }
            unsafe { real(socket, data, len, flags, addr.as_ptr(), 16) }
        }
        None => unsafe { real(socket, data, len, flags, to, to_len) },
    }
}

type StreamFn = unsafe extern "system" fn(usize, *mut u8, i32, i32) -> i32;

/// Study aid: with `REVLINK_CAPTURE_TCP` set, `send`/`recv` payloads go
/// to the capture log too (first 8000 bytes of each).
fn capture_stream(direction: &str, socket: usize, data: *const u8, len: i32) {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    if std::env::var_os("REVLINK_CAPTURE_TCP").is_none() || len <= 0 || data.is_null() || COUNT.fetch_add(1, Ordering::Relaxed) >= 2000 {
        return;
    }
    let Some(path) = std::env::var_os("REVLINK_CAPTURE_LOG") else { return };
    let bytes = unsafe { std::slice::from_raw_parts(data, (len as usize).min(8000)) };
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{}] tcp-{direction} sock {socket} len {len} {hex}", std::process::id());
    }
}

unsafe extern "system" fn send_hook(socket: usize, buffer: *mut u8, len: i32, flags: i32) -> i32 {
    let real: StreamFn = unsafe { std::mem::transmute(REAL_SEND.load(Ordering::Relaxed)) };
    capture_stream("send", socket, buffer, len);
    unsafe { real(socket, buffer, len, flags) }
}

unsafe extern "system" fn recv_hook(socket: usize, buffer: *mut u8, len: i32, flags: i32) -> i32 {
    let real: StreamFn = unsafe { std::mem::transmute(REAL_RECV.load(Ordering::Relaxed)) };
    let result = unsafe { real(socket, buffer, len, flags) };
    // Only on success: the capture code looks up environment variables,
    // which would overwrite the error code of a failed call (a plain
    // "would block" must stay readable to the caller).
    if result > 0 {
        capture_stream("recv", socket, buffer, result);
    }
    result
}

/// The in-shop router the cabinet's network test pings is named
/// `tenporouter.loc`; on a cabinet the shop network resolves it. Here it
/// is the machine itself, so the name is answered with the loopback
/// address (the lookup is logged, whatever the name).
const ROUTER_NAME: &str = "tenporouter.loc";

type GetAddrInfoFn = unsafe extern "system" fn(*const u8, *const u8, *const u8, *mut *mut u8) -> i32;

unsafe extern "system" fn getaddrinfo(node: *const u8, service: *const u8, hints: *const u8, result: *mut *mut u8) -> i32 {
    let real: GetAddrInfoFn = unsafe { std::mem::transmute(REAL_GETADDRINFO.load(Ordering::Relaxed)) };
    if !node.is_null() {
        let name = unsafe { std::ffi::CStr::from_ptr(node.cast()) }.to_string_lossy().into_owned();
        log(&format!("getaddrinfo {name}"));
        if name.eq_ignore_ascii_case(ROUTER_NAME) {
            return unsafe { real(c"127.0.0.1".as_ptr().cast(), service, hints, result) };
        }
    }
    unsafe { real(node, service, hints, result) }
}

unsafe extern "system" fn get_addr_info_w(node: *const u16, service: *const u16, hints: *const u8, result: *mut *mut u8) -> i32 {
    type Fn = unsafe extern "system" fn(*const u16, *const u16, *const u8, *mut *mut u8) -> i32;
    let real: Fn = unsafe { std::mem::transmute(REAL_GETADDRINFOW.load(Ordering::Relaxed)) };
    if !node.is_null() {
        let mut len = 0;
        while len < 256 && unsafe { *node.add(len) } != 0 {
            len += 1;
        }
        let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(node, len) });
        log(&format!("GetAddrInfoW {name}"));
        if name.eq_ignore_ascii_case(ROUTER_NAME) {
            let loopback: Vec<u16> = "127.0.0.1\0".encode_utf16().collect();
            return unsafe { real(loopback.as_ptr(), service, hints, result) };
        }
    }
    unsafe { real(node, service, hints, result) }
}

type RecvFromFn = unsafe extern "system" fn(usize, *mut u8, i32, i32, *mut u8, *mut i32) -> i32;

/// Makes replies on steered datagram sockets appear to come from the
/// address the game sent to.
unsafe extern "system" fn recvfrom(socket: usize, buffer: *mut u8, len: i32, flags: i32, from: *mut u8, from_len: *mut i32) -> i32 {
    let real: RecvFromFn = unsafe { std::mem::transmute(REAL_RECVFROM.load(Ordering::Relaxed)) };
    let result = unsafe { real(socket, buffer, len, flags, from, from_len) };
    if result > 0 && !from.is_null() && !from_len.is_null() && unsafe { *from_len } >= 8 {
        let mut addr = [0u8; 8];
        unsafe { std::ptr::copy_nonoverlapping(from, addr.as_mut_ptr(), 8) };
        capture("recv", &addr, buffer, result);
        if result == 1488 && diagnostics_on() {
            static SEEN: AtomicUsize = AtomicUsize::new(0);
            if SEEN.fetch_add(1, Ordering::Relaxed) < 12 {
                let local = unsafe { local_port(socket) };
                log(&format!(
                    "recvfrom match data: local port {local}, from {}.{}.{}.{}:{}, type {}",
                    addr[4], addr[5], addr[6], addr[7], u16::from_be_bytes([addr[2], addr[3]]), unsafe { *buffer }
                ));
            }
        }
    }
    if result >= 0 && !from.is_null() && !from_len.is_null() && unsafe { *from_len } >= 8 {
        let (family, port, ip) = unsafe {
            (u16::from_le_bytes([*from, *from.add(1)]), u16::from_be_bytes([*from.add(2), *from.add(3)]), [*from.add(4), *from.add(5), *from.add(6), *from.add(7)])
        };
        if family == 2 && ip[0] == 127 {
            let steered = STEERED_SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, original_ip, original_port, _)) = steered.iter().find(|(sock, _, _, target)| *sock == socket && *target == port) {
                unsafe {
                    from.add(2).copy_from_nonoverlapping(original_port.to_be_bytes().as_ptr(), 2);
                    from.add(4).copy_from_nonoverlapping(original_ip.as_ptr(), 4);
                }
            }
        }
    }
    result
}

/// The game opens sockets on ports below 1024, which an ordinary user may
/// not bind on Linux (and so under Wine). They are moved up by a fixed
/// offset; whatever carries cabinet-to-cabinet traffic has to apply the
/// same offset on the sending side.
unsafe extern "system" fn bind(socket: usize, name: *const u8, len: i32) -> i32 {
    let real: ConnectFn = unsafe { std::mem::transmute(REAL_BIND.load(Ordering::Relaxed)) };
    if !name.is_null() && len >= 16 {
        let mut addr = [0u8; 16];
        unsafe { std::ptr::copy_nonoverlapping(name, addr.as_mut_ptr(), 16) };
        let family = u16::from_le_bytes([addr[0], addr[1]]);
        let port = u16::from_be_bytes([addr[2], addr[3]]);
        if family == 2 && let Some(target) = crate::lift_privileged_port(port) {
            log(&format!("bind port {port} -> {target}"));
            addr[2..4].copy_from_slice(&target.to_be_bytes());
            return unsafe { real(socket, addr.as_ptr(), 16) };
        }
        let result = unsafe { real(socket, name, len) };
        // Remember the game's own error: logging below must not replace it.
        let saved = unsafe { wsa_error() };
        if family == 2 && port == 12222 && result == 0 {
            MATCH_HOST_SOCKET.store(socket, Ordering::Relaxed);
        }
        if family == 2 && diagnostics_on() {
            log(&format!(
                "bind {}.{}.{}.{}:{port} -> {result} (wsa error {})",
                addr[4], addr[5], addr[6], addr[7], if result != 0 { saved } else { 0 }
            ));
        }
        unsafe { windows_sys::Win32::Foundation::SetLastError(saved as u32) };
        return result;
    }
    unsafe { real(socket, name, len) }
}

static REAL_LOOKUP_PRIVILEGE_VALUE_A: AtomicUsize = AtomicUsize::new(0);
static REAL_SET_SYSTEM_TIME: AtomicUsize = AtomicUsize::new(0);
static REAL_SET_LOCAL_TIME: AtomicUsize = AtomicUsize::new(0);
static REAL_SET_TIME_ZONE_INFORMATION: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn lookup_privilege_value_a(system: *const u8, name: *const u8, luid: *mut u64) -> i32 {
    let real: unsafe extern "system" fn(*const u8, *const u8, *mut u64) -> i32 =
        unsafe { std::mem::transmute(REAL_LOOKUP_PRIVILEGE_VALUE_A.load(Ordering::Relaxed)) };
    let ok = unsafe { real(system, name, luid) };
    if ok == 0 {
        // Unknown to this Windows flavour: hand back a placeholder id so
        // the caller carries on to the (also satisfied) adjust call.
        let text = if name.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_string_lossy().into_owned() };
        log(&format!("LookupPrivilegeValueA({text}) failed; reporting success"));
        if !luid.is_null() {
            unsafe { luid.write(0) };
        }
        unsafe { windows_sys::Win32::Foundation::SetLastError(0) };
    }
    1
}

/// Shared body for the three "set the clock" calls. The cabinet software
/// syncs its clock to the server at start-up and reports a fatal clock
/// error (8114) if that fails. The call underneath is either segatools'
/// blocker or the real function, which an unprivileged process may not
/// use; either way the computer's clock is left alone and the caller is
/// told it worked.
unsafe fn set_clock(which: &str, real: usize, value: *const c_void) -> i32 {
    let real: unsafe extern "system" fn(*const c_void) -> i32 = unsafe { std::mem::transmute(real) };
    let ok = unsafe { real(value) };
    if ok == 0 {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        log(&format!("{which} returned 0 (error {error}); reporting success"));
        unsafe { windows_sys::Win32::Foundation::SetLastError(0) };
    }
    1
}

unsafe extern "system" fn set_system_time(value: *const c_void) -> i32 {
    unsafe { set_clock("SetSystemTime", REAL_SET_SYSTEM_TIME.load(Ordering::Relaxed), value) }
}

unsafe extern "system" fn set_local_time(value: *const c_void) -> i32 {
    unsafe { set_clock("SetLocalTime", REAL_SET_LOCAL_TIME.load(Ordering::Relaxed), value) }
}

unsafe extern "system" fn set_time_zone_information(value: *const c_void) -> i32 {
    unsafe { set_clock("SetTimeZoneInformation", REAL_SET_TIME_ZONE_INFORMATION.load(Ordering::Relaxed), value) }
}

type AdjustTokenPrivilegesFn =
    unsafe extern "system" fn(*mut c_void, i32, *const c_void, u32, *mut u32, *mut u32) -> i32;

/// The cabinet software enables the "set system time" privilege before it
/// syncs its clock to the server, and treats a refusal as a fatal clock
/// error. Wine never grants that privilege (and on Windows it needs an
/// elevated process), so report success. The clock itself is not touched:
/// the time writes that follow are swallowed by the segatools clock hook.
unsafe extern "system" fn adjust_token_privileges(
    token: *mut c_void,
    disable_all: i32,
    new_state: *const c_void,
    buffer_length: u32,
    previous_state: *mut u32,
    return_length: *mut u32,
) -> i32 {
    let real: AdjustTokenPrivilegesFn =
        unsafe { std::mem::transmute(REAL_ADJUST_TOKEN_PRIVILEGES.load(Ordering::Relaxed)) };
    let ok = unsafe { real(token, disable_all, new_state, buffer_length, previous_state, return_length) };
    let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    log(&format!("AdjustTokenPrivileges returned {ok} (error {error})"));
    if ok == 0 || error != 0 {
        if ok == 0 {
            // The real call wrote nothing useful: describe "no previous
            // privileges" so the caller's later restore is a no-op.
            unsafe {
                if !previous_state.is_null() && buffer_length >= 4 {
                    previous_state.write(0);
                }
                if !return_length.is_null() {
                    return_length.write(4);
                }
            }
        }
        unsafe { windows_sys::Win32::Foundation::SetLastError(0) };
    }
    1
}

/// Points one import slot at `replacement`. The first target ever replaced
/// for a function (the main executable is patched first, so this may be
/// another hook's function) is kept in `original` as the one to call on.
///
/// Returns `None` when the slot already pointed at `replacement`.
unsafe fn patch(slot: *mut usize, replacement: usize, original: &AtomicUsize) -> Option<bool> {
    let mut old_protection = 0;
    unsafe {
        let current = slot.read();
        if current == replacement {
            return None;
        }
        if VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut old_protection) == 0 {
            return Some(false);
        }
        let _ = original.compare_exchange(0, current, Ordering::Relaxed, Ordering::Relaxed);
        slot.write(replacement);
        VirtualProtect(slot.cast(), 8, old_protection, &mut old_protection);
    }
    Some(true)
}

/// Redirects the imports we care about in one loaded module.
unsafe fn patch_module(base: *mut u8, label: &str) {
    // Read the headers first to learn how much of the image is mapped.
    let Some(size) = pe::image_size(unsafe { std::slice::from_raw_parts(base, 0x1000) }) else { return };
    let image = unsafe { std::slice::from_raw_parts(base, size) };
    for import in pe::imports(image) {
        let name = import.name.as_deref();
        // Winsock functions are often imported by ordinal: 2 is bind,
        // 4 is connect.
        let target: Option<(&str, usize, &AtomicUsize)> = match (import.dll.as_str(), name, import.ordinal) {
            ("winhttp.dll", Some("WinHttpConnect"), _) => {
                Some(("WinHttpConnect", winhttp_connect as *const () as usize, &REAL_WINHTTP_CONNECT))
            }
            ("ws2_32.dll", Some("connect"), _) | ("ws2_32.dll", None, Some(4)) => {
                Some(("connect", connect as *const () as usize, &REAL_CONNECT))
            }
            ("ws2_32.dll", Some("WSAConnect"), _) => {
                Some(("WSAConnect", wsa_connect as *const () as usize, &REAL_WSA_CONNECT))
            }
            ("ws2_32.dll", Some("bind"), _) | ("ws2_32.dll", None, Some(2)) => {
                Some(("bind", bind as *const () as usize, &REAL_BIND))
            }
            ("ws2_32.dll", Some("recvfrom"), _) | ("ws2_32.dll", None, Some(17)) => {
                Some(("recvfrom", recvfrom as *const () as usize, &REAL_RECVFROM))
            }
            ("ws2_32.dll", Some("getaddrinfo"), _) if label.to_ascii_lowercase().starts_with("initiald0") => {
                Some(("getaddrinfo", getaddrinfo as *const () as usize, &REAL_GETADDRINFO))
            }
            ("ws2_32.dll", Some("GetAddrInfoW"), _) if label.to_ascii_lowercase().starts_with("initiald0") => {
                Some(("GetAddrInfoW", get_addr_info_w as *const () as usize, &REAL_GETADDRINFOW))
            }
            ("ws2_32.dll", Some("send"), _) | ("ws2_32.dll", None, Some(19)) => {
                Some(("send", send_hook as *const () as usize, &REAL_SEND))
            }
            ("ws2_32.dll", Some("recv"), _) | ("ws2_32.dll", None, Some(16)) => {
                Some(("recv", recv_hook as *const () as usize, &REAL_RECV))
            }
            ("ws2_32.dll", Some("sendto"), _) | ("ws2_32.dll", None, Some(20)) => {
                Some(("sendto", sendto as *const () as usize, &REAL_SENDTO))
            }
            ("advapi32.dll", Some("AdjustTokenPrivileges"), _) => Some((
                "AdjustTokenPrivileges",
                adjust_token_privileges as *const () as usize,
                &REAL_ADJUST_TOKEN_PRIVILEGES,
            )),
            ("user32.dll", Some("ShowWindow"), _) if HIDE_WINDOWS.load(Ordering::Relaxed) => {
                Some(("ShowWindow", show_window as *const () as usize, &REAL_SHOW_WINDOW))
            }
            ("user32.dll", Some("CreateWindowExA"), _) if HIDE_WINDOWS.load(Ordering::Relaxed) => {
                Some(("CreateWindowExA", create_window_a as *const () as usize, &REAL_CREATE_WINDOW_A))
            }
            ("user32.dll", Some("CreateWindowExW"), _) if HIDE_WINDOWS.load(Ordering::Relaxed) => {
                Some(("CreateWindowExW", create_window_w as *const () as usize, &REAL_CREATE_WINDOW_W))
            }
            ("user32.dll", Some("SetWindowPos"), _) if HIDE_WINDOWS.load(Ordering::Relaxed) => {
                Some(("SetWindowPos", set_window_pos as *const () as usize, &REAL_SET_WINDOW_POS))
            }
            ("advapi32.dll", Some("LookupPrivilegeValueA"), _) => Some((
                "LookupPrivilegeValueA",
                lookup_privilege_value_a as *const () as usize,
                &REAL_LOOKUP_PRIVILEGE_VALUE_A,
            )),
            ("kernel32.dll", Some("SetSystemTime"), _) => {
                Some(("SetSystemTime", set_system_time as *const () as usize, &REAL_SET_SYSTEM_TIME))
            }
            ("kernel32.dll", Some("SetLocalTime"), _) => {
                Some(("SetLocalTime", set_local_time as *const () as usize, &REAL_SET_LOCAL_TIME))
            }
            ("kernel32.dll", Some("SetTimeZoneInformation"), _) => Some((
                "SetTimeZoneInformation",
                set_time_zone_information as *const () as usize,
                &REAL_SET_TIME_ZONE_INFORMATION,
            )),
            (dll, Some("XInputGetState"), _) if keyboard_pad() && dll.to_ascii_lowercase().starts_with("xinput") => {
                Some(("XInputGetState", xinput_get_state as *const () as usize, &REAL_XINPUT_GET_STATE))
            }
            ("kernel32.dll", Some("CreateProcessA"), _) => {
                Some(("CreateProcessA", create_process_a as *const () as usize, &REAL_CREATE_PROCESS_A))
            }
            ("kernel32.dll", Some("CreateProcessW"), _) => {
                Some(("CreateProcessW", create_process_w as *const () as usize, &REAL_CREATE_PROCESS_W))
            }
            _ => None,
        };
        if let Some((function, replacement, original)) = target {
            let slot = unsafe { base.add(import.slot_rva) }.cast::<usize>();
            if let Some(ok) = unsafe { patch(slot, replacement, original) } {
                log(&format!("hook {label}: {function} {}", if ok { "installed" } else { "FAILED" }));
            }
        }
    }
}

/// Set once this process binds the match-data port 12222: it is the host of
/// the match session, and its own client reaches that server on loopback.
static MATCH_HOST_SOCKET: AtomicUsize = AtomicUsize::new(0);

/// Whether this process hosts a match right now: the socket that bound 12222
/// is still open and still bound there (a closed or recycled handle is not).
fn hosts_match_port() -> bool {
    let socket = MATCH_HOST_SOCKET.load(Ordering::Relaxed);
    socket != 0 && unsafe { local_port(socket) } == 12222
}

static REAL_XINPUT_GET_STATE: AtomicUsize = AtomicUsize::new(0);

/// Opt-in (`REVLINK_KEYBOARD_PAD=1`): this process reads its first game
/// pad from the keyboard instead of a real controller, so one machine can
/// run two cabinets, one driven by a pad and one by the keyboard.
fn keyboard_pad() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("REVLINK_KEYBOARD_PAD").is_some_and(|v| v == "1"))
}

/// The `XINPUT_STATE` layout.
#[repr(C)]
struct XInputState {
    packet: u32,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

/// Virtual-key codes for the keyboard pad (`REVLINK_KEYMAP=name=code,…`).
struct KeyMap {
    up: u8,
    down: u8,
    left: u8,
    right: u8,
    accel: u8,
    brake: u8,
    steer_left: u8,
    steer_right: u8,
    start: u8,
    back: u8,
    shift_down: u8,
    shift_up: u8,
}

fn key_map() -> &'static KeyMap {
    static MAP: OnceLock<KeyMap> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = KeyMap {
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
            shift_down: b'Q',
            shift_up: b'E',
        };
        for entry in std::env::var("REVLINK_KEYMAP").unwrap_or_default().split(',') {
            let Some((name, code)) = entry.split_once('=') else { continue };
            let Ok(code) = code.trim().parse::<u8>() else { continue };
            match name.trim() {
                "up" => m.up = code,
                "down" => m.down = code,
                "left" => m.left = code,
                "right" => m.right = code,
                "accel" => m.accel = code,
                "brake" => m.brake = code,
                "steer_left" => m.steer_left = code,
                "steer_right" => m.steer_right = code,
                "start" => m.start = code,
                "back" => m.back = code,
                "shift_down" => m.shift_down = code,
                "shift_up" => m.shift_up = code,
                _ => {}
            }
        }
        m
    })
}

/// Keyboard stand-in for the first pad. By default W/A/S/D move in menus,
/// P is START and O is B; driving uses A/D to steer, W for throttle, S for
/// brake and Q/E to shift down/up. All of it can be remapped.
unsafe extern "system" fn xinput_get_state(user: u32, state: *mut XInputState) -> u32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    if user != 0 || state.is_null() {
        // ERROR_DEVICE_NOT_CONNECTED
        return 1167;
    }
    let keys = key_map();
    let down = |key: u8| key != 0 && unsafe { GetAsyncKeyState(key as i32) } < 0;
    let (accel, brake) = (down(keys.accel), down(keys.brake));
    let (steer_left, steer_right) = (down(keys.steer_left), down(keys.steer_right));
    let mut buttons = 0u16;
    for (on, bit) in [
        (down(keys.up), 0x0001u16),
        (down(keys.down), 0x0002),
        (down(keys.left), 0x0004),
        (down(keys.right), 0x0008),
        (down(keys.start), 0x0010),
        (down(keys.back), 0x2000),
        (down(keys.shift_down), 0x0100),
        (down(keys.shift_up), 0x0200),
    ] {
        if on {
            buttons |= bit;
        }
    }
    let steer = match (steer_left, steer_right) {
        (true, false) => -32767,
        (false, true) => 32767,
        _ => 0,
    };
    static LAST: std::sync::Mutex<(u16, u8, u8, i16, u32)> = std::sync::Mutex::new((0, 0, 0, 0, 0));
    let current = (buttons, if brake { 255 } else { 0 }, if accel { 255 } else { 0 }, steer);
    // Like a real pad, the packet number only advances when the state does.
    let packet = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if (last.0, last.1, last.2, last.3) != current {
            last.4 = last.4.wrapping_add(1);
            *last = (current.0, current.1, current.2, current.3, last.4);
        }
        last.4
    };
    unsafe {
        *state = XInputState {
            packet,
            buttons,
            left_trigger: current.1,
            right_trigger: current.2,
            thumb_lx: steer,
            thumb_ly: 0,
            thumb_rx: 0,
            thumb_ry: 0,
        };
    }
    0
}

static REAL_CREATE_PROCESS_A: AtomicUsize = AtomicUsize::new(0);
static REAL_CREATE_PROCESS_W: AtomicUsize = AtomicUsize::new(0);

/// `CreateProcessA` and `CreateProcessW` have the same shape; only the
/// string pointers differ, and those are passed through untouched.
type CreateProcessFn = unsafe extern "system" fn(
    usize,
    usize,
    usize,
    usize,
    i32,
    u32,
    usize,
    usize,
    usize,
    *mut PROCESS_INFORMATION,
) -> i32;

/// Makes a suspended process load one DLL through a remote thread.
unsafe fn load_into(process: *mut c_void, dll: &str) -> bool {
    let path: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
    let bytes = std::mem::size_of_val(path.as_slice());
    unsafe {
        let remote = VirtualAllocEx(process, std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null()
            || WriteProcessMemory(process, remote, path.as_ptr().cast(), bytes, std::ptr::null_mut()) == 0
        {
            return false;
        }
        // kernel32 sits at the same address in every process of the same
        // architecture, so our LoadLibraryW address is valid in the child.
        let kernel32: Vec<u16> = "kernel32.dll".encode_utf16().chain(Some(0)).collect();
        let Some(load_library) = GetProcAddress(GetModuleHandleW(kernel32.as_ptr()), c"LoadLibraryW".as_ptr().cast())
        else {
            return false;
        };
        let entry: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(load_library);
        let thread = CreateRemoteThread(process, std::ptr::null(), 0, Some(entry), remote, 0, std::ptr::null_mut());
        if thread.is_null() {
            return false;
        }
        let mut loaded = 0u32;
        WaitForSingleObject(thread, INFINITE);
        GetExitCodeThread(thread, &mut loaded);
        CloseHandle(thread);
        loaded != 0
    }
}

/// With `REVLINK_STOREBOX` set, the game's store server helper
/// (`ServerBoxD8*.exe`) is replaced by that program (our `rl-storebox.exe`):
/// same process slot (its arguments are dropped, the stand-in takes none), so the game's own handling of its
/// helper keeps working. Returns the application name and command line to
/// use (leaked buffers: this happens once or twice per run).
unsafe fn swap_store_server(app: usize, cmd: usize, wide: bool) -> (usize, usize) {
    let Some(replacement) = std::env::var_os("REVLINK_STOREBOX") else { return (app, cmd) };
    let read = |p: usize| -> String {
        if p == 0 {
            String::new()
        } else if wide {
            unsafe { wide_to_string(p as *const u16) }
        } else {
            let mut bytes = Vec::new();
            while bytes.len() < 512 {
                let b = unsafe { *(p as *const u8).add(bytes.len()) };
                if b == 0 {
                    break;
                }
                bytes.push(b);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    let (app_text, cmd_text) = (read(app), read(cmd));
    if !app_text.to_ascii_lowercase().contains("serverbox") && !cmd_text.to_ascii_lowercase().contains("serverbox") {
        return (app, cmd);
    }
    let path = replacement.to_string_lossy().into_owned();
    log(&format!("store server launch replaced: app {app_text:?} cmd {cmd_text:?} -> {path}"));
    let quoted = format!("\"{path}\"");
    if wide {
        let leak = |text: &str| Box::leak(text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>().into_boxed_slice()).as_ptr() as usize;
        (if app == 0 { 0 } else { leak(&path) }, if cmd == 0 { 0 } else { leak(&quoted) })
    } else {
        let leak = |text: &str| Box::leak(text.bytes().chain(Some(0)).collect::<Vec<u8>>().into_boxed_slice()).as_ptr() as usize;
        (if app == 0 { 0 } else { leak(&path) }, if cmd == 0 { 0 } else { leak(&quoted) })
    }
}

/// Programs the game starts by itself (the shop's store server, for one)
/// need the same hooks as the game, or they run against the real machine:
/// privileged ports, real network adapters, no emulated hardware. The
/// child is created suspended, given every DLL named in
/// `REVLINK_CHILD_HOOKS` (`;`-separated full paths), then released.
unsafe fn create_process(
    real: CreateProcessFn,
    args: (usize, usize, usize, usize, i32, u32, usize, usize, usize, *mut PROCESS_INFORMATION),
    wide: bool,
) -> i32 {
    let (app, cmd, process_attrs, thread_attrs, inherit, flags, env, cwd, startup, info) = args;
    let (app, cmd) = unsafe { swap_store_server(app, cmd, wide) };
    let hooks = std::env::var("REVLINK_CHILD_HOOKS").unwrap_or_default();
    if hooks.is_empty() || info.is_null() {
        return unsafe { real(app, cmd, process_attrs, thread_attrs, inherit, flags, env, cwd, startup, info) };
    }
    let ok = unsafe {
        real(app, cmd, process_attrs, thread_attrs, inherit, flags | CREATE_SUSPENDED, env, cwd, startup, info)
    };
    if ok == 0 {
        return ok;
    }
    let (process, thread, pid) = unsafe { ((*info).hProcess, (*info).hThread, (*info).dwProcessId) };
    for dll in hooks.split(';').filter(|d| !d.is_empty()) {
        let loaded = unsafe { load_into(process, dll) };
        log(&format!("child process {pid}: {dll} {}", if loaded { "loaded" } else { "NOT loaded" }));
    }
    // Leave it suspended only if that is what the caller asked for.
    if flags & CREATE_SUSPENDED == 0 {
        unsafe { ResumeThread(thread) };
    }
    ok
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn create_process_a(
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: i32,
    f: u32,
    g: usize,
    h: usize,
    i: usize,
    j: *mut PROCESS_INFORMATION,
) -> i32 {
    let real: CreateProcessFn = unsafe { std::mem::transmute(REAL_CREATE_PROCESS_A.load(Ordering::Relaxed)) };
    unsafe { create_process(real, (a, b, c, d, e, f, g, h, i, j), false) }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn create_process_w(
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: i32,
    f: u32,
    g: usize,
    h: usize,
    i: usize,
    j: *mut PROCESS_INFORMATION,
) -> i32 {
    let real: CreateProcessFn = unsafe { std::mem::transmute(REAL_CREATE_PROCESS_W.load(Ordering::Relaxed)) };
    unsafe { create_process(real, (a, b, c, d, e, f, g, h, i, j), true) }
}

/// Set when this process is the shop's store server, which the game
/// starts by itself as the main cabinet. It opens a full-screen status
/// window that would cover the game, so its window is kept hidden.
static HIDE_WINDOWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static REAL_SHOW_WINDOW: AtomicUsize = AtomicUsize::new(0);
static REAL_SET_WINDOW_POS: AtomicUsize = AtomicUsize::new(0);

static REAL_CREATE_WINDOW_A: AtomicUsize = AtomicUsize::new(0);
static REAL_CREATE_WINDOW_W: AtomicUsize = AtomicUsize::new(0);
type CreateWindowFn =
    unsafe extern "system" fn(u32, usize, usize, u32, i32, i32, i32, i32, usize, usize, usize, usize) -> usize;

/// Creates the window without WS_VISIBLE, so it is never shown at birth.
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn create_window_a(ex: u32, class: usize, name: usize, style: u32, x: i32, y: i32, w: i32, h: i32, parent: usize, menu: usize, instance: usize, param: usize) -> usize {
    let real: CreateWindowFn = unsafe { std::mem::transmute(REAL_CREATE_WINDOW_A.load(Ordering::Relaxed)) };
    unsafe { real(ex, class, name, style & !0x1000_0000, x, y, w, h, parent, menu, instance, param) }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn create_window_w(ex: u32, class: usize, name: usize, style: u32, x: i32, y: i32, w: i32, h: i32, parent: usize, menu: usize, instance: usize, param: usize) -> usize {
    let real: CreateWindowFn = unsafe { std::mem::transmute(REAL_CREATE_WINDOW_W.load(Ordering::Relaxed)) };
    unsafe { real(ex, class, name, style & !0x1000_0000, x, y, w, h, parent, menu, instance, param) }
}

unsafe extern "system" fn show_window(window: usize, _command: i32) -> i32 {
    let real: unsafe extern "system" fn(usize, i32) -> i32 =
        unsafe { std::mem::transmute(REAL_SHOW_WINDOW.load(Ordering::Relaxed)) };
    // SW_HIDE
    unsafe { real(window, 0) }
}

unsafe extern "system" fn set_window_pos(window: usize, after: usize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32 {
    let real: unsafe extern "system" fn(usize, usize, i32, i32, i32, i32, u32) -> i32 =
        unsafe { std::mem::transmute(REAL_SET_WINDOW_POS.load(Ordering::Relaxed)) };
    // Drop SWP_SHOWWINDOW, add SWP_HIDEWINDOW and SWP_NOACTIVATE.
    unsafe { real(window, after, x, y, cx, cy, (flags & !0x0040) | 0x0080 | 0x0010) }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(callback: unsafe extern "system" fn(usize, isize) -> i32, param: isize) -> i32;
    fn GetWindowThreadProcessId(window: usize, process: *mut u32) -> u32;
    fn IsWindowVisible(window: usize) -> i32;
    fn ShowWindow(window: usize, command: i32) -> i32;
    fn SetProcessDPIAware() -> i32;
}

/// `EnumWindows` callback: hides each visible top-level window of this
/// process and counts them in the `usize` behind `param`.
unsafe extern "system" fn hide_own_window(window: usize, param: isize) -> i32 {
    let mut owner = 0u32;
    unsafe {
        GetWindowThreadProcessId(window, &mut owner);
        if owner == std::process::id() && IsWindowVisible(window) != 0 {
            ShowWindow(window, 0); // SW_HIDE
            *(param as *mut usize) += 1;
        }
    }
    1
}

static OWN_MODULE: AtomicUsize = AtomicUsize::new(0);
/// Held while scanning, so the watcher thread and the initial scan never
/// patch the same slot at once.
static SCANNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A reference on a loaded module, which keeps it mapped until dropped.
struct Pinned(*mut c_void);

impl Pinned {
    /// `None` if no module is loaded at `address` any more.
    unsafe fn new(address: *mut c_void) -> Option<Pinned> {
        let mut module = std::ptr::null_mut();
        let ok = unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, address as *const u16, &mut module) };
        (ok != 0).then(|| Pinned(module))
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

/// Patches every module the program brought along, not only the
/// executable: the game's networking lives in DLLs it loads later.
/// Windows' own modules are left alone. Safe to call repeatedly.
unsafe fn patch_loaded_modules() {
    if SCANNING.swap(true, Ordering::Acquire) {
        return;
    }
    let own_module = OWN_MODULE.load(Ordering::Relaxed) as *mut c_void;
    // The executable comes first in the list, so its import slots decide
    // which function each hook calls on to.
    let mut modules = [std::ptr::null_mut::<c_void>(); 512];
    let mut needed = 0u32;
    let listed = unsafe {
        K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size_of_val(&modules) as u32, &mut needed)
    };
    let count = if listed == 0 { 0 } else { (needed as usize / size_of::<*mut c_void>()).min(modules.len()) };
    if count == 0 {
        // Could not list modules: fall back to the executable alone.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as *mut u8;
        if !base.is_null() {
            unsafe { patch_module(base, "main executable") };
        }
    }
    for &module in &modules[..count] {
        if module.is_null() || module == own_module {
            continue;
        }
        // The game unloads libraries while this runs, and reading the
        // headers of one that is gone crashes it. Hold each while at it.
        let Some(pinned) = (unsafe { Pinned::new(module) }) else { continue };
        let module = pinned.0;
        let mut path = [0u16; 1024];
        let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
        let path = String::from_utf16_lossy(&path[..len.min(path.len())]).to_ascii_lowercase();
        let label = path.rsplit('\\').next().unwrap_or(&path).to_owned();
        // In the store server the Direct3D layer shows the window itself,
        // so its imports get the window-hiding hooks too.
        let graphics = HIDE_WINDOWS.load(Ordering::Relaxed) && matches!(label.as_str(), "dxgi.dll" | "d3d11.dll" | "d3d9.dll");
        if path.contains("\\windows\\") && !graphics {
            continue;
        }
        unsafe { patch_module(module.cast(), &label) };
    }
    SCANNING.store(false, Ordering::Release);
}

unsafe fn install(own_module: *mut c_void) {
    let map = parse_port_map(&std::env::var("REVLINK_PORTMAP").unwrap_or_default());
    let service_ip = std::env::var("REVLINK_SERVICE_IP").ok().and_then(|s| s.parse::<std::net::Ipv4Addr>().ok());
    log(&format!("rlhook loaded, port map {map:?}, service address {service_ip:?}"));
    // The game is not DPI aware. On a scaled Windows display the system
    // then enlarges its window past the screen. segatools' graphics hook
    // (off on Windows, see the launcher) used to set this.
    if std::env::var("REVLINK_DPI_AWARE").is_ok_and(|v| v == "1") {
        let ok = unsafe { SetProcessDPIAware() };
        log(&format!("SetProcessDPIAware -> {ok}"));
    }
    if let Some(ip) = service_ip {
        let _ = SERVICE_IP.set(ip.octets());
    }
    if PORTS.set(map).is_err() {
        return;
    }
    OWN_MODULE.store(own_module as usize, Ordering::Relaxed);
    let mut exe = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(std::ptr::null_mut(), exe.as_mut_ptr(), exe.len() as u32) } as usize;
    let exe = String::from_utf16_lossy(&exe[..len.min(exe.len())]).to_ascii_lowercase();
    if exe.rsplit('\\').next().is_some_and(|name| name.starts_with("serverbox")) {
        if std::env::var_os("REVLINK_SHOW_STOREBOX").is_none() {
            log("store server process: keeping its window hidden");
            HIDE_WINDOWS.store(true, Ordering::Relaxed);
            // The import hooks miss windows shown from system libraries
            // (the Direct3D layer shows the window itself), so a watcher
            // hides whatever this process still manages to show.
            let _ = std::thread::Builder::new().name("rlhook-hide".into()).spawn(|| {
                let mut reported = false;
                loop {
                    let mut hidden: usize = 0;
                    unsafe { EnumWindows(hide_own_window, &mut hidden as *mut usize as isize) };
                    if hidden > 0 && !reported {
                        reported = true;
                        log("store server process: hid a window shown past the import hooks");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
        } else {
            log("store server process: window left visible (REVLINK_SHOW_STOREBOX)");
        }
    }
    unsafe { patch_loaded_modules() };
    // The game loads its networking DLLs later, on demand. Their imports
    // are patched by re-scanning from a background thread rather than by
    // intercepting LoadLibrary: segatools already redirects LoadLibrary in
    // the executable, and routing every module's loads through that
    // redirect breaks the game's graphics start-up (error 0912).
    let _ = std::thread::Builder::new().name("rlhook-scan".into()).spawn(|| {
        for round in 0u32.. {
            // Quick at first, when libraries are still arriving.
            let pause = if round < 600 { 50 } else { 1000 };
            std::thread::sleep(std::time::Duration::from_millis(pause));
            unsafe { patch_loaded_modules() };
        }
    });
}

const DLL_PROCESS_ATTACH: u32 = 1;

#[unsafe(no_mangle)]
unsafe extern "system" fn DllMain(module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { install(module) };
    }
    1
}
