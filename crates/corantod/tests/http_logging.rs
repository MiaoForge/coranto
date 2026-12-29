use std::collections::HashMap;
use std::net::SocketAddr;

use coranto_core::{CreateSessionRequest, LogFormat, LogLevel, SessionInfo};
use corantod::{start_server, DaemonConfig, LogHub, LogHubLayer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

struct HttpResponse {
    status: u16,
    headers: HashMap<String, Vec<String>>,
    body: String,
}

impl HttpResponse {
    fn first_header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }

    fn cookie_pair(&self) -> Option<String> {
        let set_cookie = self.first_header("set-cookie")?;
        Some(set_cookie.split(';').next()?.trim().to_owned())
    }
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect daemon");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    for (name, value) in headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .await
        .expect("write request headers");
    if !body_bytes.is_empty() {
        stream
            .write_all(body_bytes)
            .await
            .expect("write request body");
    }

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = text.split_once("\r\n\r\n").expect("http header separator");
    let mut lines = head.lines();
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status code");

    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            map.entry(k.trim().to_ascii_lowercase())
                .or_default()
                .push(v.trim().to_owned());
        }
    }

    HttpResponse {
        status,
        headers: map,
        body: body_part.to_owned(),
    }
}

async fn establish_session(addr: SocketAddr, secret: &str) -> String {
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(secret.to_owned()),
    })
    .expect("serialize session request");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 200, "session create body: {}", resp.body);
    let _info: SessionInfo = serde_json::from_str(&resp.body).expect("decode SessionInfo");
    resp.cookie_pair().expect("session cookie")
}

#[tokio::test(flavor = "current_thread")]
async fn routine_http_success_requests_are_debug_not_info() {
    let hub = LogHub::in_memory(LogLevel::Info, LogFormat::Text);
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("info"))
        .with(LogHubLayer::new(hub.clone()));
    tracing::subscriber::set_global_default(subscriber).expect("install global subscriber");

    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("coranto.db")),
        log_hub: Some(hub.clone()),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let addr = handle.addr();
    let cookie = establish_session(addr, handle.bootstrap_secret()).await;

    let ok_info = send_http(addr, "GET", "/api/v1/info", &[("Cookie", &cookie)], None).await;
    assert_eq!(ok_info.status, 200);
    let ok_logs = send_http(addr, "GET", "/api/v1/logs", &[("Cookie", &cookie)], None).await;
    assert_eq!(ok_logs.status, 200);
    let rejected = send_http(addr, "GET", "/api/v1/logs", &[], None).await;
    assert_eq!(rejected.status, 401);

    let captured = hub.query(None, Some("http"), None, Some(50));
    assert!(
        !captured
            .entries
            .iter()
            .any(|e| e.message == "http request completed"),
        "routine 2xx HTTP requests must not appear in info logs: {:?}",
        captured.entries
    );
    assert!(
        captured
            .entries
            .iter()
            .any(|e| e.message == "http request rejected" && e.level == LogLevel::Warn),
        "expected 4xx HTTP rejection to remain logged at warn: {:?}",
        captured.entries
    );

    handle.shutdown().await.expect("shutdown");
}
