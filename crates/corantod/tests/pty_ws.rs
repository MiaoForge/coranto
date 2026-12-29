#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use coranto_core::{CreateSessionRequest, PtyClientFrame, PtyServerFrame};
use corantod::{start_server, DaemonConfig, DaemonHandle};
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
    fn cookie_pair(&self) -> Option<String> {
        let set_cookie = self
            .headers
            .get("set-cookie")
            .and_then(|vals| vals.first())?;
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
    let (head, body_part) = raw_str.split_once("\r\n\r\n").expect("HTTP separator");
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .expect("status line")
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
    wt_dir: tempfile::TempDir,
}

impl std::ops::Deref for TestDaemon {
    type Target = DaemonHandle;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

impl TestDaemon {
    async fn shutdown(self) {
        self.handle.shutdown().await.expect("shutdown daemon");
    }
}

async fn start_pty_test_daemon(trusted_origins: Vec<String>, session_ttl: Duration) -> TestDaemon {
    let db_dir = tempfile::tempdir().expect("db tempdir");
    let wt_dir = tempfile::tempdir().expect("wt tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: db_dir.path().join("no-static"),
        bootstrap_secret: Some("pty-test-secret".to_owned()),
        session_ttl,
        db_path: Some(db_dir.path().join("coranto-pty-test.db")),
        trusted_origins,
        pty_root: Some(wt_dir.path().to_path_buf()),
        pty_shell: Some(PathBuf::from("/bin/sh")),
        pty_max_sessions: 4,
        pty_kill_grace: Duration::from_millis(150),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start pty daemon");
    TestDaemon {
        handle,
        _db_dir: db_dir,
        wt_dir,
    }
}

async fn create_session_cookie(addr: SocketAddr, host: &str, origin: &str) -> String {
    let payload = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("pty-test-secret".to_owned()),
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
    assert_eq!(res.status, 200, "unexpected body: {}", res.body);
    res.cookie_pair().expect("session cookie")
}

fn ws_request(
    addr: SocketAddr,
    path_and_query: &str,
    host: &str,
    origin: Option<&str>,
    cookie: Option<&str>,
) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let url = format!("ws://{addr}{path_and_query}");
    let mut req = url.into_client_request().expect("ws request");
    req.headers_mut()
        .insert(HOST, HeaderValue::from_str(host).expect("host header"));
    if let Some(o) = origin {
        req.headers_mut()
            .insert(ORIGIN, HeaderValue::from_str(o).expect("origin header"));
    }
    if let Some(c) = cookie {
        req.headers_mut()
            .insert(COOKIE, HeaderValue::from_str(c).expect("cookie header"));
    }
    req
}

async fn recv_frame<S>(ws: &mut S) -> PtyServerFrame
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for ws frame")
        .expect("ws stream ended")
        .expect("ws error");
    match msg {
        WsMessage::Text(text) => serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("invalid PtyServerFrame `{text}`: {err}")),
        other => panic!("expected text frame, got {other:?}"),
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1B}' && matches!(chars.peek(), Some('[')) {
            let _ = chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

fn find_numeric_marker(text: &str, prefix: &str) -> Option<i32> {
    let clean = strip_ansi(text);
    let complete = clean.rfind('\n').map_or("", |idx| &clean[..idx]);
    complete.lines().find_map(|line| {
        let mut search_from = 0;
        while let Some(rel_idx) = line[search_from..].find(prefix) {
            let start = search_from + rel_idx;
            let preceded_ok = start == 0
                || line[..start]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
            let value_start = start + prefix.len();
            if preceded_ok {
                let token = line[value_start..].split_whitespace().next().unwrap_or("");
                if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
                    return token.parse::<i32>().ok();
                }
            }
            search_from = value_start;
        }
        None
    })
}

async fn read_ws_until_numeric_marker<S>(ws: &mut S, prefix: &str) -> i32
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut out = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid) = find_numeric_marker(&out, prefix) {
            return pid;
        }
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .unwrap_or_else(|_| {
                panic!("timed out waiting for numeric `{prefix}<pid>`; got:\n{out}")
            })
            .expect("ws stream ended")
            .expect("ws error");
        if let WsMessage::Text(text) = msg {
            match serde_json::from_str::<PtyServerFrame>(&text).expect("valid frame") {
                PtyServerFrame::Output { data } => out.push_str(&data),
                other => panic!("unexpected frame while waiting for `{prefix}`: {other:?}"),
            }
        }
    }
}

async fn recv_error_code<S>(ws: &mut S) -> String
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, recv_frame(ws)).await {
            Ok(PtyServerFrame::Error { code, .. }) => return code,
            Ok(PtyServerFrame::Output { .. }) => continue,
            Ok(other) => panic!("expected Error frame, got {other:?}"),
            Err(_) => panic!("timed out waiting for Error frame"),
        }
    }
}

async fn read_ws_until_contains<S>(ws: &mut S, needle: &str) -> String
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut out = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if out.contains(needle) {
            return out;
        }
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for `{needle}`; got:\n{out}"))
            .expect("ws stream ended")
            .expect("ws error");
        if let WsMessage::Text(text) = msg {
            match serde_json::from_str::<PtyServerFrame>(&text).expect("valid frame") {
                PtyServerFrame::Output { data } => out.push_str(&data),
                other => panic!("unexpected frame while waiting for `{needle}`: {other:?}"),
            }
        }
    }
}

fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

async fn wait_for_condition<F>(timeout: Duration, desc: &str, mut cond: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(cond(), "timed out waiting for: {desc}");
}

#[tokio::test]
async fn pty_ws_enforces_host_origin_and_session_auth() {
    let daemon = start_pty_test_daemon(
        vec!["http://localhost:5173".to_owned()],
        Duration::from_secs(300),
    )
    .await;
    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let cookie = create_session_cookie(addr, &host, &origin).await;

    // Missing Origin -> 403.
    let err = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        None,
        Some(&cookie),
    ))
    .await
    .expect_err("missing Origin must fail");
    assert!(err.to_string().contains("403"), "got {err}");

    // Mismatched Origin port -> 403.
    let err = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some("http://127.0.0.1:9999"),
        Some(&cookie),
    ))
    .await
    .expect_err("mismatched Origin must fail");
    assert!(err.to_string().contains("403"), "got {err}");

    // Invalid Host -> 403.
    let err = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        "evil.example.com",
        Some("http://evil.example.com"),
        Some(&cookie),
    ))
    .await
    .expect_err("evil Host must fail");
    assert!(err.to_string().contains("403"), "got {err}");

    // Missing session cookie -> 401.
    let err = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        None,
    ))
    .await
    .expect_err("missing cookie must fail");
    assert!(err.to_string().contains("401"), "got {err}");

    // Invalid session cookie -> 401.
    let err = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        Some("coranto_session=invalid"),
    ))
    .await
    .expect_err("invalid cookie must fail");
    assert!(err.to_string().contains("401"), "got {err}");

    // Simulated SSH port forward (`Host: localhost:13737`, `Origin: http://localhost:13737`) -> OK.
    let (mut ssh_ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        "localhost:13737",
        Some("http://localhost:13737"),
        Some(&cookie),
    ))
    .await
    .expect("ssh-forwarded pty ws must connect");
    assert!(matches!(
        recv_frame(&mut ssh_ws).await,
        PtyServerFrame::Ready { .. }
    ));
    let _ = ssh_ws
        .send(WsMessage::Text(
            serde_json::to_string(&PtyClientFrame::Close)
                .expect("serialize")
                .into(),
        ))
        .await;
    drop(ssh_ws);

    // Explicit trusted origin (Vite dev proxy) -> OK.
    let (mut vite_ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some("http://localhost:5173"),
        Some(&cookie),
    ))
    .await
    .expect("trusted origin pty ws must connect");
    assert!(matches!(
        recv_frame(&mut vite_ws).await,
        PtyServerFrame::Ready { .. }
    ));
    let _ = vite_ws
        .send(WsMessage::Text(
            serde_json::to_string(&PtyClientFrame::Close)
                .expect("serialize")
                .into(),
        ))
        .await;
    drop(vite_ws);

    wait_for_condition(Duration::from_secs(3), "pty sessions cleaned up", || {
        daemon.pty_manager().active_count() == 0
    })
    .await;

    daemon.shutdown().await;
}

#[tokio::test]
async fn pty_ws_streams_io_resizes_rejects_bad_cwd_and_invalid_frames() {
    let daemon = start_pty_test_daemon(Vec::new(), Duration::from_secs(300)).await;
    let sub_dir = daemon.wt_dir.path().join("repo-sub");
    fs::create_dir_all(&sub_dir).expect("create sub");
    let canonical_sub = fs::canonicalize(&sub_dir).expect("canonical sub");

    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let cookie = create_session_cookie(addr, &host, &origin).await;

    // Path traversal cwd rejected with structured error frame.
    let (mut bad_ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws?cwd=../escape",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect bad cwd");
    match recv_frame(&mut bad_ws).await {
        PtyServerFrame::Error { code, .. } => assert_eq!(code, "invalid_cwd"),
        other => panic!("expected invalid_cwd error, got {other:?}"),
    }
    drop(bad_ws);

    // Valid confined cwd + clamped dimensions.
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws?cwd=repo-sub&cols=0&rows=999",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect valid cwd");

    match recv_frame(&mut ws).await {
        PtyServerFrame::Ready {
            cwd, cols, rows, ..
        } => {
            assert_eq!(cwd, canonical_sub.to_string_lossy());
            assert_eq!(cols, 1);
            assert_eq!(rows, 500);
        }
        other => panic!("expected Ready frame, got {other:?}"),
    }

    // Invalid JSON and binary frames emit structured errors without killing the session.
    ws.send(WsMessage::Text("{not json".into()))
        .await
        .expect("send bad json");
    assert_eq!(recv_error_code(&mut ws).await, "invalid_message");

    ws.send(WsMessage::Binary(vec![1, 2, 3].into()))
        .await
        .expect("send binary");
    assert_eq!(recv_error_code(&mut ws).await, "unsupported_frame");

    // Resize + echo command verifying cwd.
    ws.send(WsMessage::Text(
        serde_json::to_string(&PtyClientFrame::Resize {
            cols: 110,
            rows: 36,
        })
        .expect("serialize")
        .into(),
    ))
    .await
    .expect("send resize");

    ws.send(WsMessage::Text(
        serde_json::to_string(&PtyClientFrame::Input {
            data: "echo \"WS_\"\"CWD=$(pwd)\"\n".to_owned(),
        })
        .expect("serialize")
        .into(),
    ))
    .await
    .expect("send input");

    let expected = format!("WS_CWD={}", canonical_sub.display());
    let output = read_ws_until_contains(&mut ws, &expected).await;
    assert!(output.contains(&expected));

    ws.send(WsMessage::Text(
        serde_json::to_string(&PtyClientFrame::Close)
            .expect("serialize")
            .into(),
    ))
    .await
    .expect("send close");

    wait_for_condition(Duration::from_secs(3), "session closed cleanly", || {
        daemon.pty_manager().active_count() == 0
    })
    .await;

    daemon.shutdown().await;
}

#[tokio::test]
async fn pty_ws_cleans_up_process_group_on_disconnect_and_shutdown() {
    let daemon = start_pty_test_daemon(Vec::new(), Duration::from_secs(300)).await;
    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let cookie = create_session_cookie(addr, &host, &origin).await;

    // 1. Disconnect cleanup.
    let (mut ws1, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect ws1");
    assert!(matches!(
        recv_frame(&mut ws1).await,
        PtyServerFrame::Ready { .. }
    ));

    ws1.send(WsMessage::Text(
        serde_json::to_string(&PtyClientFrame::Input {
            data: "set +m; sh -c 'trap \"\" TERM; sleep 60' &\necho \"BG1\"\"=$!\"\n".to_owned(),
        })
        .expect("serialize")
        .into(),
    ))
    .await
    .expect("send cmd 1");

    let pid1 = read_ws_until_numeric_marker(&mut ws1, "BG1=").await;
    assert!(pid_alive(pid1));

    // Abruptly drop WebSocket without sending Close.
    drop(ws1);

    wait_for_condition(
        Duration::from_secs(3),
        "bg process dead after WS disconnect",
        || !pid_alive(pid1) && daemon.pty_manager().active_count() == 0,
    )
    .await;

    // 2. Daemon shutdown cleanup.
    let (mut ws2, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect ws2");
    assert!(matches!(
        recv_frame(&mut ws2).await,
        PtyServerFrame::Ready { .. }
    ));

    ws2.send(WsMessage::Text(
        serde_json::to_string(&PtyClientFrame::Input {
            data: "set +m; sleep 60 &\necho \"BG2\"\"=$!\"\n".to_owned(),
        })
        .expect("serialize")
        .into(),
    ))
    .await
    .expect("send cmd 2");

    let pid2 = read_ws_until_numeric_marker(&mut ws2, "BG2=").await;
    assert!(pid_alive(pid2));

    // Keep ws2 open while shutting down the daemon.
    daemon.shutdown().await;
    assert!(
        !pid_alive(pid2),
        "daemon shutdown must terminate active PTY process {pid2} before returning"
    );
}

#[tokio::test]
async fn pty_ws_enforces_session_ttl_expiry() {
    let daemon = start_pty_test_daemon(Vec::new(), Duration::from_millis(250)).await;
    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let cookie = create_session_cookie(addr, &host, &origin).await;

    let (mut ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect ws");
    assert!(matches!(
        recv_frame(&mut ws).await,
        PtyServerFrame::Ready { .. }
    ));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut close_code = None;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, ws.next()).await {
            Ok(Some(Ok(WsMessage::Close(Some(frame))))) => {
                close_code = Some(u16::from(frame.code));
                break;
            }
            Ok(Some(Ok(WsMessage::Text(_)))) => continue,
            Ok(Some(Ok(_))) => continue,
            _ => break,
        }
    }
    assert_eq!(close_code, Some(1008));

    wait_for_condition(
        Duration::from_secs(3),
        "pty cleaned on session expiry",
        || daemon.pty_manager().active_count() == 0,
    )
    .await;

    daemon.shutdown().await;
}

#[tokio::test]
async fn pty_ws_rejects_oversized_frame_without_leaking_session() {
    let daemon = start_pty_test_daemon(Vec::new(), Duration::from_secs(300)).await;
    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let cookie = create_session_cookie(addr, &host, &origin).await;

    let (mut ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect ws");
    assert!(matches!(
        recv_frame(&mut ws).await,
        PtyServerFrame::Ready { .. }
    ));

    // Send a 128 KiB input message (exceeds 64 KiB `MAX_PTY_WS_MESSAGE_SIZE`).
    let oversized = serde_json::to_string(&PtyClientFrame::Input {
        data: "a".repeat(128 * 1024),
    })
    .expect("serialize");
    let _ = ws.send(WsMessage::Text(oversized.into())).await;

    // Server must reject and terminate the connection cleanly rather than buffering 128 KiB.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut closed_or_errored = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, ws.next()).await {
            Ok(Some(Ok(WsMessage::Text(_)))) => continue,
            Ok(Some(Ok(WsMessage::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => {
                closed_or_errored = true;
                break;
            }
            Ok(Some(Ok(_))) => continue,
            Err(_) => break,
        }
    }
    assert!(
        closed_or_errored,
        "oversized WS frame must cause the server to reject and close the socket"
    );

    wait_for_condition(
        Duration::from_secs(3),
        "session cleaned after oversized frame",
        || daemon.pty_manager().active_count() == 0,
    )
    .await;

    daemon.shutdown().await;
}

#[tokio::test]
async fn pty_ws_stalled_stdin_does_not_block_session_ttl_expiry() {
    let daemon = start_pty_test_daemon(Vec::new(), Duration::from_millis(500)).await;
    let addr = daemon.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let cookie = create_session_cookie(addr, &host, &origin).await;

    let (ws, _) = tokio_tungstenite::connect_async(ws_request(
        addr,
        "/api/v1/pty/ws",
        &host,
        Some(&origin),
        Some(&cookie),
    ))
    .await
    .expect("connect ws");
    let (mut ws_tx, mut ws_rx) = ws.split();
    assert!(matches!(
        recv_frame(&mut ws_rx).await,
        PtyServerFrame::Ready { .. }
    ));

    // Replace shell with a process that never reads stdin.
    ws_tx
        .send(WsMessage::Text(
            serde_json::to_string(&PtyClientFrame::Input {
                data: "echo \"SL\"\"EEP_NOW\"; stty raw -echo; exec sleep 60\n".to_owned(),
            })
            .expect("serialize")
            .into(),
        ))
        .await
        .expect("send exec sleep");

    let _ = read_ws_until_contains(&mut ws_rx, "SLEEP_NOW").await;

    // Drain server frames concurrently while flooding valid 32 KiB chunks
    // well past the 256 KiB PTY input budget (never blocking TCP recv window).
    let reader_task = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let mut close_code = None;
        let mut saw_buffer_full = false;
        let mut last_msg = String::new();
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout_at(deadline, ws_rx.next()).await {
                Ok(Some(Ok(WsMessage::Text(text)))) => {
                    if let Ok(PtyServerFrame::Error { code, .. }) =
                        serde_json::from_str::<PtyServerFrame>(&text)
                    {
                        if code == "input_buffer_full" {
                            saw_buffer_full = true;
                        } else {
                            last_msg = format!("err_frame({code})");
                        }
                    } else {
                        last_msg = format!("text({} bytes)", text.len());
                    }
                }
                Ok(Some(Ok(WsMessage::Close(Some(frame))))) => {
                    close_code = Some(u16::from(frame.code));
                    break;
                }
                Ok(Some(Ok(other))) => {
                    last_msg = format!("{other:?}");
                }
                Ok(Some(Err(err))) => {
                    last_msg = format!("err({err})");
                    break;
                }
                Ok(None) => {
                    last_msg = "none".to_owned();
                    break;
                }
                Err(_) => {
                    last_msg = "timeout".to_owned();
                    break;
                }
            }
        }
        (close_code, saw_buffer_full, last_msg)
    });

    // Flood valid 16 KiB chunks (under 64 KiB WS cap) well past the 256 KiB PTY input budget.
    let chunk = serde_json::to_string(&PtyClientFrame::Input {
        data: "b".repeat(16 * 1024),
    })
    .expect("serialize");
    let mut sent_ok = 0usize;
    let mut send_err = None;
    for _ in 0..32 {
        match ws_tx.send(WsMessage::Text(chunk.clone().into())).await {
            Ok(()) => sent_ok += 1,
            Err(e) => {
                send_err = Some(e.to_string());
                break;
            }
        }
    }

    let (close_code, saw_buffer_full, last_msg) = reader_task.await.expect("reader task");
    assert_eq!(
        close_code,
        Some(1008),
        "sent_ok={sent_ok}, send_err={send_err:?}, saw_buffer_full={saw_buffer_full}, last_msg={last_msg}"
    );
    assert!(
        saw_buffer_full,
        "expected input_buffer_full error frame while stdin was stalled"
    );

    wait_for_condition(
        Duration::from_secs(3),
        "session cleaned after stalled-stdin TTL expiry",
        || daemon.pty_manager().active_count() == 0,
    )
    .await;

    daemon.shutdown().await;
}

#[tokio::test]
async fn pty_defaults_to_worktree_root_and_holds_worktree_lease_until_close() {
    use coranto_core::{ItemRole, ProtocolKind, TriageState, WorktreeListResponse, WorktreeStatus};
    use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
    use coranto_db::{ItemRecord, RepositoryRecord};

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt_root = tmp.path().join("custom-wt-root");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "dev@example.org"],
        vec!["config", "user.name", "Dev"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .output()
            .expect("git init");
        assert!(out.status.success());
    }
    fs::create_dir_all(repo_dir.join("sub")).expect("mkdir sub");
    fs::write(repo_dir.join("sub").join("file.txt"), "hi\n").expect("write file");
    for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .output()
            .expect("git commit");
        assert!(out.status.success());
    }
    let head_sha = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo_dir)
            .output()
            .expect("rev-parse")
            .stdout,
    )
    .trim()
    .to_owned();

    // Configure custom worktree_root with pty_root left as None (#104).
    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: tmp.path().join("no-static"),
        bootstrap_secret: Some("pty-test-secret".to_owned()),
        session_ttl: Duration::from_secs(60),
        db_path: Some(tmp.path().join("coranto.db")),
        worktree_root: Some(wt_root.clone()),
        pty_root: None,
        pty_shell: Some(PathBuf::from("/bin/sh")),
        pty_max_sessions: 4,
        pty_kill_grace: Duration::from_millis(150),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    assert_eq!(
        handle.pty_manager().root(),
        handle.worktrees().root(),
        "pty_root must default to resolved worktree_root"
    );

    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{addr}");
    let cookie = create_session_cookie(addr, &host, &origin).await;
    let session_resp = send_http(
        addr,
        "GET",
        "/api/v1/auth/session",
        &[("Host", &host), ("Origin", &origin), ("Cookie", &cookie)],
        None,
    )
    .await;
    let session_json: serde_json::Value = serde_json::from_str(&session_resp.body).expect("json");
    let csrf = session_json["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();

    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-pty".to_owned(),
            slug: "org/pty-repo".to_owned(),
            display_name: "PTY Repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pty-1".to_owned(),
            repo_id: "repo-pty".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "PTY lease test".to_owned(),
            author_name: "Dev".to_owned(),
            author_email: None,
            latest_revision: head_sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("item");
    tx.commit().await.expect("commit");

    let wt_path = wt_root.join("org_pty-repo-test").join("item-pty-1");
    let wt_prep = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pty-1/worktree",
        &[
            ("Host", &host),
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(wt_prep.status, 200, "prepare failed: {}", wt_prep.body);
    let wt_dto: coranto_core::WorktreeDto =
        serde_json::from_str(&wt_prep.body).expect("worktree dto");
    let _ = wt_path;
    let wt_sub_dir = PathBuf::from(&wt_dto.path).join("sub");
    assert!(wt_sub_dir.is_dir());

    // Open PTY in a subdirectory inside the prepared worktree (#104 + #159).
    let encoded_cwd = wt_sub_dir.to_string_lossy().replace('/', "%2F");
    let req = ws_request(
        addr,
        &format!("/api/v1/pty/ws?cwd={encoded_cwd}"),
        &host,
        Some(&origin),
        Some(&cookie),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect pty ws");
    match recv_frame(&mut ws).await {
        PtyServerFrame::Ready { cwd, .. } => {
            assert_eq!(
                fs::canonicalize(&cwd).expect("canon cwd"),
                fs::canonicalize(&wt_sub_dir).expect("canon sub")
            );
        }
        other => panic!("expected Ready frame, got {other:?}"),
    }

    // GET /api/v1/worktrees reports active_leases == 1.
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/worktrees",
        &[("Host", &host), ("Origin", &origin), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: WorktreeListResponse = serde_json::from_str(&list_resp.body).expect("list json");
    assert_eq!(list.worktrees[0].active_leases, 1);
    assert_eq!(list.worktrees[0].status, WorktreeStatus::Ready);

    // DELETE and recreate:true must fail with 409 Conflict while PTY is open.
    let del_resp = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_dto.id),
        &[
            ("Host", &host),
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_resp.status, 409, "delete body: {}", del_resp.body);
    assert!(del_resp.body.contains("worktree_busy"));

    let recreate_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pty-1/worktree",
        &[
            ("Host", &host),
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(r#"{"recreate":true}"#),
    )
    .await;
    assert_eq!(
        recreate_resp.status, 409,
        "recreate body: {}",
        recreate_resp.body
    );
    assert!(recreate_resp.body.contains("worktree_busy"));

    // Close PTY cleanly and verify active_leases drops to 0.
    ws.send(WsMessage::Text(
        serde_json::to_string(&PtyClientFrame::Close)
            .expect("close json")
            .into(),
    ))
    .await
    .expect("send close");
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(msg)) = ws.next().await {
            if matches!(msg, WsMessage::Close(_)) {
                break;
            }
        }
    })
    .await;

    let list_after = send_http(
        addr,
        "GET",
        "/api/v1/worktrees",
        &[("Host", &host), ("Origin", &origin), ("Cookie", &cookie)],
        None,
    )
    .await;
    let after: WorktreeListResponse = serde_json::from_str(&list_after.body).expect("list after");
    assert_eq!(
        after.worktrees[0].active_leases, 0,
        "lease must be released immediately on PTY close"
    );

    // PTY connection must be rejected when an exclusive guard is held on the worktree.
    let guard = handle
        .worktrees()
        .try_begin_exclusive(&wt_dto.id, std::path::Path::new(&wt_dto.path))
        .expect("acquire exclusive");
    let req_busy = ws_request(
        addr,
        &format!("/api/v1/pty/ws?cwd={encoded_cwd}"),
        &host,
        Some(&origin),
        Some(&cookie),
    );
    let (mut ws_busy, _) = tokio_tungstenite::connect_async(req_busy)
        .await
        .expect("connect busy pty");
    match recv_frame(&mut ws_busy).await {
        PtyServerFrame::Error { code, .. } => assert_eq!(code, "worktree_busy"),
        other => panic!("expected worktree_busy error frame, got {other:?}"),
    }
    drop(guard);

    handle.shutdown().await.expect("shutdown");
}
