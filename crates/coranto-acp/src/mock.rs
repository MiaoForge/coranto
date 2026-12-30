use std::fmt;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::protocol::{methods, ACP_PROTOCOL_VERSION, JSONRPC_VERSION};

/// Scripted step executed by [`MockAcpTransport`] during `session/prompt`.
#[derive(Debug, Clone)]
pub enum MockPromptStep {
    /// Emit a streaming `session/update` text chunk notification.
    TextChunk { text: String, is_thought: bool },
    /// Emit a streaming `session/update` tool-call notification.
    ToolCall {
        tool_call_id: String,
        title: String,
        status: Option<String>,
        command: Option<String>,
    },
    /// Emit a streaming `session/update` status notification.
    Status {
        state: String,
        message: Option<String>,
    },
    /// Issue a bidirectional `session/request_permission` RPC request and await
    /// the client's JSON-RPC response.
    RequestPermission {
        request_id: String,
        tool_call_id: String,
        title: String,
        command: String,
        paths: Vec<String>,
    },
    /// Send a raw line directly (useful for testing malformed JSON or oversized lines).
    RawLine(String),
    /// Immediately close the server transport without replying (simulates unexpected EOF).
    CloseEof,
    /// Block until `session/cancel` arrives (or the transport closes).
    WaitForCancel,
}

/// Fault injection mode for a [`MockAcpTransport`] RPC handler.
#[derive(Debug, Clone, Default)]
pub enum MockRpcFault {
    #[default]
    None,
    /// Never reply (used with paused clock to test request timeouts and cancellation).
    Hang,
    /// Drop the connection without replying.
    CloseEof,
    /// Reply with a malformed non-JSON line.
    MalformedJson,
    /// Reply with a single line exceeding `len` bytes.
    OversizedLine(usize),
    /// Reply with a JSON-RPC error object.
    RpcError { code: i64, message: String },
}

/// Deterministic offline mock/replay ACP server speaking JSON-RPC 2.0 over duplex stdio.
///
/// Designed to be reused across `M2.4a`, `M2.4b`, `M2.5a`, and `M3.1` with zero
/// network access, zero live credentials, and zero wall-clock sleeps.
#[derive(Clone)]
pub struct MockAcpTransport {
    pub agent_name: String,
    pub agent_version: String,
    pub session_id: String,
    pub stop_reason: String,
    pub initialize_fault: MockRpcFault,
    pub session_new_fault: MockRpcFault,
    pub prompt_fault: MockRpcFault,
    pub prompt_steps: Vec<MockPromptStep>,
    /// Optional callback invoked when `session/prompt` arrives (e.g., simulating
    /// mid-session agent edits on an initially clean detached worktree).
    pub on_prompt: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl fmt::Debug for MockAcpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockAcpTransport")
            .field("agent_name", &self.agent_name)
            .field("agent_version", &self.agent_version)
            .field("session_id", &self.session_id)
            .field("stop_reason", &self.stop_reason)
            .field("initialize_fault", &self.initialize_fault)
            .field("session_new_fault", &self.session_new_fault)
            .field("prompt_fault", &self.prompt_fault)
            .field("prompt_steps", &self.prompt_steps)
            .field("has_on_prompt", &self.on_prompt.is_some())
            .finish()
    }
}

impl Default for MockAcpTransport {
    fn default() -> Self {
        Self {
            agent_name: "coranto-mock-acp".to_owned(),
            agent_version: "0.1.0".to_owned(),
            session_id: "mock-session-1".to_owned(),
            stop_reason: "end_turn".to_owned(),
            initialize_fault: MockRpcFault::None,
            session_new_fault: MockRpcFault::None,
            prompt_fault: MockRpcFault::None,
            prompt_steps: Vec::new(),
            on_prompt: None,
        }
    }
}

impl MockAcpTransport {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            ..Default::default()
        }
    }

    pub fn with_steps(mut self, steps: Vec<MockPromptStep>) -> Self {
        self.prompt_steps = steps;
        self
    }

    pub fn with_initialize_fault(mut self, fault: MockRpcFault) -> Self {
        self.initialize_fault = fault;
        self
    }

    pub fn with_session_new_fault(mut self, fault: MockRpcFault) -> Self {
        self.session_new_fault = fault;
        self
    }

    pub fn with_prompt_fault(mut self, fault: MockRpcFault) -> Self {
        self.prompt_fault = fault;
        self
    }

    pub fn with_on_prompt(mut self, callback: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.on_prompt = Some(callback);
        self
    }

    pub(crate) fn spawn_on(self, stream: DuplexStream) -> MockAcpHandle {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);
        let cancelled = Arc::new(Notify::new());
        let cancelled_clone = Arc::clone(&cancelled);
        let cancel_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_seen_clone = Arc::clone(&cancel_seen);

        let task = tokio::spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(stream);
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            let mut pending_prompt_id: Option<Value> = None;

            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    break;
                };
                recorded_clone
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(frame.clone());

                let Some(method) = frame.get("method").and_then(Value::as_str) else {
                    continue;
                };
                let id = frame.get("id").cloned();

                match method {
                    methods::INITIALIZE => {
                        if let Some(id) = id {
                            if handle_fault(&mut write_half, &id, &self.initialize_fault).await {
                                return;
                            }
                            let resp = json!({
                                "jsonrpc": JSONRPC_VERSION,
                                "id": id,
                                "result": {
                                    "protocolVersion": ACP_PROTOCOL_VERSION,
                                    "agentInfo": {
                                        "name": self.agent_name,
                                        "version": self.agent_version,
                                    },
                                    "agentCapabilities": {}
                                }
                            });
                            if write_json(&mut write_half, &resp).await.is_err() {
                                return;
                            }
                        }
                    }
                    methods::SESSION_NEW | methods::SESSION_RESUME | methods::SESSION_LOAD => {
                        if let Some(id) = id {
                            if handle_fault(&mut write_half, &id, &self.session_new_fault).await {
                                return;
                            }
                            let resp = json!({
                                "jsonrpc": JSONRPC_VERSION,
                                "id": id,
                                "result": {
                                    "sessionId": self.session_id,
                                }
                            });
                            if write_json(&mut write_half, &resp).await.is_err() {
                                return;
                            }
                        }
                    }
                    methods::SESSION_SET_CONFIG_OPTION => {
                        let params = &frame["params"];
                        let resp = json!({"jsonrpc": JSONRPC_VERSION, "id": id, "result": {
                            "configOptions": [{"id": params["configId"], "currentValue": params["value"]}]
                        }});
                        if write_json(&mut write_half, &resp).await.is_err() {
                            return;
                        }
                    }
                    methods::SESSION_CANCEL => {
                        cancel_seen_clone.store(true, std::sync::atomic::Ordering::SeqCst);
                        cancelled_clone.notify_waiters();
                        if let Some(pid) = pending_prompt_id.take() {
                            let resp = json!({
                                "jsonrpc": JSONRPC_VERSION,
                                "id": pid,
                                "result": { "stopReason": "cancelled" }
                            });
                            let _ = write_json(&mut write_half, &resp).await;
                        }
                    }
                    methods::SESSION_PROMPT => {
                        let Some(id) = id else { continue };
                        if handle_fault(&mut write_half, &id, &self.prompt_fault).await {
                            return;
                        }
                        if let Some(ref callback) = self.on_prompt {
                            callback();
                        }
                        let mut waited_for_cancel = false;
                        for step in &self.prompt_steps {
                            match step {
                                MockPromptStep::TextChunk { text, is_thought } => {
                                    let notif = json!({
                                        "jsonrpc": JSONRPC_VERSION,
                                        "method": methods::SESSION_UPDATE,
                                        "params": {
                                            "sessionId": self.session_id,
                                            "update": {
                                                "sessionUpdate": if *is_thought { "agent_thought_chunk" } else { "agent_message_chunk" },
                                                "content": { "type": "text", "text": text }
                                            }
                                        }
                                    });
                                    if write_json(&mut write_half, &notif).await.is_err() {
                                        return;
                                    }
                                }
                                MockPromptStep::ToolCall {
                                    tool_call_id,
                                    title,
                                    status,
                                    command,
                                } => {
                                    let mut update = json!({
                                        "sessionUpdate": "tool_call",
                                        "toolCallId": tool_call_id,
                                        "title": title,
                                    });
                                    if let Some(s) = status {
                                        update["status"] = Value::String(s.clone());
                                    }
                                    if let Some(c) = command {
                                        update["rawInput"] = json!({ "command": c });
                                    }
                                    let notif = json!({
                                        "jsonrpc": JSONRPC_VERSION,
                                        "method": methods::SESSION_UPDATE,
                                        "params": {
                                            "sessionId": self.session_id,
                                            "update": update,
                                        }
                                    });
                                    if write_json(&mut write_half, &notif).await.is_err() {
                                        return;
                                    }
                                }
                                MockPromptStep::Status { state, message } => {
                                    let mut update = json!({
                                        "sessionUpdate": "status",
                                        "state": state,
                                    });
                                    if let Some(m) = message {
                                        update["message"] = Value::String(m.clone());
                                    }
                                    let notif = json!({
                                        "jsonrpc": JSONRPC_VERSION,
                                        "method": methods::SESSION_UPDATE,
                                        "params": {
                                            "sessionId": self.session_id,
                                            "update": update,
                                        }
                                    });
                                    if write_json(&mut write_half, &notif).await.is_err() {
                                        return;
                                    }
                                }
                                MockPromptStep::RequestPermission {
                                    request_id,
                                    tool_call_id,
                                    title,
                                    command,
                                    paths,
                                } => {
                                    let req = json!({
                                        "jsonrpc": JSONRPC_VERSION,
                                        "id": request_id,
                                        "method": methods::SESSION_REQUEST_PERMISSION,
                                        "params": {
                                            "sessionId": self.session_id,
                                            "toolCall": {
                                                "toolCallId": tool_call_id,
                                                "title": title,
                                                "kind": "execute",
                                                "rawInput": { "command": command },
                                                "locations": paths.iter().map(|p| json!({ "path": p })).collect::<Vec<_>>(),
                                            },
                                            "options": [
                                                { "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" },
                                                { "optionId": "reject_once", "name": "Deny", "kind": "reject_once" }
                                            ]
                                        }
                                    });
                                    if write_json(&mut write_half, &req).await.is_err() {
                                        return;
                                    }
                                    // Read until we receive the response matching `request_id`.
                                    loop {
                                        line.clear();
                                        match reader.read_line(&mut line).await {
                                            Ok(0) | Err(_) => return,
                                            Ok(_) => {}
                                        }
                                        let inner_trimmed = line.trim_end_matches(['\r', '\n']);
                                        if inner_trimmed.is_empty() {
                                            continue;
                                        }
                                        let Ok(reply) =
                                            serde_json::from_str::<Value>(inner_trimmed)
                                        else {
                                            return;
                                        };
                                        recorded_clone
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner())
                                            .push(reply.clone());
                                        if reply.get("method").and_then(Value::as_str)
                                            == Some(methods::SESSION_CANCEL)
                                        {
                                            cancel_seen_clone
                                                .store(true, std::sync::atomic::Ordering::SeqCst);
                                            cancelled_clone.notify_waiters();
                                            continue;
                                        }
                                        if reply.get("id").and_then(Value::as_str)
                                            == Some(request_id.as_str())
                                        {
                                            break;
                                        }
                                    }
                                }
                                MockPromptStep::RawLine(raw) => {
                                    if write_raw(&mut write_half, raw).await.is_err() {
                                        return;
                                    }
                                }
                                MockPromptStep::CloseEof => {
                                    let _ = write_half.shutdown().await;
                                    return;
                                }
                                MockPromptStep::WaitForCancel => {
                                    if !cancel_seen_clone.load(std::sync::atomic::Ordering::SeqCst)
                                    {
                                        pending_prompt_id = Some(id.clone());
                                        waited_for_cancel = true;
                                    }
                                }
                            }
                        }

                        if !waited_for_cancel {
                            let resp = json!({
                                "jsonrpc": JSONRPC_VERSION,
                                "id": id,
                                "result": { "stopReason": self.stop_reason }
                            });
                            if write_json(&mut write_half, &resp).await.is_err() {
                                return;
                            }
                        }
                    }
                    _ => {}
                }
            }
        });

        MockAcpHandle {
            recorded,
            cancel_seen,
            task: Some(task),
        }
    }
}

/// Inspector handle returned alongside [`AcpClient::from_mock`].
pub struct MockAcpHandle {
    recorded: Arc<Mutex<Vec<Value>>>,
    cancel_seen: Arc<std::sync::atomic::AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl MockAcpHandle {
    /// Returns a snapshot of every JSON-RPC frame received from the client.
    pub fn recorded_frames(&self) -> Vec<Value> {
        self.recorded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Returns `true` if the mock server observed a `session/cancel` notification.
    pub fn saw_cancel(&self) -> bool {
        self.cancel_seen.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Waits for the mock server task to finish.
    pub async fn finish(mut self) {
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for MockAcpHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn handle_fault<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    id: &Value,
    fault: &MockRpcFault,
) -> bool {
    match fault {
        MockRpcFault::None => false,
        MockRpcFault::Hang => {
            std::future::pending::<()>().await;
            true
        }
        MockRpcFault::CloseEof => {
            let _ = writer.shutdown().await;
            true
        }
        MockRpcFault::MalformedJson => {
            let _ = write_raw(writer, "{not valid json").await;
            true
        }
        MockRpcFault::OversizedLine(len) => {
            let payload = format!("{}\n", "x".repeat(*len));
            let _ = writer.write_all(payload.as_bytes()).await;
            let _ = writer.flush().await;
            true
        }
        MockRpcFault::RpcError { code, message } => {
            let resp = json!({
                "jsonrpc": JSONRPC_VERSION,
                "id": id,
                "error": {
                    "code": code,
                    "message": message,
                }
            });
            let _ = write_json(writer, &resp).await;
            true
        }
    }
}

async fn write_json<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    value: &Value,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

async fn write_raw<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    raw: &str,
) -> std::io::Result<()> {
    writer.write_all(raw.as_bytes()).await?;
    if !raw.ends_with('\n') {
        writer.write_all(b"\n").await?;
    }
    writer.flush().await
}
