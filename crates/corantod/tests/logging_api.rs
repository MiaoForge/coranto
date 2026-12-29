use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::net::SocketAddr;

use coranto_core::{
    CreateSessionRequest, DiagnosticLogBundleDto, FrontendLogEventRequest,
    FrontendLogEventResponse, LogEntryDto, LogFormat, LogLevel, LogListResponse, SessionInfo,
    API_VERSION,
};
use corantod::{start_server, unix_ms_now, DaemonConfig, LogHub, LogHubConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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

async fn establish_session(addr: SocketAddr, secret: &str) -> (String, String) {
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
    let cookie = resp.cookie_pair().expect("session cookie");
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("decode SessionInfo");
    (cookie, info.csrf_token)
}

#[test]
fn log_hub_creates_private_permissions_rotates_and_seeds_on_reload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_dir = dir.path().join("logs");

    let hub = LogHub::open(LogHubConfig {
        log_dir: Some(log_dir.clone()),
        file_name: "corantod.jsonl".to_owned(),
        log_level: LogLevel::Debug,
        log_format: LogFormat::Json,
        max_file_bytes: 320,
        max_rotated_files: 2,
        max_memory_entries: 10,
        ..LogHubConfig::default()
    })
    .expect("open log hub");

    let active_file = log_dir.join("corantod.jsonl");
    assert!(log_dir.is_dir());
    assert!(active_file.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&log_dir)
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&active_file)
            .expect("file meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "log dir must be mode 0700");
        assert_eq!(file_mode, 0o600, "active log file must be mode 0600");
    }

    let base_ts = unix_ms_now();
    for idx in 0..10 {
        hub.record(LogEntryDto {
            timestamp_unix_ms: base_ts + idx,
            level: LogLevel::Info,
            source: "corantod".to_owned(),
            component: "rotation".to_owned(),
            message: format!("rotation event #{idx}: {}", "x".repeat(80)),
            fields: None,
        });
    }

    assert!(log_dir.join("corantod.jsonl").is_file());
    assert!(log_dir.join("corantod.jsonl.1").is_file());
    assert!(log_dir.join("corantod.jsonl.2").is_file());
    assert!(
        !log_dir.join("corantod.jsonl.3").exists(),
        "must retain at most max_rotated_files=2 rotated files"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["corantod.jsonl", "corantod.jsonl.1", "corantod.jsonl.2"] {
            let mode = fs::metadata(log_dir.join(name))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{name} must keep mode 0600");
        }
    }

    // Reopen a fresh LogHub on the same directory and confirm tail seeding.
    let latest_before = hub.query(None, None, None, Some(1)).entries[0]
        .message
        .clone();
    drop(hub);

    let reloaded = LogHub::open(LogHubConfig {
        log_dir: Some(log_dir),
        file_name: "corantod.jsonl".to_owned(),
        log_level: LogLevel::Info,
        log_format: LogFormat::Text,
        max_file_bytes: 5 * 1024 * 1024,
        max_rotated_files: 5,
        max_memory_entries: 10,
        ..LogHubConfig::default()
    })
    .expect("reopen log hub");
    let after = reloaded.query(None, None, None, Some(5));
    assert!(
        !after.entries.is_empty(),
        "expected seeded entries on reload"
    );
    assert_eq!(after.entries[0].message, latest_before);
}

#[cfg(unix)]
#[test]
fn log_hub_rejects_symlink_dir_and_symlink_files() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("tempdir");
    let real_dir = dir.path().join("real");
    fs::create_dir_all(&real_dir).expect("mkdir real");
    let link_dir = dir.path().join("link-logs");
    symlink(&real_dir, &link_dir).expect("symlink dir");

    let dir_err = LogHub::open(LogHubConfig {
        log_dir: Some(link_dir),
        ..LogHubConfig::default()
    })
    .expect_err("symlink log_dir must be rejected");
    assert!(dir_err.to_string().contains("symlink"));

    let real_file = dir.path().join("outside.log");
    fs::write(&real_file, "secret").expect("write outside");
    let logs_dir = dir.path().join("safe-logs");
    fs::create_dir_all(&logs_dir).expect("mkdir safe-logs");
    symlink(&real_file, logs_dir.join("corantod.jsonl")).expect("symlink active file");

    let file_err = LogHub::open(LogHubConfig {
        log_dir: Some(logs_dir.clone()),
        ..LogHubConfig::default()
    })
    .expect_err("symlink active log file must be rejected");
    assert!(file_err.to_string().contains("symlink"));

    fs::remove_file(logs_dir.join("corantod.jsonl")).expect("remove active link");
    symlink(&real_file, logs_dir.join("corantod.jsonl.1")).expect("symlink rotated file");
    let rotated_err = LogHub::open(LogHubConfig {
        log_dir: Some(logs_dir),
        ..LogHubConfig::default()
    })
    .expect_err("symlink rotated log file must be rejected");
    assert!(rotated_err.to_string().contains("symlink"));
}

#[tokio::test]
async fn logs_api_enforces_auth_bounds_filtering_redaction_export_and_persistence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.db");
    let log_dir = dir.path().join("logs");

    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path),
        log_dir: Some(log_dir.clone()),
        log_level: LogLevel::Debug,
        log_format: LogFormat::Json,
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let addr = handle.addr();
    let origin = format!("http://{addr}");

    // Unauthenticated reads/writes must be rejected.
    assert_eq!(
        send_http(addr, "GET", "/api/v1/logs", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        send_http(addr, "GET", "/api/v1/logs/export", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/logs/frontend",
            &[("Origin", &origin)],
            Some(r#"{"level":"error","component":"ui","message":"boom"}"#),
        )
        .await
        .status,
        401
    );

    let (cookie, csrf) = establish_session(addr, handle.bootstrap_secret()).await;

    // Missing CSRF token on frontend ingestion fails closed.
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/logs/frontend",
            &[("Origin", &origin), ("Cookie", &cookie)],
            Some(r#"{"level":"warn","component":"ui","message":"no csrf"}"#),
        )
        .await
        .status,
        403
    );

    // Payload bounds validation.
    let too_long_msg = "m".repeat(5000);
    let oversized_body = serde_json::to_string(&FrontendLogEventRequest {
        level: LogLevel::Error,
        component: "ui".to_owned(),
        message: too_long_msg,
        fields: None,
    })
    .expect("serialize oversized");
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/logs/frontend",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&oversized_body),
        )
        .await
        .status,
        400
    );

    let mut too_many_fields = BTreeMap::new();
    for idx in 0..25 {
        too_many_fields.insert(format!("k{idx}"), "v".to_owned());
    }
    let too_many_body = serde_json::to_string(&FrontendLogEventRequest {
        level: LogLevel::Error,
        component: "ui".to_owned(),
        message: "too many fields".to_owned(),
        fields: Some(too_many_fields),
    })
    .expect("serialize too many fields");
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/logs/frontend",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&too_many_body),
        )
        .await
        .status,
        400
    );

    // Ingest frontend log carrying sensitive tokens, headers, and keys.
    let mut secret_fields = BTreeMap::new();
    secret_fields.insert("api_key".to_owned(), "sk-supersecretvalue12345".to_owned());
    secret_fields.insert("password".to_owned(), "hunter2".to_owned());
    secret_fields.insert("authorization".to_owned(), "Bearer topsecretjwt".to_owned());
    secret_fields.insert("cookie".to_owned(), "coranto_session=rawcookie".to_owned());
    secret_fields.insert("csrf".to_owned(), "rawcsrf999".to_owned());
    secret_fields.insert("body_text".to_owned(), "private email body".to_owned());
    secret_fields.insert("raw_diff".to_owned(), "--- a/secret.rs".to_owned());
    secret_fields.insert(
        "raw_email".to_owned(),
        "From: alice@secret.local".to_owned(),
    );
    secret_fields.insert("smtp_pass".to_owned(), "smtpsecret42".to_owned());
    secret_fields.insert("safe_key".to_owned(), "visible-marker".to_owned());

    let fe_body = serde_json::to_string(&FrontendLogEventRequest {
        level: LogLevel::Error,
        component: "ui-reply".to_owned(),
        message: "send failed Authorization: Bearer rawbearer123 token=ghp_abcDEF123456".to_owned(),
        fields: Some(secret_fields),
    })
    .expect("serialize frontend log");

    let ingest_resp = send_http(
        addr,
        "POST",
        "/api/v1/logs/frontend",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&fe_body),
    )
    .await;
    assert_eq!(ingest_resp.status, 200, "ingest body: {}", ingest_resp.body);
    let ingest_dto: FrontendLogEventResponse =
        serde_json::from_str(&ingest_resp.body).expect("decode FrontendLogEventResponse");
    assert!(ingest_dto.accepted);

    // Query with level/component/q/limit filters.
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/logs?level=error&component=ui-reply&q=visible-marker&limit=10",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200, "list body: {}", list_resp.body);
    let list: LogListResponse =
        serde_json::from_str(&list_resp.body).expect("decode LogListResponse");
    assert_eq!(list.log_level, LogLevel::Debug);
    assert_eq!(list.log_format, LogFormat::Json);
    assert_eq!(list.entries.len(), 1);
    let entry = &list.entries[0];
    assert_eq!(entry.source, "frontend");
    assert_eq!(entry.component, "ui-reply");

    // Verify all secrets are redacted in the API response.
    let serialized_list = &list_resp.body;
    for forbidden in [
        "sk-supersecretvalue12345",
        "hunter2",
        "topsecretjwt",
        "rawcookie",
        "rawcsrf999",
        "private email body",
        "--- a/secret.rs",
        "From: alice@secret.local",
        "smtpsecret42",
        "rawbearer123",
        "ghp_abcDEF123456",
    ] {
        assert!(
            !serialized_list.contains(forbidden),
            "log API leaked secret `{forbidden}`: {serialized_list}"
        );
    }

    // Invalid level query returns 400.
    assert_eq!(
        send_http(
            addr,
            "GET",
            "/api/v1/logs?level=bogus",
            &[("Cookie", &cookie)],
            None,
        )
        .await
        .status,
        400
    );

    // Export diagnostic bundle and confirm redaction + metadata.
    let export_resp = send_http(
        addr,
        "GET",
        "/api/v1/logs/export",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(export_resp.status, 200);
    let bundle: DiagnosticLogBundleDto =
        serde_json::from_str(&export_resp.body).expect("decode DiagnosticLogBundleDto");
    assert!(bundle.redacted);
    assert_eq!(bundle.api_version, API_VERSION);
    assert_eq!(bundle.daemon_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(bundle.log_level, LogLevel::Debug);
    assert_eq!(bundle.log_format, LogFormat::Json);
    assert!(!bundle.entries.is_empty());
    assert!(!export_resp.body.contains("ghp_abcDEF123456"));
    assert!(!export_resp.body.contains("smtpsecret42"));

    // Confirm rolling file persisted redacted frontend log across restart.
    let persisted = fs::read_to_string(log_dir.join("corantod.jsonl")).expect("read log file");
    assert!(persisted.contains("visible-marker"));
    assert!(!persisted.contains("ghp_abcDEF123456"));
    assert!(!persisted.contains("private email body"));

    handle.shutdown().await.expect("shutdown");

    let reloaded = LogHub::open(LogHubConfig {
        log_dir: Some(log_dir),
        ..LogHubConfig::default()
    })
    .expect("reopen log hub");
    let matched = reloaded.query(
        Some(LogLevel::Error),
        Some("ui-reply"),
        Some("visible-marker"),
        Some(5),
    );
    assert_eq!(matched.entries.len(), 1);
    assert_eq!(matched.entries[0].source, "frontend");
}

#[test]
fn log_hub_prunes_expired_entries_and_rotated_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_dir = dir.path().join("logs");
    let now_ms = unix_ms_now();
    let old_ts = now_ms.saturating_sub(10 * 24 * 60 * 60 * 1000);
    let recent_ts = now_ms.saturating_sub(60 * 1000);

    // Pre-populate an active log file with one expired entry and one recent entry.
    fs::create_dir_all(&log_dir).expect("mkdir logs");
    let old_entry = LogEntryDto {
        timestamp_unix_ms: old_ts,
        level: LogLevel::Info,
        source: "corantod".to_owned(),
        component: "lifecycle".to_owned(),
        message: "old startup event".to_owned(),
        fields: None,
    };
    let recent_entry = LogEntryDto {
        timestamp_unix_ms: recent_ts,
        level: LogLevel::Info,
        source: "corantod".to_owned(),
        component: "lifecycle".to_owned(),
        message: "recent startup event".to_owned(),
        fields: None,
    };
    let seeded_content = format!(
        "{}\n{}\n",
        serde_json::to_string(&old_entry).expect("serialize old"),
        serde_json::to_string(&recent_entry).expect("serialize recent"),
    );
    fs::write(log_dir.join("corantod.jsonl"), seeded_content).expect("write active log");

    // Open with a 1-day retention window: only the recent entry should be seeded.
    let hub = LogHub::open(LogHubConfig {
        log_dir: Some(log_dir.clone()),
        max_retention_secs: Some(24 * 60 * 60),
        ..LogHubConfig::default()
    })
    .expect("open log hub");

    let list = hub.query(None, None, None, Some(20));
    assert_eq!(list.entries.len(), 1);
    assert_eq!(list.entries[0].message, "recent startup event");

    // Advance the clock past the retention window and confirm in-memory pruning.
    hub.prune_expired_at(now_ms + 2 * 24 * 60 * 60 * 1000);
    let after_expiry = hub.query(None, None, None, Some(20));
    assert!(
        after_expiry.entries.is_empty(),
        "expected expired entries to be pruned"
    );

    // Confirm rotated files older than the retention window are pruned on open.
    drop(hub);
    let rotated = log_dir.join("corantod.jsonl.1");
    fs::write(&rotated, "{}\n").expect("write rotated file");
    let expired_time = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(48 * 60 * 60))
        .expect("subtract 48h");
    fs::OpenOptions::new()
        .write(true)
        .open(&rotated)
        .expect("open rotated for set_modified")
        .set_modified(expired_time)
        .expect("set rotated mtime");
    let hub_reopened = LogHub::open(LogHubConfig {
        log_dir: Some(log_dir),
        max_retention_secs: Some(24 * 60 * 60),
        ..LogHubConfig::default()
    })
    .expect("reopen with 1-day retention");
    assert!(
        !rotated.exists(),
        "expected expired rotated log file to be pruned on open"
    );
    drop(hub_reopened);
}
