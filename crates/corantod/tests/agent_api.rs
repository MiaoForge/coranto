use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{MockAcpTransport, MockPromptStep};
use coranto_core::{
    AgentContextAttachment, AgentProviderChoice, AgentRunDto, AgentRunStatus,
    AgentSuggestionDecision, AgentSuggestionStatus, AgentSuggestionsResponse, AuditEventKind,
    CreateSessionRequest, ItemRole, ProtocolKind, SessionInfo, StartAgentRunRequest,
    TranslateDraftRequest, TranslateDraftResponse, TranslateTargetKind, TriageState,
    UpdateAgentSuggestionRequest, UpdateAgentSuggestionResponse, WorktreeStatus, WsServerEvent,
    AGENT_BUILD_NOTE_SOURCE,
};
use coranto_db::store::{
    list_audit_logs, upsert_item_tx, upsert_pr_record_tx, upsert_repository_tx,
};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{ItemRecord, PrRecord, RepositoryRecord, WorktreeRecord};
use coranto_mcp::{
    run_stdio_http_bridge, MockAgentTransportFactory, StartAgentSessionInput, MAX_STDIO_LINE_BYTES,
    TOOL_EMIT_REVIEW_COMMENT, TOOL_REPORT_BUILD_RESULT,
};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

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
    let mut stream = TcpStream::connect(addr).await.expect("connect");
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
    stream.read_to_end(&mut raw).await.expect("read");
    let raw_str = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = raw_str.split_once("\r\n\r\n").expect("sep");
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("code")
        .parse()
        .expect("num");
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

async fn setup_daemon(
    factory: Option<Arc<dyn coranto_mcp::AgentTransportFactory>>,
    with_ready_worktree: bool,
) -> (
    tempfile::TempDir,
    DaemonHandle,
    String,
    String,
    String,
    Option<PathBuf>,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let wt_root = dir.path().join("wt");
    std::fs::create_dir_all(&wt_root).expect("wt root");
    let cfg = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join("test.db")),
        worktree_root: Some(wt_root.clone()),
        agent_transport_factory: factory,
        ..Default::default()
    };
    let handle = start_server(cfg).await.expect("start_server");

    let wt_path = if with_ready_worktree {
        let path = handle
            .worktrees()
            .planned_path("linux-riscv", "item-1")
            .expect("planned path");
        std::fs::create_dir_all(&path).expect("wt item dir");
        Some(path)
    } else {
        None
    };

    let mut tx = handle.db().begin().await.expect("tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-linux".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-1".to_owned(),
            repo_id: "repo-linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tlb".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: batch TLB shootdowns".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v3".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    if let Some(ref path) = wt_path {
        upsert_worktree_tx(
            &mut tx,
            &WorktreeRecord {
                id: "wt-1".to_owned(),
                item_id: "item-1".to_owned(),
                repo_id: "repo-linux".to_owned(),
                path: path.display().to_string(),
                base_commit: "deadbeef".to_owned(),
                applied_revision: "v3".to_owned(),
                status: WorktreeStatus::Ready,
                disk_bytes: 1024,
                last_used_at: 100,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("worktree");
    }
    tx.commit().await.expect("commit");

    let origin = format!("http://{}", handle.addr());
    let auth_body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
    })
    .expect("auth json");
    let auth_resp = send_http(
        handle.addr(),
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&auth_body),
    )
    .await;
    assert_eq!(auth_resp.status, 200);
    let cookie = auth_resp.cookie_pair().expect("cookie");
    let info: SessionInfo = serde_json::from_str(&auth_resp.body).expect("session");
    (dir, handle, origin, cookie, info.csrf_token, wt_path)
}

#[tokio::test]
async fn agent_mcp_end_to_end_persists_audit_streams_ws_and_handles_reversible_decisions() {
    let factory: Arc<dyn coranto_mcp::AgentTransportFactory> =
        Arc::new(MockAgentTransportFactory::new(|_provider| {
            MockAcpTransport::new("mock-e2e").with_steps(vec![
                MockPromptStep::Status {
                    state: "analyzing".to_owned(),
                    message: Some("Inspecting diff".to_owned()),
                },
                MockPromptStep::WaitForCancel,
            ])
        }));
    let (_dir, handle, origin, cookie, csrf, wt_path) = setup_daemon(Some(factory), true).await;
    let addr = handle.addr();

    // Open authenticated WebSocket before running agent / MCP calls.
    let ws_url = format!("ws://{addr}/api/v1/ws");
    let mut ws_req = ws_url.into_client_request().expect("ws req");
    ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_str(&origin).expect("origin"));
    ws_req
        .headers_mut()
        .insert("Cookie", HeaderValue::from_str(&cookie).expect("cookie"));
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("ws connect");
    let _ = ws.next().await;

    // Unauthenticated MCP call rejected.
    let unauth_mcp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[],
        Some(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string()),
    )
    .await;
    assert_eq!(unauth_mcp.status, 401);

    // Start a managed run with a known token & real lease to exercise MCP RPC + lease lock.
    let wt_dir = wt_path.expect("wt path");
    let lease = handle
        .worktrees()
        .leases()
        .acquire("wt-1", &wt_dir)
        .expect("lease");
    let session_token = "loopback-test-session-token";
    let run = handle
        .agent_coordinator()
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-e2e-1".to_owned(),
            session_id: "sess-e2e-1".to_owned(),
            session_token: session_token.to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Review locking".to_owned(),
            started_at: 200,
            resource_guard: Some(Box::new(lease)),
        })
        .expect("start run");
    assert_eq!(run.status, AgentRunStatus::Running);

    // DELETE worktree is blocked with 409 worktree_busy while the agent run holds the lease.
    let busy_del = send_http(
        addr,
        "DELETE",
        "/api/v1/worktrees/wt-1",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(busy_del.status, 409);

    // Case-insensitive RFC 7235 Bearer prefix works.
    let bearer = format!("bEaReR {session_token}");

    // Provider spoofing rejected.
    let spoof_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &bearer)],
        Some(
            &json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": TOOL_EMIT_REVIEW_COMMENT,
                    "arguments": {
                        "item_id": "item-1",
                        "revision": "v3",
                        "file_path": "a.c",
                        "line_start": 1,
                        "line_end": 1,
                        "side": "new",
                        "severity": "note",
                        "category": "bug",
                        "title": "Spoof",
                        "body": "Spoof body",
                        "suggested_comment": "Spoof suggestion",
                        "provider": "human",
                        "evidence_snippet": "x();"
                    }
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(spoof_resp.status, 200);
    let spoof_json: Value = serde_json::from_str(&spoof_resp.body).expect("json");
    assert_eq!(spoof_json["error"]["code"], -32602);

    // Revision mismatch rejected.
    let bad_rev_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &bearer)],
        Some(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": TOOL_EMIT_REVIEW_COMMENT,
                    "arguments": {
                        "item_id": "item-1",
                        "revision": "v2",
                        "file_path": "a.c",
                        "line_start": 1,
                        "line_end": 1,
                        "side": "new",
                        "severity": "note",
                        "category": "bug",
                        "title": "Mismatch",
                        "body": "Mismatch body",
                        "suggested_comment": "Mismatch suggestion",
                        "provider": "codex",
                        "evidence_snippet": "x();"
                    }
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(bad_rev_resp.status, 200);
    let bad_rev_json: Value = serde_json::from_str(&bad_rev_resp.body).expect("json");
    assert_eq!(bad_rev_json["error"]["code"], -32602);

    // Valid emit_review_comment persists AuditEventKind::AiSuggestion and broadcasts WS event.
    let emit_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &bearer)],
        Some(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": TOOL_EMIT_REVIEW_COMMENT,
                    "arguments": {
                        "item_id": "item-1",
                        "revision": "v3",
                        "file_path": "arch/riscv/mm/tlbflush.c",
                        "line_start": 42,
                        "line_end": 44,
                        "side": "new",
                        "severity": "high",
                        "category": "locking",
                        "title": "Use irqsave",
                        "body": "Lockdep warns when IRQs stay enabled.",
                        "suggested_comment": "Could we use raw_spin_lock_irqsave() here?",
                        "provider": "codex",
                        "evidence_snippet": "raw_spin_lock(&ctx->lock);"
                    }
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(emit_resp.status, 200);
    let emit_json: Value = serde_json::from_str(&emit_resp.body).expect("json");
    let suggestion_id = emit_json["result"]["structuredContent"]["suggestion_id"]
        .as_str()
        .expect("suggestion_id")
        .to_owned();

    // Valid report_build_result persists untrusted AiBuildNote.
    let build_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &bearer)],
        Some(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": TOOL_REPORT_BUILD_RESULT,
                    "arguments": {
                        "item_id": "item-1",
                        "revision": "v3",
                        "summary": "Build succeeded in agent note",
                        "command": "make ARCH=riscv",
                        "exit_code": 0,
                        "notes": "Untrusted observation",
                        "provider": "codex"
                    }
                }
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(build_resp.status, 200);
    let build_json: Value = serde_json::from_str(&build_resp.body).expect("json");
    assert_eq!(
        build_json["result"]["structuredContent"]["source"],
        AGENT_BUILD_NOTE_SOURCE
    );
    assert_eq!(
        build_json["result"]["structuredContent"]["tested_by_eligible"],
        false
    );

    // Invalid and unknown revisions rejected on GET suggestions.
    let bad_rev_syntax = send_http(
        addr,
        "GET",
        "/api/v1/items/item-1/agent/suggestions?revision=%20v3",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(bad_rev_syntax.status, 400);

    let bogus_rev = send_http(
        addr,
        "GET",
        "/api/v1/items/item-1/agent/suggestions?revision=bogus-rev-999",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(bogus_rev.status, 404);

    // GET suggestions surfaces both comment and untrusted build note.
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/item-1/agent/suggestions?revision=v3",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let listed: AgentSuggestionsResponse = serde_json::from_str(&list_resp.body).expect("listed");
    assert_eq!(listed.comments.len(), 1);
    assert_eq!(listed.comments[0].status, AgentSuggestionStatus::Open);
    assert_eq!(listed.build_notes.len(), 1);
    assert!(!listed.build_notes[0].tested_by_eligible);

    // Reversible adopt -> restore -> dismiss decisions persist HumanEdit in audit_log.
    for (decision, expected_status) in [
        (
            AgentSuggestionDecision::Adopt,
            AgentSuggestionStatus::Adopted,
        ),
        (
            AgentSuggestionDecision::Restore,
            AgentSuggestionStatus::Open,
        ),
        (
            AgentSuggestionDecision::Dismiss,
            AgentSuggestionStatus::Dismissed,
        ),
    ] {
        let dec_body = serde_json::to_string(&UpdateAgentSuggestionRequest {
            decision,
            note: None,
        })
        .expect("dec body");
        let dec_resp = send_http(
            addr,
            "POST",
            &format!("/api/v1/agent/suggestions/{suggestion_id}/decision"),
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&dec_body),
        )
        .await;
        assert_eq!(dec_resp.status, 200);
        let updated: UpdateAgentSuggestionResponse =
            serde_json::from_str(&dec_resp.body).expect("dec resp");
        assert_eq!(updated.status, expected_status);
    }

    // Stop cancels the running session cleanly, revokes the MCP token, and releases the lease.
    let stop_resp = send_http(
        addr,
        "POST",
        "/api/v1/agent/runs/run-e2e-1/stop",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(stop_resp.status, 200);
    let stopped_dto: AgentRunDto = serde_json::from_str(&stop_resp.body).expect("stopped");
    assert_eq!(stopped_dto.status, AgentRunStatus::Cancelled);

    let revoked_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &bearer)],
        Some(&json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" }).to_string()),
    )
    .await;
    assert_eq!(revoked_resp.status, 401);

    // After stop completes, DELETE worktree succeeds cleanly.
    let freed_del = send_http(
        addr,
        "DELETE",
        "/api/v1/worktrees/wt-1",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(freed_del.status, 204);

    // Collect WebSocket events and verify review comment, build note, and completion arrived.
    let mut saw_comment = false;
    let mut saw_build_note = false;
    let mut saw_cancelled = false;
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            if let Ok(ev) = serde_json::from_str::<WsServerEvent>(&text) {
                match ev {
                    WsServerEvent::AgentReviewCommentEmitted { .. } => saw_comment = true,
                    WsServerEvent::AgentBuildNoteReported { .. } => saw_build_note = true,
                    WsServerEvent::AgentRunCompleted {
                        status: AgentRunStatus::Cancelled,
                        ..
                    } => {
                        saw_cancelled = true;
                    }
                    _ => {}
                }
                if saw_comment && saw_build_note && saw_cancelled {
                    break;
                }
            }
        }
    })
    .await;
    assert!(saw_comment, "expected AgentReviewCommentEmitted WS event");
    assert!(saw_build_note, "expected AgentBuildNoteReported WS event");
    assert!(
        saw_cancelled,
        "expected AgentRunCompleted(cancelled) WS event"
    );

    // Verify SQLite audit_log persistence and canonical agent:* actor attribution.
    let logs = list_audit_logs(handle.db().pool()).await.expect("logs");
    let ai_sug = logs
        .iter()
        .find(|l| l.event_type == AuditEventKind::AiSuggestion.as_str())
        .expect("ai suggestion log");
    assert_eq!(ai_sug.actor, "agent:codex");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::AiBuildNote.as_str()));
    assert_eq!(
        logs.iter()
            .filter(|l| l.event_type == AuditEventKind::HumanEdit.as_str())
            .count(),
        3
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn agent_runs_work_without_prepared_worktree_validate_revision_and_translate_falls_back() {
    // Use an isolated empty override PATH so this test stays deterministic even
    // when real `codex`/`omp`/`agy` CLIs are installed on the host machine.
    let empty_bin_dir = tempfile::tempdir().expect("empty bin dir");
    let empty_path = empty_bin_dir.path().to_path_buf();

    // 1. Without a prepared worktree, POST /agent/runs uses an ephemeral read-only workspace
    //    and succeeds (202 Accepted) when a transport factory is configured.
    let mock_factory = Arc::new(MockAgentTransportFactory::new(|_| {
        MockAcpTransport::new("mock-chat")
    }));
    let (_chat_dir, chat_handle, chat_origin, chat_cookie, chat_csrf, _chat_wt) =
        setup_daemon(Some(mock_factory), false).await;
    let chat_addr = chat_handle.addr();
    let chat_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Summarize this patch series".to_owned(),
        provider: AgentProviderChoice::Codex,
        contexts: vec![
            AgentContextAttachment::CurrentDiff,
            AgentContextAttachment::RepoSymbolIndex,
        ],
        revision: Some("v3".to_owned()),
    })
    .expect("chat body");
    let chat_resp = send_http(
        chat_addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &chat_origin),
            ("Cookie", &chat_cookie),
            ("X-Coranto-Csrf", &chat_csrf),
        ],
        Some(&chat_body),
    )
    .await;
    assert_eq!(
        chat_resp.status, 202,
        "expected 202 without prepared worktree: {}",
        chat_resp.body
    );
    let started_run: AgentRunDto = serde_json::from_str(&chat_resp.body).expect("decode run dto");
    assert_eq!(started_run.item_id, "item-1");
    assert_eq!(started_run.revision, "v3");
    let ephemeral_wt = started_run
        .worktree_path
        .as_deref()
        .expect("ephemeral workspace path");
    assert!(
        ephemeral_wt.contains(".coranto-agent-"),
        "expected ephemeral workspace under wt root, got `{ephemeral_wt}`"
    );
    let mut invalid: StartAgentRunRequest = serde_json::from_str(&chat_body).expect("request");
    invalid.parent_run_id = Some("unknown".into());
    let rejected = send_http(
        chat_addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &chat_origin),
            ("Cookie", &chat_cookie),
            ("X-Coranto-Csrf", &chat_csrf),
        ],
        Some(&serde_json::to_string(&invalid).expect("serialize")),
    )
    .await;
    assert_eq!(rejected.status, 409);
    chat_handle.shutdown().await.expect("shutdown chat daemon");
    let saved = coranto_db::Database::open(&_chat_dir.path().join("test.db"))
        .await
        .expect("reopen");
    let json: String = sqlx::query_scalar("SELECT snapshot_json FROM agent_runs WHERE run_id=?")
        .bind(&started_run.run_id)
        .fetch_one(saved.pool())
        .await
        .expect("saved snapshot");
    let snapshot: AgentRunDto = serde_json::from_str(&json).expect("snapshot");
    assert_eq!(snapshot.prompt, started_run.prompt);
    assert!(snapshot.worktree_path.is_none());
    assert!(
        !std::path::Path::new(ephemeral_wt).exists(),
        "ephemeral agent workspace must be cleaned up after run shutdown"
    );

    // 2. Without a transport factory, CSRF is still enforced (403) and missing transport fails closed (503).
    let (_dir, handle, origin, cookie, csrf, _wt) = setup_daemon(None, false).await;
    let addr = handle.addr();

    let start_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review".to_owned(),
        provider: AgentProviderChoice::GenericAcp,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("v3".to_owned()),
    })
    .expect("start body");
    let no_csrf = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[("Origin", &origin), ("Cookie", &cookie)],
        Some(&start_body),
    )
    .await;
    assert_eq!(no_csrf.status, 403);

    let no_transport = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&start_body),
    )
    .await;
    assert_eq!(no_transport.status, 503);

    // Bogus revision returns 404 revision_not_found.
    let bogus_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review".to_owned(),
        provider: AgentProviderChoice::Codex,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("bogus-rev-999".to_owned()),
    })
    .expect("bogus body");
    let bogus_rev = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&bogus_body),
    )
    .await;
    assert_eq!(bogus_rev.status, 404);

    // Translate endpoint gracefully falls back without losing manual text.
    let tr_body = serde_json::to_string(&TranslateDraftRequest {
        target: TranslateTargetKind::MailingList72Col,
        source_text: format!(
            "请检查这里的锁。\n{} Signed-off-by: Agent <a@b>",
            "a".repeat(65)
        ),
        context_hint: None,
        provider: Some(AgentProviderChoice::GenericAcp),
    })
    .expect("tr body");
    let tr_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/translate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&tr_body),
    )
    .await;
    assert_eq!(tr_resp.status, 200);
    let tr: TranslateDraftResponse = serde_json::from_str(&tr_resp.body).expect("tr json");
    assert!(tr.used_fallback);
    assert!(tr.stripped_forbidden_trailers);
    assert!(!tr.suggested_text.contains("Signed-off-by:"));
    assert!(tr.suggested_text.contains("请检查这里的锁。"));

    handle.shutdown().await.expect("shutdown");

    // 2. With a ready worktree and an unavailable provider binary, POST /agent/runs fails closed with 503.
    let unavail_dir = tempfile::tempdir().expect("unavail dir");
    let wt_root = unavail_dir.path().join("wt");
    std::fs::create_dir_all(&wt_root).expect("mkdir wt");
    let db = coranto_db::Database::open(&unavail_dir.path().join("unavail.db"))
        .await
        .expect("open db");
    let unavail_factory: Arc<dyn coranto_mcp::AgentTransportFactory> = Arc::new(
        corantod::agent_acp::SandboxedAcpTransportFactory::new(
            db.clone(),
            wt_root,
            coranto_sandbox::SandboxConfig::default(),
            None,
            coranto_cli::CliRunner::new(),
        )
        .with_override_path(empty_path)
        .with_use_login_shell_path(false),
    );
    let (_dir2, handle2, origin2, cookie2, csrf2, _wt2) =
        setup_daemon(Some(unavail_factory), true).await;
    let codex_start_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review".to_owned(),
        provider: AgentProviderChoice::Codex,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("v3".to_owned()),
    })
    .expect("codex body");
    let unavail = send_http(
        handle2.addr(),
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &origin2),
            ("Cookie", &cookie2),
            ("X-Coranto-Csrf", &csrf2),
        ],
        Some(&codex_start_body),
    )
    .await;
    assert_eq!(unavail.status, 503, "{}", unavail.body);
    let unavail_json: Value = serde_json::from_str(&unavail.body).expect("json");
    assert_eq!(unavail_json["code"], "provider_unavailable");
    handle2.shutdown().await.expect("shutdown2");
    db.close().await;
}

#[tokio::test]
async fn agent_runs_reject_worktree_revision_mismatch_for_ml_and_pr() {
    let factory: Arc<dyn coranto_mcp::AgentTransportFactory> =
        Arc::new(MockAgentTransportFactory::new(|_| {
            MockAcpTransport::new("mock-rev").with_steps(vec![MockPromptStep::WaitForCancel])
        }));
    let (_dir, handle, origin, cookie, csrf, wt_path) = setup_daemon(Some(factory), true).await;
    let addr = handle.addr();

    // 1. Mailing List mismatch: worktree is at v2 while item/request is v3.
    let mut tx = handle.db().begin().await.expect("tx");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "item-1".to_owned(),
            repo_id: "repo-linux".to_owned(),
            path: wt_path.expect("wt").display().to_string(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v2".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 100,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("update wt");

    // Insert a GitHub PR item whose worktree is at aaa1111 while head_sha is bbb2222.
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-llvm".to_owned(),
            slug: "llvm/llvm-project".to_owned(),
            display_name: "LLVM".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("llvm repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr-1".to_owned(),
            repo_id: "repo-llvm".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::ToReview,
            title: "RISCV: tighten masking".to_owned(),
            author_name: "Grace".to_owned(),
            author_email: None,
            latest_revision: "bbb2222".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-pr-1".to_owned(),
            pr_number: 42,
            author_login: "grace".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "0000000".to_owned(),
            head_ref: "fix".to_owned(),
            head_sha: "bbb2222".to_owned(),
            mergeable_state: Some("clean".to_owned()),
            ci_summary: None,
            body_markdown: "Fix".to_owned(),
            updated_at: 100,
            is_draft: false,
            mergeable: None,
            review_decision: None,
            additions: 0,
            deletions: 0,
            labels_json: "[]".to_owned(),
            approval_count: 0,
            review_requested_for_me: false,
        },
    )
    .await
    .expect("pr record");
    let pr_wt_path = handle
        .worktrees()
        .planned_path("llvm/llvm-project", "item-pr-1")
        .expect("pr planned path");
    std::fs::create_dir_all(&pr_wt_path).expect("pr wt dir");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-pr-1".to_owned(),
            item_id: "item-pr-1".to_owned(),
            repo_id: "repo-llvm".to_owned(),
            path: pr_wt_path.display().to_string(),
            base_commit: "0000000".to_owned(),
            applied_revision: "aaa1111".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 100,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr wt");
    tx.commit().await.expect("commit");

    let ml_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review".to_owned(),
        provider: AgentProviderChoice::Codex,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("v3".to_owned()),
    })
    .expect("ml body");
    let ml_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&ml_body),
    )
    .await;
    assert_eq!(ml_resp.status, 409);
    let ml_json: Value = serde_json::from_str(&ml_resp.body).expect("ml json");
    assert_eq!(ml_json["code"], "worktree_revision_mismatch");
    assert!(handle
        .agent_coordinator()
        .runs_for_item("item-1", None)
        .is_empty());

    let pr_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review PR".to_owned(),
        provider: AgentProviderChoice::Codex,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("bbb2222".to_owned()),
    })
    .expect("pr body");
    let pr_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&pr_body),
    )
    .await;
    assert_eq!(pr_resp.status, 409);
    let pr_json: Value = serde_json::from_str(&pr_resp.body).expect("pr json");
    assert_eq!(pr_json["code"], "worktree_revision_mismatch");
    assert!(handle
        .agent_coordinator()
        .runs_for_item("item-pr-1", None)
        .is_empty());

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn stdio_http_bridge_forwards_emit_review_comment_to_loopback_mcp_rpc() {
    let factory: Arc<dyn coranto_mcp::AgentTransportFactory> =
        Arc::new(MockAgentTransportFactory::new(|_| {
            MockAcpTransport::new("mock-bridge").with_steps(vec![MockPromptStep::WaitForCancel])
        }));
    let (_dir, handle, _origin, _cookie, _csrf, wt_path) = setup_daemon(Some(factory), true).await;
    let addr = handle.addr();
    let mcp_url = format!("http://{addr}/api/v1/mcp/rpc");
    let session_token = "bridge-e2e-session-token";
    let wt_dir = wt_path.expect("wt");
    let lease = handle
        .worktrees()
        .leases()
        .acquire("wt-1", &wt_dir)
        .expect("lease");

    handle
        .agent_coordinator()
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-bridge-1".to_owned(),
            session_id: "sess-bridge-1".to_owned(),
            session_token: session_token.to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Review via bridge".to_owned(),
            started_at: 300,
            resource_guard: Some(Box::new(lease)),
        })
        .expect("start run");

    let stdin_line = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "tools/call",
            "params": {
                "name": TOOL_EMIT_REVIEW_COMMENT,
                "arguments": {
                    "item_id": "item-1",
                    "revision": "v3",
                    "file_path": "arch/riscv/mm/tlbflush.c",
                    "line_start": 10,
                    "line_end": 12,
                    "side": "new",
                    "severity": "medium",
                    "category": "locking",
                    "title": "Bridge forwarded finding",
                    "body": "Sent through coranto-mcp-stdio loopback bridge.",
                    "suggested_comment": "Please double-check IRQ state here.",
                    "provider": "codex",
                    "evidence_snippet": "raw_spin_lock(&lock);"
                }
            }
        })
    );

    let url_clone = mcp_url.clone();
    let tok_clone = session_token.to_owned();
    let stdout_bytes = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        run_stdio_http_bridge(
            std::io::Cursor::new(stdin_line.into_bytes()),
            &mut out,
            &url_clone,
            &tok_clone,
            MAX_STDIO_LINE_BYTES,
        )
        .expect("bridge ok");
        out
    })
    .await
    .expect("join bridge");

    let stdout_str = String::from_utf8(stdout_bytes).expect("utf8");
    let resp: Value = serde_json::from_str(stdout_str.trim()).expect("rpc json");
    assert_eq!(resp["id"], 77);
    assert!(resp.get("error").is_none(), "unexpected error: {resp}");
    assert_eq!(
        resp["result"]["structuredContent"]["title"],
        "Bridge forwarded finding"
    );

    let logs = list_audit_logs(handle.db().pool()).await.expect("logs");
    assert!(logs.iter().any(|l| {
        l.event_type == AuditEventKind::AiSuggestion.as_str()
            && l.actor == "agent:codex"
            && l.payload_json.contains("Bridge forwarded finding")
    }));

    let _ = handle.agent_coordinator().stop_run("run-bridge-1").await;
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn suggestion_decision_uses_bounded_lookup_and_preserves_reversible_audit_chain() {
    use coranto_core::{
        AgentReviewCommentDto, AgentSuggestionDecision, AgentSuggestionStatus,
        AgentSuggestionsResponse, UpdateAgentSuggestionRequest, UpdateAgentSuggestionResponse,
    };
    use coranto_db::store::append_audit_log_tx;
    use coranto_db::NewAuditLogEntry;

    let (_dir, handle, origin, cookie, csrf, _wt_path) = setup_daemon(None, false).await;
    let addr = handle.addr();

    let mut tx = handle.db().begin_immediate().await.expect("tx");
    // Seed an unrelated item and many historical suggestions across both items.
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-other".to_owned(),
            repo_id: "repo-linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:other".to_owned(),
            role: ItemRole::ToReview,
            title: "Other series".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 90,
            updated_at: 90,
        },
    )
    .await
    .expect("other item");

    for i in 0..80 {
        let item_id = if i % 2 == 0 { "item-other" } else { "item-1" };
        let revision = if i % 2 == 0 { "v1" } else { "v3" };
        let comment = AgentReviewCommentDto {
            suggestion_id: format!("sug-noise-{i}"),
            session_id: "sess-noise".to_owned(),
            item_id: item_id.to_owned(),
            revision: revision.to_owned(),
            file_path: "src/noise.c".to_owned(),
            line_start: 1,
            line_end: 1,
            side: coranto_core::AgentReviewSide::New,
            severity: coranto_core::AgentReviewSeverity::Note,
            category: "style".to_owned(),
            title: format!("Noise {i}"),
            body: "Unrelated historical suggestion".to_owned(),
            suggested_comment: "nit".to_owned(),
            provider: "codex".to_owned(),
            evidence_snippet: "int x;".to_owned(),
            status: AgentSuggestionStatus::Open,
            decision_note: None,
            submitted_url: None,
            submitted_body: None,
            submitted_author: None,
            submitted_at: None,
            created_at: 100 + i,
        };
        append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: 100 + i,
                actor: "agent:codex".to_owned(),
                event_type: AuditEventKind::AiSuggestion,
                item_id: Some(item_id.to_owned()),
                payload_json: serde_json::to_string(&comment).expect("json"),
            },
        )
        .await
        .expect("seed noise");
    }

    let target = AgentReviewCommentDto {
        suggestion_id: "sug-target-88".to_owned(),
        session_id: "sess-target".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v3".to_owned(),
        file_path: "arch/riscv/mm/tlbflush.c".to_owned(),
        line_start: 42,
        line_end: 42,
        side: coranto_core::AgentReviewSide::New,
        severity: coranto_core::AgentReviewSeverity::High,
        category: "locking".to_owned(),
        title: "Missing irqsave".to_owned(),
        body: "Use raw_spin_lock_irqsave".to_owned(),
        suggested_comment: "Switch to irqsave?".to_owned(),
        provider: "omp".to_owned(),
        evidence_snippet: "raw_spin_lock(&lock);".to_owned(),
        status: AgentSuggestionStatus::Open,
        decision_note: None,
        submitted_url: None,
        submitted_body: None,
        submitted_author: None,
        submitted_at: None,
        created_at: 500,
    };
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 500,
            actor: "agent:omp".to_owned(),
            event_type: AuditEventKind::AiSuggestion,
            item_id: Some("item-1".to_owned()),
            payload_json: serde_json::to_string(&target).expect("json"),
        },
    )
    .await
    .expect("seed target");
    tx.commit().await.expect("commit");

    // adopt -> restore -> dismiss
    for (decision, expected_status, note) in [
        (
            AgentSuggestionDecision::Adopt,
            AgentSuggestionStatus::Adopted,
            Some("looks right"),
        ),
        (
            AgentSuggestionDecision::Restore,
            AgentSuggestionStatus::Open,
            Some("reconsider"),
        ),
        (
            AgentSuggestionDecision::Dismiss,
            AgentSuggestionStatus::Dismissed,
            Some("not applicable"),
        ),
    ] {
        let body = serde_json::to_string(&UpdateAgentSuggestionRequest {
            decision,
            note: note.map(str::to_owned),
        })
        .expect("req json");
        let resp = send_http(
            addr,
            "POST",
            "/api/v1/agent/suggestions/sug-target-88/decision",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&body),
        )
        .await;
        assert_eq!(resp.status, 200, "{}", resp.body);
        let parsed: UpdateAgentSuggestionResponse =
            serde_json::from_str(&resp.body).expect("resp json");
        assert_eq!(parsed.suggestion_id, "sug-target-88");
        assert_eq!(parsed.status, expected_status);

        let list_resp = send_http(
            addr,
            "GET",
            "/api/v1/items/item-1/agent/suggestions?revision=v3",
            &[("Origin", &origin), ("Cookie", &cookie)],
            None,
        )
        .await;
        assert_eq!(list_resp.status, 200);
        let listed: AgentSuggestionsResponse =
            serde_json::from_str(&list_resp.body).expect("listed");
        let found = listed
            .comments
            .iter()
            .find(|c| c.suggestion_id == "sug-target-88")
            .expect("target listed");
        assert_eq!(found.status, expected_status);
        assert_eq!(found.decision_note.as_deref(), note);
    }

    // All three human decision audit entries remain appended in order.
    let logs = list_audit_logs(handle.db().pool()).await.expect("logs");
    let decision_logs: Vec<_> = logs
        .iter()
        .filter(|l| {
            l.event_type == AuditEventKind::HumanEdit.as_str()
                && l.payload_json.contains("sug-target-88")
        })
        .collect();
    assert_eq!(decision_logs.len(), 3);
    assert!(decision_logs[0].payload_json.contains("\"adopt\""));
    assert!(decision_logs[1].payload_json.contains("\"restore\""));
    assert!(decision_logs[2].payload_json.contains("\"dismiss\""));

    // Unknown suggestion id returns 404.
    let missing_resp = send_http(
        addr,
        "POST",
        "/api/v1/agent/suggestions/sug-missing/decision",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(r#"{"decision":"adopt"}"#),
    )
    .await;
    assert_eq!(missing_resp.status, 404);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn mcp_sink_and_suggestion_decision_redact_secrets_in_audit_log() {
    use coranto_core::{
        AgentBuildNoteDto, AgentReviewCommentDto, AgentReviewSeverity, AgentReviewSide,
    };
    use coranto_mcp::McpEventSink;
    use corantod::broadcast::EventBus;
    use corantod::handlers_agent::SqliteMcpEventSink;

    let (_dir, handle, origin, cookie, csrf, _wt) = setup_daemon(None, false).await;
    let addr = handle.addr();

    let sink = SqliteMcpEventSink::new(
        handle.db().clone(),
        EventBus::new(),
        Arc::new(corantod::ensemble_acp::EnsembleMcpRegistry::new()),
    );
    let comment = AgentReviewCommentDto {
        suggestion_id: "sug-secret-1".to_owned(),
        session_id: "sess-1".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v3".to_owned(),
        file_path: "src/lib.rs".to_owned(),
        line_start: 10,
        line_end: 12,
        side: AgentReviewSide::New,
        severity: AgentReviewSeverity::High,
        category: "security".to_owned(),
        title: "Avoid token ghp_mcpTitle111".to_owned(),
        body: "Saw github_pat_mcpBody222 and Authorization: Bearer mcpBearer333 plus https://alice:mcpUrlPass444@example.org/repo".to_owned(),
        suggested_comment: "SMTP_PASSWORD=mcpSmtp555".to_owned(),
        provider: "codex".to_owned(),
        evidence_snippet: "let tok = \"ghp_mcpEvid123\";".to_owned(),
        status: AgentSuggestionStatus::Open,
        decision_note: None, submitted_url: None, submitted_body: None, submitted_author: None, submitted_at: None,
        created_at: 600,
    };
    sink.on_review_comment(&comment)
        .await
        .expect("persist review comment");

    let note = AgentBuildNoteDto {
        note_id: "note-secret-1".to_owned(),
        session_id: "sess-1".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v3".to_owned(),
        summary: "failed with ghp_noteTok777".to_owned(),
        command: "curl -H 'X-Coranto-Csrf: mcpCsrf666'".to_owned(),
        exit_code: Some(1),
        notes: "Authorization: Custom noteAuth888".to_owned(),
        provider: "codex".to_owned(),
        source: AGENT_BUILD_NOTE_SOURCE.to_owned(),
        tested_by_eligible: false,
        created_at: 601,
    };
    sink.on_build_note(&note).await.expect("persist build note");

    let dec_resp = send_http(
        addr,
        "POST",
        "/api/v1/agent/suggestions/sug-secret-1/decision",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&UpdateAgentSuggestionRequest {
                decision: AgentSuggestionDecision::Adopt,
                note: Some("copied Bearer decTok999 and X-Coranto-Csrf: decCsrf000".to_owned()),
            })
            .expect("req json"),
        ),
    )
    .await;
    assert_eq!(dec_resp.status, 200, "{}", dec_resp.body);

    let logs = list_audit_logs(handle.db().pool()).await.expect("logs");
    let relevant: String = logs
        .iter()
        .filter(|l| {
            l.payload_json.contains("sug-secret-1") || l.payload_json.contains("note-secret-1")
        })
        .map(|l| l.payload_json.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for secret in [
        "mcpTitle111",
        "mcpBody222",
        "mcpBearer333",
        "mcpUrlPass444",
        "mcpSmtp555",
        "mcpEvid123",
        "mcpCsrf666",
        "noteTok777",
        "noteAuth888",
        "decTok999",
        "decCsrf000",
    ] {
        assert!(
            !relevant.contains(secret),
            "secret `{secret}` leaked in agent audit_log: {relevant}"
        );
    }
    for row in logs.iter().filter(|l| {
        l.payload_json.contains("sug-secret-1") || l.payload_json.contains("note-secret-1")
    }) {
        assert_eq!(
            row.payload_sha256,
            coranto_db::sha256_hex(&row.payload_json)
        );
    }

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn single_agent_run_rejects_ensemble_provider_and_mounts_bounded_contexts() {
    use coranto_acp::MockAcpHandle;
    use std::sync::Mutex;

    struct RecordingFactory {
        handles: Mutex<Vec<MockAcpHandle>>,
    }
    struct DenyPerm;
    impl coranto_acp::PermissionHandler for DenyPerm {
        fn handle_permission<'a>(
            &'a self,
            _req: &'a coranto_acp::PermissionRequest,
        ) -> coranto_acp::BoxFuture<'a, coranto_core::AcpPermissionDecision> {
            Box::pin(async {
                coranto_core::AcpPermissionDecision::Deny {
                    reason: "mock".to_owned(),
                    option_id: None,
                }
            })
        }
    }
    impl coranto_mcp::AgentTransportFactory for RecordingFactory {
        fn connect<'a>(
            &'a self,
            _provider: AgentProviderChoice,
            _worktree_path: Option<&'a std::path::Path>,
            _cancel: &'a tokio_util::sync::CancellationToken,
        ) -> coranto_acp::BoxFuture<
            'a,
            Result<coranto_mcp::ConnectedAcpClient, coranto_mcp::McpError>,
        > {
            let transport =
                MockAcpTransport::new("sess-ctx").with_steps(vec![
                    MockPromptStep::RawLine(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-ctx","update":{"sessionUpdate":"token_usage","model":"A","usage":{"totalTokens":1200,"inputTokens":1000,"outputTokens":200,"cachedReadTokens":600}}}}).to_string()),
                    MockPromptStep::TextChunk {
                    text: "done".to_owned(),
                    is_thought: false,
                }]);
            let (client, handle) = coranto_acp::AcpClient::from_mock(
                transport,
                Arc::new(DenyPerm),
                coranto_acp::AcpClientConfig::default(),
            );
            self.handles.lock().unwrap().push(handle);
            Box::pin(async move { Ok(coranto_mcp::ConnectedAcpClient::new(client, None)) })
        }
    }

    let factory = Arc::new(RecordingFactory {
        handles: Mutex::new(Vec::new()),
    });
    let (_dir, handle, origin, cookie, csrf, wt_path) =
        setup_daemon(Some(factory.clone()), true).await;
    let addr = handle.addr();

    // Reject `provider: "ensemble"` on single-agent endpoint with HTTP 400.
    let ens_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Review".to_owned(),
        provider: AgentProviderChoice::Ensemble,
        contexts: vec![AgentContextAttachment::CurrentDiff],
        revision: Some("v3".to_owned()),
    })
    .expect("ens body");
    let bad_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&ens_body),
    )
    .await;
    assert_eq!(bad_resp.status, 400, "{}", bad_resp.body);
    let bad_json: Value = serde_json::from_str(&bad_resp.body).expect("json");
    assert_eq!(bad_json["code"], "invalid_provider");

    // Seed a source file inside the ready worktree for RepoSymbolIndex context.
    let wt_dir = wt_path.expect("wt path");
    std::fs::write(wt_dir.join("sample.rs"), "pub fn demo_symbol_marker() {}\n")
        .expect("write sample.rs");

    let run_body = serde_json::to_string(&StartAgentRunRequest {
        model_selection: None,
        parent_run_id: None,
        prompt: "Check mounted contexts".to_owned(),
        provider: AgentProviderChoice::Codex,
        contexts: vec![
            AgentContextAttachment::CurrentDiff,
            AgentContextAttachment::WorktreeLogs,
            AgentContextAttachment::InterVersionDiff,
            AgentContextAttachment::RepoSymbolIndex,
        ],
        revision: Some("v3".to_owned()),
    })
    .expect("run body");
    let ok_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/agent/runs",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&run_body),
    )
    .await;
    assert_eq!(ok_resp.status, 202, "{}", ok_resp.body);

    let prompt_text = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(h) = factory.handles.lock().unwrap().first() {
                if let Some(frame) = h
                    .recorded_frames()
                    .into_iter()
                    .find(|f| f.get("method").and_then(Value::as_str) == Some("session/prompt"))
                {
                    return frame["params"]["prompt"][0]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned();
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("expected session/prompt frame");

    assert!(prompt_text.contains("### Mounted context: current_diff"));
    assert!(prompt_text.contains("### Mounted context: worktree_logs"));
    assert!(prompt_text.contains("no build/verification runs recorded"));
    assert!(prompt_text.contains("### Mounted context: repo_symbol_index"));
    assert!(prompt_text.contains("demo_symbol_marker"));
    for scope in ["tokens", "snapshot"] {
        let payload = json!({"source":"codex","scope":scope}).to_string();
        let rejected = send_http(
            addr,
            "POST",
            "/api/v1/agent/usage",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&payload),
        )
        .await;
        assert_eq!(rejected.status, 400);
    }
    let payload = r#"{"source":"coranto","scope":"tokens"}"#;
    let denied = send_http(
        addr,
        "POST",
        "/api/v1/agent/usage",
        &[("Origin", &origin), ("Cookie", &cookie)],
        Some(payload),
    )
    .await;
    assert_eq!(denied.status, 403);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result = send_http(
                addr,
                "POST",
                "/api/v1/agent/usage",
                &[
                    ("Origin", &origin),
                    ("Cookie", &cookie),
                    ("X-Coranto-Csrf", &csrf),
                ],
                Some(payload),
            )
            .await;
            assert_eq!(result.status, 200, "{}", result.body);
            let report: coranto_core::usage::UsageReport =
                serde_json::from_str(&result.body).unwrap();
            if let Some(row) = report.records.first() {
                assert_eq!(row.sample.counts.total_tokens, 1200);
                assert_eq!(row.sample.counts.cached_read_tokens, Some(600));
                assert!(!result.body.contains("demo_symbol_marker"));
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    handle.shutdown().await.expect("shutdown");
}
