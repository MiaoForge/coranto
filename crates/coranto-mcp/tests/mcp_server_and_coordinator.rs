use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_acp::{
    AcpClient, AcpClientConfig, MockAcpHandle, MockAcpTransport, MockPromptStep, MockRpcFault,
};
use coranto_core::{
    AgentContextAttachment, AgentProviderChoice, AgentRunDto, AgentRunStatus,
    TranslateDraftRequest, TranslateTargetKind, AGENT_BUILD_NOTE_SOURCE,
};
use coranto_mcp::{
    parse_loopback_mcp_url, sanitize_and_wrap_72_columns, translate_draft,
    translate_draft_with_timeout, wrap_72_columns, AgentRunObserver, AgentSessionCoordinator,
    AgentTransportFactory, ConnectedAcpClient, InMemoryMcpSink, McpBridgeConfig, McpError,
    McpServer, McpSessionBinding, MockAgentTransportFactory, StartAgentSessionInput,
    TOOL_EMIT_REVIEW_COMMENT, TOOL_REPORT_BUILD_RESULT,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

fn binding() -> McpSessionBinding {
    McpSessionBinding {
        session_id: "sess-test-1".to_owned(),
        item_id: "item-riscv-1".to_owned(),
        revision: "v3".to_owned(),
        provider: AgentProviderChoice::Codex,
        worktree_path: None,
        ensemble_scope: None,
    }
}

fn valid_review_args() -> Value {
    json!({
        "item_id": "item-riscv-1",
        "revision": "v3",
        "file_path": "arch/riscv/mm/tlbflush.c",
        "line_start": 42,
        "line_end": 48,
        "side": "new",
        "severity": "high",
        "category": "locking",
        "title": "Use irqsave around raw_spin_lock",
        "body": "Interrupts may still be enabled here, risking a lockdep deadlock.",
        "suggested_comment": "Could we switch to raw_spin_lock_irqsave() on this path?",
        "provider": "codex",
        "evidence_snippet": "raw_spin_lock(&ctx->lock);"
    })
}

fn valid_build_args() -> Value {
    json!({
        "item_id": "item-riscv-1",
        "revision": "v3",
        "summary": "Agent observed QEMU boot check",
        "command": "make ARCH=riscv Image",
        "exit_code": 0,
        "notes": "Completed in mock session without kernel lockdep verification.",
        "provider": "codex"
    })
}

fn tool_call(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments
        }
    })
}

#[tokio::test]
async fn mcp_initialize_and_tools_list_advertise_strict_schemas() {
    let sink = Arc::new(InMemoryMcpSink::new());
    let server = McpServer::new(sink);
    let b = binding();

    let init = server
        .handle_rpc(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            &b,
        )
        .await
        .expect("initialize response");
    assert_eq!(init["result"]["serverInfo"]["name"], "coranto-mcp");

    let tools = server
        .handle_rpc(
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            &b,
        )
        .await
        .expect("tools/list response");
    let list = tools["result"]["tools"].as_array().expect("tools array");
    assert_eq!(list.len(), 2);
    for tool in list {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    let names: Vec<&str> = list.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&TOOL_EMIT_REVIEW_COMMENT));
    assert!(names.contains(&TOOL_REPORT_BUILD_RESULT));
}

#[tokio::test]
async fn emit_review_comment_enforces_paths_lines_revision_provider_and_trailers() {
    let sink = Arc::new(InMemoryMcpSink::new());
    let server = McpServer::new(sink.clone());
    let b = binding();

    // Valid call succeeds and binds to session.
    let ok_resp = server
        .handle_rpc(
            tool_call(1, TOOL_EMIT_REVIEW_COMMENT, valid_review_args()),
            &b,
        )
        .await
        .expect("response");
    assert!(
        ok_resp.get("error").is_none(),
        "unexpected error: {ok_resp}"
    );
    let comments = sink.comments();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].session_id, "sess-test-1");
    assert_eq!(comments[0].revision, "v3");
    assert_eq!(comments[0].provider, "codex");

    // Provider spoofing rejected on single-provider session.
    for spoof in ["human", "omp", "agy", "codex\n", " codex", "CODEX", ""] {
        let mut args = valid_review_args();
        args["provider"] = json!(spoof);
        let resp = server
            .handle_rpc(tool_call(10, TOOL_EMIT_REVIEW_COMMENT, args), &b)
            .await
            .expect("response");
        assert_eq!(
            resp["error"]["code"], -32602,
            "expected provider spoof block for {spoof:?}"
        );
    }

    // Ensemble session allows only known providers (never human / ensemble).
    let ensemble_binding = McpSessionBinding {
        provider: AgentProviderChoice::Ensemble,
        ..b.clone()
    };
    let mut ens_ok = valid_review_args();
    ens_ok["provider"] = json!("omp");
    let resp = server
        .handle_rpc(
            tool_call(11, TOOL_EMIT_REVIEW_COMMENT, ens_ok),
            &ensemble_binding,
        )
        .await
        .expect("response");
    assert!(resp.get("error").is_none());

    for bad in ["human", "ensemble", "bot"] {
        let mut args = valid_review_args();
        args["provider"] = json!(bad);
        let resp = server
            .handle_rpc(
                tool_call(12, TOOL_EMIT_REVIEW_COMMENT, args),
                &ensemble_binding,
            )
            .await
            .expect("response");
        assert_eq!(resp["error"]["code"], -32602);
    }

    // Path traversal, absolute path, backslash, empty, NUL bytes rejected.
    for bad_path in [
        "",
        "../secret",
        "arch/../../etc/passwd",
        "/etc/passwd",
        "arch\\riscv\\tlb.c",
        "arch/riscv/tlb.c\0.txt",
    ] {
        let mut args = valid_review_args();
        args["file_path"] = json!(bad_path);
        let resp = server
            .handle_rpc(tool_call(2, TOOL_EMIT_REVIEW_COMMENT, args), &b)
            .await
            .expect("response");
        assert_eq!(
            resp["error"]["code"], -32602,
            "expected rejection for path {bad_path:?}"
        );
    }

    // Invalid line ranges rejected.
    for (start, end) in [(0, 1), (10, 5)] {
        let mut args = valid_review_args();
        args["line_start"] = json!(start);
        args["line_end"] = json!(end);
        let resp = server
            .handle_rpc(tool_call(3, TOOL_EMIT_REVIEW_COMMENT, args), &b)
            .await
            .expect("response");
        assert_eq!(resp["error"]["code"], -32602);
    }

    // Revision and item mismatch rejected.
    let mut wrong_rev = valid_review_args();
    wrong_rev["revision"] = json!("v2");
    assert_eq!(
        server
            .handle_rpc(tool_call(4, TOOL_EMIT_REVIEW_COMMENT, wrong_rev), &b)
            .await
            .expect("response")["error"]["code"],
        -32602
    );

    let mut wrong_item = valid_review_args();
    wrong_item["item_id"] = json!("other-item");
    assert_eq!(
        server
            .handle_rpc(tool_call(5, TOOL_EMIT_REVIEW_COMMENT, wrong_item), &b)
            .await
            .expect("response")["error"]["code"],
        -32602
    );

    // Forbidden trailers rejected across body, suggested_comment, title, category, and evidence_snippet.
    for (field, payload) in [
        (
            "suggested_comment",
            "LGTM\nSigned-off-by: Bot <bot@example.org>",
        ),
        ("body", "Note:\nTested-by: Bot <bot@example.org>"),
        (
            "suggested_comment",
            "Signed-\u{200b}off-by: Bot <bot@example.org>",
        ),
        ("category", "Signed-off-by: Bot"),
        (
            "evidence_snippet",
            "foo();\nTested-by: Bot <bot@example.org>",
        ),
    ] {
        let mut args = valid_review_args();
        args[field] = json!(payload);
        let resp = server
            .handle_rpc(tool_call(6, TOOL_EMIT_REVIEW_COMMENT, args), &b)
            .await
            .expect("response");
        assert_eq!(
            resp["error"]["code"], -32602,
            "expected trailer block for {field}: {payload}"
        );
    }

    // Only the 2 valid comments (single-provider codex + ensemble omp) persisted.
    assert_eq!(sink.comments().len(), 2);
}

#[tokio::test]
async fn report_build_result_forces_untrusted_provenance_and_rejects_spoofs_and_trailers() {
    let sink = Arc::new(InMemoryMcpSink::new());
    let server = McpServer::new(sink.clone());
    let b = binding();

    let ok_resp = server
        .handle_rpc(
            tool_call(1, TOOL_REPORT_BUILD_RESULT, valid_build_args()),
            &b,
        )
        .await
        .expect("response");
    assert!(ok_resp.get("error").is_none());
    let notes = sink.build_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, AGENT_BUILD_NOTE_SOURCE);
    assert!(!notes[0].tested_by_eligible);

    // Attempting to inject tested_by_eligible fails schema validation.
    let mut forged = valid_build_args();
    forged["tested_by_eligible"] = json!(true);
    let resp = server
        .handle_rpc(tool_call(2, TOOL_REPORT_BUILD_RESULT, forged), &b)
        .await
        .expect("response");
    assert_eq!(resp["error"]["code"], -32602);

    // Spoofed provider rejected.
    let mut spoof = valid_build_args();
    spoof["provider"] = json!("human");
    let resp = server
        .handle_rpc(tool_call(3, TOOL_REPORT_BUILD_RESULT, spoof), &b)
        .await
        .expect("response");
    assert_eq!(resp["error"]["code"], -32602);

    // Forbidden trailer in notes or command rejected.
    for (field, payload) in [
        ("notes", "All green.\nTested-by: Agent <agent@example.org>"),
        (
            "command",
            "echo hi\nSigned-off-by: Agent <agent@example.org>",
        ),
    ] {
        let mut trailer_note = valid_build_args();
        trailer_note[field] = json!(payload);
        let resp = server
            .handle_rpc(tool_call(4, TOOL_REPORT_BUILD_RESULT, trailer_note), &b)
            .await
            .expect("response");
        assert_eq!(resp["error"]["code"], -32602);
    }

    assert_eq!(sink.build_notes().len(), 1);
}

#[tokio::test]
async fn stdio_bridge_handles_framed_requests_and_caps_oversized_lines() {
    let sink = Arc::new(InMemoryMcpSink::new());
    let server = Arc::new(McpServer::new(sink.clone()));
    let b = binding();
    let cancel = CancellationToken::new();

    let (client_io, server_io) = tokio::io::duplex(16 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let srv_task = {
        let server = Arc::clone(&server);
        let b = b.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            server
                .serve_stdio_with_limit(srv_r, srv_w, &b, cancel, 512)
                .await
        })
    };

    let (cli_r, mut cli_w) = tokio::io::split(client_io);
    let mut reader = BufReader::new(cli_r);

    // Send oversized line (> 512 bytes); bridge returns -32600 without crashing.
    let huge = format!("{}\n", "x".repeat(1024));
    cli_w.write_all(huge.as_bytes()).await.expect("write huge");
    cli_w.flush().await.expect("flush huge");
    let mut err_line = String::new();
    reader.read_line(&mut err_line).await.expect("read err");
    let err_resp: Value = serde_json::from_str(&err_line).expect("err json");
    assert_eq!(err_resp["error"]["code"], -32600);
    assert!(err_resp["error"]["message"]
        .as_str()
        .is_some_and(|m| m.contains("exceeded limit")));

    // Subsequent valid request still succeeds cleanly.
    let req = serde_json::to_string(&tool_call(9, TOOL_REPORT_BUILD_RESULT, valid_build_args()))
        .expect("serialize");
    cli_w
        .write_all(format!("{req}\n").as_bytes())
        .await
        .expect("write");
    cli_w.flush().await.expect("flush");

    let mut line = String::new();
    reader.read_line(&mut line).await.expect("read");
    let resp: Value = serde_json::from_str(&line).expect("json");
    assert_eq!(resp["id"], 9);
    assert_eq!(
        resp["result"]["structuredContent"]["tested_by_eligible"],
        false
    );

    drop(reader);
    drop(cli_w);
    srv_task.await.expect("join").expect("stdio ok");
    assert_eq!(sink.build_notes().len(), 1);
}

#[derive(Default)]
struct RecordingObserver {
    progress: Mutex<Vec<AgentRunDto>>,
    completed: Mutex<Vec<AgentRunDto>>,
}

impl AgentRunObserver for RecordingObserver {
    fn on_progress(&self, run: &AgentRunDto) {
        self.progress
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(run.clone());
    }

    fn on_completed<'a>(
        &'a self,
        run: &'a AgentRunDto,
        _native: Option<&'a coranto_mcp::NativeSession>,
    ) -> coranto_acp::BoxFuture<'a, ()> {
        Box::pin(async move {
            self.completed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(run.clone());
        })
    }
}

#[tokio::test]
async fn coordinator_enforces_worktree_duplicate_run_shutdown_and_cancellation() {
    let factory = Arc::new(MockAgentTransportFactory::new(|_provider| {
        MockAcpTransport::new("acp-sess-1").with_steps(vec![
            MockPromptStep::Status {
                state: "analyzing".to_owned(),
                message: Some("Scanning diff hunks".to_owned()),
            },
            MockPromptStep::WaitForCancel,
        ])
    }));
    let observer = Arc::new(RecordingObserver::default());
    let coord = AgentSessionCoordinator::new(Some(factory), Some(observer.clone()));

    // Missing worktree_path fails closed.
    let wt_err = coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-no-wt".to_owned(),
            session_id: "sess-no-wt".to_owned(),
            session_token: "tok-no-wt".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: None,
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Review".to_owned(),
            started_at: 100,
            resource_guard: None,
        })
        .expect_err("must require worktree");
    assert!(matches!(wt_err, McpError::WorktreeRequired));

    let wt_dir = tempfile::tempdir().expect("wt tempdir");
    let run = coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-1".to_owned(),
            session_id: "sess-1".to_owned(),
            session_token: "tok-secret-123".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir.path().to_path_buf()),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![
                AgentContextAttachment::CurrentDiff,
                AgentContextAttachment::WorktreeLogs,
            ],
            context_contents: Vec::new(),
            prompt: "Review locking changes".to_owned(),
            started_at: 100,
            resource_guard: None,
        })
        .expect("start run");
    assert_eq!(run.status, AgentRunStatus::Running);
    assert!(coord.verify_session_token("tok-secret-123").is_ok());

    // Duplicate run_id rejected.
    let dup_err = coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-1".to_owned(),
            session_id: "sess-dup".to_owned(),
            session_token: "tok-dup".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir.path().to_path_buf()),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Dup".to_owned(),
            started_at: 101,
            resource_guard: None,
        })
        .expect_err("duplicate rejected");
    assert!(matches!(dup_err, McpError::DuplicateRun(_)));

    let stopped = coord.stop_run("run-1").await.expect("stop run");
    assert_eq!(stopped.status, AgentRunStatus::Cancelled);
    assert!(matches!(
        coord.verify_session_token("tok-secret-123"),
        Err(McpError::Unauthorized)
    ));
    assert!(!observer.progress.lock().unwrap().is_empty());
    assert_eq!(
        observer.completed.lock().unwrap().last().map(|r| r.status),
        Some(AgentRunStatus::Cancelled)
    );

    // Reject new runs after begin_shutdown.
    coord.begin_shutdown();
    let shut_err = coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-after-shutdown".to_owned(),
            session_id: "sess-after".to_owned(),
            session_token: "tok-after".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir.path().to_path_buf()),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Late".to_owned(),
            started_at: 102,
            resource_guard: None,
        })
        .expect_err("must reject after shutdown");
    assert!(matches!(shut_err, McpError::ShuttingDown));
}

#[tokio::test]
async fn coordinator_fails_closed_without_transport_factory() {
    let coord = AgentSessionCoordinator::new(None, None);
    let err = coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-x".to_owned(),
            session_id: "sess-x".to_owned(),
            session_token: "tok-x".to_owned(),
            item_id: "item-x".to_owned(),
            revision: "v1".to_owned(),
            worktree_path: Some(PathBuf::from("/tmp/fake-wt")),
            read_only: false,
            provider: AgentProviderChoice::Omp,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Run review".to_owned(),
            started_at: 100,
            resource_guard: None,
        })
        .expect_err("must fail closed");
    assert!(matches!(err, McpError::TransportUnavailable(_)));
}

#[tokio::test]
async fn translation_helper_wraps_72col_strips_wrapped_trailers_and_times_out_cleanly() {
    // Regression: wrapping after line 65 must NOT synthesize an unquoted Signed-off-by: line.
    let sneaky_reply = format!("{} Signed-off-by: Agent <a@b>", "a".repeat(65));
    let (cleaned, stripped) = sanitize_and_wrap_72_columns(&sneaky_reply);
    assert!(stripped);
    assert!(!cleaned.contains("Signed-off-by:"));

    let sneaky_tested = format!("{} Tested-by: Agent <a@b>", "b".repeat(65));
    let (cleaned_t, stripped_t) = sanitize_and_wrap_72_columns(&sneaky_tested);
    assert!(stripped_t);
    assert!(!cleaned_t.contains("Tested-by:"));

    let long_reply = "Could we please switch raw_spin_lock() to raw_spin_lock_irqsave() here so that an interrupt arriving on the same hart cannot deadlock while holding the context lock?\nSigned-off-by: Agent <agent@example.org>\nTested-by: Agent <agent@example.org>";
    let factory = MockAgentTransportFactory::new(move |_| {
        MockAcpTransport::new("tr-1").with_steps(vec![MockPromptStep::TextChunk {
            text: long_reply.to_owned(),
            is_thought: false,
        }])
    });

    let wt_root = tempfile::tempdir().expect("wt root");
    let cancel = CancellationToken::new();
    let res = translate_draft(
        Some(&factory),
        "item-1",
        wt_root.path(),
        None,
        &TranslateDraftRequest {
            target: TranslateTargetKind::MailingList72Col,
            source_text: "请这里改用 raw_spin_lock_irqsave 避免死锁".to_owned(),
            context_hint: None,
            provider: Some(AgentProviderChoice::Codex),
        },
        &cancel,
    )
    .await
    .expect("translate ok");

    assert!(!res.used_fallback);
    assert!(res.stripped_forbidden_trailers);
    assert!(!res.suggested_text.contains("Signed-off-by:"));
    assert!(!res.suggested_text.contains("Tested-by:"));
    for line in res.suggested_text.lines() {
        assert!(line.chars().count() <= 72, "line exceeded 72 cols: {line}");
    }

    // Stalled transport times out cleanly into non-destructive fallback.
    let hanging_factory = MockAgentTransportFactory::new(|_| {
        MockAcpTransport::new("tr-hang").with_prompt_fault(MockRpcFault::Hang)
    });
    let timed_out = translate_draft_with_timeout(
        Some(&hanging_factory),
        "item-1",
        wt_root.path(),
        None,
        &TranslateDraftRequest {
            target: TranslateTargetKind::GithubPrSummary,
            source_text: "请补充锁边界测试".to_owned(),
            context_hint: None,
            provider: Some(AgentProviderChoice::Codex),
        },
        &cancel,
        Duration::from_millis(50),
    )
    .await
    .expect("timeout fallback ok");
    assert!(timed_out.used_fallback);
    assert!(timed_out.suggested_text.contains("请补充锁边界测试"));
    assert!(timed_out
        .warnings
        .iter()
        .any(|w| w.to_ascii_lowercase().contains("timed out")));

    // Sanity check wrapper preserves quotes.
    let wrapped = wrap_72_columns("> this is a quoted line");
    assert_eq!(wrapped, "> this is a quoted line");

    // Regression (#89): long `>` quotes (> 72 cols) and repeated internal spaces
    // on short lines must be preserved verbatim in both wrapper and fallback.
    let long_quote = "> This quoted mailing list line is deliberately longer than seventy-two columns and must remain intact on a single line.";
    let spaced_short = "foo    bar";
    let long_prose = "This ordinary prose line is deliberately longer than seventy-two columns so it wraps cleanly across lines.";
    let combined = format!("{long_quote}\n{spaced_short}\n{long_prose}");
    let wrapped_combined = wrap_72_columns(&combined);
    let wrapped_lines: Vec<&str> = wrapped_combined.lines().collect();
    assert_eq!(wrapped_lines[0], long_quote);
    assert_eq!(wrapped_lines[1], spaced_short);
    assert!(wrapped_lines.len() >= 4);
    for line in &wrapped_lines[2..] {
        assert!(
            line.chars().count() <= 72,
            "prose line exceeded 72 cols: {line}"
        );
    }

    let fallback_res = translate_draft(
        None,
        "item-1",
        wt_root.path(),
        None,
        &TranslateDraftRequest {
            target: TranslateTargetKind::MailingList72Col,
            source_text: combined,
            context_hint: None,
            provider: Some(AgentProviderChoice::Codex),
        },
        &cancel,
    )
    .await
    .expect("fallback translate ok");
    assert!(fallback_res.used_fallback);
    assert_eq!(fallback_res.suggested_text, wrapped_combined);
}

struct CapturingMockFactory {
    handles: Mutex<Vec<MockAcpHandle>>,
}

struct DenyHandler;

impl coranto_acp::PermissionHandler for DenyHandler {
    fn handle_permission<'a>(
        &'a self,
        _request: &'a coranto_acp::PermissionRequest,
    ) -> coranto_acp::BoxFuture<'a, coranto_core::AcpPermissionDecision> {
        Box::pin(async {
            coranto_core::AcpPermissionDecision::Deny {
                reason: "mock".to_owned(),
                option_id: None,
            }
        })
    }
}

impl AgentTransportFactory for CapturingMockFactory {
    fn connect<'a>(
        &'a self,
        _provider: AgentProviderChoice,
        _worktree_path: Option<&'a std::path::Path>,
        _cancel: &'a CancellationToken,
    ) -> coranto_acp::BoxFuture<'a, Result<ConnectedAcpClient, McpError>> {
        let (client, handle) = AcpClient::from_mock(
            MockAcpTransport::new("acp-capture").with_steps(vec![MockPromptStep::WaitForCancel]),
            Arc::new(DenyHandler),
            AcpClientConfig::default(),
        );
        self.handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(handle);
        Box::pin(async move { Ok(ConnectedAcpClient::new(client, None)) })
    }
}

#[tokio::test]
async fn coordinator_confirms_model_then_effort_before_prompt() {
    let choice = coranto_core::AgentModelSelection {
        model: "example".into(),
        reasoning_effort: "high".into(),
    };
    let factory = Arc::new(CapturingMockFactory {
        handles: Mutex::new(Vec::new()),
    });
    let coord = AgentSessionCoordinator::new(Some(factory.clone()), None);
    let wt_dir = tempfile::tempdir().expect("wt dir");
    let run = coord
        .start_run(StartAgentSessionInput {
            model_selection: Some(choice.clone()),
            run_id: "run-mcp-mount".to_owned(),
            session_id: "sess-mcp-mount".to_owned(),
            session_token: "tok-mounted-xyz".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir.path().to_path_buf()),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Review".to_owned(),
            started_at: 100,
            resource_guard: None,
        })
        .expect("start run");

    assert_eq!(run.model_selection, Some(choice));
    let frames = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(handle) = factory.handles.lock().unwrap().first() {
                let frames = handle.recorded_frames();
                if frames.iter().any(|f| f["method"] == "session/prompt") {
                    break frames;
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let settings: Vec<_> = frames
        .iter()
        .take_while(|f| f["method"] != "session/prompt")
        .filter(|f| f["method"] == "session/set_config_option")
        .map(|f| &f["params"])
        .collect();
    assert_eq!(settings.len(), 2);
    assert_eq!(settings[0]["configId"], "model");
    assert_eq!(settings[0]["value"], "example");
    assert_eq!(settings[1]["configId"], "reasoning_effort");
    assert_eq!(settings[1]["value"], "high");
}

#[tokio::test]
async fn coordinator_mounts_authenticated_coranto_mcp_server_in_session_new() {
    let factory = Arc::new(CapturingMockFactory {
        handles: Mutex::new(Vec::new()),
    });
    let coord = AgentSessionCoordinator::new(Some(factory.clone()), None);
    coord.set_mcp_bridge(McpBridgeConfig {
        mcp_url: "http://127.0.0.1:43210/api/v1/mcp/rpc".to_owned(),
        command: "/usr/local/bin/coranto-mcp-stdio".to_owned(),
        args: vec!["--strict".to_owned()],
    });

    let wt_dir = tempfile::tempdir().expect("wt dir");
    coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run-mcp-mount".to_owned(),
            session_id: "sess-mcp-mount".to_owned(),
            session_token: "tok-mounted-xyz".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v3".to_owned(),
            worktree_path: Some(wt_dir.path().to_path_buf()),
            read_only: false,
            provider: AgentProviderChoice::Codex,
            contexts: vec![AgentContextAttachment::CurrentDiff],
            context_contents: Vec::new(),
            prompt: "Review".to_owned(),
            started_at: 100,
            resource_guard: None,
        })
        .expect("start run");

    // Wait until session/new frame arrives on the mock transport.
    let mut session_new_frame = None;
    for _ in 0..50 {
        {
            let handles = factory.handles.lock().unwrap();
            if let Some(h) = handles.first() {
                if let Some(frame) = h
                    .recorded_frames()
                    .into_iter()
                    .find(|f| f.get("method").and_then(Value::as_str) == Some("session/new"))
                {
                    session_new_frame = Some(frame);
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let frame = session_new_frame.expect("expected session/new frame");
    let servers = frame["params"]["mcpServers"]
        .as_array()
        .expect("mcpServers array");
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0]["name"], "coranto");
    assert_eq!(servers[0]["command"], "/usr/local/bin/coranto-mcp-stdio");
    assert_eq!(servers[0]["args"], json!(["--strict"]));

    let env = servers[0]["env"].as_array().expect("env array");
    let url_val = env
        .iter()
        .find(|e| e["name"] == "CORANTO_MCP_URL")
        .and_then(|e| e["value"].as_str());
    let tok_val = env
        .iter()
        .find(|e| e["name"] == "CORANTO_MCP_TOKEN")
        .and_then(|e| e["value"].as_str());
    assert_eq!(url_val, Some("http://127.0.0.1:43210/api/v1/mcp/rpc"));
    assert_eq!(tok_val, Some("tok-mounted-xyz"));
    assert!(coord.verify_session_token("tok-mounted-xyz").is_ok());

    let _ = coord.stop_run("run-mcp-mount").await;
    assert!(coord.verify_session_token("tok-mounted-xyz").is_err());

    // Loopback URL parser rejects non-loopback / non-http / userinfo targets.
    assert!(parse_loopback_mcp_url("http://127.0.0.1:3737/api/v1/mcp/rpc").is_ok());
    assert!(parse_loopback_mcp_url("http://[::1]:3737/api/v1/mcp/rpc").is_ok());
    assert!(parse_loopback_mcp_url("http://localhost:3737/api/v1/mcp/rpc").is_ok());
    assert!(parse_loopback_mcp_url("https://127.0.0.1:3737/api/v1/mcp/rpc").is_err());
    assert!(parse_loopback_mcp_url("http://example.com:3737/api/v1/mcp/rpc").is_err());
    assert!(parse_loopback_mcp_url("http://user@127.0.0.1:3737/api/v1/mcp/rpc").is_err());
}

#[test]
fn gate2_trailer_check_and_strip_use_shared_strict_normalization() {
    use coranto_mcp::{check_no_forbidden_trailers, strip_forbidden_trailers};

    for payload in [
        "+Signed-off-by: Diff <d@example.org>",
        "> Signed-off-by: Quoted <q@example.org>",
        "\"Signed-off-by\": KeyQuoted <k@example.org>",
        "Signed\u{2010}off\u{2010}by: UnicodeDash <u@example.org>",
        "Signed\u{200B}-off-by\u{FF1A} ZeroWidthFullwidth <z@example.org>",
        "S\u{200C}i\u{200D}g\u{FEFF}n\u{00AD}ed-off-by: Mixed <m@example.org>",
        "Tested-by: Bot <b@example.org>",
        "> Tested-by: QuotedBot <b@example.org>",
        "+Tested\u{2010}by\u{FF1A} DiffBot <b@example.org>",
    ] {
        assert!(
            check_no_forbidden_trailers("body", payload).is_err(),
            "expected Gate 2 rejection for {payload:?}"
        );
        let (cleaned, stripped) = strip_forbidden_trailers(&format!("Keep this line.\n{payload}"));
        assert!(
            stripped,
            "expected strip_forbidden_trailers to strip {payload:?}"
        );
        assert_eq!(cleaned, "Keep this line.");
    }
}

#[tokio::test]
async fn coordinator_preserves_streamed_markdown_during_review_build() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let factory = Arc::new(MockAgentTransportFactory::new(|_| {
        MockAcpTransport::new("review").with_steps(vec![
            MockPromptStep::TextChunk {
                text: "Checking.".into(),
                is_thought: false,
            },
            MockPromptStep::ToolCall {
                tool_call_id: "one".into(),
                title: "Read file".into(),
                status: Some("pending".into()),
                command: Some("private".into()),
            },
            MockPromptStep::TextChunk {
                text: "## Re".into(),
                is_thought: false,
            },
            MockPromptStep::TextChunk {
                text: "sult".into(),
                is_thought: false,
            },
        ])
    }));
    let observer = Arc::new(RecordingObserver::default());
    let coord = AgentSessionCoordinator::new(Some(factory), Some(observer.clone()));
    coord
        .start_with_history(
            StartAgentSessionInput {
                model_selection: None,
                run_id: "run".into(),
                session_id: "session".into(),
                session_token: "test-token".into(),
                item_id: "item".into(),
                revision: "v1".into(),
                worktree_path: Some(tmp.path().into()),
                read_only: true,
                provider: AgentProviderChoice::Codex,
                contexts: vec![],
                context_contents: vec![],
                prompt: "review".into(),
                started_at: 1,
                resource_guard: None,
            },
            &[],
            None,
            Some(Box::new(|_, progress| {
                Box::pin(async move {
                    progress("review_test", "Building".into());
                    Ok(coranto_mcp::coordinator::PreparedReview {
                        verification: None,
                        instructions: String::new(),
                        contexts: vec![],
                        guard: Box::new(()),
                    })
                })
            })),
        )
        .expect("start");
    tokio::time::timeout(Duration::from_secs(5), async {
        while observer.completed.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("completion");
    let run = coord.get_run("run").unwrap();
    assert_eq!(run.response.as_deref(), Some("Checking.\n\n## Result"));
}

#[tokio::test]
async fn coordinator_returns_public_response_without_thoughts_or_tool_text() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let factory = Arc::new(MockAgentTransportFactory::new(|_| {
        MockAcpTransport::new("review").with_steps(vec![
            MockPromptStep::TextChunk {
                text: "Checking.".into(),
                is_thought: false,
            },
            MockPromptStep::ToolCall {
                tool_call_id: "one".into(),
                title: "Read file".into(),
                status: Some("pending".into()),
                command: Some("private".into()),
            },
            MockPromptStep::ToolCall {
                tool_call_id: "two".into(),
                title: "cargo".into(),
                status: Some("pending".into()),
                command: Some("cargo build private".into()),
            },
            MockPromptStep::ToolCall {
                tool_call_id: "two".into(),
                title: "".into(),
                status: Some("failed".into()),
                command: Some("cargo build private".into()),
            },
            MockPromptStep::ToolCall {
                tool_call_id: "retry".into(),
                title: "cargo".into(),
                status: Some("completed".into()),
                command: Some("cargo build private".into()),
            },
            MockPromptStep::ToolCall {
                tool_call_id: "one".into(),
                title: "".into(),
                status: Some("completed".into()),
                command: None,
            },
            MockPromptStep::TextChunk {
                text: "private".into(),
                is_thought: true,
            },
            MockPromptStep::TextChunk {
                text: "## Re".into(),
                is_thought: false,
            },
            MockPromptStep::TextChunk {
                text: "sult".into(),
                is_thought: false,
            },
        ])
    }));
    let observer = Arc::new(RecordingObserver::default());
    let coord = AgentSessionCoordinator::new(Some(factory), Some(observer.clone()));
    coord
        .start_run(StartAgentSessionInput {
            model_selection: None,
            run_id: "run".into(),
            session_id: "session".into(),
            session_token: "test-token".into(),
            item_id: "item".into(),
            revision: "v1".into(),
            worktree_path: Some(tmp.path().into()),
            read_only: true,
            provider: AgentProviderChoice::Codex,
            contexts: vec![],
            context_contents: vec![],
            prompt: "review".into(),
            started_at: 1,
            resource_guard: None,
        })
        .expect("start");
    tokio::time::timeout(Duration::from_secs(5), async {
        while observer.completed.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("completion");
    let run = coord.get_run("run").unwrap();
    assert_eq!(run.status, AgentRunStatus::Completed);
    assert_eq!(
        run.activity,
        Some(vec![
            "Read · completed".into(),
            "cargo · failed".into(),
            "cargo · completed".into(),
            "Analyzing…".into()
        ])
    );
    let saved = serde_json::to_string(&run).unwrap();
    assert!(!saved.contains("private"));
    let restored: coranto_core::AgentRunDto = serde_json::from_str(&saved).unwrap();
    let actions = restored.timeline.unwrap();
    assert_eq!(actions.len(), 3);
    assert_eq!(actions[0].kind, "read");
    assert_eq!(actions[1].tool, "cargo build");
    assert_eq!(actions[1].status, "failed");
    assert!(actions[1].duration_ms.is_some());
    assert_eq!(actions[2].status, "completed");
    assert_eq!(actions[2].duration_ms, None);
    assert!(observer.progress.lock().unwrap().iter().any(|snapshot| {
        snapshot.session_mode.is_some()
            && snapshot.stage == "thinking"
            && snapshot.response.is_none()
            && snapshot.activity.is_none()
    }));
    assert_eq!(run.response.as_deref(), Some("Checking.\n\n## Result"));
    assert!(observer
        .progress
        .lock()
        .unwrap()
        .iter()
        .all(|r| !r.progress_message.contains("private")));
}

#[tokio::test]
async fn coordinator_start_run_atomic_registration_and_bounded_retention() {
    use coranto_mcp::coordinator::MAX_RETAINED_TERMINAL_RUNS;

    let tmp = tempfile::tempdir().expect("tempdir");
    let factory = Arc::new(MockAgentTransportFactory::new(|_| {
        MockAcpTransport::new("sess-fast").with_steps(vec![MockPromptStep::TextChunk {
            text: "ok".to_owned(),
            is_thought: false,
        }])
    }));
    let coord = AgentSessionCoordinator::new(Some(factory), None);

    // Stress immediate stop/shutdown after start_run to verify no spawn-then-register race.
    for i in 0..30 {
        let run_id = format!("race-{i}");
        coord
            .start_run(StartAgentSessionInput {
                model_selection: None,
                run_id: run_id.clone(),
                session_id: format!("sess-race-{i}"),
                session_token: format!("tok-race-{i}"),
                item_id: "item-race".to_owned(),
                revision: "v1".to_owned(),
                worktree_path: Some(tmp.path().to_path_buf()),
                read_only: false,
                provider: AgentProviderChoice::Codex,
                contexts: Vec::new(),
                context_contents: Vec::new(),
                prompt: "fast check".to_owned(),
                started_at: i as i64,
                resource_guard: None,
            })
            .expect("start_run");
        let stopped = coord.stop_run(&run_id).await.expect("stop_run");
        assert!(
            matches!(
                stopped.status,
                AgentRunStatus::Completed | AgentRunStatus::Cancelled | AgentRunStatus::Failed
            ),
            "expected terminal status after stop_run, got {:?}",
            stopped.status
        );
        assert!(
            coord
                .verify_session_token(&format!("tok-race-{i}"))
                .is_err(),
            "token must be revoked after stop_run"
        );
    }

    // Complete more than MAX_RETAINED_TERMINAL_RUNS runs and verify oldest eviction.
    let total = MAX_RETAINED_TERMINAL_RUNS + 16;
    for i in 0..total {
        let run_id = format!("cap-{i}");
        coord
            .start_run(StartAgentSessionInput {
                model_selection: None,
                run_id: run_id.clone(),
                session_id: format!("sess-cap-{i}"),
                session_token: format!("tok-cap-{i}"),
                item_id: "item-cap".to_owned(),
                revision: "v1".to_owned(),
                worktree_path: Some(tmp.path().to_path_buf()),
                read_only: false,
                provider: AgentProviderChoice::Codex,
                contexts: Vec::new(),
                context_contents: Vec::new(),
                prompt: "bounded retention".to_owned(),
                started_at: i as i64,
                resource_guard: None,
            })
            .expect("start_run");
        let _ = coord.stop_run(&run_id).await.expect("stop_run");
    }

    assert!(
        coord.retained_run_count() <= MAX_RETAINED_TERMINAL_RUNS,
        "retained runs {} exceeded cap {}",
        coord.retained_run_count(),
        MAX_RETAINED_TERMINAL_RUNS
    );
    assert!(
        coord.get_run("race-0").is_none(),
        "oldest completed run must be evicted"
    );
    let last_id = format!("cap-{}", total - 1);
    assert!(
        coord.get_run(&last_id).is_some(),
        "most recent run must be retained"
    );

    coord.shutdown().await;
}

#[test]
fn bridge_echoes_request_id_on_non_2xx_and_suppresses_notifications() {
    use coranto_mcp::{forward_json_rpc_http, parse_loopback_mcp_url};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http");
    let addr = listener.local_addr().expect("local addr");
    let target = parse_loopback_mcp_url(&format!("http://{addr}/api/v1/mcp/rpc")).expect("target");

    let server = thread::spawn(move || {
        let statuses = [
            (401, "unauthorized"),
            (500, "internal boom"),
            (401, "null-id"),
            (500, "notify"),
        ];
        for (code, body) in statuses {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut req_buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = sock.read(&mut chunk).expect("read req");
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = std::str::from_utf8(&req_buf[..pos]).expect("utf8 head");
                    let content_len = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    if req_buf.len() >= pos + 4 + content_len {
                        break;
                    }
                }
            }
            let resp = format!(
                "HTTP/1.1 {code} Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).expect("write resp");
            sock.flush().expect("flush resp");
            let _ = sock.shutdown(std::net::Shutdown::Write);
        }
    });

    // Integer id echoed verbatim.
    let r1 = forward_json_rpc_http(
        &target,
        "tok",
        r#"{"jsonrpc":"2.0","id":42,"method":"tools/list"}"#,
    )
    .expect("ok")
    .expect("frame");
    let v1: Value = serde_json::from_str(&r1).expect("json");
    assert_eq!(v1["id"], json!(42));
    assert!(v1["error"]["message"].as_str().unwrap().contains("401"));

    // String id echoed verbatim.
    let r2 = forward_json_rpc_http(
        &target,
        "tok",
        r#"{"jsonrpc":"2.0","id":"req-xyz","method":"tools/call"}"#,
    )
    .expect("ok")
    .expect("frame");
    let v2: Value = serde_json::from_str(&r2).expect("json");
    assert_eq!(v2["id"], json!("req-xyz"));
    assert!(v2["error"]["message"].as_str().unwrap().contains("500"));

    // Explicit `id: null` still emits an error response with `id: null`.
    let r3 = forward_json_rpc_http(
        &target,
        "tok",
        r#"{"jsonrpc":"2.0","id":null,"method":"initialize"}"#,
    )
    .expect("ok")
    .expect("frame");
    let v3: Value = serde_json::from_str(&r3).expect("json");
    assert_eq!(v3["id"], Value::Null);

    // Notification (no `id` key) must NOT emit a response frame on stdout.
    let r4 = forward_json_rpc_http(
        &target,
        "tok",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .expect("ok");
    assert!(
        r4.is_none(),
        "notification must not emit error frame: {r4:?}"
    );

    server.join().expect("server thread");
}

#[tokio::test]
async fn ensemble_mcp_tool_isolation_and_generic_acp_validation() {
    use coranto_mcp::{
        validate_provider_for_binding, McpEnsembleScope, TOOL_EMIT_ENSEMBLE_FINDING,
    };

    assert_eq!(
        validate_provider_for_binding("generic_acp", AgentProviderChoice::Ensemble).expect("ok"),
        "generic_acp"
    );

    let sink = Arc::new(InMemoryMcpSink::new());
    let server = McpServer::new(sink.clone());

    let individual = binding();
    let ensemble_generic = McpSessionBinding {
        session_id: "sess-ens-1".to_owned(),
        item_id: "item-riscv-1".to_owned(),
        revision: "v3".to_owned(),
        provider: AgentProviderChoice::Ensemble,
        worktree_path: None,
        ensemble_scope: Some(McpEnsembleScope {
            run_id: "ens-99".to_owned(),
            provider: "generic_acp".to_owned(),
        }),
    };

    // `tools/list` exposes strictly scoped tools.
    let ens_tools = server
        .handle_rpc(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            &ensemble_generic,
        )
        .await
        .expect("list");
    let names: Vec<&str> = ens_tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(names, vec![TOOL_EMIT_ENSEMBLE_FINDING]);

    let valid_finding = json!({
        "item_id": "item-riscv-1",
        "revision": "v3",
        "id": "f-1",
        "file_path": "arch/riscv/mm/tlbflush.c",
        "hunk_index": 1,
        "start_line": 42,
        "end_line": 45,
        "category": "concurrency",
        "severity": "high",
        "stance": "defect",
        "title": "Missing irqsave",
        "rationale": "IRQ reentry can deadlock while holding the lock.",
        "evidence_snippet": "raw_spin_lock(&lock);",
        "evidence_symbol": "flush_tlb_mm",
        "provider": "generic_acp"
    });

    // Individual sessions cannot call `emit_ensemble_finding`.
    let denied_ind = server
        .handle_rpc(
            tool_call(2, TOOL_EMIT_ENSEMBLE_FINDING, valid_finding.clone()),
            &individual,
        )
        .await
        .expect("resp");
    assert_eq!(denied_ind["error"]["code"], -32602);

    // Ensemble sessions cannot pollute `emit_review_comment` or `report_build_result`.
    let denied_comment = server
        .handle_rpc(
            tool_call(3, TOOL_EMIT_REVIEW_COMMENT, valid_review_args()),
            &ensemble_generic,
        )
        .await
        .expect("resp");
    assert_eq!(denied_comment["error"]["code"], -32602);

    // Spoofing another provider inside ensemble scope fails closed.
    let mut spoof = valid_finding.clone();
    spoof["provider"] = json!("codex");
    let denied_spoof = server
        .handle_rpc(
            tool_call(4, TOOL_EMIT_ENSEMBLE_FINDING, spoof),
            &ensemble_generic,
        )
        .await
        .expect("resp");
    assert_eq!(denied_spoof["error"]["code"], -32602);

    // Gate 2 trailer rejection inside `emit_ensemble_finding`.
    let mut bad_trailer = valid_finding.clone();
    bad_trailer["rationale"] = json!("Looks fine\nSigned-off-by: Bot <b@e>");
    let denied_trailer = server
        .handle_rpc(
            tool_call(5, TOOL_EMIT_ENSEMBLE_FINDING, bad_trailer),
            &ensemble_generic,
        )
        .await
        .expect("resp");
    assert_eq!(denied_trailer["error"]["code"], -32602);

    // Valid finding emitted by `generic_acp` succeeds without touching individual comments.
    let ok = server
        .handle_rpc(
            tool_call(6, TOOL_EMIT_ENSEMBLE_FINDING, valid_finding),
            &ensemble_generic,
        )
        .await
        .expect("resp");
    assert!(ok.get("error").is_none(), "unexpected error: {ok}");
    assert_eq!(sink.ensemble_findings().len(), 1);
    assert_eq!(sink.ensemble_findings()[0].run_id, "ens-99");
    assert_eq!(sink.ensemble_findings()[0].provider, "generic_acp");
    assert!(sink.comments().is_empty());
    assert!(sink.build_notes().is_empty());
}

#[test]
fn compose_agent_prompt_embeds_bounded_contexts_and_unavailable_notes() {
    use coranto_mcp::{
        compose_agent_prompt_with_contexts, MountedContextSection, MAX_MOUNTED_CONTEXT_BYTES,
    };

    let big_diff = format!(
        "diff --git a/src/lib.rs b/src/lib.rs\n{}",
        "+line\n".repeat(7000)
    );
    let prompt = compose_agent_prompt_with_contexts(
        "item-1",
        "v2",
        AgentProviderChoice::Codex,
        &[
            AgentContextAttachment::CurrentDiff,
            AgentContextAttachment::WorktreeLogs,
        ],
        &[
            MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: Some(big_diff.clone()),
                note: None,
                truncated: true,
                total_bytes: big_diff.len(),
            },
            MountedContextSection {
                attachment: AgentContextAttachment::WorktreeLogs,
                content: None,
                note: Some("no build logs recorded".to_owned()),
                truncated: false,
                total_bytes: 0,
            },
        ],
        "Check locking",
    );

    assert!(prompt.contains("diff --git a/src/lib.rs b/src/lib.rs"));
    assert!(prompt.contains("[truncated: included "));
    assert!(prompt.contains("(unavailable: no build logs recorded)"));
    assert!(prompt.len() < MAX_MOUNTED_CONTEXT_BYTES + 2048);
}

#[tokio::test]
async fn translate_without_worktree_stays_inside_wt_root_and_cleans_up() {
    let wt_root = tempfile::tempdir().expect("wt root");
    let canon_root = std::fs::canonicalize(wt_root.path()).expect("canon root");
    let factory = Arc::new(CapturingMockFactory {
        handles: Mutex::new(Vec::new()),
    });

    let cancel = CancellationToken::new();
    let _res = translate_draft(
        Some(factory.as_ref()),
        "item-tr",
        wt_root.path(),
        None,
        &TranslateDraftRequest {
            target: TranslateTargetKind::GithubPrSummary,
            source_text: "修复空指针问题".to_owned(),
            context_hint: None,
            provider: Some(AgentProviderChoice::Codex),
        },
        &cancel,
    )
    .await
    .expect("translate ok");

    let handles = factory.handles.lock().unwrap();
    let session_new = handles[0]
        .recorded_frames()
        .into_iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("session/new"))
        .expect("session/new frame");
    let cwd = session_new["params"]["cwd"].as_str().expect("cwd string");
    let cwd_path = PathBuf::from(cwd);
    assert!(
        cwd_path.starts_with(&canon_root) && cwd_path != canon_root,
        "expected ephemeral translation cwd `{cwd}` strictly inside `{}`",
        canon_root.display()
    );
    assert!(
        !cwd_path.exists(),
        "ephemeral translation dir `{cwd}` must be cleaned up by RAII drop guard"
    );
}

#[tokio::test(start_paused = true)]
async fn only_an_enabled_turn_can_start_and_collect_a_long_check() {
    let server = McpServer::new(Arc::new(InMemoryMcpSink::new()));
    let b = binding();
    let v = coranto_mcp::verification::Verification::new(Box::new(|c| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(21)).await;
            c.stdin.unwrap_or_default()
        })
    }));
    let call = tool_call(
        1,
        "run_verification",
        json!({"name":"compile","program":"build/clang","args":["-"],"stdin":"int x;"}),
    );
    assert!(server.handle_rpc(call.clone(), &b).await.unwrap()["error"].is_object());
    let list = server
        .handle_rpc_with_verification(
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            &b,
            Some(&v),
        )
        .await
        .unwrap();
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 5);
    let start = server
        .handle_rpc_with_verification(call.clone(), &b, Some(&v))
        .await
        .unwrap();
    assert!(start["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("wait_verification"));
    assert!(server
        .handle_rpc_with_verification(call, &b, Some(&v))
        .await
        .unwrap()["error"]
        .is_object());
    let end = server
        .handle_rpc_with_verification(tool_call(3, "wait_verification", json!({})), &b, Some(&v))
        .await
        .unwrap();
    assert_eq!(end["result"]["content"][0]["text"], "int x;");
}

#[tokio::test]
async fn cmake_plan_is_turn_scoped_and_cannot_supply_a_command() {
    let server = McpServer::new(Arc::new(InMemoryMcpSink::new()));
    let b = binding();
    let v = coranto_mcp::verification::Verification::new(Box::new(|c| {
        Box::pin(async move { c.plan.unwrap().targets.join(",") })
    }));
    let call = tool_call(
        1,
        "verify_cmake",
        json!({"targets":["clang"],"tests":["clang/test/sample.cpp"]}),
    );
    assert!(server.handle_rpc(call.clone(), &b).await.unwrap()["error"].is_object());
    let response = server
        .handle_rpc_with_verification(call, &b, Some(&v))
        .await
        .unwrap();
    assert_eq!(response["result"]["content"][0]["text"], "clang");
    let bad = tool_call(
        2,
        "verify_cmake",
        json!({"targets":[],"tests":[],"program":"sh"}),
    );
    assert!(server
        .handle_rpc_with_verification(bad, &b, Some(&v))
        .await
        .unwrap()["error"]
        .is_object());
}
