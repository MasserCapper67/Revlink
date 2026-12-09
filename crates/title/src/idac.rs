//! Initial D THE ARCADE (Season 5) game server, in the making.
//!
//! The game builds its URLs from the host ALL.Net hands out: `https://` +
//! host + `initiald/<Category>/<Command>` (seen: `Alive/Get`,
//! `Boot/GetConfigData`). It does not check certificates. For now every
//! request is logged in full (method, path, body). Every reply carries
//! `"status_code": "0"` (without it the game logs "undefined status code"
//! and goes offline); commands we don't know yet get only that, so their
//! requests can be studied.

use crate::Log;
use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

/// The address ALL.Net gives the game for this title; `rlhook` maps the
/// port to wherever [`IdacServer`] really listens.
pub const ADVERTISED_PORT: u16 = 10010;

pub struct IdacServer {
    server: Arc<tiny_http::Server>,
    addr: SocketAddr,
    worker: Option<std::thread::JoinHandle<()>>,
}

/// One request as text for the log: bodies that are not UTF-8 are shown in
/// hex (they may be compressed or encrypted).
fn describe(method: &str, url: &str, body: &[u8]) -> String {
    let text = match std::str::from_utf8(body) {
        Ok(t) => t.to_owned(),
        Err(_) => body.iter().take(512).map(|b| format!("{b:02x}")).collect(),
    };
    format!("idac {method} {url} ({} bytes) {text}", body.len())
}

/// `Boot/GetConfigData`: the shop's settings. Field names from the game's
/// strings (they follow `Boot/GetConfigData` in the exe); values as
/// ARTEMiS's Season 2 server (titles/idac, WTFPL) where it has them. No
/// server addresses (see below): the game then uses ALL.Net's host for the
/// title, which is this server. Events and rankings are left empty.
fn config_data() -> serde_json::Value {
    let mut reply = serde_json::json!({
        "status_code": "0",
        "free_continue_enable": 1,
        "free_continue_new": 1,
        "free_continue_play": 1,
        "difference_time_to_jp": 0,
        "asset_version": "1",
        "optional_version": "1",
        "disconnect_offset": 0,
        "boost_balance_version": "0",
        "time_release_number": "0",
        "play_stamp_enable": 1,
        "play_stamp_bonus_coin": 1,
        "gacha_chara_needs": 1,
        "both_win_system_control": 1,
        "subcard_system_congrol": 1,
        "server_maintenance_start_hour": 0,
        "server_maintenance_start_minutes": 0,
        "server_maintenance_end_hour": 0,
        "server_maintenance_end_minutes": 0,
    });
    // No `timerelease_no`: with it the game downloads time-release data
    // (`Boot/getTimereleaseData`), keeps our empty answer in
    // `appdata/SDGT/TimeRelease`, and later boots lose the game server.
    // No `domain_api_game` / `domain_matching` / echo / ping addresses:
    // the game keeps `domain_api_game` across boots, and in the forms we
    // tried (`https://127.0.0.1:10010/`, with and without ARTEMiS's
    // `/<version>/`) later boots could no longer build a URL ("Could not
    // resolve host: Alive") until the data folder was reset. Without them
    // it uses ALL.Net's host, which works.
    let more = serde_json::json!({
        "battle_gift_event_master": [],
        "round_event": [],
        "last_round_event": [],
        "last_round_event_ranking": [],
        "round_event_exp": [],
        "takeover_reward": [],
        "stamp_info": [],
        "subcard_judge": [{ "condition_id": 1, "lower_rank": 0, "higher_rank": 10, "condition_start": 2, "condition_end": 3 }],
        "special_promote": [{ "counter": 1, "online_rank_id": 1 }],
        "matching_id": 1,
        "ematching_id": 1,
        "matching_group": [{ "group_id": 1, "group_percent": 1 }],
        "timetrial_disp_date": 1_696_118_400,
        "buy_car_need_cash": 5000,
        "time_extension_limit": 1,
        "collabo_id": 0,
        "driver_debut_end_date": 1_861_920_000,
        "online_battle_campaign_status": 0,
        "theory_open_version": "1.30",
        "theory_close_version": "1.50",
        "league_flag": 0,
        "special_mode_data": {},
        "timetrial_event_data": {},
    });
    if let (Some(reply), serde_json::Value::Object(more)) = (reply.as_object_mut(), more) {
        reply.extend(more);
    }
    for n in 1..=8 {
        reply[format!("online_battle_param{n}")] = 1.into();
    }
    // Study aid: REVLINK_IDAC_CONFIG_KEEP=a,b keeps only those fields
    // (plus status_code), to find which one a later boot trips over.
    if let Ok(keep) = std::env::var("REVLINK_IDAC_CONFIG_KEEP")
        && let Some(map) = reply.as_object_mut()
    {
        map.retain(|key, _| key == "status_code" || keep.split(',').any(|k| k.trim() == key));
    }
    reply
}

/// The reply to one command. Unknown commands get only the status code,
/// which the game accepts as "nothing to say".
fn answer(url: &str, body: &[u8], now: u64) -> String {
    let request: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    // Anything before `initiald/` is ignored (ARTEMiS's servers put a
    // version there).
    let path = url.split('?').next().unwrap_or_default();
    let command = path.split_once("initiald/").map_or(path, |(_, c)| c);
    let reply = match command {
        // Field names from the game's strings, values as in ARTEMiS
        // (titles/idac, Seasons 1 and 2): lock_result 1 = the card is free
        // to play. Every player is new until saves exist.
        "Login/CheckLock" => {
            let id = request["id"].as_u64().unwrap_or_default();
            serde_json::json!({
                "status_code": "0",
                "lock_result": 1,
                "lock_date": now,
                "session": id.to_string(),
                "shared_security_key": "a",
                "session_procseq": "a",
                "new_player": 1,
                "server_status": 1,
            })
        }
        "Boot/GetConfigData" => config_data(),
        // Every name is allowed (ng_flag 0); without the field the game
        // calls every name prohibited.
        "User/CheckNgWords" => serde_json::json!({ "status_code": "0", "ng_flag": 0 }),
        _ => serde_json::json!({ "status_code": "0" }),
    };
    reply.to_string()
}

fn serve(mut request: tiny_http::Request, log: &Log) {
    let mut body = Vec::new();
    let _ = request.as_reader().take(1 << 20).read_to_end(&mut body);
    let headers: Vec<String> = request
        .headers()
        .iter()
        .filter(|h| !["host", "accept", "content-length"].contains(&h.field.as_str().as_str().to_ascii_lowercase().as_str()))
        .map(|h| format!("{}: {}", h.field, h.value))
        .collect();
    log.line(&describe(request.method().as_str(), request.url(), &body));
    if !headers.is_empty() {
        log.line(&format!("  headers: {}", headers.join("; ")));
    }
    // Study aid: REVLINK_IDAC_OFFLINE=1 answers nothing useful, so the
    // game runs in its own offline mode (tells our data from the game's).
    if std::env::var_os("REVLINK_IDAC_OFFLINE").is_some() {
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let reply = answer(request.url(), &body, now);
    if reply.len() > 20 {
        log.line(&format!("  reply: {reply}"));
    }
    let response = tiny_http::Response::from_string(reply).with_header(tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).expect("valid header"));
    let _ = request.respond(response);
}

impl IdacServer {
    /// Starts on a free loopback port with the local CA's certificate.
    pub fn start(log: Log, pki_dir: &Path) -> std::io::Result<IdacServer> {
        let identity = crate::pki::billing_identity(pki_dir).map_err(std::io::Error::other)?;
        let ssl = tiny_http::SslConfig { certificate: identity.certificate_pem, private_key: identity.private_key_pem };
        let server = Arc::new(tiny_http::Server::https("127.0.0.1:0", ssl).map_err(std::io::Error::other)?);
        let addr = server.server_addr().to_ip().ok_or_else(|| std::io::Error::other("no TCP address"))?;
        let accepting = server.clone();
        let worker = std::thread::Builder::new().name("title-idac".into()).spawn(move || {
            for request in accepting.incoming_requests() {
                serve(request, &log);
            }
        })?;
        Ok(IdacServer { server, addr, worker: Some(worker) })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for IdacServer {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_free_to_play() {
        let reply: serde_json::Value = serde_json::from_str(&answer("/initiald/Login/CheckLock", br#"{"id":10001,"accesscode":"1","device_name":"INDTA"}"#, 7)).unwrap();
        assert_eq!(reply["status_code"], "0");
        assert_eq!(reply["lock_result"], 1);
        assert_eq!(reply["session"], "10001");
        assert_eq!(reply["lock_date"], 7);
        assert_eq!(answer("/000/initiald/Alive/Get", b"{}", 0), r#"{"status_code":"0"}"#);
        let config: serde_json::Value = serde_json::from_str(&answer("/initiald/Boot/GetConfigData", b"{}", 0)).unwrap();
        assert!(config.get("domain_api_game").is_none());
        assert_eq!(config["online_battle_param8"], 1);
        let ng: serde_json::Value = serde_json::from_str(&answer("/000/initiald/User/CheckNgWords", br#"{"check_string":"A"}"#, 0)).unwrap();
        assert_eq!(ng["ng_flag"], 0);
    }

    #[test]
    fn bodies_are_logged_as_text_or_hex() {
        assert_eq!(describe("POST", "/initiald/Alive/Get", b"{\"a\":1}"), "idac POST /initiald/Alive/Get (7 bytes) {\"a\":1}");
        assert_eq!(describe("POST", "/x", &[0xff, 0x01]), "idac POST /x (2 bytes) ff01");
    }
}
