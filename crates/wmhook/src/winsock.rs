//! Study logging for the game's sockets: which addresses it binds, joins
//! and connects to, and what it sends. The terminal link (multicast on
//! 225.0.0.1:50765) and the game server both go through here.

use crate::hook::log;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

/// Logging touches files and the environment, which changes the thread's
/// last-error value; the game reads that value right after these calls
/// (for example to see that an overlapped receive is pending). Runs `body`
/// and puts the value back.
fn keeping_last_error<T>(body: impl FnOnce() -> T) -> T {
    let saved = unsafe { GetLastError() };
    let result = body();
    unsafe { SetLastError(saved) };
    result
}

fn real(slot: &AtomicUsize, name: &str) -> usize {
    let mut address = slot.load(Ordering::Relaxed);
    if address == 0 {
        let library = unsafe { LoadLibraryA(b"ws2_32.dll\0".as_ptr()) };
        let name = format!("{name}\0");
        address = unsafe { GetProcAddress(library, name.as_ptr()) }.map_or(0, |f| f as usize);
        slot.store(address, Ordering::Relaxed);
    }
    address
}

/// `sockaddr_in` as text; other families are named by number.
unsafe fn address_text(address: *const u8, length: i32) -> String {
    if address.is_null() || length < 8 {
        return "(none)".into();
    }
    let family = unsafe { (address as *const u16).read_unaligned() };
    if family != 2 {
        return format!("family {family}");
    }
    let port = u16::from_be(unsafe { (address.add(2) as *const u16).read_unaligned() });
    let ip = unsafe { std::slice::from_raw_parts(address.add(4), 4) };
    format!("{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3])
}

static BIND: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn bind(socket: usize, address: *const u8, length: i32) -> i32 {
    let result = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, *const u8, i32) -> i32>(real(&BIND, "bind"))(socket, address, length) };
    keeping_last_error(|| log(&format!("socket {socket}: bind {} -> {result}", unsafe { address_text(address, length) })));
    result
}

static CONNECT: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn connect(socket: usize, address: *const u8, length: i32) -> i32 {
    let result = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, *const u8, i32) -> i32>(real(&CONNECT, "connect"))(socket, address, length) };
    keeping_last_error(|| log(&format!("socket {socket}: connect {} -> {result}", unsafe { address_text(address, length) })));
    result
}

static SETSOCKOPT: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn setsockopt(socket: usize, level: i32, name: i32, value: *const u8, length: i32) -> i32 {
    // The terminal link joins 225.0.0.1 on "any" interface, which many hosts
    // do not loop back to the sender's own machine; the loopback interface
    // always does. Join there (and send from there) instead.
    if level == 0 && name == 12 && length == 8 && !value.is_null() && crate::hook::net_mode("term") {
        let wanted = unsafe { std::slice::from_raw_parts(value, 8) };
        if wanted[..4] == [225, 0, 0, 1] && wanted[4..] == [0, 0, 0, 0] {
            let moved = [225u8, 0, 0, 1, 127, 0, 0, 1];
            let result = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, i32, i32, *const u8, i32) -> i32>(real(&SETSOCKOPT, "setsockopt"))(socket, level, name, moved.as_ptr(), 8) };
            let interface = [127u8, 0, 0, 1];
            let sending = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, i32, i32, *const u8, i32) -> i32>(real(&SETSOCKOPT, "setsockopt"))(socket, 0, 9, interface.as_ptr(), 4) };
            keeping_last_error(|| log(&format!("socket {socket}: joined 225.0.0.1 on loopback -> {result}, sending interface -> {sending}")));
            return result;
        }
    }
    let result = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, i32, i32, *const u8, i32) -> i32>(real(&SETSOCKOPT, "setsockopt"))(socket, level, name, value, length) };
    // IPPROTO_IP (0): multicast options carry addresses worth seeing.
    let data = if value.is_null() || length <= 0 { String::new() } else { format!("{:02x?}", unsafe { std::slice::from_raw_parts(value, (length as usize).min(16)) }) };
    keeping_last_error(|| log(&format!("socket {socket}: setsockopt level {level} option {name} {data} -> {result}")));
    result
}

#[repr(C)]
pub struct WsaBuf {
    length: u32,
    buffer: *const u8,
}

/// The room bridge (`REVLINK_BRIDGE=127.0.0.1:<port>`) and the socket
/// used to hand it datagrams; `None` plays without another cabinet.
fn bridge() -> Option<&'static (std::net::UdpSocket, std::net::SocketAddr)> {
    static BRIDGE: std::sync::OnceLock<Option<(std::net::UdpSocket, std::net::SocketAddr)>> = std::sync::OnceLock::new();
    BRIDGE
        .get_or_init(|| {
            let target = std::env::var("REVLINK_BRIDGE").ok()?.parse().ok()?;
            let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).ok()?;
            Some((socket, target))
        })
        .as_ref()
}

/// The cabinet-link packet in a send, copied before the send happens: with
/// overlapped I/O another game thread may reuse the buffer as soon as the
/// real call is under way.
unsafe fn link_packet(buffers: *const WsaBuf, count: u32, to: *const u8, to_length: i32) -> Option<(u16, Vec<u8>)> {
    bridge()?;
    // sockaddr_in: family (2), port (big endian, 2), address (4).
    if to.is_null() || to_length < 8 || buffers.is_null() {
        return None;
    }
    let destination = unsafe { std::slice::from_raw_parts(to, 8) };
    let (port, address) = (u16::from_be_bytes([destination[2], destination[3]]), [destination[4], destination[5], destination[6], destination[7]]);
    if address != crate::terminal::LINK_GROUP || port != crate::terminal::LINK_PORT {
        return None;
    }
    let mut payload = Vec::new();
    for index in 0..count as usize {
        let part = unsafe { &*buffers.add(index) };
        if !part.buffer.is_null() && part.length > 0 {
            payload.extend_from_slice(unsafe { std::slice::from_raw_parts(part.buffer, part.length as usize) });
        }
    }
    crate::terminal::is_cabinet_link_packet(address, port, &payload).then_some((port, payload))
}

/// Hands a copy of a link packet to the other player through the room bridge.
fn share_link_packet(port: u16, payload: &[u8]) {
    let Some((socket, target)) = bridge() else { return };
    let sent = socket.send_to(&crate::terminal::bridge_datagram(port, payload), target).is_ok();
    // Study aid: every distinct kind of link packet, in full (`REVLINK_LINK_DUMP=1`).
    if std::env::var_os("REVLINK_LINK_DUMP").is_some() {
        static SEEN: std::sync::Mutex<Vec<(usize, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());
        let tail = payload.len().saturating_sub(40)..payload.len().saturating_sub(4);
        let key = (payload.len(), payload.get(tail).unwrap_or_default().to_vec());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let sampled = COUNT.fetch_add(1, Ordering::Relaxed).is_multiple_of(25);
        let new = !seen.contains(&key) && seen.len() < 400;
        if new {
            seen.push(key);
        }
        if new || sampled {
            let hex: String = payload.iter().map(|b| format!("{b:02x}")).collect();
            log(&format!("link dump {} bytes: {hex}", payload.len()));
        }
    }
    static SHARED: AtomicUsize = AtomicUsize::new(0);
    let count = SHARED.fetch_add(1, Ordering::Relaxed);
    if count < 3 || count % 500 == 0 {
        log(&format!("link packet {count} ({} bytes) shared with the other cabinet: {sent}", payload.len()));
    }
}

static SEND_TO: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn wsa_send_to(socket: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, to: *const u8, to_length: i32, overlapped: *mut c_void, completion: *mut c_void) -> i32 {
    let link = unsafe { link_packet(buffers, count, to, to_length) };
    let first = if count > 0 && !buffers.is_null() && unsafe { !(*buffers).buffer.is_null() } { unsafe { std::slice::from_raw_parts((*buffers).buffer, ((*buffers).length as usize).min(160)) }.to_vec() } else { Vec::new() };
    let result = unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, *const WsaBuf, u32, *mut u32, u32, *const u8, i32, *mut c_void, *mut c_void) -> i32>(real(&SEND_TO, "WSASendTo"))(socket, buffers, count, sent, flags, to, to_length, overlapped, completion)
    };
    if let Some((port, payload)) = link.filter(|_| result == 0 || unsafe { GetLastError() } == 997) {
        keeping_last_error(|| share_link_packet(port, &payload));
    }
    static LOGS: AtomicUsize = AtomicUsize::new(0);
    if first.get(2) != Some(&0x40) && LOGS.fetch_add(1, Ordering::Relaxed) < 12 {
        keeping_last_error(|| log(&format!("socket {socket}: WSASendTo {} first bytes {first:02x?} -> {result}", unsafe { address_text(to, to_length) })));
    }
    result
}

static SOCKET_W: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn wsa_socket_w(family: i32, kind: i32, protocol: i32, info: *const c_void, group: u32, flags: u32) -> usize {
    let result = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(i32, i32, i32, *const c_void, u32, u32) -> usize>(real(&SOCKET_W, "WSASocketW"))(family, kind, protocol, info, group, flags) };
    keeping_last_error(|| log(&format!("WSASocketW family {family} type {kind} protocol {protocol} flags {flags:#x} -> socket {result}")));
    result
}

static RECV_FROM: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn wsa_recv_from(socket: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32, from: *mut u8, from_length: *mut i32, overlapped: *mut c_void, completion: *mut c_void) -> i32 {
    // Recorded before the call: the completion can be picked up by another
    // thread before this one returns.
    if crate::hook::net_mode("term") {
        remember_receive(overlapped as usize, from as usize);
    }
    // The buffer still holds what the previous (overlapped) receive got.
    static OPS: AtomicUsize = AtomicUsize::new(0);
    if !overlapped.is_null() && OPS.fetch_add(1, Ordering::Relaxed) < 6 {
        let words = unsafe { std::slice::from_raw_parts(overlapped.cast::<u64>(), 16) }.to_vec();
        let module = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
        keeping_last_error(|| log(&format!("socket {socket}: operation object {overlapped:p} words {words:x?}; game image at {module:#x}")));
        // The link object, the way the game's own getter (RVA 0xB47120) finds it.
        unsafe {
            let holder = ((module + 0x1F3_0F18) as *const *const usize).read();
            if !holder.is_null() && holder.read() != 0 {
                let link = ((holder.read() + 0x2B8) as *const *const usize).read();
                if !link.is_null() && link.read() != 0 {
                    let fields = std::slice::from_raw_parts((link.read() + 0x10) as *const i32, 4).to_vec();
                    let settings = std::slice::from_raw_parts((module + 0x1F0_09A0) as *const i32, 8).to_vec();
                    keeping_last_error(|| log(&format!("local link: node limit, own node, group, +0x1c = {fields:?}; settings at 0x1F009A0 {settings:?}")));
                }
            }
        }
    }
    static DUMPS: AtomicUsize = AtomicUsize::new(0);
    if !buffers.is_null() && unsafe { !(*buffers).buffer.is_null() } && DUMPS.fetch_add(1, Ordering::Relaxed) < 80 {
        let head = unsafe { std::slice::from_raw_parts((*buffers).buffer.cast::<u8>(), 12) }.to_vec();
        keeping_last_error(|| log(&format!("socket {socket}: receive buffer holds {head:02x?}")));
    }
    let result = unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, *const WsaBuf, u32, *mut u32, *mut u32, *mut u8, *mut i32, *mut c_void, *mut c_void) -> i32>(real(&RECV_FROM, "WSARecvFrom"))(socket, buffers, count, received, flags, from, from_length, overlapped, completion)
    };
    if result == 0 && crate::hook::net_mode("term") {
        // Finished at once: the sender is already there.
        keeping_last_error(|| unsafe { show_private(from) });
    }
    static LOGS: AtomicUsize = AtomicUsize::new(0);
    if LOGS.fetch_add(1, Ordering::Relaxed) < 20 {
        let got = if received.is_null() { 0 } else { unsafe { received.read() } };
        let length = if from_length.is_null() { 0 } else { unsafe { from_length.read() } };
        let error = unsafe { GetLastError() };
        keeping_last_error(|| log(&format!("socket {socket}: WSARecvFrom ({got} bytes, from {}) -> {result}, error {} (buffer {:p} x{}, overlapped {overlapped:p}, completion {completion:p})", unsafe { address_text(from, length) }, error, if buffers.is_null() { std::ptr::null() } else { unsafe { (*buffers).buffer } }, if buffers.is_null() { 0 } else { unsafe { (*buffers).length } })));
    }
    result
}

static GETADDRINFO: AtomicUsize = AtomicUsize::new(0);
pub unsafe extern "system" fn getaddrinfo(node: *const u8, service: *const u8, hints: *const c_void, out: *mut *mut c_void) -> i32 {
    let text = |p: *const u8| if p.is_null() { "(none)".to_string() } else { unsafe { std::ffi::CStr::from_ptr(p.cast()) }.to_string_lossy().into_owned() };
    let result = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(*const u8, *const u8, *const c_void, *mut *mut c_void) -> i32>(real(&GETADDRINFO, "getaddrinfo"))(node, service, hints, out) };
    keeping_last_error(|| log(&format!("getaddrinfo {:?} service {:?} -> {result}", text(node), text(service))));
    result
}

/// Where the stand-in game server listens (`REVLINK_GAME_PORT`, 9002
/// unless set).
pub fn game_server_port() -> u16 {
    std::env::var("REVLINK_GAME_PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(9002)
}

static CONNECT_EX: AtomicUsize = AtomicUsize::new(0);
unsafe extern "system" fn connect_ex(socket: usize, address: *const u8, length: i32, data: *const c_void, data_length: u32, sent: *mut u32, overlapped: *mut c_void) -> i32 {
    let real: unsafe extern "system" fn(usize, *const u8, i32, *const c_void, u32, *mut u32, *mut c_void) -> i32 = unsafe { std::mem::transmute(CONNECT_EX.load(Ordering::Relaxed)) };
    // The game server is expected at https://localhost (port 443, which an
    // ordinary user cannot listen on everywhere); ours listens elsewhere.
    let mut moved = [0u8; 16];
    let mut address = address;
    if length >= 16 && !address.is_null() && crate::hook::net_mode("term") {
        let given = unsafe { std::slice::from_raw_parts(address, 16) };
        if given[..2] == [2, 0] && given[2..4] == 443u16.to_be_bytes() && given[4] == 127 {
            moved.copy_from_slice(given);
            moved[2..4].copy_from_slice(&game_server_port().to_be_bytes());
            address = moved.as_ptr();
        }
    }
    let result = unsafe { real(socket, address, length, data, data_length, sent, overlapped) };
    let error = unsafe { GetLastError() };
    keeping_last_error(|| log(&format!("socket {socket}: ConnectEx {} -> {result}, error {error}", unsafe { address_text(address, length) })));
    result
}

static IOCTL: AtomicUsize = AtomicUsize::new(0);
/// `WSAIoctl`: the game asks it for `ConnectEx`; hands out a logging one.
pub unsafe extern "system" fn wsa_ioctl(socket: usize, code: u32, input: *const u8, input_length: u32, output: *mut usize, output_length: u32, returned: *mut u32, overlapped: *mut c_void, completion: *mut c_void) -> i32 {
    let result = unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, u32, *const u8, u32, *mut usize, u32, *mut u32, *mut c_void, *mut c_void) -> i32>(real(&IOCTL, "WSAIoctl"))(socket, code, input, input_length, output, output_length, returned, overlapped, completion)
    };
    // SIO_GET_EXTENSION_FUNCTION_POINTER with the ConnectEx GUID
    // {25A207B9-DDF3-4660-8EE9-76E58C74063E}.
    const CONNECT_EX_GUID: [u8; 16] = [0xB9, 0x07, 0xA2, 0x25, 0xF3, 0xDD, 0x60, 0x46, 0x8E, 0xE9, 0x76, 0xE5, 0x8C, 0x74, 0x06, 0x3E];
    if result == 0 && code == 0xC800_0006 && input_length == 16 && output_length as usize >= size_of::<usize>() && !input.is_null() && !output.is_null() {
        if unsafe { std::slice::from_raw_parts(input, 16) } == CONNECT_EX_GUID {
            keeping_last_error(|| unsafe {
                let given = output.read();
                if given != connect_ex as *const () as usize {
                    CONNECT_EX.store(given, Ordering::Relaxed);
                }
                output.write(connect_ex as *const () as usize);
            });
        }
    }
    result
}

/// The import-table replacement for a ws2_32 function, if it is logged.
pub fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        "bind" => bind as *const () as usize,
        "connect" => connect as *const () as usize,
        "setsockopt" => setsockopt as *const () as usize,
        "WSASocketW" => wsa_socket_w as *const () as usize,
        "getaddrinfo" => getaddrinfo as *const () as usize,
        "WSAIoctl" => wsa_ioctl as *const () as usize,
        "WSASendTo" => wsa_send_to as *const () as usize,
        "WSARecvFrom" => wsa_recv_from as *const () as usize,
        _ => return None,
    })
}

/// The classic Winsock functions are imported by ordinal.
pub fn ordinal_name(ordinal: u16) -> Option<&'static str> {
    Some(match ordinal {
        2 => "bind",
        4 => "connect",
        21 => "setsockopt",
        _ => return None,
    })
}

/// Receives in flight: the operation each was started with and where its
/// sender address will land.
static PENDING: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

fn remember_receive(overlapped: usize, from: usize) {
    if overlapped == 0 || from == 0 {
        return;
    }
    if let Ok(mut pending) = PENDING.lock() {
        pending.retain(|(operation, _)| *operation != overlapped);
        if pending.len() >= 64 {
            pending.remove(0);
        }
        pending.push((overlapped, from));
    }
}

/// The link only trusts senders on a private network (10.x, 172.16.x,
/// 192.168.x). Everything here travels over loopback, so a loopback sender
/// `127.0.0.n` is shown to the game as `192.168.92.(19 + n)`: the game
/// itself (`127.0.0.1`) becomes the synthetic address it was given,
/// `192.168.92.20`.
pub fn translate(address: [u8; 4]) -> [u8; 4] {
    match address {
        [127, 0, 0, n] if n >= 1 && n <= 200 => [192, 168, 92, 19 + n],
        other => other,
    }
}

/// Rewrites the IPv4 sender address at `address` (a `sockaddr_in`).
unsafe fn show_private(address: *mut u8) {
    if address.is_null() || unsafe { address.cast::<u16>().read_unaligned() } != 2 {
        return;
    }
    let ip = unsafe { std::slice::from_raw_parts_mut(address.add(4), 4) };
    let shown = translate([ip[0], ip[1], ip[2], ip[3]]);
    ip.copy_from_slice(&shown);
}

static GQCS: AtomicUsize = AtomicUsize::new(0);
/// `GetQueuedCompletionStatus`: once a receive completes, rewrites its
/// sender address (see [`translate`]) before the game looks at it.
pub unsafe extern "system" fn get_queued_completion_status(port: usize, bytes: *mut u32, key: *mut usize, overlapped: *mut usize, timeout: u32) -> i32 {
    let real = GQCS.load(Ordering::Relaxed);
    let real: unsafe extern "system" fn(usize, *mut u32, *mut usize, *mut usize, u32) -> i32 = unsafe { std::mem::transmute(real) };
    let result = unsafe { real(port, bytes, key, overlapped, timeout) };
    if result != 0 && !overlapped.is_null() {
        let operation = unsafe { overlapped.read() };
        let from = PENDING.lock().ok().and_then(|mut pending| {
            let index = pending.iter().position(|(o, _)| *o == operation)?;
            Some(pending.remove(index).1)
        });
        if let Some(from) = from {
            keeping_last_error(|| unsafe { show_private(from as *mut u8) });
        }
    }
    result
}

/// Records the real `GetQueuedCompletionStatus` and returns the replacement.
pub fn completion_hook(real: usize) -> usize {
    let replacement = get_queued_completion_status as *const () as usize;
    // The import table can be walked more than once; never take the
    // replacement itself for the real function.
    if real != replacement {
        GQCS.store(real, Ordering::Relaxed);
    }
    replacement
}

#[cfg(test)]
mod tests {
    use super::translate;

    #[test]
    fn loopback_senders_look_private() {
        assert_eq!(translate([127, 0, 0, 1]), [192, 168, 92, 20]);
        assert_eq!(translate([127, 0, 0, 2]), [192, 168, 92, 21]);
        assert_eq!(translate([192, 168, 1, 17]), [192, 168, 1, 17]);
        assert_eq!(translate([127, 0, 1, 1]), [127, 0, 1, 1]);
    }
}
