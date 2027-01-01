use std::collections::BTreeMap;

use coranto_core::{AcpPermissionDecision, AcpSessionEvent};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// JSON-RPC 2.0 version constant.
pub const JSONRPC_VERSION: &str = "2.0";

/// Default ACP protocol version advertised during `initialize`.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

/// Standard ACP method names.
pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const SESSION_LOAD: &str = "session/load";
    pub const SESSION_RESUME: &str = "session/resume";
    pub const SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
    pub const SESSION_NEW: &str = "session/new";
    pub const SESSION_PROMPT: &str = "session/prompt";
    pub const SESSION_CANCEL: &str = "session/cancel";
    pub const SESSION_UPDATE: &str = "session/update";
    pub const SESSION_REQUEST_PERMISSION: &str = "session/request_permission";
}

/// JSON-RPC 2.0 identifier (`number` or `string`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(u64),
    String(String),
}

impl RequestId {
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::String(_) => None,
        }
    }
}

/// Outbound JSON-RPC 2.0 request frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: RequestId,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

/// Outbound JSON-RPC 2.0 notification frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcErrorObject {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outbound or inbound JSON-RPC 2.0 response frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: RequestId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcErrorObject>,
}

/// Raw inbound JSON-RPC 2.0 frame inspected to route responses, notifications,
/// and bidirectional server->client requests.
#[derive(Debug, Clone, Deserialize)]
pub struct RawJsonRpcFrame {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<RequestId>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub params: Option<Value>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<JsonRpcErrorObject>,
}

/// Classified inbound JSON-RPC frame.
#[derive(Debug, Clone)]
pub enum InboundFrame {
    Response {
        id: RequestId,
        result: Option<Value>,
        error: Option<JsonRpcErrorObject>,
    },
    Request {
        id: RequestId,
        method: String,
        params: Option<Value>,
    },
    Notification {
        method: String,
        params: Option<Value>,
    },
}

impl RawJsonRpcFrame {
    pub fn classify(self) -> Result<InboundFrame, String> {
        if let Some(ref version) = self.jsonrpc {
            if version != JSONRPC_VERSION {
                return Err(format!("unsupported jsonrpc version `{version}`"));
            }
        } else {
            return Err("missing `jsonrpc` field".to_owned());
        }

        match (self.id, self.method) {
            (Some(id), Some(method)) => Ok(InboundFrame::Request {
                id,
                method,
                params: self.params,
            }),
            (Some(id), None) => {
                if self.result.is_none() && self.error.is_none() {
                    return Err("JSON-RPC response missing both `result` and `error`".to_owned());
                }
                Ok(InboundFrame::Response {
                    id,
                    result: self.result,
                    error: self.error,
                })
            }
            (None, Some(method)) => Ok(InboundFrame::Notification {
                method,
                params: self.params,
            }),
            (None, None) => Err("JSON-RPC frame missing both `id` and `method`".to_owned()),
        }
    }
}

/// Client metadata sent during `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// Parameters for ACP `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub client_info: ClientInfo,
    #[serde(default)]
    pub client_capabilities: BTreeMap<String, Value>,
}

/// Agent metadata returned by `initialize`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
}

/// Result returned by ACP `initialize`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub agent_info: AgentInfo,
    #[serde(default)]
    pub agent_capabilities: BTreeMap<String, Value>,
}

/// Environment variable entry in an ACP stdio MCP server specification (`EnvVariable[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEnvVar {
    pub name: String,
    pub value: String,
}

impl McpEnvVar {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// MCP server definition passed in `session/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerSpec {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<McpEnvVar>,
}

/// Parameters for ACP `session/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNewParams {
    pub cwd: String,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Result returned by ACP `session/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNewResult {
    #[serde(default)]
    pub config_options: Vec<Value>,
    #[serde(default)]
    pub models: Value,
    pub session_id: String,
}

/// Prompt content block for ACP `session/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PromptBlock {
    Text { text: String },
}

/// Parameters for ACP `session/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPromptParams {
    pub session_id: String,
    pub prompt: Vec<PromptBlock>,
}

impl SessionPromptParams {
    pub fn text(session_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            prompt: vec![PromptBlock::Text { text: text.into() }],
        }
    }
}

/// Result returned by ACP `session/prompt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPromptResult {
    #[serde(default)]
    pub stop_reason: String,
}

/// Parameters for ACP `session/cancel` notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCancelParams {
    pub session_id: String,
}

/// Permission option advertised by an agent in `session/request_permission`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    /// Standard kinds include `allow_once`, `allow_always`, `reject_once`, `reject_always`.
    pub kind: String,
}

/// Structured permission request received from an ACP agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub session_id: String,
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub options: Vec<PermissionOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
}

fn extract_raw_input_command(raw_input: Option<&Value>) -> Option<&str> {
    let v = raw_input?;
    for key in [
        "command",
        "cmd",
        "command_line",
        "commandLine",
        "CommandLine",
    ] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            return Some(s);
        }
    }
    None
}

/// Parses an inbound `session/request_permission` params JSON object defensively.
pub fn parse_permission_request(params: Option<&Value>) -> Result<PermissionRequest, String> {
    let value = params.ok_or_else(|| "missing `session/request_permission` params".to_owned())?;
    let obj = value
        .as_object()
        .ok_or_else(|| "`session/request_permission` params must be an object".to_owned())?;

    let session_id = obj
        .get("sessionId")
        .or_else(|| obj.get("session_id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let tool_call = obj
        .get("toolCall")
        .or_else(|| obj.get("tool_call"))
        .and_then(Value::as_object);

    let tool_call_id = obj
        .get("toolCallId")
        .or_else(|| obj.get("tool_call_id"))
        .and_then(Value::as_str)
        .or_else(|| {
            tool_call
                .and_then(|tc| tc.get("toolCallId").or_else(|| tc.get("tool_call_id")))
                .and_then(Value::as_str)
        })
        .unwrap_or_default()
        .to_owned();

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| tool_call.and_then(|tc| tc.get("title").and_then(Value::as_str)))
        .map(str::to_owned);

    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .or_else(|| tool_call.and_then(|tc| tc.get("kind").and_then(Value::as_str)))
        .map(str::to_owned);

    let raw_input = obj
        .get("rawInput")
        .or_else(|| obj.get("raw_input"))
        .or_else(|| tool_call.and_then(|tc| tc.get("rawInput").or_else(|| tc.get("raw_input"))))
        .cloned();

    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| extract_raw_input_command(raw_input.as_ref()))
        .map(str::to_owned);

    let mut paths = Vec::new();
    if let Some(arr) = obj.get("paths").and_then(Value::as_array) {
        for item in arr {
            if let Some(p) = item.as_str() {
                paths.push(p.to_owned());
            }
        }
    }
    if let Some(arr) = tool_call
        .and_then(|tc| tc.get("locations"))
        .and_then(Value::as_array)
    {
        for loc in arr {
            if let Some(p) = loc.get("path").and_then(Value::as_str) {
                paths.push(p.to_owned());
            }
        }
    }

    let options = obj
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| serde_json::from_value::<PermissionOption>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default();

    Ok(PermissionRequest {
        session_id,
        tool_call_id,
        title,
        kind,
        command,
        paths,
        options,
        raw_input,
    })
}

/// Converts an [`AcpPermissionDecision`] into the ACP `session/request_permission`
/// JSON-RPC result payload.
///
/// Never escalates `AllowOnce` to `allow_always`: if the agent did not advertise
/// an `allow_once` option (or an explicit `option_id` points at `allow_always`),
/// returns a fail-closed `cancelled` outcome instead.
pub fn permission_decision_to_result(
    request: &PermissionRequest,
    decision: &AcpPermissionDecision,
) -> Value {
    match decision {
        AcpPermissionDecision::AllowOnce { option_id, reason } => {
            // Never escalate AllowOnce to an allow_always option.
            let chosen = match option_id {
                Some(explicit) => {
                    let is_always = request
                        .options
                        .iter()
                        .any(|o| o.option_id == *explicit && o.kind == "allow_always");
                    if is_always {
                        return json!({
                            "outcome": {
                                "outcome": "cancelled",
                                "decision": "cancel",
                                "reason": "refused to escalate allow_once to allow_always",
                            }
                        });
                    }
                    explicit.clone()
                }
                None if !request.options.is_empty() => {
                    match find_option_id(&request.options, &["allow_once"]) {
                        Some(id) => id,
                        None => {
                            return json!({
                                "outcome": {
                                    "outcome": "cancelled",
                                    "decision": "cancel",
                                    "reason": "allow_once option not advertised by agent",
                                }
                            });
                        }
                    }
                }
                None => "allow_once".to_owned(),
            };
            let mut outcome = json!({
                "outcome": "selected",
                "optionId": chosen,
                "decision": "allow_once",
            });
            if let Some(reason) = reason {
                outcome["reason"] = Value::String(reason.clone());
            }
            json!({ "outcome": outcome })
        }
        AcpPermissionDecision::AllowAlways { option_id, reason } => {
            let chosen = option_id
                .clone()
                .or_else(|| find_option_id(&request.options, &["allow_always", "allow_once"]))
                .unwrap_or_else(|| "allow_always".to_owned());
            let mut outcome = json!({
                "outcome": "selected",
                "optionId": chosen,
                "decision": "allow_always",
            });
            if let Some(reason) = reason {
                outcome["reason"] = Value::String(reason.clone());
            }
            json!({ "outcome": outcome })
        }
        AcpPermissionDecision::Deny { reason, option_id } => {
            let chosen = option_id
                .clone()
                .or_else(|| find_option_id(&request.options, &["reject_once", "reject_always"]))
                .unwrap_or_else(|| "reject_once".to_owned());
            json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": chosen,
                    "decision": "deny",
                    "reason": reason,
                }
            })
        }
        AcpPermissionDecision::Cancel { reason } => {
            let mut outcome = json!({
                "outcome": "cancelled",
                "decision": "cancel",
            });
            if let Some(reason) = reason {
                outcome["reason"] = Value::String(reason.clone());
            }
            json!({ "outcome": outcome })
        }
    }
}

fn find_option_id(options: &[PermissionOption], preferred_kinds: &[&str]) -> Option<String> {
    for kind in preferred_kinds {
        if let Some(opt) = options.iter().find(|o| o.kind == *kind) {
            return Some(opt.option_id.clone());
        }
    }
    None
}

/// Converts an ACP `session/update` notification payload into a typed [`AcpSessionEvent`].
pub fn parse_session_update(params: Option<&Value>) -> Option<AcpSessionEvent> {
    let obj = params?.as_object()?;
    let session_id = obj
        .get("sessionId")
        .or_else(|| obj.get("session_id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let update = obj.get("update")?.as_object()?;
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("session_update"))
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)?;

    match kind {
        // Only negotiated per-call usage is additive. Context size and session
        // snapshots in usage_update may repeat or include background work.
        "token_usage" => {
            let counts: coranto_core::usage::TokenCounts =
                serde_json::from_value(update.get("usage")?.clone()).ok()?;
            let model = update
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 160 && !s.contains(char::is_control))
                .map(str::to_owned);
            counts.valid().then_some(AcpSessionEvent::TokenUsage {
                session_id,
                model,
                counts,
            })
        }
        "agent_message_chunk" | "text_chunk" => {
            let text = extract_update_text(update)?;
            Some(AcpSessionEvent::TextChunk {
                session_id,
                text,
                is_thought: false,
            })
        }
        "agent_thought_chunk" | "thought_chunk" => {
            let text = extract_update_text(update)?;
            Some(AcpSessionEvent::TextChunk {
                session_id,
                text,
                is_thought: true,
            })
        }
        "tool_call" | "tool_call_update" => {
            let tool_call_id = update
                .get("toolCallId")
                .or_else(|| update.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let command = update
                .get("command")
                .and_then(Value::as_str)
                .or_else(|| {
                    extract_raw_input_command(
                        update.get("rawInput").or_else(|| update.get("raw_input")),
                    )
                })
                .map(str::to_owned);
            // Codex streams terminal text before the final (often title-less)
            // status. Classify it here so no raw terminal bytes reach history.
            let raw = update.get("rawOutput").or_else(|| update.get("raw_output"));
            let meta = update.get("_meta");
            let code = raw
                .and_then(|v| v.get("exitCode").or_else(|| v.get("exit_code")))
                .or_else(|| update.get("exitCode"))
                .or_else(|| meta?.get("terminal_exit")?.get("exit_code"))
                .and_then(Value::as_i64);
            let terminal = meta
                .and_then(|v| {
                    v.get("terminal_output_delta")
                        .or_else(|| v.get("terminal_output"))
                })
                .and_then(|v| v.get("data"))
                .and_then(Value::as_str);
            let failure_reason = if status.as_deref() == Some("failed")
                || terminal.is_some()
                || code.is_some_and(|c| c != 0)
            {
                let diagnostic = [raw, update.get("content"), update.get("error")]
                    .into_iter()
                    .flatten()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                coranto_core::git_ref::git_diagnostic(&format!(
                    "{} {diagnostic}",
                    terminal.unwrap_or_default()
                ))
                .map(str::to_owned)
            } else {
                None
            };
            Some(AcpSessionEvent::ToolCall {
                kind: update
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                failure_reason,
                exit_code: code.and_then(|n| i32::try_from(n).ok()),
                session_id,
                tool_call_id,
                title,
                status,
                command,
            })
        }
        "status" | "agent_status" | "plan" => {
            let state = update
                .get("state")
                .or_else(|| update.get("status"))
                .and_then(Value::as_str)
                .unwrap_or(kind)
                .to_owned();
            let message = update
                .get("message")
                .or_else(|| update.get("text"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(AcpSessionEvent::Status {
                session_id,
                state,
                message,
            })
        }
        _ => None,
    }
}

fn extract_update_text(update: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(text) = update.get("text").and_then(Value::as_str) {
        return Some(text.to_owned());
    }
    if let Some(content) = update.get("content") {
        if let Some(text) = content.as_str() {
            return Some(text.to_owned());
        }
        if let Some(text) = content.get("text").and_then(Value::as_str) {
            return Some(text.to_owned());
        }
    }
    None
}

#[test]
fn git_failure_never_echoes_provider_output() {
    let params = json!({"update":{"sessionUpdate":"tool_call_update","status":"failed","rawOutput":{"exitCode":128},"content":[{"content":{"text":"fatal: bad object private-token"}}]}});
    let Some(AcpSessionEvent::ToolCall {
        failure_reason: Some(reason),
        exit_code: Some(128),
        ..
    }) = parse_session_update(Some(&params))
    else {
        panic!("missing diagnostic")
    };
    assert_eq!(reason, "缺少 Git 对象");
}

#[test]
fn streamed_git_error_and_separate_terminal_exit() {
    let delta = json!({"update":{"sessionUpdate":"tool_call_update","toolCallId":"abc","_meta":{"terminal_output_delta":{"data":"fatal: not a git repository: private/path"}}}});
    assert!(
        matches!(parse_session_update(Some(&delta)),Some(AcpSessionEvent::ToolCall{failure_reason:Some(reason),..}) if reason=="当前目录无法访问 Git 仓库")
    );
    let end = json!({"update":{"sessionUpdate":"tool_call_update","toolCallId":"abc","status":"failed","_meta":{"terminal_exit":{"exit_code":128}}}});
    assert!(matches!(
        parse_session_update(Some(&end)),
        Some(AcpSessionEvent::ToolCall {
            exit_code: Some(128),
            ..
        })
    ));
}

#[test]
fn token_usage_distinguishes_call_deltas_from_context_snapshots() {
    let parse =
        |update: Value| parse_session_update(Some(&json!({"sessionId":"s","update":update})));
    assert!(parse(json!({"sessionUpdate":"usage_update","used":350,"size":450,"cumulativeUsage":{"totalTokens":350}})).is_none());
    assert!(parse(json!({"sessionUpdate":"token_usage","usage":{"totalTokens":350,"inputTokens":300,"cachedReadTokens":301}})).is_none());
    assert!(
        matches!(parse(json!({"sessionUpdate":"token_usage","model":"A","usage":{"totalTokens":350,"inputTokens":300,"cachedReadTokens":201,"outputTokens":50,"thoughtTokens":20}})),Some(AcpSessionEvent::TokenUsage{counts,..}) if counts.total_tokens==350 && counts.cached_write_tokens.is_none())
    );
}
