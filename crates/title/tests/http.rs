//! Talks to a running title server over real HTTP.

use std::io::{Read, Write};
use std::net::TcpStream;
use revlink_title::allnet::{dfi_encode, field, parse_form};
use revlink_title::{Log, TitleServer};

/// Minimal HTTP/1.1 POST; returns (status line, headers, body).
fn post(server: &TitleServer, path: &str, pragma: Option<&str>, body: &[u8]) -> (String, String, Vec<u8>) {
    let mut stream = TcpStream::connect(server.http_addr()).unwrap();
    let pragma = pragma.map(|p| format!("Pragma: {p}\r\n")).unwrap_or_default();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: naominet.jp\r\n{pragma}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("a header terminator");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let (status, headers) = head.split_once("\r\n").unwrap_or((&head, ""));
    (status.to_owned(), headers.to_owned(), raw[split + 4..].to_vec())
}

#[test]
fn power_on_with_and_without_dfi() {
    let dir = std::env::temp_dir().join(format!("revlink-title-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log_path = dir.join("title.log");
    let server = TitleServer::start(Log::to_file(&log_path), &dir, &dir.join("pki")).unwrap();
    assert_eq!(
        server.port_map(),
        format!(
            "80={},8443={},22345={},10000={},10001={},10003={}",
            server.http_addr().port(),
            server.billing_addr().port(),
            server.aimedb_addr().port(),
            server.idz_addr().port(),
            server.echo_addr().port(),
            server.echo_addr().port()
        )
    );

    let request = "game_id=SDDF&ver=2.30&serial=A69E01A8888&format_ver=3&token=99";
    let (status, headers, body) = post(&server, "/sys/servlet/PowerOn", Some("DFI"), &dfi_encode(request));
    assert!(status.contains("200"), "{status}");
    assert!(headers.to_ascii_lowercase().contains("content-type: text/plain"), "{headers}");
    // The reply is a plain form even though the request was wrapped.
    let text = String::from_utf8(body).expect("a plain-text reply");
    assert!(text.ends_with('\n'));
    let reply = parse_form(&text);
    assert_eq!(field(&reply, "stat"), "1");
    assert_eq!(field(&reply, "token"), "99");
    assert_eq!(field(&reply, "host"), "127.0.0.1:10000");

    let (status, _, body) = post(&server, "/sys/servlet/DownloadOrder", None, b"serial=XYZ");
    assert!(status.contains("200"), "{status}");
    assert_eq!(String::from_utf8(body).unwrap(), "stat=1&serial=XYZ\n");

    // The attract screen's news download must succeed with a non-empty body,
    // or the game's download job leaks its lock and the next screen hangs.
    let mut stream = TcpStream::connect(server.http_addr()).unwrap();
    stream
        .write_all(b"GET /news/news80JP.txt HTTP/1.1\r\nHost: 172.31.255.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, news) = raw.split_once("\r\n\r\n").expect("a header terminator");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(!news.is_empty(), "an empty news file counts as a failed download");

    let (status, _, _) = post(&server, "/elsewhere", None, b"");
    assert!(status.contains("404"), "{status}");
    let (status, _, _) = post(&server, "/sys/servlet/PowerOn", Some("DFI"), b"garbage");
    assert!(status.contains("404"), "{status}");

    drop(server);
    let log = std::fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("/sys/servlet/PowerOn dfi=true -> game_id=SDDF"), "{log}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The cabinet's 2018 daemon only offers TLS 1.2 with RSA key exchange and
/// sends no server name. Billing must still answer it.
#[test]
fn billing_accepts_the_daemons_tls_hello() {
    use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode, SslVersion};
    let dir = std::env::temp_dir().join(format!("revlink-billing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let server = TitleServer::start(Log::disabled(), &dir, &dir.join("pki")).unwrap();

    let mut builder = SslConnector::builder(SslMethod::tls()).unwrap();
    builder.set_min_proto_version(Some(SslVersion::TLS1_2)).unwrap();
    builder.set_max_proto_version(Some(SslVersion::TLS1_2)).unwrap();
    builder.set_cipher_list("AES256-GCM-SHA384:AES128-SHA").unwrap();
    builder.set_verify(SslVerifyMode::NONE);
    let connector = builder.build();
    let tcp = TcpStream::connect(server.billing_addr()).unwrap();
    let mut config = connector.configure().unwrap();
    config.set_use_server_name_indication(false);
    config.set_verify_hostname(false);
    let mut tls = config.connect("localhost", tcp).expect("handshake with RSA key exchange");

    let mut body = Vec::new();
    flate2::write::DeflateEncoder::new(&mut body, flate2::Compression::default())
        .write_all(b"keychipid=A69E01A8888&playcnt=1\r\n")
        .unwrap();
    let head = format!("POST /request/ HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    tls.write_all(head.as_bytes()).unwrap();
    tls.write_all(&body).unwrap();
    let mut raw = Vec::new();
    let _ = tls.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("result=0") && text.contains("playlimitsig="), "{text}");
    drop(server);
    std::fs::remove_dir_all(&dir).unwrap();
}
