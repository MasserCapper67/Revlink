//! Billing service: the daemon reports its play counter here over HTTPS
//! and expects a signed allowance in return. Nothing is charged or
//! counted; the reply always grants the same generous limit.
//!
//! Requests are raw-deflate compressed lines of `key=value&...` pairs.
//! Replies are plain text in the same form. Two reply fields are RSA-SHA1
//! signatures made with the billing key generated on this machine, whose
//! public half the game folder holds as `DEVICE/billing.pub`.

use crate::Log;
use crate::allnet::{field, parse_form};
use rsa::PrivateKey;
use sha1::{Digest, Sha1};
use std::io::Read;

const MAX_BODY: u64 = 64 * 1024;
/// Play counter value at which the cabinet would lock.
const PLAY_LIMIT: i32 = 1024;
/// High half: billing mode. Low half: how close to the limit the daemon
/// gets before it checks in again.
const NEAR_FULL: i32 = 0x0001_0200;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Signature over a 32-bit value bound to one keychip: the value, then
/// the keychip id, in a 15-byte buffer.
fn sign(key: &PrivateKey, value: i32, keychip: &str) -> Option<String> {
    let mut message = [0u8; 15];
    message[..4].copy_from_slice(&value.to_le_bytes());
    let id = keychip.as_bytes();
    let len = id.len().min(11);
    message[4..4 + len].copy_from_slice(&id[..len]);
    let digest = Sha1::digest(message);
    key.sign(rsa::Pkcs1v15Sign::new::<Sha1>(), &digest).ok().map(|s| hex(&s))
}

/// The reply to a billing check-in from `keychip`.
pub fn reply(key: &PrivateKey, keychip: &str) -> Option<String> {
    Some(format!(
        "result=0&waittime=100&linelimit=1&message=&playlimit={PLAY_LIMIT}&playlimitsig={}\
         &protocolver=1.000&nearfull={NEAR_FULL}&nearfullsig={}&fixlogcnt=0&fixinterval=5\
         &playhistory=000000/0:000000/0:000000/0\r\n",
        sign(key, PLAY_LIMIT, keychip)?,
        sign(key, NEAR_FULL, keychip)?
    ))
}

pub fn handle(mut request: tiny_http::Request, key: &PrivateKey, log: &Log) {
    let path = request.url().split('?').next().unwrap_or_default().trim_end_matches('/').to_owned();
    let mut text = String::new();
    let readable = flate2::read::DeflateDecoder::new(request.as_reader().take(MAX_BODY))
        .take(MAX_BODY)
        .read_to_string(&mut text)
        .is_ok();
    log.line(&format!(
        "billing {} {path} -> {}",
        request.method(),
        if readable { text.trim().replace("\r\n", " | ") } else { "<unreadable body>".into() }
    ));
    let first = parse_form(text.lines().next().unwrap_or_default());
    let answer = (readable && path == "/request").then(|| reply(key, field(&first, "keychipid"))).flatten();
    let result = match answer {
        Some(answer) => {
            log.line(&format!("  reply: {}", answer.trim()));
            let header = tiny_http::Header::from_bytes("Content-Type", "text/plain").expect("static header is valid");
            request.respond(tiny_http::Response::from_data(answer.into_bytes()).with_header(header))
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
    use crate::allnet::{field, parse_form};

    #[test]
    fn reply_is_signed_for_the_keychip() {
        let key = PrivateKey::new(&mut rand::rng(), 1024).unwrap();
        let text = reply(&key, "A69E01A8888").unwrap();
        assert!(text.ends_with("\r\n"));
        let form = parse_form(&text);
        assert_eq!(field(&form, "result"), "0");
        assert_eq!(field(&form, "playlimit"), "1024");

        let signature: Vec<u8> = field(&form, "playlimitsig")
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        let mut message = [0u8; 15];
        message[..4].copy_from_slice(&1024i32.to_le_bytes());
        message[4..].copy_from_slice(b"A69E01A8888");
        let scheme = rsa::Pkcs1v15Sign::new::<Sha1>();
        key.to_public_key().verify(scheme, &Sha1::digest(message), &signature).expect("signature verifies");
        // Bound to the keychip: another id does not verify.
        message[4..].copy_from_slice(b"A69E01A9999");
        let scheme = rsa::Pkcs1v15Sign::new::<Sha1>();
        assert!(key.to_public_key().verify(scheme, &Sha1::digest(message), &signature).is_err());
    }
}
