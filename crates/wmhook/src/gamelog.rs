//! The game's own debug log. Its logger (`log(context, level, format, ...)`)
//! formats printf-style text that the cabinet build never shows; hooking it
//! and writing the text out gives a trace of what the game is doing (which
//! state it enters, what it is waiting for). Study aid, enabled with
//! `REVLINK_GAME_TRACE=1`.

use std::io::Write;
use std::sync::Mutex;

/// printf with the arguments taken one by one from `next` (each a 64-bit
/// slot, as variadic arguments are passed on Windows x64: floating point
/// values as the bits of a double). `read_str` / `read_wstr` turn a pointer
/// into text.
/// Widths and precisions past this are clamped (a bad `*` argument must not
/// ask for gigabytes of padding).
const MAX_WIDTH: usize = 256;

/// Literal text of a format: UTF-8 when it is; otherwise (the game's own
/// Shift-JIS messages) ASCII as is and every other byte as `\xNN`, so the
/// trace stays readable and the text can still be decoded later.
fn literal(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    bytes.iter().map(|&b| if b.is_ascii() { (b as char).to_string() } else { format!("\\x{b:02x}") }).collect()
}

pub fn format(fmt: &[u8], mut next: impl FnMut() -> u64, read_str: impl Fn(u64) -> String, read_wstr: impl Fn(u64) -> String) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        if c != b'%' {
            let end = fmt[i..].iter().position(|&b| b == b'%').map_or(fmt.len(), |n| i + n);
            out.push_str(&literal(&fmt[i..end]));
            i = end;
            continue;
        }
        i += 1;
        if fmt.get(i) == Some(&b'%') {
            out.push('%');
            i += 1;
            continue;
        }
        let mut left = false;
        let mut zero = false;
        let mut plus = false;
        while let Some(&f) = fmt.get(i) {
            match f {
                b'-' => left = true,
                b'0' => zero = true,
                b'+' => plus = true,
                b' ' | b'#' => {}
                _ => break,
            }
            i += 1;
        }
        let mut width = 0usize;
        if fmt.get(i) == Some(&b'*') {
            // A negative `*` width means left-justified, as in printf.
            let w = next() as i32;
            left |= w < 0;
            width = w.unsigned_abs() as usize;
            i += 1;
        }
        while let Some(&d) = fmt.get(i).filter(|d| d.is_ascii_digit()) {
            width = width.saturating_mul(10).saturating_add(usize::from(d - b'0'));
            i += 1;
        }
        width = width.min(MAX_WIDTH);
        let mut precision = None;
        if fmt.get(i) == Some(&b'.') {
            i += 1;
            let mut p = 0usize;
            let mut given = true;
            if fmt.get(i) == Some(&b'*') {
                // A negative `*` precision counts as none at all.
                let v = next() as i32;
                given = v >= 0;
                p = v.max(0) as usize;
                i += 1;
            }
            while let Some(&d) = fmt.get(i).filter(|d| d.is_ascii_digit()) {
                p = p.saturating_mul(10).saturating_add(usize::from(d - b'0'));
                i += 1;
            }
            precision = given.then_some(p.min(MAX_WIDTH));
        }
        let mut wide = false;
        let mut long_long = false;
        loop {
            match fmt.get(i) {
                Some(b'h' | b'z' | b'j' | b't') => i += 1,
                Some(b'l' | b'w') => {
                    wide = true;
                    if fmt.get(i + 1) == Some(&b'l') {
                        long_long = true;
                        i += 1;
                    }
                    i += 1;
                }
                Some(b'I') if fmt.get(i + 1..i + 3) == Some(b"64") => {
                    long_long = true;
                    i += 3;
                }
                Some(b'I') if fmt.get(i + 1..i + 3) == Some(b"32") => i += 3,
                Some(b'I') => i += 1,
                _ => break,
            }
        }
        let Some(&conversion) = fmt.get(i) else { break };
        i += 1;
        let text = match conversion {
            b'd' | b'i' => {
                let v = next();
                let v = if long_long { v as i64 } else { i64::from(v as i32) };
                if plus && v >= 0 { format!("+{v}") } else { v.to_string() }
            }
            b'u' => if long_long { next().to_string() } else { (next() as u32).to_string() },
            b'x' => if long_long { format!("{:x}", next()) } else { format!("{:x}", next() as u32) },
            b'X' => if long_long { format!("{:X}", next()) } else { format!("{:X}", next() as u32) },
            b'o' => format!("{:o}", next() as u32),
            b'c' => char::from(next() as u8).to_string(),
            b'p' => format!("{:016X}", next()),
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' => format!("{:.*}", precision.unwrap_or(6), f64::from_bits(next())),
            b's' => {
                let p = next();
                let s = if wide { read_wstr(p) } else { read_str(p) };
                match precision {
                    Some(n) => s.chars().take(n).collect(),
                    None => s,
                }
            }
            b'S' => read_wstr(next()),
            b'C' => char::from_u32(next() as u16 as u32).unwrap_or('?').to_string(),
            // %n writes through its pointer: never done here, but it still
            // takes an argument.
            b'n' => {
                next();
                String::new()
            }
            other => {
                // Unknown conversion: assume it took an argument so the rest
                // stay aligned.
                next();
                format!("%{}", other as char)
            }
        };
        let pad = width.saturating_sub(text.chars().count());
        if left {
            out.push_str(&text);
            out.extend(std::iter::repeat_n(' ', pad));
        } else {
            let fill = if zero && !matches!(conversion, b's' | b'S' | b'c') { '0' } else { ' ' };
            out.extend(std::iter::repeat_n(fill, pad));
            out.push_str(&text);
        }
    }
    out
}

struct Sink {
    file: Option<std::fs::File>,
    last: String,
    repeats: u32,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

fn path() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("REVLINK_GAME_LOG") {
        return Some(p.into());
    }
    let hook = std::path::PathBuf::from(std::env::var_os("REVLINK_HOOK_LOG")?);
    let stem = hook.file_stem()?.to_string_lossy().into_owned();
    Some(hook.with_file_name(format!("{stem}-game.log")))
}

/// Milliseconds of the day (UTC), so the two cabinets' traces line up.
fn stamp() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) % 86_400_000;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// One line of the game's log. Runs of the same line are written once with
/// a count, so per-frame messages do not swamp the trace.
pub fn write(level: u32, text: &str) {
    let text = text.trim_end_matches(['\n', '\r']);
    let mut guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    let sink = guard.get_or_insert_with(|| Sink {
        file: path().and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok()),
        last: String::new(),
        repeats: 0,
    });
    let Some(file) = sink.file.as_mut() else { return };
    if text == sink.last {
        sink.repeats += 1;
        return;
    }
    if sink.repeats > 0 {
        let _ = writeln!(file, "{}           (previous line repeated {} more times)", stamp(), sink.repeats);
    }
    let _ = writeln!(file, "{} L{level} {text}", stamp());
    sink.last = text.to_owned();
    sink.repeats = 0;
}

#[cfg(test)]
mod tests {
    use super::format;

    fn run(fmt: &str, args: &[u64]) -> String {
        let mut it = args.iter().copied();
        format(fmt.as_bytes(), || it.next().unwrap_or(0), |p| format!("<s{p}>"), |p| format!("<w{p}>"))
    }

    #[test]
    fn integers_and_strings() {
        assert_eq!(run("%s:%d\n", &[7, 42]), "<s7>:42\n");
        assert_eq!(run("%d %u %x %X", &[(-5i32) as u32 as u64, 3_000_000_000, 255, 255]), "-5 3000000000 ff FF");
        assert_eq!(run("%lld %I64u", &[(-1i64) as u64, 5]), "-1 5");
        assert_eq!(run("%ls %S", &[1, 2]), "<w1> <w2>");
    }

    #[test]
    fn bad_widths_and_unusual_conversions() {
        assert_eq!(run("[%*d]", &[(-3i32) as u32 as u64, 7]), "[7  ]");
        assert_eq!(run("%*d", &[(i32::MAX) as u32 as u64, 1]).len(), super::MAX_WIDTH);
        assert_eq!(run("%99999999999999999999d", &[1]).len(), super::MAX_WIDTH);
        assert_eq!(run("%.*f", &[(-1i32) as u32 as u64, 2.5f64.to_bits()]), "2.500000");
        assert_eq!(run("%I32d", &[5]), "5");
        assert_eq!(run("%n%d", &[5, 6]), "6");
    }

    #[test]
    fn non_ascii_text() {
        assert_eq!(format("乱入 %d".as_bytes(), || 3, |_| String::new(), |_| String::new()), "乱入 3");
        // Shift-JIS 「乱入」 (0x97 0x90 0x93 0xFC) is kept as escapes.
        assert_eq!(format(b"\x97\x90\x93\xfc %d", || 4, |_| String::new(), |_| String::new()), r"\x97\x90\x93\xfc 4");
    }

    #[test]
    fn width_precision_and_percent() {
        assert_eq!(run("[%5d][%-3d][%03d] 100%%", &[42, 7, 9]), "[   42][7  ][009] 100%");
        assert_eq!(run("%.2f", &[1.5f64.to_bits()]), "1.50");
        assert_eq!(run("%*d", &[4, 1]), "   1");
        assert_eq!(run("%.3s", &[9]), "<s9");
    }
}
