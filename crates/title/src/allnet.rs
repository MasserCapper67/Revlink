//! ALL.Net startup service.
//!
//! Requests and responses are `key=value&...` forms. When the request
//! carries `Pragma: DFI` the form is zlib-compressed and then base64
//! encoded. Replies are always sent unwrapped.

use crate::Log;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

/// Largest request body accepted. Real ones are a few hundred bytes.
const MAX_BODY: u64 = 64 * 1024;

pub type Form = Vec<(String, String)>;

pub fn parse_form(text: &str) -> Form {
    text.trim()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

pub fn field<'a>(form: &'a Form, key: &str) -> &'a str {
    form.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v)
}

fn render_form(fields: &[(&str, String)]) -> String {
    fields.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

pub fn dfi_decode(body: &[u8]) -> Option<String> {
    let compact: Vec<u8> = body.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    let compressed = STANDARD.decode(compact).ok()?;
    let mut text = String::new();
    // Bounded: a tiny request must not be able to inflate without limit.
    flate2::read::ZlibDecoder::new(&compressed[..]).take(MAX_BODY).read_to_string(&mut text).ok()?;
    Some(text)
}

pub fn dfi_encode(text: &str) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text.as_bytes()).expect("writing to memory cannot fail");
    let compressed = encoder.finish().expect("writing to memory cannot fail");
    STANDARD.encode(compressed).into_bytes()
}

/// Broken-down UTC time: (year, month, day, hour, minute, second).
pub fn utc_parts(unix_seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (unix_seconds / 86400) as i64;
    let rest = (unix_seconds % 86400) as u32;
    // Civil-from-days (Howard Hinnant's algorithm), valid for the whole
    // range a clock can plausibly report.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day, rest / 3600, rest % 3600 / 60, rest % 60)
}

/// Where a game's title server is, by game id.
fn title_host(game_id: &str) -> String {
    match game_id {
        "SDGT" => format!("127.0.0.1:{}", crate::idac::ADVERTISED_PORT),
        _ => "127.0.0.1:10000".to_owned(),
    }
}

/// Answer to `PowerOn`: tells the cabinet it is authorised and where its
/// title server lives. The layout depends on the format version the game
/// asked with.
pub fn power_on(request: &Form, title_host: &str, now: u64) -> String {
    let (year, month, day, hour, minute, second) = utc_parts(now);
    let mut fields: Vec<(&str, String)> = vec![
        ("stat", "1".into()),
        ("uri", String::new()),
        ("host", title_host.into()),
        ("place_id", "0123".into()),
        ("name", "revlink".into()),
        ("nickname", "revlink".into()),
        ("region0", "1".into()),
        ("region_name0", "W".into()),
        ("region_name1", "X".into()),
        ("region_name2", "Y".into()),
        ("region_name3", "Z".into()),
        ("country", "JPN".into()),
    ];
    if field(request, "format_ver").starts_with('3') {
        fields.extend([
            ("allnet_id", "456".into()),
            ("client_timezone", "+0900".into()),
            ("utc_time", format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")),
            ("setting", String::new()),
            ("res_ver", "3".into()),
            ("token", field(request, "token").into()),
        ]);
    } else {
        fields.extend([
            ("year", year.to_string()),
            ("month", month.to_string()),
            ("day", day.to_string()),
            ("hour", hour.to_string()),
            ("minute", minute.to_string()),
            ("second", second.to_string()),
            ("setting", "1".into()),
            ("timezone", "+0900".into()),
            ("res_class", "PowerOnResponseV2".into()),
        ]);
    }
    render_form(&fields)
}

/// Answer to `DownloadOrder`: nothing to download.
pub fn download_order(request: &Form) -> String {
    render_form(&[("stat", "1".into()), ("serial", field(request, "serial").into())])
}

/// Body of the news file the attract screen asks for.
const NEWS: &str = "\r\n";

pub fn handle(mut request: tiny_http::Request, log: &Log) {
    let path = request.url().split('?').next().unwrap_or_default().to_owned();
    let dfi = request
        .headers()
        .iter()
        .any(|h| h.field.equiv("Pragma") && h.value.as_str().trim().eq_ignore_ascii_case("DFI"));
    let mut body = Vec::new();
    let read = request.as_reader().take(MAX_BODY).read_to_end(&mut body);
    let text = match (read, dfi) {
        (Err(_), _) => None,
        (Ok(_), true) => dfi_decode(&body),
        (Ok(_), false) => Some(String::from_utf8_lossy(&body).into_owned()),
    };
    log.line(&format!("{} {path} dfi={dfi} -> {}", request.method(), text.as_deref().unwrap_or("<unreadable body>")));

    // The attract screen downloads a news file. The game's download job
    // only releases its lock on success; after four failed attempts (a 404,
    // or an empty body, which it counts as failed) it returns still holding
    // it, and the next screen change then waits for that lock forever. So
    // the news file must exist and must not be empty.
    if request.method() == &tiny_http::Method::Get && path.starts_with("/news/") {
        log.line("  reply: news");
        let header = tiny_http::Header::from_bytes("Content-Type", "text/plain").expect("static header is valid");
        if let Err(e) = request.respond(tiny_http::Response::from_data(NEWS.as_bytes()).with_header(header)) {
            log.line(&format!("  could not send the reply: {e}"));
        }
        return;
    }

    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let reply = text.map(|t| parse_form(&t)).and_then(|form| match path.as_str() {
        // Port 10000 is where Initial D Zero expects its user database;
        // Initial D THE ARCADE (SDGT) gets its own game server.
        "/sys/servlet/PowerOn" => Some(power_on(&form, &title_host(field(&form, "game_id")), now)),
        "/sys/servlet/DownloadOrder" => Some(download_order(&form)),
        _ => None,
    });
    let result = match reply {
        Some(reply) => {
            log.line(&format!("  reply: {reply}"));
            // The form always ends in a newline, inside the wrapping when
            // there is one. The daemon times out on anything else.
            // Replies go out as a plain form even when the request was
            // DFI-wrapped: that is what the reference server for these
            // titles does, and the 2018 daemon reads a wrapped reply as a
            // form with no fields (it then fails its clock sync, 8114).
            let data = (reply + "\n").into_bytes();
            let header =
                tiny_http::Header::from_bytes("Content-Type", "text/plain").expect("static header is valid");
            request.respond(tiny_http::Response::from_data(data).with_header(header))
        }
        None => {
            log.line("  reply: 404");
            request.respond(tiny_http::Response::empty(404))
        }
    };
    if let Err(e) = result {
        log.line(&format!("  could not send the reply: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dfi_round_trip() {
        let text = "game_id=SDDF&ver=2.30&serial=A69E01A8888&format_ver=3&token=42";
        assert_eq!(dfi_decode(&dfi_encode(text)).as_deref(), Some(text));
        assert_eq!(dfi_decode(b"!!! not base64 !!!"), None);
        assert_eq!(dfi_decode(&STANDARD.encode("not zlib").into_bytes()), None);
    }

    #[test]
    fn forms() {
        let form = parse_form("a=1&b=&c&d=x=y\r\n");
        assert_eq!(field(&form, "a"), "1");
        assert_eq!(field(&form, "b"), "");
        assert_eq!(field(&form, "c"), "");
        assert_eq!(field(&form, "d"), "x=y");
        assert_eq!(field(&form, "missing"), "");
    }

    #[test]
    fn calendar() {
        assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_parts(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(utc_parts(1_794_348_005), (2026, 11, 10, 22, 0, 5));
        assert_eq!(utc_parts(4_102_444_799), (2099, 12, 31, 23, 59, 59));
    }

    #[test]
    fn power_on_formats() {
        let v3 = power_on(&parse_form("format_ver=3&token=777"), "h:1", 1_794_348_005);
        assert!(v3.starts_with("stat=1&uri=&host=h:1&"));
        assert!(v3.ends_with("utc_time=2026-11-10T22:00:05Z&setting=&res_ver=3&token=777"));
        let v2 = power_on(&parse_form("game_id=SDDF"), "h:1", 1_794_348_005);
        assert!(v2.contains("&year=2026&month=11&day=10&hour=22&minute=0&second=5&"));
        assert!(v2.ends_with("res_class=PowerOnResponseV2"));
        assert_eq!(download_order(&parse_form("serial=ABC")), "stat=1&serial=ABC");
    }
}
