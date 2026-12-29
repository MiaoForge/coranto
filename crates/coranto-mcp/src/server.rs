use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use coranto_acp::BoxFuture;
use coranto_core::{
    AgentBuildNoteDto, AgentProviderChoice, AgentReviewCommentDto, AgentReviewSeverity,
    AgentReviewSide, AgentSuggestionStatus, EnsembleStance, AGENT_BUILD_NOTE_SOURCE,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

use crate::error::McpError;
use crate::validation::{
    check_no_forbidden_trailers, validate_line_range, validate_non_empty,
    validate_provider_for_binding, validate_relative_path,
};

pub const JSONRPC_VERSION: &str = "2.0";
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const TOOL_EMIT_REVIEW_COMMENT: &str = "emit_review_comment";
pub const TOOL_REPORT_BUILD_RESULT: &str = "report_build_result";
pub const TOOL_EMIT_ENSEMBLE_FINDING: &str = "emit_ensemble_finding";
/// Maximum line size accepted over the stdio MCP bridge (4 MiB).
pub const MAX_STDIO_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Additional scope attached when an MCP session belongs to a single provider
/// participating in a Multi-Agent Ensemble run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpEnsembleScope {
    pub run_id: String,
    pub provider: String,
}

/// Immutable session scope binding every MCP tool call to one isolated review
/// worktree, item, revision, and provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSessionBinding {
    pub session_id: String,
    pub item_id: String,
    pub revision: String,
    pub provider: AgentProviderChoice,
    pub worktree_path: Option<PathBuf>,
    pub ensemble_scope: Option<McpEnsembleScope>,
}

/// Validated structured ensemble finding emitted through `emit_ensemble_finding`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEnsembleFinding {
    pub run_id: String,
    pub item_id: String,
    pub revision: String,
    pub id: String,
    pub provider: String,
    pub file_path: String,
    pub hunk_index: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub category: String,
    pub severity: String,
    pub stance: EnsembleStance,
    pub title: String,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_patch: Option<String>,
}

/// Sink invoked after an MCP tool call passes strict schema & policy validation.
///
/// `corantod` implements this trait to persist `AuditEventKind::AiSuggestion` /
/// `AuditEventKind::AiBuildNote` rows into SQLite `audit_log` and fan out live
/// WebSocket events. Ensemble findings are routed through `on_ensemble_finding`
/// so they remain scoped to the active ensemble run and never pollute
/// individual-agent suggestion state.
pub trait McpEventSink: Send + Sync {
    fn on_review_comment<'a>(
        &'a self,
        comment: &'a AgentReviewCommentDto,
    ) -> BoxFuture<'a, Result<(), McpError>>;

    fn on_build_note<'a>(
        &'a self,
        note: &'a AgentBuildNoteDto,
    ) -> BoxFuture<'a, Result<(), McpError>>;

    fn on_ensemble_finding<'a>(
        &'a self,
        _finding: &'a McpEnsembleFinding,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async {
            Err(McpError::ToolNotFound(
                TOOL_EMIT_ENSEMBLE_FINDING.to_owned(),
            ))
        })
    }
}

/// In-memory sink useful for offline unit tests.
#[derive(Debug, Default)]
pub struct InMemoryMcpSink {
    comments: Mutex<Vec<AgentReviewCommentDto>>,
    build_notes: Mutex<Vec<AgentBuildNoteDto>>,
    ensemble_findings: Mutex<Vec<McpEnsembleFinding>>,
}

impl InMemoryMcpSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn comments(&self) -> Vec<AgentReviewCommentDto> {
        self.comments
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn build_notes(&self) -> Vec<AgentBuildNoteDto> {
        self.build_notes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn ensemble_findings(&self) -> Vec<McpEnsembleFinding> {
        self.ensemble_findings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

impl McpEventSink for InMemoryMcpSink {
    fn on_review_comment<'a>(
        &'a self,
        comment: &'a AgentReviewCommentDto,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        self.comments
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(comment.clone());
        Box::pin(async { Ok(()) })
    }

    fn on_build_note<'a>(
        &'a self,
        note: &'a AgentBuildNoteDto,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        self.build_notes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(note.clone());
        Box::pin(async { Ok(()) })
    }

    fn on_ensemble_finding<'a>(
        &'a self,
        finding: &'a McpEnsembleFinding,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        self.ensemble_findings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(finding.clone());
        Box::pin(async { Ok(()) })
    }
}

/// Strict arguments for `emit_review_comment` (`additionalProperties: false`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EmitReviewCommentParams {
    pub item_id: String,
    pub revision: String,
    pub file_path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub side: AgentReviewSide,
    pub severity: AgentReviewSeverity,
    pub category: String,
    pub title: String,
    pub body: String,
    pub suggested_comment: String,
    pub provider: String,
    pub evidence_snippet: String,
}

/// Strict arguments for `report_build_result` (`additionalProperties: false`).
///
/// Intentionally omits `source` and `tested_by_eligible` so callers can never
/// self-attest daemon-verified `Tested-by:` authority.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReportBuildResultParams {
    pub item_id: String,
    pub revision: String,
    pub summary: String,
    pub command: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    pub notes: String,
    pub provider: String,
}

/// Strict arguments for `emit_ensemble_finding` (`additionalProperties: false`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EmitEnsembleFindingParams {
    pub item_id: String,
    pub revision: String,
    pub id: String,
    pub file_path: String,
    #[serde(default)]
    pub hunk_index: u32,
    pub start_line: u32,
    #[serde(default)]
    pub end_line: Option<u32>,
    #[serde(default = "default_ensemble_category")]
    pub category: String,
    #[serde(default = "default_ensemble_severity")]
    pub severity: String,
    #[serde(default = "default_ensemble_stance")]
    pub stance: EnsembleStance,
    pub title: String,
    pub rationale: String,
    #[serde(default)]
    pub evidence_snippet: Option<String>,
    #[serde(default)]
    pub evidence_symbol: Option<String>,
    #[serde(default)]
    pub suggested_patch: Option<String>,
    pub provider: String,
}

fn default_ensemble_category() -> String {
    "correctness".to_owned()
}

fn default_ensemble_severity() -> String {
    "medium".to_owned()
}

fn default_ensemble_stance() -> EnsembleStance {
    EnsembleStance::Defect
}

fn unix_secs_now() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

/// Lightweight local Coranto MCP JSON-RPC 2.0 server (`initialize`, `tools/list`,
/// `tools/call`) enforcing strict schema checks, session/revision binding,
/// forbidden-trailer rejection, and untrusted build-note provenance.
pub struct McpServer {
    sink: Arc<dyn McpEventSink>,
    seq: AtomicU64,
    server_version: String,
}

impl McpServer {
    pub fn new(sink: Arc<dyn McpEventSink>) -> Self {
        Self {
            sink,
            seq: AtomicU64::new(1),
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Returns the JSON Schema tool definitions advertised by `tools/list`.
    pub fn tool_definitions() -> Value {
        json!({
            "tools": [
                {
                    "name": TOOL_EMIT_REVIEW_COMMENT,
                    "description": "Emit a structured code review comment strictly bound to the active item and revision. Forbidden trailers (Signed-off-by:, Tested-by:) are rejected.",
                    "inputSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": [
                            "item_id",
                            "revision",
                            "file_path",
                            "line_start",
                            "line_end",
                            "side",
                            "severity",
                            "category",
                            "title",
                            "body",
                            "suggested_comment",
                            "provider",
                            "evidence_snippet"
                        ],
                        "properties": {
                            "item_id": { "type": "string", "minLength": 1 },
                            "revision": { "type": "string", "minLength": 1 },
                            "file_path": { "type": "string", "minLength": 1 },
                            "line_start": { "type": "integer", "minimum": 1 },
                            "line_end": { "type": "integer", "minimum": 1 },
                            "side": { "type": "string", "enum": ["old", "new"] },
                            "severity": { "type": "string", "enum": ["high", "medium", "note"] },
                            "category": { "type": "string", "minLength": 1 },
                            "title": { "type": "string", "minLength": 1 },
                            "body": { "type": "string", "minLength": 1 },
                            "suggested_comment": { "type": "string", "minLength": 1 },
                            "provider": { "type": "string", "minLength": 1 },
                            "evidence_snippet": { "type": "string", "minLength": 1 }
                        }
                    }
                },
                {
                    "name": TOOL_REPORT_BUILD_RESULT,
                    "description": "Report an untrusted AI build or test observation. Recorded with source=\"agent_mcp_note\" and tested_by_eligible=false; never grants Tested-by: authority.",
                    "inputSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": [
                            "item_id",
                            "revision",
                            "summary",
                            "command",
                            "notes",
                            "provider"
                        ],
                        "properties": {
                            "item_id": { "type": "string", "minLength": 1 },
                            "revision": { "type": "string", "minLength": 1 },
                            "summary": { "type": "string", "minLength": 1 },
                            "command": { "type": "string", "minLength": 1 },
                            "exit_code": { "type": ["integer", "null"] },
                            "notes": { "type": "string" },
                            "provider": { "type": "string", "minLength": 1 }
                        }
                    }
                }
            ]
        })
    }

    /// Returns the JSON Schema tool definitions advertised for a specific session binding.
    pub fn tool_definitions_for_binding(binding: &McpSessionBinding) -> Value {
        if binding.ensemble_scope.is_some() {
            return json!({
                "tools": [
                    {
                        "name": TOOL_EMIT_ENSEMBLE_FINDING,
                        "description": "Emit a structured code review finding strictly bound to the active ensemble run, item, revision, and provider. Forbidden trailers (Signed-off-by:, Tested-by:) are rejected.",
                        "inputSchema": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": [
                                "item_id",
                                "revision",
                                "id",
                                "file_path",
                                "start_line",
                                "title",
                                "rationale",
                                "provider"
                            ],
                            "properties": {
                                "item_id": { "type": "string", "minLength": 1 },
                                "revision": { "type": "string", "minLength": 1 },
                                "id": { "type": "string", "minLength": 1 },
                                "file_path": { "type": "string", "minLength": 1 },
                                "hunk_index": { "type": "integer", "minimum": 0 },
                                "start_line": { "type": "integer", "minimum": 1 },
                                "end_line": { "type": ["integer", "null"], "minimum": 1 },
                                "category": { "type": "string", "minLength": 1 },
                                "severity": { "type": "string", "minLength": 1 },
                                "stance": {
                                    "type": "string",
                                    "enum": [
                                        "defect",
                                        "intentional",
                                        "safe",
                                        "needs_human_verification",
                                        "style_suggestion"
                                    ]
                                },
                                "title": { "type": "string", "minLength": 1 },
                                "rationale": { "type": "string", "minLength": 1 },
                                "evidence_snippet": { "type": ["string", "null"] },
                                "evidence_symbol": { "type": ["string", "null"] },
                                "suggested_patch": { "type": ["string", "null"] },
                                "provider": { "type": "string", "minLength": 1 }
                            }
                        }
                    }
                ]
            });
        }
        Self::tool_definitions()
    }

    /// Dispatches a single JSON-RPC 2.0 request frame bound to `binding`.
    ///
    /// Returns `None` for notifications (frames without an `id`).
    pub async fn handle_rpc(&self, frame: Value, binding: &McpSessionBinding) -> Option<Value> {
        self.handle_rpc_with_verification(frame, binding, None)
            .await
    }

    pub async fn handle_rpc_with_verification(
        &self,
        frame: Value,
        binding: &McpSessionBinding,
        verification: Option<&crate::verification::Verification>,
    ) -> Option<Value> {
        let verification = verification.filter(|_| binding.ensemble_scope.is_none());
        let Some(obj) = frame.as_object() else {
            return Some(rpc_error(Value::Null, -32600, "invalid JSON-RPC frame"));
        };
        let id = obj.get("id").cloned();
        let version = obj.get("jsonrpc").and_then(Value::as_str);
        if version != Some(JSONRPC_VERSION) {
            return id.map(|req_id| rpc_error(req_id, -32600, "jsonrpc must be \"2.0\""));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return id.map(|req_id| rpc_error(req_id, -32600, "missing method"));
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);

        if method == "notifications/initialized" || method == "notifications/cancelled" {
            return None;
        }
        let req_id = id?;

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "coranto-mcp",
                    "version": self.server_version,
                }
            })),
            "tools/list" => {
                let mut defs = Self::tool_definitions_for_binding(binding);
                if verification.is_some() {
                    if let (Some(list), Some(extra)) = (
                        defs["tools"].as_array_mut(),
                        crate::verification::Verification::tools()["tools"].as_array(),
                    ) {
                        list.extend(extra.iter().cloned());
                    }
                }
                Ok(defs)
            }
            "tools/call"
                if matches!(
                    params["name"].as_str(),
                    Some("verify_cmake" | "run_verification" | "wait_verification")
                ) =>
            {
                let name = params["name"].as_str().unwrap_or_default();
                match verification {
                    Some(v) => {
                        v.call(
                            name,
                            params
                                .get("arguments")
                                .cloned()
                                .unwrap_or_else(|| json!({})),
                        )
                        .await
                    }
                    None => Err(McpError::ToolNotFound(name.into())),
                }
            }
            "tools/call" => self.handle_tool_call(params, binding).await,
            other => Err(McpError::MethodNotFound(other.to_owned())),
        };

        Some(match result {
            Ok(value) => json!({
                "jsonrpc": JSONRPC_VERSION,
                "id": req_id,
                "result": value,
            }),
            Err(err) => {
                let code = match err {
                    McpError::MethodNotFound(_) | McpError::ToolNotFound(_) => -32601,
                    McpError::InvalidArgument { .. }
                    | McpError::RevisionMismatch { .. }
                    | McpError::ItemMismatch { .. }
                    | McpError::ForbiddenTrailer { .. }
                    | McpError::Json(_) => -32602,
                    _ => -32000,
                };
                rpc_error(req_id, code, &err.to_string())
            }
        })
    }

    async fn handle_tool_call(
        &self,
        params: Value,
        binding: &McpSessionBinding,
    ) -> Result<Value, McpError> {
        let obj = params
            .as_object()
            .ok_or_else(|| McpError::InvalidArgument {
                field: "params",
                reason: "tools/call params must be an object".to_owned(),
            })?;
        let name =
            obj.get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| McpError::InvalidArgument {
                    field: "name",
                    reason: "tool name must be a string".to_owned(),
                })?;
        let arguments = obj
            .get("arguments")
            .cloned()
            .ok_or_else(|| McpError::InvalidArgument {
                field: "arguments",
                reason: "missing tool arguments object".to_owned(),
            })?;

        match name {
            TOOL_EMIT_REVIEW_COMMENT => {
                if binding.ensemble_scope.is_some() {
                    return Err(McpError::InvalidArgument {
                        field: "name",
                        reason: "emit_review_comment is not allowed in ensemble-scoped sessions"
                            .to_owned(),
                    });
                }
                let parsed: EmitReviewCommentParams =
                    serde_json::from_value(arguments).map_err(|err| McpError::InvalidArgument {
                        field: "arguments",
                        reason: err.to_string(),
                    })?;
                let comment = self.emit_review_comment(parsed, binding).await?;
                let text = serde_json::to_string(&comment)?;
                Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": comment,
                    "isError": false,
                }))
            }
            TOOL_REPORT_BUILD_RESULT => {
                if binding.ensemble_scope.is_some() {
                    return Err(McpError::InvalidArgument {
                        field: "name",
                        reason: "report_build_result is not allowed in ensemble-scoped sessions"
                            .to_owned(),
                    });
                }
                let parsed: ReportBuildResultParams =
                    serde_json::from_value(arguments).map_err(|err| McpError::InvalidArgument {
                        field: "arguments",
                        reason: err.to_string(),
                    })?;
                let note = self.report_build_result(parsed, binding).await?;
                let text = serde_json::to_string(&note)?;
                Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": note,
                    "isError": false,
                }))
            }
            TOOL_EMIT_ENSEMBLE_FINDING => {
                let parsed: EmitEnsembleFindingParams =
                    serde_json::from_value(arguments).map_err(|err| McpError::InvalidArgument {
                        field: "arguments",
                        reason: err.to_string(),
                    })?;
                let finding = self.emit_ensemble_finding(parsed, binding).await?;
                let text = serde_json::to_string(&finding)?;
                Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": finding,
                    "isError": false,
                }))
            }
            other => Err(McpError::ToolNotFound(other.to_owned())),
        }
    }

    /// Validates and emits a structured [`AgentReviewCommentDto`].
    pub async fn emit_review_comment(
        &self,
        params: EmitReviewCommentParams,
        binding: &McpSessionBinding,
    ) -> Result<AgentReviewCommentDto, McpError> {
        let item_id = validate_non_empty("item_id", &params.item_id)?;
        let revision = validate_non_empty("revision", &params.revision)?;
        if item_id != binding.item_id {
            return Err(McpError::ItemMismatch {
                expected: binding.item_id.clone(),
                actual: item_id,
            });
        }
        if revision != binding.revision {
            return Err(McpError::RevisionMismatch {
                expected: binding.revision.clone(),
                actual: revision,
            });
        }

        let file_path = validate_relative_path(&params.file_path)?;
        validate_line_range(params.line_start, params.line_end)?;
        let category = validate_non_empty("category", &params.category)?;
        let title = validate_non_empty("title", &params.title)?;
        let body = validate_non_empty("body", &params.body)?;
        let suggested_comment = validate_non_empty("suggested_comment", &params.suggested_comment)?;
        let provider = validate_provider_for_binding(&params.provider, binding.provider)?;
        let evidence_snippet = validate_non_empty("evidence_snippet", &params.evidence_snippet)?;

        check_no_forbidden_trailers("body", &body)?;
        check_no_forbidden_trailers("suggested_comment", &suggested_comment)?;
        check_no_forbidden_trailers("title", &title)?;
        check_no_forbidden_trailers("category", &category)?;
        check_no_forbidden_trailers("evidence_snippet", &evidence_snippet)?;

        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let comment = AgentReviewCommentDto {
            suggestion_id: format!("{}-rev-{seq}", binding.session_id),
            session_id: binding.session_id.clone(),
            item_id: binding.item_id.clone(),
            revision: binding.revision.clone(),
            file_path,
            line_start: params.line_start,
            line_end: params.line_end,
            side: params.side,
            severity: params.severity,
            category,
            title,
            body,
            suggested_comment,
            provider,
            evidence_snippet,
            status: AgentSuggestionStatus::Open,
            decision_note: None,
            submitted_url: None,
            submitted_body: None,
            submitted_author: None,
            submitted_at: None,
            created_at: unix_secs_now(),
        };

        self.sink.on_review_comment(&comment).await?;
        Ok(comment)
    }

    /// Validates and emits an untrusted [`AgentBuildNoteDto`].
    ///
    /// Always pins `source = "agent_mcp_note"` and `tested_by_eligible = false`.
    pub async fn report_build_result(
        &self,
        params: ReportBuildResultParams,
        binding: &McpSessionBinding,
    ) -> Result<AgentBuildNoteDto, McpError> {
        let item_id = validate_non_empty("item_id", &params.item_id)?;
        let revision = validate_non_empty("revision", &params.revision)?;
        if item_id != binding.item_id {
            return Err(McpError::ItemMismatch {
                expected: binding.item_id.clone(),
                actual: item_id,
            });
        }
        if revision != binding.revision {
            return Err(McpError::RevisionMismatch {
                expected: binding.revision.clone(),
                actual: revision,
            });
        }

        let summary = validate_non_empty("summary", &params.summary)?;
        let command = validate_non_empty("command", &params.command)?;
        let provider = validate_provider_for_binding(&params.provider, binding.provider)?;
        if params.notes.contains('\0') {
            return Err(McpError::InvalidArgument {
                field: "notes",
                reason: "notes must not contain NUL bytes".to_owned(),
            });
        }

        check_no_forbidden_trailers("summary", &summary)?;
        check_no_forbidden_trailers("command", &command)?;
        check_no_forbidden_trailers("notes", &params.notes)?;

        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let note = AgentBuildNoteDto {
            note_id: format!("{}-bld-{seq}", binding.session_id),
            session_id: binding.session_id.clone(),
            item_id: binding.item_id.clone(),
            revision: binding.revision.clone(),
            summary,
            command,
            exit_code: params.exit_code,
            notes: params.notes,
            provider,
            source: AGENT_BUILD_NOTE_SOURCE.to_owned(),
            tested_by_eligible: false,
            created_at: unix_secs_now(),
        };

        self.sink.on_build_note(&note).await?;
        Ok(note)
    }

    /// Validates and emits a structured [`McpEnsembleFinding`] strictly scoped to
    /// the session's `(ensemble_scope.run_id, item_id, revision, ensemble_scope.provider)`.
    pub async fn emit_ensemble_finding(
        &self,
        params: EmitEnsembleFindingParams,
        binding: &McpSessionBinding,
    ) -> Result<McpEnsembleFinding, McpError> {
        let Some(scope) = binding.ensemble_scope.as_ref() else {
            return Err(McpError::InvalidArgument {
                field: "name",
                reason: "emit_ensemble_finding is only allowed in ensemble-scoped sessions"
                    .to_owned(),
            });
        };

        let item_id = validate_non_empty("item_id", &params.item_id)?;
        let revision = validate_non_empty("revision", &params.revision)?;
        if item_id != binding.item_id {
            return Err(McpError::ItemMismatch {
                expected: binding.item_id.clone(),
                actual: item_id,
            });
        }
        if revision != binding.revision {
            return Err(McpError::RevisionMismatch {
                expected: binding.revision.clone(),
                actual: revision,
            });
        }

        let provider = params.provider.as_str();
        if provider.is_empty()
            || provider.bytes().any(|b| b <= 0x20 || b == 0x7f)
            || provider != scope.provider
        {
            return Err(McpError::InvalidArgument {
                field: "provider",
                reason: format!(
                    "provider `{provider}` does not match bound ensemble provider `{}`",
                    scope.provider
                ),
            });
        }

        let id = validate_non_empty("id", &params.id)?;
        let file_path = validate_relative_path(&params.file_path)?;
        let end_line = params.end_line.unwrap_or(params.start_line);
        validate_line_range(params.start_line, end_line)?;
        let category = validate_non_empty("category", &params.category)?;
        let severity = validate_non_empty("severity", &params.severity)?;
        let title = validate_non_empty("title", &params.title)?;
        let rationale = validate_non_empty("rationale", &params.rationale)?;

        check_no_forbidden_trailers("category", &category)?;
        check_no_forbidden_trailers("severity", &severity)?;
        check_no_forbidden_trailers("title", &title)?;
        check_no_forbidden_trailers("rationale", &rationale)?;
        if let Some(ref snippet) = params.evidence_snippet {
            if snippet.contains('\0') {
                return Err(McpError::InvalidArgument {
                    field: "evidence_snippet",
                    reason: "evidence_snippet must not contain NUL bytes".to_owned(),
                });
            }
            check_no_forbidden_trailers("evidence_snippet", snippet)?;
        }
        if let Some(ref symbol) = params.evidence_symbol {
            if symbol.contains('\0') {
                return Err(McpError::InvalidArgument {
                    field: "evidence_symbol",
                    reason: "evidence_symbol must not contain NUL bytes".to_owned(),
                });
            }
            check_no_forbidden_trailers("evidence_symbol", symbol)?;
        }
        if let Some(ref patch) = params.suggested_patch {
            if patch.contains('\0') {
                return Err(McpError::InvalidArgument {
                    field: "suggested_patch",
                    reason: "suggested_patch must not contain NUL bytes".to_owned(),
                });
            }
            check_no_forbidden_trailers("suggested_patch", patch)?;
        }

        let finding = McpEnsembleFinding {
            run_id: scope.run_id.clone(),
            item_id: binding.item_id.clone(),
            revision: binding.revision.clone(),
            id,
            provider: scope.provider.clone(),
            file_path,
            hunk_index: params.hunk_index,
            start_line: params.start_line,
            end_line,
            category,
            severity,
            stance: params.stance,
            title,
            rationale,
            evidence_snippet: params.evidence_snippet,
            evidence_symbol: params.evidence_symbol,
            suggested_patch: params.suggested_patch,
        };

        self.sink.on_ensemble_finding(&finding).await?;
        Ok(finding)
    }

    /// Runs a bounded line-framed JSON-RPC 2.0 stdio bridge until EOF or cancellation.
    pub async fn serve_stdio<R, W>(
        &self,
        reader: R,
        writer: W,
        binding: &McpSessionBinding,
        cancel: CancellationToken,
    ) -> Result<(), McpError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        self.serve_stdio_with_limit(reader, writer, binding, cancel, MAX_STDIO_LINE_BYTES)
            .await
    }

    /// Runs a line-framed JSON-RPC 2.0 stdio bridge enforcing `max_line_bytes`.
    pub async fn serve_stdio_with_limit<R, W>(
        &self,
        reader: R,
        mut writer: W,
        binding: &McpSessionBinding,
        cancel: CancellationToken,
        max_line_bytes: usize,
    ) -> Result<(), McpError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut buf_reader = BufReader::new(reader);
        let mut line_buf = Vec::new();
        loop {
            line_buf.clear();
            let read_res = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                res = read_bounded_stdio_line(&mut buf_reader, &mut line_buf, max_line_bytes) => res,
            };
            let outcome = match read_res {
                Ok(BoundedLine::Eof) => break,
                Ok(BoundedLine::Oversized) => {
                    let resp = rpc_error(
                        Value::Null,
                        -32600,
                        &format!("MCP JSON-RPC line exceeded limit of {max_line_bytes} bytes"),
                    );
                    let mut bytes = serde_json::to_vec(&resp)?;
                    bytes.push(b'\n');
                    writer.write_all(&bytes).await?;
                    writer.flush().await?;
                    continue;
                }
                Ok(BoundedLine::Line) => match std::str::from_utf8(&line_buf) {
                    Ok(s) => s.trim(),
                    Err(err) => {
                        let resp = rpc_error(Value::Null, -32700, &format!("invalid UTF-8: {err}"));
                        let mut bytes = serde_json::to_vec(&resp)?;
                        bytes.push(b'\n');
                        writer.write_all(&bytes).await?;
                        writer.flush().await?;
                        continue;
                    }
                },
                Err(err) => return Err(McpError::Io(err)),
            };
            if outcome.is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<Value>(outcome) {
                Ok(frame) => self.handle_rpc(frame, binding).await,
                Err(err) => Some(rpc_error(
                    Value::Null,
                    -32700,
                    &format!("parse error: {err}"),
                )),
            };
            if let Some(resp) = response {
                let mut bytes = serde_json::to_vec(&resp)?;
                bytes.push(b'\n');
                writer.write_all(&bytes).await?;
                writer.flush().await?;
            }
        }
        Ok(())
    }
}

enum BoundedLine {
    Eof,
    Line,
    Oversized,
}

async fn read_bounded_stdio_line<R>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<BoundedLine>
where
    R: AsyncRead + Unpin,
{
    let mut oversized = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if oversized {
                Ok(BoundedLine::Oversized)
            } else if out.is_empty() {
                Ok(BoundedLine::Eof)
            } else {
                Ok(BoundedLine::Line)
            };
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let data = &available[..nl_pos];
            if !oversized {
                if out.len().saturating_add(data.len()) > max_bytes {
                    out.clear();
                    oversized = true;
                } else {
                    out.extend_from_slice(data);
                }
            }
            reader.consume(nl_pos + 1);
            return if oversized {
                Ok(BoundedLine::Oversized)
            } else {
                Ok(BoundedLine::Line)
            };
        }

        let len = available.len();
        if !oversized {
            if out.len().saturating_add(len) > max_bytes {
                out.clear();
                oversized = true;
            } else {
                out.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}
