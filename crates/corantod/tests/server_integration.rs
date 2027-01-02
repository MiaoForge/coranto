use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use coranto_core::{
    ApiErrorBody, ConfirmCheckResponse, CreateSessionRequest, DaemonHealth, DaemonInfo,
    SessionInfo, WsClientMessage, WsServerEvent, API_VERSION,
};
use corantod::{
    ensure_private_dir, start_server, write_secret_file, DaemonConfig, DaemonError, DaemonHandle,
};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{COOKIE, HOST, ORIGIN};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;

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
        let pair = set_cookie.split(';').next()?.trim();
        Some(pair.to_owned())
    }
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to corantod");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    let mut has_host = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    stream.write_all(req.as_bytes()).await.expect("write head");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let raw_str = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = raw_str
        .split_once("\r\n\r\n")
        .expect("HTTP response separator");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");

    let mut header_map: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            header_map
                .entry(k.trim().to_ascii_lowercase())
                .or_default()
                .push(v.trim().to_owned());
        }
    }

    HttpResponse {
        status,
        headers: header_map,
        body: body_part.to_owned(),
    }
}

struct TestDaemon {
    handle: DaemonHandle,
    _db_dir: tempfile::TempDir,
}

impl std::ops::Deref for TestDaemon {
    type Target = DaemonHandle;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

impl TestDaemon {
    async fn shutdown(self) -> Result<(), DaemonError> {
        self.handle.shutdown().await
    }
}

async fn start_test_daemon(static_dir: PathBuf) -> TestDaemon {
    start_test_daemon_with(static_dir, Vec::new(), Duration::from_secs(300)).await
}

async fn start_test_daemon_with(
    static_dir: PathBuf,
    trusted_origins: Vec<String>,
    session_ttl: Duration,
) -> TestDaemon {
    let db_dir = tempfile::tempdir().expect("db tempdir");
    let db_path = db_dir.path().join("coranto-test.db");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir,
        bootstrap_secret: Some("test-bootstrap-secret".to_owned()),
        session_ttl,
        db_path: Some(db_path),
        trusted_origins,
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start test daemon");
    TestDaemon {
        handle,
        _db_dir: db_dir,
    }
}

async fn create_session(addr: SocketAddr, host: &str, origin: &str) -> (String, SessionInfo) {
    let payload = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("test-bootstrap-secret".to_owned()),
    })
    .expect("serialize");
    let res = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Host", host), ("Origin", origin)],
        Some(&payload),
    )
    .await;
    assert_eq!(res.status, 200, "unexpected session body: {}", res.body);
    let set_cookie = res.first_header("set-cookie").expect("Set-Cookie header");
    assert!(
        set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"),
        "cookie missing security flags: {set_cookie}"
    );
    let cookie = res.cookie_pair().expect("cookie pair");
    let info: SessionInfo = serde_json::from_str(&res.body).expect("SessionInfo json");
    let cookie_val = cookie.split_once('=').expect("k=v").1;
    assert!(
        !res.body.contains(cookie_val),
        "session ID must never be echoed in JSON body"
    );
    (cookie, info)
}

#[tokio::test]
async fn refuses_non_loopback_bind_without_opt_in() {
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
        allow_non_loopback: false,
        ..DaemonConfig::default()
    };
    let err = match start_server(config).await {
        Ok(_) => panic!("non-loopback bind must be refused"),
        Err(err) => err,
    };
    assert!(
        matches!(err, DaemonError::NonLoopbackBindRefused(_)),
        "got {err:?}"
    );
}

#[tokio::test]
async fn refuses_wildcard_bind_even_with_non_loopback_opt_in() {
    for addr in [
        SocketAddr::from(([0, 0, 0, 0], 0)),
        SocketAddr::from(([0u16; 8], 0)),
    ] {
        let config = DaemonConfig {
            bind_addr: addr,
            allow_non_loopback: true,
            ..DaemonConfig::default()
        };
        let err = match start_server(config).await {
            Ok(_) => panic!("wildcard bind `{addr}` must be refused"),
            Err(err) => err,
        };
        assert!(
            matches!(err, DaemonError::InvalidConfig(ref msg) if msg.contains("wildcard")),
            "expected InvalidConfig for `{addr}`, got {err:?}"
        );
    }
}

#[tokio::test]
async fn enforces_same_origin_by_default_and_supports_explicit_trusted_origins() {
    let missing_dir = tempfile::tempdir().expect("tempdir").path().join("missing");
    let handle = start_test_daemon(missing_dir.clone()).await;
    let addr = handle.addr();

    // Direct 127.0.0.1 same-origin access.
    let direct_host = addr.to_string();
    let direct_origin = format!("http://{direct_host}");
    let res = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[("Host", &direct_host), ("Origin", &direct_origin)],
        None,
    )
    .await;
    assert_eq!(res.status, 200);
    assert!(res.first_header("access-control-allow-origin").is_none());

    // Simulated SSH local port forward (`ssh -L 13737:127.0.0.1:<port>`): matching Host+Origin.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[
            ("Host", "localhost:13737"),
            ("Origin", "http://localhost:13737"),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 200);

    // IPv6 loopback matching Host+Origin.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[("Host", "[::1]:13737"), ("Origin", "http://[::1]:13737")],
        None,
    )
    .await;
    assert_eq!(res.status, 200);

    // Effective port normalization: default HTTP port 80 matches explicit `:80`.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[("Host", "localhost"), ("Origin", "http://localhost:80")],
        None,
    )
    .await;
    assert_eq!(res.status, 200);

    // Cross-port localhost Origin and Tauri origins are REJECTED by default!
    for (host, origin) in [
        ("localhost:13737", "http://localhost:9999"),
        (&*direct_host, "http://localhost:5173"),
        ("localhost:3737", "tauri://localhost"),
        ("localhost:3737", "http://tauri.localhost"),
    ] {
        let res = send_http(
            addr,
            "GET",
            "/api/v1/health",
            &[("Host", host), ("Origin", origin)],
            None,
        )
        .await;
        assert_eq!(
            res.status, 403,
            "expected default rejection for host={host}, origin={origin}: {}",
            res.body
        );
        let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
        assert_eq!(err.code, "invalid_origin");
    }

    // Authenticated cookie from localhost:13737 CANNOT be used by localhost:9999 (API or WS).
    let (cookie, session) = create_session(addr, "localhost:13737", "http://localhost:13737").await;
    let res = send_http(
        addr,
        "GET",
        "/api/v1/info",
        &[
            ("Host", "localhost:13737"),
            ("Origin", "http://localhost:9999"),
            ("Cookie", &cookie),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 403);

    let res = send_http(
        addr,
        "POST",
        "/api/v1/confirm/check",
        &[
            ("Host", "localhost:13737"),
            ("Origin", "http://localhost:9999"),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &session.csrf_token),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 403);

    let ws_url = format!("ws://{addr}/api/v1/ws");
    let mut bad_ws_req = ws_url.into_client_request().expect("ws req");
    bad_ws_req
        .headers_mut()
        .insert(HOST, HeaderValue::from_static("localhost:13737"));
    bad_ws_req
        .headers_mut()
        .insert(ORIGIN, HeaderValue::from_static("http://localhost:9999"));
    bad_ws_req
        .headers_mut()
        .insert(COOKIE, HeaderValue::from_str(&cookie).expect("cookie"));
    assert!(
        tokio_tungstenite::connect_async(bad_ws_req).await.is_err(),
        "cross-port localhost WS upgrade must be rejected by default"
    );

    handle.shutdown().await.expect("clean shutdown");

    // With explicit trusted origins, rewritten-Host Vite proxy & Tauri shell work.
    let trusted_handle = start_test_daemon_with(
        missing_dir,
        vec![
            "http://localhost:5173".to_owned(),
            "tauri://localhost".to_owned(),
        ],
        Duration::from_secs(300),
    )
    .await;
    let trusted_addr = trusted_handle.addr();
    let trusted_host = trusted_addr.to_string();

    let (vite_cookie, _) =
        create_session(trusted_addr, &trusted_host, "http://localhost:5173").await;
    let res = send_http(
        trusted_addr,
        "GET",
        "/api/v1/health",
        &[("Host", &trusted_host), ("Origin", "tauri://localhost")],
        None,
    )
    .await;
    assert_eq!(res.status, 200);

    let vite_ws_url = format!("ws://{trusted_addr}/api/v1/ws");
    let mut vite_ws_req = vite_ws_url.into_client_request().expect("vite ws req");
    vite_ws_req
        .headers_mut()
        .insert(HOST, HeaderValue::from_str(&trusted_host).expect("host"));
    vite_ws_req
        .headers_mut()
        .insert(ORIGIN, HeaderValue::from_static("http://localhost:5173"));
    vite_ws_req
        .headers_mut()
        .insert(COOKIE, HeaderValue::from_str(&vite_cookie).expect("cookie"));
    let (mut ws, _) = tokio_tungstenite::connect_async(vite_ws_req)
        .await
        .expect("explicitly trusted Vite origin WS must succeed");
    let ready = ws.next().await.expect("ready").expect("ws ok");
    assert!(matches!(ready, WsMessage::Text(_)));
    trusted_handle.shutdown().await.expect("shutdown trusted");
}

#[tokio::test]
async fn rejects_invalid_host_origin_and_missing_origin_on_sensitive_routes() {
    let missing_dir = tempfile::tempdir().expect("tempdir").path().join("missing");
    let handle = start_test_daemon(missing_dir).await;
    let addr = handle.addr();

    // Invalid Host header.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[("Host", "evil.example")],
        None,
    )
    .await;
    assert_eq!(res.status, 403);
    let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
    assert_eq!(err.code, "invalid_host");

    // Invalid Origin headers.
    for bad_origin in [
        "https://evil.example",
        "null",
        "http://localhost.evil.com",
        "http://localhost@evil.com",
    ] {
        let res = send_http(
            addr,
            "GET",
            "/api/v1/health",
            &[("Origin", bad_origin)],
            None,
        )
        .await;
        assert_eq!(res.status, 403, "origin {bad_origin} must be rejected");
        let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
        assert_eq!(err.code, "invalid_origin");
    }

    // Missing Origin on bootstrap endpoint.
    let payload = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("test-bootstrap-secret".to_owned()),
    })
    .expect("serialize");
    let res = send_http(addr, "POST", "/api/v1/auth/session", &[], Some(&payload)).await;
    assert_eq!(res.status, 403);
    let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
    assert_eq!(err.code, "origin_required");

    // Missing Origin on confirm endpoint.
    let res = send_http(addr, "POST", "/api/v1/confirm/check", &[], None).await;
    assert_eq!(res.status, 403);
    let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
    assert_eq!(err.code, "origin_required");

    // Missing Origin on WebSocket endpoint.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/ws",
        &[
            ("Connection", "Upgrade"),
            ("Upgrade", "websocket"),
            ("Sec-WebSocket-Version", "13"),
            ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 403);
    let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
    assert_eq!(err.code, "origin_required");

    handle.shutdown().await.expect("clean shutdown");
}

#[tokio::test]
async fn auth_flow_session_cookie_and_csrf_guards() {
    let missing_dir = tempfile::tempdir().expect("tempdir").path().join("missing");
    let handle = start_test_daemon(missing_dir).await;
    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");

    // Public health probe works without auth.
    let res = send_http(addr, "GET", "/api/v1/health", &[], None).await;
    assert_eq!(res.status, 200);
    let health: DaemonHealth = serde_json::from_str(&res.body).expect("health json");
    assert_eq!(health.status, "ok");
    assert_eq!(health.version, env!("CARGO_PKG_VERSION"));

    // Protected endpoints reject unauthenticated callers.
    assert_eq!(
        send_http(addr, "GET", "/api/v1/auth/session", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        send_http(addr, "GET", "/api/v1/info", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/confirm/check",
            &[("Host", &host), ("Origin", &origin)],
            None
        )
        .await
        .status,
        401
    );
    assert_eq!(
        send_http(
            addr,
            "GET",
            "/api/v1/ws",
            &[("Host", &host), ("Origin", &origin)],
            None
        )
        .await
        .status,
        401
    );

    // Wrong bootstrap secret rejected.
    let bad_payload = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("wrong-secret".to_owned()),
    })
    .expect("serialize");
    let res = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Host", &host), ("Origin", &origin)],
        Some(&bad_payload),
    )
    .await;
    assert_eq!(res.status, 401);

    // Valid bootstrap exchange.
    let (cookie, session) = create_session(addr, &host, &origin).await;

    // Session hydration endpoint returns the paired CSRF token for a valid cookie.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/auth/session",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(res.status, 200);
    let hydrated: SessionInfo = serde_json::from_str(&res.body).expect("SessionInfo json");
    assert_eq!(hydrated.csrf_token, session.csrf_token);
    assert_eq!(hydrated.expires_at_unix_secs, session.expires_at_unix_secs);

    // Mismatched Origin on GET /api/v1/auth/session is still rejected by host_origin_guard.
    let res = send_http(
        addr,
        "GET",
        "/api/v1/auth/session",
        &[
            ("Host", &host),
            ("Origin", "http://localhost:9999"),
            ("Cookie", &cookie),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 403);

    // Authenticated info endpoint succeeds.
    let res = send_http(addr, "GET", "/api/v1/info", &[("Cookie", &cookie)], None).await;
    assert_eq!(res.status, 200);
    let info: DaemonInfo = serde_json::from_str(&res.body).expect("DaemonInfo json");
    assert_eq!(info.name, "corantod");
    assert_eq!(info.api_version, API_VERSION);
    assert!(!info.static_assets_available);
    if let Some(identity) = &info.git_identity {
        assert!(identity.contains('<') && identity.contains('>'));
    }

    // Confirm check requires matching CSRF token.
    let res = send_http(
        addr,
        "POST",
        "/api/v1/confirm/check",
        &[("Host", &host), ("Origin", &origin), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(res.status, 403);

    let res = send_http(
        addr,
        "POST",
        "/api/v1/confirm/check",
        &[
            ("Host", &host),
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", "wrong-csrf"),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 403);

    let res = send_http(
        addr,
        "POST",
        "/api/v1/confirm/check",
        &[
            ("Host", &host),
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &session.csrf_token),
        ],
        None,
    )
    .await;
    assert_eq!(res.status, 200);
    let confirm: ConfirmCheckResponse =
        serde_json::from_str(&res.body).expect("ConfirmCheckResponse json");
    assert!(confirm.ok);

    handle.shutdown().await.expect("clean shutdown");
}

#[tokio::test]
async fn websocket_typed_ping_pong_and_graceful_shutdown() {
    let missing_dir = tempfile::tempdir().expect("tempdir").path().join("missing");
    let handle = start_test_daemon(missing_dir).await;
    let addr = handle.addr();
    let host = "localhost:13737";
    let origin = "http://localhost:13737";
    let (cookie, _session) = create_session(addr, host, origin).await;

    let url = format!("ws://{addr}/api/v1/ws");
    let mut request = url.into_client_request().expect("ws request");
    request
        .headers_mut()
        .insert(HOST, HeaderValue::from_static(host));
    request
        .headers_mut()
        .insert(ORIGIN, HeaderValue::from_static(origin));
    request.headers_mut().insert(
        COOKIE,
        HeaderValue::from_str(&cookie).expect("cookie header"),
    );

    let (mut ws, _resp) = tokio_tungstenite::connect_async(request)
        .await
        .expect("ws connect");

    let first = ws.next().await.expect("ready msg").expect("ws ok");
    let WsMessage::Text(text) = first else {
        panic!("expected text frame, got {first:?}");
    };
    let event: WsServerEvent = serde_json::from_str(&text).expect("WsServerEvent json");
    assert!(
        matches!(event, WsServerEvent::Ready { ref api_version, .. } if api_version == API_VERSION),
        "unexpected ready event: {event:?}"
    );

    let ping = serde_json::to_string(&WsClientMessage::Ping {
        nonce: Some("ping-42".to_owned()),
    })
    .expect("serialize ping");
    ws.send(WsMessage::Text(ping.into()))
        .await
        .expect("send ping");

    let reply = ws.next().await.expect("pong msg").expect("ws ok");
    let WsMessage::Text(text) = reply else {
        panic!("expected text pong, got {reply:?}");
    };
    let event: WsServerEvent = serde_json::from_str(&text).expect("WsServerEvent json");
    assert_eq!(
        event,
        WsServerEvent::Pong {
            nonce: Some("ping-42".to_owned())
        }
    );

    ws.send(WsMessage::Text("{not-json".into()))
        .await
        .expect("send invalid");
    let err_msg = ws.next().await.expect("err msg").expect("ws ok");
    let WsMessage::Text(text) = err_msg else {
        panic!("expected text error, got {err_msg:?}");
    };
    let event: WsServerEvent = serde_json::from_str(&text).expect("WsServerEvent json");
    assert!(matches!(event, WsServerEvent::Error { code, .. } if code == "invalid_message"));

    let shutdown_task = tokio::spawn(async move { handle.shutdown().await });
    let closed = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("ws close should arrive before timeout");
    match closed {
        Some(Ok(WsMessage::Close(Some(frame)))) => {
            assert_eq!(u16::from(frame.code), 1001);
        }
        Some(Ok(WsMessage::Close(None))) | None => {}
        other => panic!("expected close frame on shutdown, got {other:?}"),
    }
    shutdown_task
        .await
        .expect("shutdown task join")
        .expect("shutdown ok");
}

#[tokio::test]
async fn websocket_closes_when_session_ttl_expires() {
    let missing_dir = tempfile::tempdir().expect("tempdir").path().join("missing");
    // Open SQLite and complete handshake under normal time with a large TTL, then pause
    // and advance Tokio's clock past the TTL deterministically.
    let ttl = Duration::from_secs(600);
    let handle = start_test_daemon_with(missing_dir, Vec::new(), ttl).await;
    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let (cookie, _session) = create_session(addr, &host, &origin).await;

    let url = format!("ws://{addr}/api/v1/ws");
    let mut request = url.into_client_request().expect("ws request");
    request
        .headers_mut()
        .insert(HOST, HeaderValue::from_str(&host).expect("host"));
    request
        .headers_mut()
        .insert(ORIGIN, HeaderValue::from_str(&origin).expect("origin"));
    request
        .headers_mut()
        .insert(COOKIE, HeaderValue::from_str(&cookie).expect("cookie"));

    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("ws connect");
    let ready = ws.next().await.expect("ready msg").expect("ws ok");
    assert!(matches!(ready, WsMessage::Text(_)));

    // Confirm WS works before expiry.
    let ping = serde_json::to_string(&WsClientMessage::Ping {
        nonce: Some("pre-expiry".to_owned()),
    })
    .expect("serialize ping");
    ws.send(WsMessage::Text(ping.into()))
        .await
        .expect("send ping");
    let pong = ws.next().await.expect("pong msg").expect("ws ok");
    let WsMessage::Text(text) = pong else {
        panic!("expected text pong, got {pong:?}");
    };
    let event: WsServerEvent = serde_json::from_str(&text).expect("WsServerEvent json");
    assert_eq!(
        event,
        WsServerEvent::Pong {
            nonce: Some("pre-expiry".to_owned())
        }
    );

    // Deterministically advance past the session TTL after handshake and ping-pong succeed.
    tokio::time::pause();
    tokio::time::advance(ttl + Duration::from_secs(1)).await;
    tokio::time::resume();

    let closed = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("ws should close on session expiry");
    match closed {
        Some(Ok(WsMessage::Close(Some(frame)))) => {
            assert_eq!(u16::from(frame.code), 1008);
        }
        other => panic!("expected Close(1008) on expiry, got {other:?}"),
    }

    handle.shutdown().await.expect("clean shutdown");
}

#[tokio::test]
async fn static_assets_missing_and_present_modes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing_dir = temp.path().join("does-not-exist");
    let handle = start_test_daemon(missing_dir).await;
    let addr = handle.addr();
    assert!(!handle.static_assets_available());

    assert_eq!(
        send_http(addr, "GET", "/api/v1/health", &[], None)
            .await
            .status,
        200
    );
    let root = send_http(addr, "GET", "/", &[], None).await;
    assert_eq!(root.status, 503);
    assert!(root.body.contains("not built"));

    let unknown_api = send_http(addr, "GET", "/api/v1/unknown", &[], None).await;
    assert_eq!(unknown_api.status, 404);
    let err: ApiErrorBody = serde_json::from_str(&unknown_api.body).expect("ApiErrorBody json");
    assert_eq!(err.code, "not_found");

    let unknown_api_post = send_http(addr, "POST", "/api/other", &[], None).await;
    assert_eq!(unknown_api_post.status, 404);
    handle.shutdown().await.expect("shutdown missing mode");

    let static_dir = temp.path().join("dist");
    std::fs::create_dir_all(&static_dir).expect("create dist");
    std::fs::write(static_dir.join("index.html"), "<html>coranto-spa</html>").expect("write index");
    std::fs::write(static_dir.join("app.js"), "console.log('coranto');").expect("write js");

    let handle = start_test_daemon(static_dir).await;
    let addr = handle.addr();
    assert!(handle.static_assets_available());

    let asset = send_http(addr, "GET", "/app.js", &[], None).await;
    assert_eq!(asset.status, 200);
    assert!(asset.body.contains("console.log('coranto');"));

    // HTML navigation falls back to index.html with 200.
    let spa = send_http(
        addr,
        "GET",
        "/inbox/item-42",
        &[("Accept", "text/html,application/xhtml+xml")],
        None,
    )
    .await;
    assert_eq!(spa.status, 200);
    assert!(spa.body.contains("coranto-spa"));

    // Missing static assets return real 404 even when Accept includes text/html.
    let missing_js = send_http(
        addr,
        "GET",
        "/assets/missing.js",
        &[("Accept", "text/html,*/*")],
        None,
    )
    .await;
    assert_eq!(missing_js.status, 404);
    let err: ApiErrorBody = serde_json::from_str(&missing_js.body).expect("ApiErrorBody json");
    assert_eq!(err.code, "not_found");

    // Non-HTML request to an unknown route returns 404 instead of index.html.
    let non_html = send_http(
        addr,
        "GET",
        "/inbox/item-42",
        &[("Accept", "application/json")],
        None,
    )
    .await;
    assert_eq!(non_html.status, 404);

    let unknown_api = send_http(addr, "GET", "/api/v1/missing", &[], None).await;
    assert_eq!(unknown_api.status, 404);
    let err: ApiErrorBody = serde_json::from_str(&unknown_api.body).expect("ApiErrorBody json");
    assert_eq!(err.code, "not_found");

    handle.shutdown().await.expect("shutdown present mode");
}

#[test]
fn help_does_not_leak_bootstrap_secret_env() {
    let secret = "synthetic-secret-do-not-leak-xyz";
    let output = Command::new(env!("CARGO_BIN_EXE_corantod"))
        .arg("--help")
        .env("CORANTO_BOOTSTRAP_SECRET", secret)
        .output()
        .expect("run corantod --help");
    assert!(output.status.success(), "corantod --help failed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(secret) && !stderr.contains(secret),
        "bootstrap secret leaked in --help output"
    );
}

#[test]
#[cfg(unix)]
fn write_secret_file_replaces_0644_with_0600_and_rejects_symlink() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let private_dir = temp.path().join("run");
    ensure_private_dir(&private_dir).expect("ensure private dir");
    let dir_mode = std::fs::metadata(&private_dir)
        .expect("dir meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "private dir must be 0700");

    // Existing looser-permission file (0644) must be atomically replaced with 0600.
    let target = private_dir.join("bootstrap-secret");
    std::fs::write(&target, "old-secret").expect("write old secret");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).expect("chmod 0644");
    write_secret_file(&target, "new-secret").expect("atomic replace");
    let content = std::fs::read_to_string(&target).expect("read new secret");
    assert_eq!(content, "new-secret");
    let file_mode = std::fs::metadata(&target)
        .expect("file meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600, "secret file must be replaced with 0600");

    // Symlink target must be rejected without touching the link destination.
    let victim = temp.path().join("victim");
    std::fs::write(&victim, "untouched").expect("write victim");
    let symlink = private_dir.join("symlink-secret");
    std::os::unix::fs::symlink(&victim, &symlink).expect("create symlink");
    let err = write_secret_file(&symlink, "evil").expect_err("symlink target must fail");
    assert!(
        matches!(err, DaemonError::InvalidConfig(_)),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&victim).expect("read victim"),
        "untouched"
    );
}

#[tokio::test]
async fn shutdown_returns_despite_incomplete_http_request_body() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: temp.path().join("missing"),
        bootstrap_secret: Some("test-bootstrap-secret".to_owned()),
        session_ttl: Duration::from_secs(300),
        shutdown_grace: Duration::from_secs(10),
        db_path: Some(temp.path().join("coranto-test.db")),
        trusted_origins: Vec::new(),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start daemon");
    let addr = handle.addr();

    // Open a raw TCP connection and send headers with a nonzero Content-Length but no body.
    let mut stalled = TcpStream::connect(addr).await.expect("connect");
    let req = format!(
        "POST /api/v1/auth/session HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: 1024\r\n\r\n"
    );
    stalled
        .write_all(req.as_bytes())
        .await
        .expect("write partial request");
    stalled.flush().await.expect("flush partial request");

    // Confirm the server is actively serving and has accepted the stalled socket.
    let health = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[("Host", &addr.to_string())],
        None,
    )
    .await;
    assert_eq!(health.status, 200);

    // Pause clock, trigger shutdown, and deterministically advance past `shutdown_grace`.
    tokio::time::pause();
    let shutdown_task = tokio::spawn(async move { handle.shutdown().await });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();

    shutdown_task
        .await
        .expect("shutdown task join")
        .expect("shutdown must return once shutdown_grace elapses");

    // Verify the stalled connection task was actually aborted and the peer sees EOF/error
    // rather than an HTTP response if it tries to finish sending the body.
    let _ = stalled.write_all(&vec![b' '; 1024]).await;
    let mut resp = Vec::new();
    let read_res = tokio::time::timeout(Duration::from_secs(2), stalled.read_to_end(&mut resp))
        .await
        .expect("stalled socket must close after shutdown");
    match read_res {
        Ok(0) => {}
        Err(_) => {}
        Ok(n) => panic!(
            "aborted connection must not produce an HTTP response after shutdown (got {n} bytes: {})",
            String::from_utf8_lossy(&resp)
        ),
    }
    drop(stalled);
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn allows_configured_alternate_loopback_bind_ip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 2], 0)),
        allow_non_loopback: false,
        static_dir: temp.path().join("missing"),
        bootstrap_secret: Some("test-bootstrap-secret".to_owned()),
        db_path: Some(temp.path().join("coranto-test.db")),
        ..DaemonConfig::default()
    };
    let handle = start_server(config)
        .await
        .expect("start daemon on 127.0.0.2");
    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");

    let health = send_http(addr, "GET", "/api/v1/health", &[("Host", &host)], None).await;
    assert_eq!(health.status, 200, "unexpected body: {}", health.body);

    let (cookie, _session) = create_session(addr, &host, &origin).await;
    let url = format!("ws://{addr}/api/v1/ws");
    let mut request = url.into_client_request().expect("ws request");
    request
        .headers_mut()
        .insert(HOST, HeaderValue::from_str(&host).expect("host"));
    request
        .headers_mut()
        .insert(ORIGIN, HeaderValue::from_str(&origin).expect("origin"));
    request
        .headers_mut()
        .insert(COOKIE, HeaderValue::from_str(&cookie).expect("cookie"));

    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("ws connect on 127.0.0.2");
    let ready = ws.next().await.expect("ready msg").expect("ws ok");
    assert!(matches!(ready, WsMessage::Text(_)));

    // Unrelated alternate loopback IP must still be rejected.
    let other_host = format!("127.0.0.3:{}", addr.port());
    let rejected = send_http(
        addr,
        "GET",
        "/api/v1/health",
        &[("Host", &other_host)],
        None,
    )
    .await;
    assert_eq!(rejected.status, 403);

    handle.shutdown().await.expect("clean shutdown");
}

#[tokio::test]
async fn daemon_initializes_sqlite_wal_store_and_closes_cleanly() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("state").join("coranto.db");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: temp.path().join("missing-dist"),
        bootstrap_secret: Some("test-bootstrap-secret".to_owned()),
        session_ttl: Duration::from_secs(60),
        db_path: Some(db_path.clone()),
        trusted_origins: Vec::new(),
        ..DaemonConfig::default()
    };

    let handle = start_server(config).await.expect("start server with db");
    assert_eq!(handle.db_path(), db_path.as_path());
    assert!(db_path.is_file(), "SQLite database file should exist");
    assert_eq!(
        handle.db().journal_mode().await.expect("journal_mode"),
        "wal"
    );
    assert!(handle
        .db()
        .foreign_keys_enabled()
        .await
        .expect("foreign_keys"));
    assert!(handle
        .db()
        .recursive_triggers_enabled()
        .await
        .expect("recursive_triggers"));

    let pool = handle.db().pool().clone();
    handle
        .shutdown()
        .await
        .expect("clean shutdown with db close");
    assert!(
        pool.is_closed(),
        "SQLite pool must be closed after shutdown"
    );
    assert!(
        handle_db_closed_check(&db_path).await,
        "database should remain readable after daemon shutdown"
    );
}

async fn handle_db_closed_check(db_path: &std::path::Path) -> bool {
    let Ok(db) = coranto_db::Database::open(db_path).await else {
        return false;
    };
    let ok = db.list_repositories().await.is_ok();
    db.close().await;
    ok
}

#[tokio::test]
async fn default_loopback_allows_same_origin_passwordless_session_and_keeps_guards() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        static_dir: temp.path().join("missing-dist"),
        db_path: Some(temp.path().join("coranto-auto.db")),
        session_ttl: Duration::from_secs(60),
        ..DaemonConfig::default()
    };
    assert!(!config.requires_bootstrap_secret());

    let handle = start_server(config).await.expect("start loopback daemon");
    assert!(!handle.requires_bootstrap_secret());
    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");

    // Missing Origin is still rejected even in passwordless loopback mode.
    let res = send_http(addr, "POST", "/api/v1/auth/session", &[], Some("{}")).await;
    assert_eq!(res.status, 403);
    let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
    assert_eq!(err.code, "origin_required");

    // Cross-port Origin is still rejected.
    let res = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Host", &host), ("Origin", "http://127.0.0.1:9999")],
        Some("{}"),
    )
    .await;
    assert_eq!(res.status, 403);
    let err: ApiErrorBody = serde_json::from_str(&res.body).expect("error json");
    assert_eq!(err.code, "invalid_origin");

    // Explicitly supplying a wrong non-empty secret is still rejected with 401.
    let wrong_secret = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("wrong-secret".to_owned()),
    })
    .expect("serialize");
    let res = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Host", &host), ("Origin", &origin)],
        Some(&wrong_secret),
    )
    .await;
    assert_eq!(res.status, 401);

    // Whitespace-only non-empty secret is also treated as invalid.
    let ws_secret = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("   ".to_owned()),
    })
    .expect("serialize");
    let res = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Host", &host), ("Origin", &origin)],
        Some(&ws_secret),
    )
    .await;
    assert_eq!(res.status, 401);

    // Same-origin empty object, null secret, and empty string all establish a session.
    for body in [
        "{}",
        r#"{"bootstrap_secret":null}"#,
        r#"{"bootstrap_secret":""}"#,
    ] {
        let res = send_http(
            addr,
            "POST",
            "/api/v1/auth/session",
            &[("Host", &host), ("Origin", &origin)],
            Some(body),
        )
        .await;
        assert_eq!(res.status, 200, "body={body} failed: {}", res.body);
        let set_cookie = res.first_header("set-cookie").expect("Set-Cookie header");
        assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
        let cookie = res.cookie_pair().expect("cookie pair");
        let session: SessionInfo = serde_json::from_str(&res.body).expect("SessionInfo json");

        // CSRF guard remains enforced on write endpoints.
        let no_csrf = send_http(
            addr,
            "POST",
            "/api/v1/confirm/check",
            &[("Host", &host), ("Origin", &origin), ("Cookie", &cookie)],
            None,
        )
        .await;
        assert_eq!(no_csrf.status, 403);

        let ok = send_http(
            addr,
            "POST",
            "/api/v1/confirm/check",
            &[
                ("Host", &host),
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &session.csrf_token),
            ],
            None,
        )
        .await;
        assert_eq!(ok.status, 200);
    }

    // SSH port-forward simulated matching Host + Origin also works without a secret.
    let res = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[
            ("Host", "localhost:13737"),
            ("Origin", "http://localhost:13737"),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(res.status, 200);

    handle.shutdown().await.expect("clean shutdown");
}

#[tokio::test]
async fn secret_is_enforced_when_explicitly_required_or_non_loopback_enabled() {
    let cases = [
        ("require_bootstrap_secret", false, None, true),
        (
            "explicit_bootstrap_secret",
            false,
            Some("explicit-secret".to_owned()),
            false,
        ),
        ("allow_non_loopback", true, None, false),
    ];

    for (label, allow_non_loopback, bootstrap_secret, require_bootstrap_secret) in cases {
        let temp = tempfile::tempdir().expect("tempdir");
        let config = DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            allow_non_loopback,
            static_dir: temp.path().join("missing-dist"),
            bootstrap_secret,
            require_bootstrap_secret,
            db_path: Some(temp.path().join(format!("{label}.db"))),
            session_ttl: Duration::from_secs(60),
            ..DaemonConfig::default()
        };
        assert!(
            config.requires_bootstrap_secret(),
            "{label} must require bootstrap secret"
        );

        let handle = start_server(config).await.expect("start server");
        assert!(handle.requires_bootstrap_secret());
        let addr = handle.addr();
        let host = addr.to_string();
        let origin = format!("http://{host}");

        for body in [
            "{}",
            r#"{"bootstrap_secret":null}"#,
            r#"{"bootstrap_secret":""}"#,
        ] {
            let res = send_http(
                addr,
                "POST",
                "/api/v1/auth/session",
                &[("Host", &host), ("Origin", &origin)],
                Some(body),
            )
            .await;
            assert_eq!(
                res.status, 401,
                "{label} must reject omitted/empty secret for body={body}"
            );
        }

        let valid_payload = serde_json::to_string(&CreateSessionRequest {
            bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
        })
        .expect("serialize");
        let res = send_http(
            addr,
            "POST",
            "/api/v1/auth/session",
            &[("Host", &host), ("Origin", &origin)],
            Some(&valid_payload),
        )
        .await;
        assert_eq!(
            res.status, 200,
            "{label} must accept valid bootstrap secret: {}",
            res.body
        );

        handle.shutdown().await.expect("clean shutdown");
    }
}

#[test]
fn resolve_bootstrap_secret_path_supports_unix_and_windows_fallbacks() {
    use corantod::resolve_bootstrap_secret_path_from;
    use std::ffi::OsStr;

    assert_eq!(
        resolve_bootstrap_secret_path_from(
            Some(OsStr::new("/run/user/1000")),
            Some(OsStr::new("/home/ada")),
            None,
            None,
        )
        .expect("xdg"),
        PathBuf::from("/run/user/1000/coranto/bootstrap-secret")
    );
    assert_eq!(
        resolve_bootstrap_secret_path_from(
            None,
            Some(OsStr::new("/home/ada")),
            Some(OsStr::new(r"C:\Users\Ada\AppData\Local")),
            None,
        )
        .expect("home"),
        PathBuf::from("/home/ada/.coranto/run/bootstrap-secret")
    );
    assert_eq!(
        resolve_bootstrap_secret_path_from(
            None,
            None,
            Some(OsStr::new(r"C:\Users\Ada\AppData\Local")),
            Some(OsStr::new(r"C:\Users\Ada")),
        )
        .expect("localappdata"),
        PathBuf::from(r"C:\Users\Ada\AppData\Local")
            .join("Coranto")
            .join("run")
            .join("bootstrap-secret")
    );
    assert_eq!(
        resolve_bootstrap_secret_path_from(None, None, None, Some(OsStr::new(r"C:\Users\Ada")),)
            .expect("userprofile"),
        PathBuf::from(r"C:\Users\Ada")
            .join(".coranto")
            .join("run")
            .join("bootstrap-secret")
    );
    assert!(resolve_bootstrap_secret_path_from(
        Some(OsStr::new("relative")),
        None,
        Some(OsStr::new("also/relative")),
        None
    )
    .is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn ready_file_and_auto_secret_file_are_written_and_cleaned_on_sigterm() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let runtime_dir = dir.path().join("xdg-run");
    let ready_file = runtime_dir.join("ready.json");
    let db_path = dir.path().join("coranto.db");
    let wt_root = dir.path().join("wt");
    std::fs::create_dir_all(&runtime_dir).expect("mkdir runtime");
    std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700))
        .expect("chmod runtime");

    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_corantod"))
        .args([
            "--bind",
            "127.0.0.1:0",
            "--require-bootstrap-secret",
            "--db-path",
        ])
        .arg(&db_path)
        .args(["--worktree-root"])
        .arg(&wt_root)
        .args(["--ready-file"])
        .arg(&ready_file)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("RUST_LOG", "corantod::=off")
        .env_remove("CORANTO_BOOTSTRAP_SECRET")
        .env_remove("CORANTO_BOOTSTRAP_SECRET_FILE")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn corantod");

    let expected_secret = runtime_dir.join("coranto").join("bootstrap-secret");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !ready_file.is_file() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        ready_file.is_file(),
        "ready_file should be created even with RUST_LOG=corantod::=off"
    );
    assert!(
        expected_secret.is_file(),
        "auto bootstrap secret file should be created"
    );
    assert_eq!(
        std::fs::metadata(&ready_file)
            .expect("ready meta")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&expected_secret)
            .expect("secret meta")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let ready_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ready_file).expect("read ready"))
            .expect("parse ready json");
    let addr: SocketAddr = ready_json["listen_addr"]
        .as_str()
        .expect("listen_addr")
        .parse()
        .expect("valid SocketAddr");
    assert!(addr.ip().is_loopback());
    assert_eq!(ready_json["pid"].as_u64(), Some(u64::from(child.id())));

    // Send SIGTERM and verify graceful shutdown removes both files.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let status = child.wait().expect("wait corantod");
    assert!(status.success(), "corantod exited with {status:?}");
    assert!(
        !ready_file.exists(),
        "ready_file must be removed on graceful shutdown"
    );
    assert!(
        !expected_secret.exists(),
        "auto-generated bootstrap secret file must be removed on graceful shutdown"
    );
}

#[tokio::test]
async fn update_holds_admission_until_matching_install_failure() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = start_test_daemon(dir.path().into()).await;
    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let (cookie, session) = create_session(addr, &host, &origin).await;
    let headers = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", session.csrf_token.as_str()),
    ];
    let prepare = "/api/v1/updates/prepare";
    let cancel = "/api/v1/updates/cancel";
    let ready = send_http(addr, "POST", prepare, &headers, None).await;
    assert_eq!(ready.status, 200, "{}", ready.body);
    for (method, path) in [
        ("GET", "/api/v1/pty/ws"),
        ("POST", "/api/v1/outbound/mail/send"),
        ("POST", prepare),
    ] {
        let blocked = send_http(addr, method, path, &headers, None).await;
        assert_eq!(blocked.status, 409, "{path}: {}", blocked.body);
    }
    assert_eq!(
        send_http(addr, "POST", cancel, &headers, Some("\"stale\""))
            .await
            .status,
        409
    );
    assert_eq!(
        send_http(addr, "POST", prepare, &headers, None)
            .await
            .status,
        409
    );
    assert_eq!(
        send_http(addr, "POST", cancel, &headers, Some(&ready.body))
            .await
            .status,
        200
    );
    assert_eq!(
        send_http(addr, "GET", "/api/v1/info", &headers, None)
            .await
            .status,
        200
    );
    daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn router_middleware_rejects_before_handler_and_preserves_public_and_ws_routes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("router-mw.db")),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");
    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");

    // Public liveness check remains unauthenticated.
    let health = send_http(addr, "GET", "/api/v1/health", &[("Host", &host)], None).await;
    assert_eq!(health.status, 200);

    // Bearer-authenticated MCP RPC is not intercepted by session/CSRF middleware.
    let mcp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Host", &host)],
        Some("{}"),
    )
    .await;
    assert_eq!(mcp.status, 401);
    let mcp_err: ApiErrorBody = serde_json::from_str(&mcp.body).expect("mcp error json");
    assert_eq!(mcp_err.code, "mcp_token_required");

    // Protected read routes return 401 without session cookie.
    for path in ["/api/v1/inbox", "/api/v1/repos", "/api/v1/auth/session"] {
        let res = send_http(addr, "GET", path, &[("Host", &host)], None).await;
        assert_eq!(res.status, 401, "{path}: {}", res.body);
        let err: ApiErrorBody = serde_json::from_str(&res.body).expect("err json");
        assert_eq!(err.code, "unauthorized");
    }

    // WebSocket upgrade preserves Origin-before-session ordering (403 then 401).
    let ws_no_origin = send_http(addr, "GET", "/api/v1/ws", &[("Host", &host)], None).await;
    assert_eq!(ws_no_origin.status, 403);
    assert_eq!(
        serde_json::from_str::<ApiErrorBody>(&ws_no_origin.body)
            .unwrap()
            .code,
        "origin_required"
    );
    let ws_no_cookie = send_http(
        addr,
        "GET",
        "/api/v1/ws",
        &[("Host", &host), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(ws_no_cookie.status, 401);
    assert_eq!(
        serde_json::from_str::<ApiErrorBody>(&ws_no_cookie.body)
            .unwrap()
            .code,
        "unauthorized"
    );

    // Public session creation works with Origin + bootstrap secret.
    let create_body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
    })
    .unwrap();
    let created = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Host", &host), ("Origin", &origin)],
        Some(&create_body),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let cookie = created.cookie_pair().expect("session cookie");

    // Mutating route sharing a path with GET (`POST /api/v1/repos`) rejects missing
    // Origin or CSRF BEFORE Axum JSON body parsing (malformed `{` yields 403, not 400).
    let no_origin = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &[("Host", &host), ("Cookie", &cookie)],
        Some("{"),
    )
    .await;
    assert_eq!(no_origin.status, 403);
    assert_eq!(
        serde_json::from_str::<ApiErrorBody>(&no_origin.body)
            .unwrap()
            .code,
        "origin_required"
    );

    let bad_csrf = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &[
            ("Host", &host),
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", "wrong"),
        ],
        Some("{"),
    )
    .await;
    assert_eq!(bad_csrf.status, 403);
    assert_eq!(
        serde_json::from_str::<ApiErrorBody>(&bad_csrf.body)
            .unwrap()
            .code,
        "invalid_csrf"
    );

    // GET on the same shared path succeeds with only the session cookie (no Origin/CSRF).
    let list = send_http(
        addr,
        "GET",
        "/api/v1/repos",
        &[("Host", &host), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list.status, 200, "{}", list.body);

    handle.shutdown().await.expect("shutdown");
}
