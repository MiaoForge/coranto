use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_acp::{
    permission_decision_to_result, AcpClient, AcpClientConfig, AcpError, BoxFuture, McpEnvVar,
    McpServerSpec, MockAcpTransport, MockPromptStep, MockRpcFault, PermissionHandler,
    PermissionOption, PermissionRequest, SessionNewParams, SessionPromptParams,
};
use coranto_core::{AcpPermissionDecision, AcpSessionEvent};

struct FixedPermissionHandler {
    decision: AcpPermissionDecision,
    seen: Arc<Mutex<Vec<PermissionRequest>>>,
}

impl FixedPermissionHandler {
    fn new(decision: AcpPermissionDecision) -> (Self, Arc<Mutex<Vec<PermissionRequest>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                decision,
                seen: Arc::clone(&seen),
            },
            seen,
        )
    }
}

impl PermissionHandler for FixedPermissionHandler {
    fn handle_permission<'a>(
        &'a self,
        request: &'a PermissionRequest,
    ) -> BoxFuture<'a, AcpPermissionDecision> {
        self.seen
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(request.clone());
        let decision = self.decision.clone();
        Box::pin(async move { decision })
    }
}

#[tokio::test]
async fn handshake_streaming_and_permission_allow_round_trip() {
    let transport = MockAcpTransport::new("sess-allow").with_steps(vec![
        MockPromptStep::Status {
            state: "thinking".to_owned(),
            message: Some("inspecting patch".to_owned()),
        },
        MockPromptStep::TextChunk {
            text: "checking bounds".to_owned(),
            is_thought: true,
        },
        MockPromptStep::ToolCall {
            tool_call_id: "tc-1".to_owned(),
            title: "Run cargo test".to_owned(),
            status: Some("pending".to_owned()),
            command: Some("cargo test".to_owned()),
        },
        MockPromptStep::RequestPermission {
            request_id: "perm-1".to_owned(),
            tool_call_id: "tc-1".to_owned(),
            title: "Run cargo test".to_owned(),
            command: "cargo test".to_owned(),
            paths: vec!["/wt/repo/item/src/lib.rs".to_owned()],
        },
        MockPromptStep::TextChunk {
            text: "All checks passed.".to_owned(),
            is_thought: false,
        },
    ]);

    let (handler, seen) = FixedPermissionHandler::new(AcpPermissionDecision::AllowOnce {
        option_id: None,
        reason: Some("in-worktree build".to_owned()),
    });
    let (mut client, mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());
    let mut events_rx = client.take_event_receiver().expect("event receiver");

    let init = client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    assert_eq!(init.agent_info.name, "coranto-mock-acp");

    let session = client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect("session/new");
    assert_eq!(session.session_id, "sess-allow");

    let prompt_res = client
        .session_prompt(SessionPromptParams::text("sess-allow", "review this patch"))
        .await
        .expect("session/prompt");
    assert_eq!(prompt_res.stop_reason, "end_turn");

    client.shutdown().await;

    let mut events = Vec::new();
    while let Ok(ev) = events_rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        AcpSessionEvent::Status { state, .. } if state == "thinking"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        AcpSessionEvent::TextChunk { text, is_thought: true, .. } if text == "checking bounds"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        AcpSessionEvent::ToolCall { tool_call_id, .. } if tool_call_id == "tc-1"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        AcpSessionEvent::PermissionRequested {
            decision: AcpPermissionDecision::AllowOnce { .. },
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        AcpSessionEvent::TextChunk { text, is_thought: false, .. } if text == "All checks passed."
    )));

    let recorded_reqs = seen.lock().unwrap();
    assert_eq!(recorded_reqs.len(), 1);
    assert_eq!(recorded_reqs[0].command.as_deref(), Some("cargo test"));
    assert_eq!(recorded_reqs[0].paths, vec!["/wt/repo/item/src/lib.rs"]);

    let frames = mock.recorded_frames();
    let perm_reply = frames
        .iter()
        .find(|f| f.get("id").and_then(|v| v.as_str()) == Some("perm-1"))
        .expect("recorded permission response");
    assert_eq!(perm_reply["result"]["outcome"]["optionId"], "allow_once");
    assert_eq!(perm_reply["result"]["outcome"]["decision"], "allow_once");
}

#[tokio::test]
async fn permission_deny_round_trip() {
    let transport =
        MockAcpTransport::new("sess-deny").with_steps(vec![MockPromptStep::RequestPermission {
            request_id: "perm-deny-1".to_owned(),
            tool_call_id: "tc-push".to_owned(),
            title: "Push branch".to_owned(),
            command: "git push origin main".to_owned(),
            paths: Vec::new(),
        }]);

    let (handler, _seen) = FixedPermissionHandler::new(AcpPermissionDecision::Deny {
        reason: "git push is blocked".to_owned(),
        option_id: None,
    });
    let (client, mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());

    client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    let session = client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect("session/new");
    client
        .session_prompt(SessionPromptParams::text(session.session_id, "push it"))
        .await
        .expect("session/prompt");

    let frames = mock.recorded_frames();
    let perm_reply = frames
        .iter()
        .find(|f| f.get("id").and_then(|v| v.as_str()) == Some("perm-deny-1"))
        .expect("recorded deny response");
    assert_eq!(perm_reply["result"]["outcome"]["optionId"], "reject_once");
    assert_eq!(perm_reply["result"]["outcome"]["decision"], "deny");
    assert_eq!(
        perm_reply["result"]["outcome"]["reason"],
        "git push is blocked"
    );
    client.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn request_timeout_triggers_with_paused_clock() {
    let transport = MockAcpTransport::new("sess-timeout").with_initialize_fault(MockRpcFault::Hang);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let config = AcpClientConfig {
        request_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let (client, _mock) = AcpClient::from_mock(transport, Arc::new(handler), config);

    let init_fut = client.initialize("coranto-test", "0.1.0");
    tokio::pin!(init_fut);

    let err = tokio::select! {
        res = &mut init_fut => res.expect_err("expected timeout"),
        _ = async {
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(6)).await;
        } => {
            init_fut.await.expect_err("expected timeout after clock advance")
        }
    };
    assert!(matches!(
        err,
        AcpError::Timeout { operation, timeout }
            if operation == "initialize" && timeout == Duration::from_secs(5)
    ));
    client.shutdown().await;
}

#[tokio::test]
async fn session_cancel_resolves_waiting_prompt() {
    let transport =
        MockAcpTransport::new("sess-cancel").with_steps(vec![MockPromptStep::WaitForCancel]);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());

    client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    let session = client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect("session/new");

    let client = Arc::new(client);
    let client_for_prompt = Arc::clone(&client);
    let sid = session.session_id.clone();
    let prompt_task = tokio::spawn(async move {
        client_for_prompt
            .session_prompt(SessionPromptParams::text(sid, "long task"))
            .await
    });

    tokio::task::yield_now().await;
    client
        .session_cancel(&session.session_id)
        .await
        .expect("cancel");

    let result = prompt_task.await.expect("join").expect("prompt result");
    assert_eq!(result.stop_reason, "cancelled");
    assert!(mock.saw_cancel());
    client.shutdown().await;
}

#[tokio::test]
async fn malformed_json_fails_cleanly() {
    let transport =
        MockAcpTransport::new("sess-bad-json").with_initialize_fault(MockRpcFault::MalformedJson);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, _mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());

    let err = client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect_err("expected malformed error");
    assert!(matches!(err, AcpError::MalformedMessage { .. }));
    client.shutdown().await;
}

#[tokio::test]
async fn oversized_line_fails_cleanly() {
    let transport =
        MockAcpTransport::new("sess-big").with_initialize_fault(MockRpcFault::OversizedLine(512));
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let config = AcpClientConfig {
        max_line_bytes: 128,
        ..Default::default()
    };
    let (client, _mock) = AcpClient::from_mock(transport, Arc::new(handler), config);

    let err = client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect_err("expected oversized line error");
    assert!(matches!(err, AcpError::OversizedLine { limit: 128 }));
    client.shutdown().await;
}

#[tokio::test]
async fn unexpected_eof_fails_cleanly() {
    let transport = MockAcpTransport::new("sess-eof").with_initialize_fault(MockRpcFault::CloseEof);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, _mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());

    let err = client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect_err("expected EOF error");
    assert!(matches!(err, AcpError::UnexpectedEof { .. }));
    client.shutdown().await;
}

#[tokio::test]
async fn rpc_error_is_propagated() {
    let transport =
        MockAcpTransport::new("sess-rpc-err").with_session_new_fault(MockRpcFault::RpcError {
            code: -32001,
            message: "session rejected".to_owned(),
        });
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, _mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());

    client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    let err = client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect_err("expected rpc error");
    assert!(matches!(
        err,
        AcpError::RpcError { code: -32001, message, .. } if message == "session rejected"
    ));
    client.shutdown().await;
}

#[tokio::test]
async fn shutdown_cancels_in_flight_prompt() {
    let transport = MockAcpTransport::new("sess-shut").with_prompt_fault(MockRpcFault::Hang);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, _mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());
    let client = Arc::new(client);

    client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    let session = client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect("session/new");

    let c2 = Arc::clone(&client);
    let sid = session.session_id.clone();
    let task = tokio::spawn(async move {
        c2.session_prompt(SessionPromptParams::text(sid, "hang forever"))
            .await
    });

    tokio::task::yield_now().await;
    client.shutdown().await;

    let err = task.await.expect("join").expect_err("must cancel");
    assert!(matches!(err, AcpError::Cancelled { .. }));
}

#[tokio::test]
async fn event_channel_overflow_does_not_deadlock_reader_loop() {
    let steps: Vec<MockPromptStep> = (0..300)
        .map(|i| MockPromptStep::TextChunk {
            text: format!("chunk-{i}"),
            is_thought: false,
        })
        .collect();
    let transport = MockAcpTransport::new("sess-flood").with_steps(steps);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, _mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());
    // Intentionally do NOT drain event_rx before prompt completes.
    client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    let session = client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect("session/new");
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        client.session_prompt(SessionPromptParams::text(session.session_id, "flood")),
    )
    .await
    .expect("session_prompt must not deadlock when event_rx is full")
    .expect("prompt result");
    assert_eq!(res.stop_reason, "end_turn");
    assert!(
        client.dropped_events() >= 44,
        "expected dropped events when 300 > 256, got {}",
        client.dropped_events()
    );
    client.shutdown().await;
}

#[test]
fn allow_once_never_escalates_to_allow_always() {
    let req_only_always = PermissionRequest {
        session_id: "s1".to_owned(),
        tool_call_id: "tc1".to_owned(),
        title: Some("Run tool".to_owned()),
        kind: Some("execute".to_owned()),
        command: Some("cargo test".to_owned()),
        paths: Vec::new(),
        options: vec![
            PermissionOption {
                option_id: "opt_always".to_owned(),
                name: "Allow always".to_owned(),
                kind: "allow_always".to_owned(),
            },
            PermissionOption {
                option_id: "opt_deny".to_owned(),
                name: "Deny".to_owned(),
                kind: "reject_once".to_owned(),
            },
        ],
        raw_input: None,
    };

    let result = permission_decision_to_result(
        &req_only_always,
        &AcpPermissionDecision::AllowOnce {
            option_id: None,
            reason: None,
        },
    );
    assert_eq!(result["outcome"]["outcome"], "cancelled");
    assert_eq!(result["outcome"]["decision"], "cancel");

    let explicit_always = permission_decision_to_result(
        &req_only_always,
        &AcpPermissionDecision::AllowOnce {
            option_id: Some("opt_always".to_owned()),
            reason: None,
        },
    );
    assert_eq!(explicit_always["outcome"]["outcome"], "cancelled");
    assert_eq!(explicit_always["outcome"]["decision"], "cancel");
}

#[tokio::test(start_paused = true)]
async fn malformed_json_fails_fast_without_waiting_timeout() {
    let transport =
        MockAcpTransport::new("sess-fast-fail").with_initialize_fault(MockRpcFault::MalformedJson);
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let config = AcpClientConfig {
        request_timeout: Duration::from_secs(60),
        ..Default::default()
    };
    let (client, _mock) = AcpClient::from_mock(transport, Arc::new(handler), config);

    let err = client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect_err("must fail immediately on malformed JSON");
    assert!(matches!(err, AcpError::MalformedMessage { .. }));
    client.shutdown().await;
}

#[tokio::test]
async fn session_new_serializes_mcp_env_as_acp_array() {
    let transport = MockAcpTransport::new("sess-mcp-env");
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, mock) =
        AcpClient::from_mock(transport, Arc::new(handler), AcpClientConfig::default());

    client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    client
        .session_new(SessionNewParams {
            cwd: "/wt/repo/item".to_owned(),
            mcp_servers: vec![
                McpServerSpec {
                    name: "empty-env".to_owned(),
                    command: "coranto-mcp".to_owned(),
                    args: vec!["--stdio".to_owned()],
                    env: Vec::new(),
                },
                McpServerSpec {
                    name: "with-env".to_owned(),
                    command: "coranto-mcp".to_owned(),
                    args: vec!["--stdio".to_owned()],
                    env: vec![
                        McpEnvVar::new("CORANTO_ITEM_ID", "item-42"),
                        McpEnvVar::new("NO_COLOR", "1"),
                    ],
                },
            ],
            model: None,
        })
        .await
        .expect("session/new");

    let frames = mock.recorded_frames();
    let session_new_req = frames
        .iter()
        .find(|f| f.get("method").and_then(|v| v.as_str()) == Some("session/new"))
        .expect("recorded session/new frame");

    let servers = session_new_req["params"]["mcpServers"]
        .as_array()
        .expect("mcpServers must be an array");
    assert_eq!(servers.len(), 2);

    assert_eq!(servers[0]["env"], serde_json::json!([]));
    assert!(servers[0]["env"].is_array());

    assert_eq!(
        servers[1]["env"],
        serde_json::json!([
            { "name": "CORANTO_ITEM_ID", "value": "item-42" },
            { "name": "NO_COLOR", "value": "1" }
        ])
    );
    assert!(servers[1]["env"].is_array());

    client.shutdown().await;
}

#[tokio::test]
async fn restore_negotiates_capabilities_and_rebinds_current_mcp() {
    let (handler, _) = FixedPermissionHandler::new(AcpPermissionDecision::Cancel { reason: None });
    let (client, mock) = AcpClient::from_mock(
        MockAcpTransport::new("native"),
        Arc::new(handler),
        AcpClientConfig::default(),
    );
    let mut init = client.initialize("test", "1").await.unwrap();
    let params = SessionNewParams {
        cwd: "/wt/review".into(),
        model: None,
        mcp_servers: vec![McpServerSpec {
            name: "coranto".into(),
            command: "bridge".into(),
            args: vec![],
            env: vec![McpEnvVar::new("CORANTO_MCP_TOKEN", "fresh")],
        }],
    };
    assert_eq!(
        client
            .restore_session(&init, "native", &params)
            .await
            .unwrap(),
        None
    );
    init.agent_capabilities
        .insert("loadSession".into(), serde_json::json!(true));
    assert_eq!(
        client
            .restore_session(&init, "native", &params)
            .await
            .unwrap(),
        Some("session/load")
    );
    init.agent_capabilities.insert(
        "sessionCapabilities".into(),
        serde_json::json!({"resume":{}}),
    );
    assert_eq!(
        client
            .restore_session(&init, "native", &params)
            .await
            .unwrap(),
        Some("session/resume")
    );
    let frames = mock.recorded_frames();
    for method in ["session/load", "session/resume"] {
        let frame = frames.iter().find(|v| v["method"] == method).unwrap();
        assert_eq!(frame["params"]["sessionId"], "native");
        assert_eq!(frame["params"]["cwd"], "/wt/review");
        assert_eq!(frame["params"]["mcpServers"][0]["env"][0]["value"], "fresh");
    }
    client.shutdown().await;
}
