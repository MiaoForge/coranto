use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use coranto_author::VerifyHook;
use coranto_cli::CliRunner;
use coranto_core::{
    AgentContextAttachment, AgentProviderChoice, AgentProvidersResponse, AgentRunDto,
    AgentRunStatus, AgentSuggestionsResponse, AuthorIterationRequest, AuthorIterationResultDto,
    CreateSessionRequest, ItemRole, ProtocolKind, ProviderKind, StartAgentRunRequest,
    TranslateDraftRequest, TranslateDraftResponse, TranslateTargetKind, TriageState,
    WorktreeStatus,
};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{ItemRecord, RepositoryRecord, WorktreeRecord};
use coranto_mcp::translate_draft_with_timeout;
use coranto_sandbox::{probe_sandbox, BackendPreference, SandboxConfig};
use corantod::agent_acp::{SandboxedAcpTransportFactory, SandboxedAuthorAgentFactory};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

struct HttpResp {
    status: u16,
    body: String,
    headers: Vec<(String, String)>,
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
        addr.port()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(payload) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
        req.push_str("\r\n");
        req.push_str(payload);
    } else {
        req.push_str("\r\n");
    }
    stream.write_all(req.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("split http");
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("parse status");
    let headers = lines
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    HttpResp {
        status,
        body: resp_body.to_owned(),
        headers,
    }
}

async fn auth(handle: &DaemonHandle) -> (String, String, String) {
    let origin = format!("http://127.0.0.1:{}", handle.addr().port());
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
    })
    .expect("json");
    let resp = send_http(
        handle.addr(),
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let cookie = resp
        .headers
        .iter()
        .find(|(k, _)| k == "set-cookie")
        .expect("set-cookie")
        .1
        .split(';')
        .next()
        .expect("cookie kv")
        .to_owned();
    let v: Value = serde_json::from_str(&resp.body).expect("json");
    let csrf = v["csrf_token"].as_str().expect("csrf").to_owned();
    (origin, cookie, csrf)
}

#[cfg(unix)]
fn write_exec(dir: &Path, name: &str, content: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, content).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn run_git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed");
}

fn sandbox_available() -> bool {
    probe_sandbox(&SandboxConfig::default()).backend.is_some()
}

async fn seed_item(handle: &DaemonHandle, role: ItemRole, wt_path: Option<&Path>, rev: &str) {
    let mut tx = handle.db().begin_immediate().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-e2".to_owned(),
            slug: "miao/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-e2".to_owned(),
            repo_id: "repo-e2".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:e2".to_owned(),
            role,
            title: "[PATCH v1] mm: fix locking".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: rev.to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    if let Some(wt) = wt_path {
        upsert_worktree_tx(
            &mut tx,
            &WorktreeRecord {
                id: "wt-e2".to_owned(),
                item_id: "item-e2".to_owned(),
                repo_id: "repo-e2".to_owned(),
                path: wt.display().to_string(),
                base_commit: "deadbeef".to_owned(),
                applied_revision: rev.to_owned(),
                status: WorktreeStatus::Ready,
                disk_bytes: 1024,
                last_used_at: 100,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("wt");
    }
    tx.commit().await.expect("commit");
}

#[tokio::test]
#[cfg(unix)]
async fn get_agent_providers_requires_session_and_reports_generic_acp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let wt_root = dir.path().join("wt");
    std::fs::create_dir_all(&wt_root).expect("mkdir wt");

    // 1. Unconfigured generic_acp
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("providers1.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: None,
        ..DaemonConfig::default()
    })
    .await
    .expect("start");
    let (origin, cookie, _csrf) = auth(&handle).await;

    let unauth = send_http(
        handle.addr(),
        "GET",
        "/api/v1/agent/providers",
        &[("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(unauth.status, 401);

    let resp = send_http(
        handle.addr(),
        "GET",
        "/api/v1/agent/providers",
        &[("Origin", &origin), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let parsed: AgentProvidersResponse = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(parsed.providers.len(), 4);
    let generic = parsed
        .providers
        .iter()
        .find(|p| p.kind == ProviderKind::GenericAcp)
        .expect("generic_acp present");
    assert!(!generic.installed);
    assert!(!generic.acp_capable);
    assert!(
        generic
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("--generic-acp-bin"),
        "detail={:?}",
        generic.detail
    );
    handle.shutdown().await.expect("shutdown");

    // 2. Configured generic_acp pointing at a fake executable
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let fake_bin = write_exec(
        &bin_dir,
        "fake-generic-acp",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"fake-generic-acp 3.1.4\"; exit 0; fi\nexit 0\n",
    );
    let handle2 = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("providers2.db")),
        worktree_root: Some(wt_root),
        generic_acp_bin: Some(fake_bin.clone()),
        ..DaemonConfig::default()
    })
    .await
    .expect("start2");
    let (origin2, cookie2, _csrf2) = auth(&handle2).await;
    let resp2 = send_http(
        handle2.addr(),
        "GET",
        "/api/v1/agent/providers",
        &[("Origin", &origin2), ("Cookie", &cookie2)],
        None,
    )
    .await;
    assert_eq!(resp2.status, 200, "{}", resp2.body);
    let parsed2: AgentProvidersResponse = serde_json::from_str(&resp2.body).expect("json");
    let generic2 = parsed2
        .providers
        .iter()
        .find(|p| p.kind == ProviderKind::GenericAcp)
        .expect("generic_acp present");
    assert!(generic2.installed);
    assert!(generic2.acp_capable);
    assert_eq!(generic2.version.as_deref(), Some("fake-generic-acp 3.1.4"));
    assert_eq!(
        generic2.resolved_path.as_deref(),
        Some(fake_bin.to_string_lossy().as_ref())
    );
    handle2.shutdown().await.expect("shutdown2");
}

#[tokio::test]
#[cfg(unix)]
async fn default_daemon_agent_run_fails_closed_for_unconfigured_missing_and_unsandboxed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let wt_root = dir.path().join("wt");
    let wt_path = wt_root.join("miao").join("item-e2");
    std::fs::create_dir_all(&wt_path).expect("mkdir wt");

    // 1. Unconfigured generic_acp -> 503 provider_not_configured
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let h1 = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("fail1.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: None,
        ..DaemonConfig::default()
    })
    .await
    .expect("start1");
    seed_item(&h1, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (origin1, cookie1, csrf1) = auth(&h1).await;
    let body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review".to_owned(),
        provider: AgentProviderChoice::GenericAcp,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("v1".to_owned()),
    })
    .expect("body");
    let r1 = send_http(
        h1.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/runs",
        &[
            ("Origin", &origin1),
            ("Cookie", &cookie1),
            ("X-Coranto-Csrf", &csrf1),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(r1.status, 503, "{}", r1.body);
    let j1: Value = serde_json::from_str(&r1.body).expect("json");
    assert_eq!(j1["code"], "provider_not_configured");
    assert!(j1["message"]
        .as_str()
        .unwrap_or("")
        .contains("CORANTO_GENERIC_ACP_BIN"));
    h1.shutdown().await.expect("shutdown1");

    // 2. Missing executable -> 503 provider_unavailable
    let h2 = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("fail2.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: Some(PathBuf::from("/nonexistent/coranto-missing-acp-bin")),
        ..DaemonConfig::default()
    })
    .await
    .expect("start2");
    seed_item(&h2, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (origin2, cookie2, csrf2) = auth(&h2).await;
    let r2 = send_http(
        h2.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/runs",
        &[
            ("Origin", &origin2),
            ("Cookie", &cookie2),
            ("X-Coranto-Csrf", &csrf2),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(r2.status, 503, "{}", r2.body);
    let j2: Value = serde_json::from_str(&r2.body).expect("json");
    assert_eq!(j2["code"], "provider_unavailable");
    h2.shutdown().await.expect("shutdown2");

    // 3. Disabled sandbox -> 503 sandbox_unavailable
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let fake_bin = write_exec(&bin_dir, "stub-acp", "#!/bin/sh\nexit 0\n");
    let db = coranto_db::Database::open(&state_dir.join("fail3.db"))
        .await
        .expect("db");
    let disabled_factory: Arc<dyn coranto_mcp::AgentTransportFactory> =
        Arc::new(SandboxedAcpTransportFactory::new(
            db.clone(),
            wt_root.clone(),
            SandboxConfig {
                preference: BackendPreference::Disabled,
                ..SandboxConfig::default()
            },
            Some(fake_bin),
            CliRunner::new(),
        ));
    let h3 = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("fail3-server.db")),
        worktree_root: Some(wt_root),
        agent_transport_factory: Some(disabled_factory),
        ..DaemonConfig::default()
    })
    .await
    .expect("start3");
    seed_item(&h3, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (origin3, cookie3, csrf3) = auth(&h3).await;
    let r3 = send_http(
        h3.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/runs",
        &[
            ("Origin", &origin3),
            ("Cookie", &cookie3),
            ("X-Coranto-Csrf", &csrf3),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(r3.status, 503, "{}", r3.body);
    let j3: Value = serde_json::from_str(&r3.body).expect("json");
    assert_eq!(j3["code"], "sandbox_unavailable");
    h3.shutdown().await.expect("shutdown3");
    db.close().await;
}

#[tokio::test]
#[cfg(unix)]
async fn default_daemon_agent_run_uses_sandboxed_acp_emits_mcp_and_cancels() {
    if !sandbox_available() {
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let wt_root = dir.path().join("wt");
    let wt_path = wt_root.join("miao").join("item-e2");
    std::fs::create_dir_all(&wt_path).expect("mkdir wt");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");

    // Fake ACP provider: verifies credential env vars were stripped, emits a
    // structured review comment via Coranto MCP HTTP RPC, and completes.
    let fake_acp = write_exec(
        &bin_dir,
        "fake-mcp-acp",
        r#"#!/usr/bin/env python3
import json, os, sys, urllib.request

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

mcp_url = None
mcp_token = None

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    mid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentInfo":{"name":"fake-acp","version":"1.0"},"agentCapabilities":{}}})
    elif method == "session/new":
        servers = req.get("params", {}).get("mcpServers", [])
        if servers:
            for item in servers[0].get("env", []):
                if item.get("name") == "CORANTO_MCP_URL":
                    mcp_url = item.get("value")
                elif item.get("name") == "CORANTO_MCP_TOKEN":
                    mcp_token = item.get("value")
        send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"live-sess-1"}})
    elif method == "session/prompt":
        assert "GH_TOKEN" not in os.environ, "GH_TOKEN leaked into sandbox"
        assert "SSH_AUTH_SOCK" not in os.environ, "SSH_AUTH_SOCK leaked into sandbox"
        assert "GPG_AGENT_INFO" not in os.environ, "GPG_AGENT_INFO leaked into sandbox"
        if mcp_url and mcp_token:
            payload = {
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": "emit_review_comment",
                    "arguments": {
                        "item_id": "item-e2",
                        "revision": "v1",
                        "file_path": "mm/tlb.c",
                        "line_start": 10,
                        "line_end": 12,
                        "side": "new",
                        "severity": "high",
                        "category": "locking",
                        "title": "Sandboxed ACP finding",
                        "body": "Detected via live sandboxed generic_acp.",
                        "suggested_comment": "Please guard with spin_lock_irqsave().",
                        "provider": "generic_acp",
                        "evidence_snippet": "spin_lock(&lock);"
                    }
                }
            }
            http_req = urllib.request.Request(
                mcp_url,
                data=json.dumps(payload).encode("utf-8"),
                headers={
                    "Content-Type": "application/json",
                    "Authorization": f"Bearer {mcp_token}",
                },
                method="POST",
            )
            with urllib.request.urlopen(http_req, timeout=5) as resp:
                body = json.loads(resp.read().decode("utf-8"))
                assert "result" in body, f"unexpected mcp body: {body}"
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "live-sess-1",
                "update": {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}
            }
        })
        send({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}})
"#,
    );

    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("live.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: Some(fake_acp),
        ..DaemonConfig::default()
    })
    .await
    .expect("start");
    seed_item(&handle, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (origin, cookie, csrf) = auth(&handle).await;

    let body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review locking".to_owned(),
        provider: AgentProviderChoice::GenericAcp,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("v1".to_owned()),
    })
    .expect("body");
    let start_resp = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(start_resp.status, 202, "{}", start_resp.body);
    let run: AgentRunDto = serde_json::from_str(&start_resp.body).expect("run json");

    let completed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(snap) = handle.agent_coordinator().get_run(&run.run_id) {
                if snap.status != AgentRunStatus::Running && snap.status != AgentRunStatus::Pending
                {
                    return snap;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("run finished");
    assert_eq!(
        completed.status,
        AgentRunStatus::Completed,
        "error={:?}",
        completed.error
    );

    let sug_resp = send_http(
        handle.addr(),
        "GET",
        "/api/v1/items/item-e2/agent/suggestions?revision=v1",
        &[("Origin", &origin), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(sug_resp.status, 200, "{}", sug_resp.body);
    let sug: AgentSuggestionsResponse = serde_json::from_str(&sug_resp.body).expect("sug json");
    assert_eq!(sug.comments.len(), 1);
    assert_eq!(sug.comments[0].title, "Sandboxed ACP finding");
    assert_eq!(sug.comments[0].provider, "generic_acp");
    handle.shutdown().await.expect("shutdown");

    // Verify stop/cancel cleans up a hanging live sandboxed ACP session.
    let hanging_acp = write_exec(
        &bin_dir,
        "fake-hanging-acp",
        r#"#!/usr/bin/env python3
import json, sys, time

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    mid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentInfo":{"name":"hang","version":"1.0"},"agentCapabilities":{}}})
    elif method == "session/new":
        send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"hang-1"}})
    elif method == "session/prompt":
        time.sleep(30)
"#,
    );
    let h_cancel = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("cancel.db")),
        worktree_root: Some(wt_root),
        generic_acp_bin: Some(hanging_acp),
        ..DaemonConfig::default()
    })
    .await
    .expect("start cancel");
    seed_item(&h_cancel, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (oc, cc, csrfc) = auth(&h_cancel).await;
    let r = send_http(
        h_cancel.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/runs",
        &[("Origin", &oc), ("Cookie", &cc), ("X-Coranto-Csrf", &csrfc)],
        Some(&body),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let run_c: AgentRunDto = serde_json::from_str(&r.body).expect("run");
    tokio::time::sleep(Duration::from_millis(120)).await;

    let stop = send_http(
        h_cancel.addr(),
        "POST",
        &format!("/api/v1/agent/runs/{}/stop", run_c.run_id),
        &[("Origin", &oc), ("Cookie", &cc), ("X-Coranto-Csrf", &csrfc)],
        None,
    )
    .await;
    assert_eq!(stop.status, 200, "{}", stop.body);
    let stopped: AgentRunDto = serde_json::from_str(&stop.body).expect("stopped");
    assert_eq!(stopped.status, AgentRunStatus::Cancelled);
    h_cancel.shutdown().await.expect("shutdown cancel");
}

#[tokio::test]
#[cfg(unix)]
async fn default_daemon_author_iteration_runs_sandboxed_and_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let wt_root = dir.path().join("wt");
    let wt_path = wt_root.join("miao").join("item-e2");
    std::fs::create_dir_all(&wt_path).expect("mkdir wt");

    // Initialize a clean git repo inside wt_path.
    run_git(&wt_path, &["init", "-q"]);
    run_git(&wt_path, &["config", "user.email", "test@example.org"]);
    run_git(&wt_path, &["config", "user.name", "Tester"]);
    std::fs::write(wt_path.join("lib.c"), "int val = 1;\n").expect("write");
    run_git(&wt_path, &["add", "lib.c"]);
    run_git(&wt_path, &["commit", "-q", "-m", "init"]);

    // 1. Fail closed when sandbox is disabled.
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let fake_author = write_exec(
        &bin_dir,
        "fake-author-acp",
        r#"#!/usr/bin/env python3
import json, os, sys

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    mid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentInfo":{"name":"author","version":"1.0"},"agentCapabilities":{}}})
    elif method == "session/new":
        cwd = req["params"]["cwd"]
        send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"auth-1"}})
    elif method == "session/prompt":
        with open(os.path.join(os.getcwd(), "lib.c"), "w") as f:
            f.write("int val = 2;\n")
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "auth-1",
                "update": {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Updated val to 2."}}
            }
        })
        send({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}})
"#,
    );

    let disabled_author = Arc::new(
        SandboxedAuthorAgentFactory::new(
            wt_root.clone(),
            SandboxConfig {
                preference: BackendPreference::Disabled,
                ..SandboxConfig::default()
            },
            Some(fake_author.clone()),
            CliRunner::new(),
        )
        .with_preferred_provider(AgentProviderChoice::GenericAcp),
    );
    let h_fail = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("state").join("author-fail.db")),
        worktree_root: Some(wt_root.clone()),
        author_verify_hook: VerifyHook::None,
        author_agent_factory: Some(disabled_author),
        ..DaemonConfig::default()
    })
    .await
    .expect("start fail");
    seed_item(&h_fail, ItemRole::Authored, Some(&wt_path), "v1").await;
    let (of, cf, csff) = auth(&h_fail).await;
    let iter_body = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: Vec::new(),
        extra_instruction: Some("Change val to 2".to_owned()),
        explicit_confirm: true,
        recipe_id: None,
    })
    .expect("body");
    let rf = send_http(
        h_fail.addr(),
        "POST",
        "/api/v1/items/item-e2/author/iterate",
        &[("Origin", &of), ("Cookie", &cf), ("X-Coranto-Csrf", &csff)],
        Some(&iter_body),
    )
    .await;
    assert_eq!(rf.status, 503, "{}", rf.body);
    let jf: Value = serde_json::from_str(&rf.body).expect("json");
    assert_eq!(jf["code"], "sandbox_unavailable");
    h_fail.shutdown().await.expect("shutdown fail");

    // 2. Fail closed when no provider executable is configured/found.
    let empty_dir = dir.path().join("empty-bin");
    std::fs::create_dir_all(&empty_dir).expect("mkdir empty");
    let missing_author = Arc::new(
        SandboxedAuthorAgentFactory::new(
            wt_root.clone(),
            SandboxConfig::default(),
            None,
            CliRunner::new(),
        )
        .with_override_path(&empty_dir)
        .with_use_login_shell_path(false),
    );
    let h_miss = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("state").join("author-miss.db")),
        worktree_root: Some(wt_root.clone()),
        author_agent_factory: Some(missing_author),
        ..DaemonConfig::default()
    })
    .await
    .expect("start miss");
    seed_item(&h_miss, ItemRole::Authored, Some(&wt_path), "v1").await;
    let (om, cm, csfm) = auth(&h_miss).await;
    let rm = send_http(
        h_miss.addr(),
        "POST",
        "/api/v1/items/item-e2/author/iterate",
        &[("Origin", &om), ("Cookie", &cm), ("X-Coranto-Csrf", &csfm)],
        Some(&iter_body),
    )
    .await;
    assert_eq!(rm.status, 503, "{}", rm.body);
    let jm: Value = serde_json::from_str(&rm.body).expect("json");
    assert_eq!(jm["code"], "author_agent_unavailable");
    h_miss.shutdown().await.expect("shutdown miss");

    if !sandbox_available() {
        return;
    }

    // 3. Sandboxed author iteration succeeds with read_only_worktree(false).
    let live_author = Arc::new(
        SandboxedAuthorAgentFactory::new(
            wt_root.clone(),
            SandboxConfig::default(),
            Some(fake_author),
            CliRunner::new(),
        )
        .with_preferred_provider(AgentProviderChoice::GenericAcp),
    );
    let h_ok = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("state").join("author-ok.db")),
        worktree_root: Some(wt_root),
        author_verify_hook: VerifyHook::None,
        author_agent_factory: Some(live_author),
        ..DaemonConfig::default()
    })
    .await
    .expect("start ok");
    seed_item(&h_ok, ItemRole::Authored, Some(&wt_path), "v1").await;
    let (oo, co, csfo) = auth(&h_ok).await;
    let ro = send_http(
        h_ok.addr(),
        "POST",
        "/api/v1/items/item-e2/author/iterate",
        &[("Origin", &oo), ("Cookie", &co), ("X-Coranto-Csrf", &csfo)],
        Some(&iter_body),
    )
    .await;
    assert_eq!(ro.status, 200, "{}", ro.body);
    let res: AuthorIterationResultDto = serde_json::from_str(&ro.body).expect("author result");
    assert_eq!(res.version_bump.next_revision, "v2");
    assert!(res.never_pushed_or_sent);
    assert!(res.modified_files.iter().any(|f| f == "lib.c"));
    assert_eq!(
        std::fs::read_to_string(wt_path.join("lib.c")).expect("read"),
        "int val = 2;\n"
    );
    h_ok.shutdown().await.expect("shutdown ok");
}

#[tokio::test]
#[cfg(unix)]
async fn default_daemon_translate_draft_succeeds_read_only_and_falls_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let wt_root = dir.path().join("wt");
    let wt_path = wt_root.join("miao").join("item-e2");
    std::fs::create_dir_all(&wt_path).expect("mkdir wt");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");

    // Fallback when unconfigured generic_acp
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");
    let h_unconf = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("tr-unconf.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: None,
        ..DaemonConfig::default()
    })
    .await
    .expect("start unconf");
    seed_item(&h_unconf, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (ou, cu, csfu) = auth(&h_unconf).await;
    let tr_body = serde_json::to_string(&TranslateDraftRequest {
        target: TranslateTargetKind::MailingList72Col,
        source_text: "请确认这里的锁顺序是否正确。".to_owned(),
        context_hint: None,
        provider: Some(AgentProviderChoice::GenericAcp),
    })
    .expect("body");
    let ru = send_http(
        h_unconf.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/translate",
        &[("Origin", &ou), ("Cookie", &cu), ("X-Coranto-Csrf", &csfu)],
        Some(&tr_body),
    )
    .await;
    assert_eq!(ru.status, 200, "{}", ru.body);
    let tru: TranslateDraftResponse = serde_json::from_str(&ru.body).expect("json");
    assert!(tru.used_fallback);
    assert!(tru.suggested_text.contains("请确认这里的锁顺序是否正确。"));
    assert!(!tru.warnings.is_empty());
    h_unconf.shutdown().await.expect("shutdown unconf");

    if !sandbox_available() {
        return;
    }

    // Success both with worktree (verifying read-only confinement) and without worktree.
    let fake_tr = write_exec(
        &bin_dir,
        "fake-tr-acp",
        r#"#!/usr/bin/env python3
import json, os, sys

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    mid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentInfo":{"name":"tr","version":"1.0"},"agentCapabilities":{}}})
    elif method == "session/new":
        send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"tr-1"}})
    elif method == "session/prompt":
        try:
            with open(os.path.join(os.getcwd(), "should-not-exist"), "w") as f:
                f.write("mutated")
        except OSError:
            pass
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "tr-1",
                "update": {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Could you double-check the lock ordering here to avoid potential deadlock under IRQ?"}}
            }
        })
        send({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}})
"#,
    );

    let h_ok = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("tr-ok.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: Some(fake_tr),
        ..DaemonConfig::default()
    })
    .await
    .expect("start ok");
    seed_item(&h_ok, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (oo, co, csfo) = auth(&h_ok).await;
    let ro = send_http(
        h_ok.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/translate",
        &[("Origin", &oo), ("Cookie", &co), ("X-Coranto-Csrf", &csfo)],
        Some(&tr_body),
    )
    .await;
    assert_eq!(ro.status, 200, "{}", ro.body);
    let tro: TranslateDraftResponse = serde_json::from_str(&ro.body).expect("json");
    assert!(!tro.used_fallback, "warnings={:?}", tro.warnings);
    assert!(tro.suggested_text.contains("lock ordering"));
    assert!(tro.suggested_text.lines().all(|l| l.chars().count() <= 72));
    assert!(
        !wt_path.join("should-not-exist").exists(),
        "read-only translation must not mutate worktree"
    );

    // Worktree-less translation (ephemeral isolated dir inside wt_root).
    seed_item(&h_ok, ItemRole::ToReview, None, "v1").await;
    let r_nowt = send_http(
        h_ok.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/translate",
        &[("Origin", &oo), ("Cookie", &co), ("X-Coranto-Csrf", &csfo)],
        Some(&tr_body),
    )
    .await;
    assert_eq!(r_nowt.status, 200, "{}", r_nowt.body);
    let tr_nowt: TranslateDraftResponse = serde_json::from_str(&r_nowt.body).expect("json");
    assert!(!tr_nowt.used_fallback, "warnings={:?}", tr_nowt.warnings);
    assert!(tr_nowt.suggested_text.contains("lock ordering"));
    h_ok.shutdown().await.expect("shutdown ok");

    // Failing provider -> graceful fallback
    let fail_tr = write_exec(&bin_dir, "fail-tr-acp", "#!/bin/sh\nexit 1\n");
    let h_fail = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(state_dir.join("tr-fail.db")),
        worktree_root: Some(wt_root.clone()),
        generic_acp_bin: Some(fail_tr),
        ..DaemonConfig::default()
    })
    .await
    .expect("start fail");
    seed_item(&h_fail, ItemRole::ToReview, Some(&wt_path), "v1").await;
    let (of, cf, csff) = auth(&h_fail).await;
    let rf = send_http(
        h_fail.addr(),
        "POST",
        "/api/v1/items/item-e2/agent/translate",
        &[("Origin", &of), ("Cookie", &cf), ("X-Coranto-Csrf", &csff)],
        Some(&tr_body),
    )
    .await;
    assert_eq!(rf.status, 200, "{}", rf.body);
    let trf: TranslateDraftResponse = serde_json::from_str(&rf.body).expect("json");
    assert!(trf.used_fallback);
    assert!(trf.suggested_text.contains("请确认这里的锁顺序是否正确。"));
    assert!(!trf.warnings.is_empty());
    h_fail.shutdown().await.expect("shutdown fail");

    // Timeout -> graceful fallback with timeout warning
    let sleep_tr = write_exec(&bin_dir, "sleep-tr-acp", "#!/bin/sh\nsleep 10\n");
    let db = coranto_db::Database::open(&state_dir.join("tr-to.db"))
        .await
        .expect("db");
    let factory = SandboxedAcpTransportFactory::new(
        db.clone(),
        wt_root.clone(),
        SandboxConfig::default(),
        Some(sleep_tr),
        CliRunner::new(),
    );
    let req = TranslateDraftRequest {
        target: TranslateTargetKind::MailingList72Col,
        source_text: "原始草稿".to_owned(),
        context_hint: None,
        provider: Some(AgentProviderChoice::GenericAcp),
    };
    let tr_to = translate_draft_with_timeout(
        Some(&factory),
        "item-e2",
        &wt_root,
        Some(&wt_path),
        &req,
        &CancellationToken::new(),
        Duration::from_millis(120),
    )
    .await
    .expect("timeout fallback");
    assert!(tr_to.used_fallback);
    assert_eq!(tr_to.suggested_text, "原始草稿");
    assert!(
        tr_to.warnings.iter().any(|w| w.contains("timed out")),
        "warnings={:?}",
        tr_to.warnings
    );
    db.close().await;
}
