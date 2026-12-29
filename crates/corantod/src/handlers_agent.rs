use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use coranto_core::{
    AgentBuildNoteDto, AgentReviewCommentDto, AgentRunDto, AgentSuggestionDecision,
    AgentSuggestionStatus, AgentSuggestionsResponse, AuditEventKind, ProtocolKind,
    StartAgentRunRequest, TranslateDraftRequest, TranslateDraftResponse,
    UpdateAgentSuggestionRequest, UpdateAgentSuggestionResponse, WorktreeStatus, WsServerEvent,
    AGENT_BUILD_NOTE_SOURCE,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{Database, ItemRecord, NewAuditLogEntry};
use coranto_mcp::{
    translate_draft, AgentRunObserver, McpError, McpEventSink, StartAgentSessionInput,
};
use coranto_worktree::{verify_leaf_worktree_path, WorktreeError, WorktreeLease};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::broadcast::EventBus;
use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::security::extract_single_header;
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now};

const MAX_REVISION_LEN: usize = 128;

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn map_mcp_error(err: McpError) -> HttpError {
    match err {
        McpError::InvalidArgument { .. }
        | McpError::RevisionMismatch { .. }
        | McpError::ItemMismatch { .. }
        | McpError::ForbiddenTrailer { .. } => {
            HttpError::bad_request("invalid_mcp_request", err.to_string())
        }
        McpError::Unauthorized => HttpError::unauthorized("invalid_mcp_token", err.to_string()),
        McpError::RunNotFound(_) => HttpError::not_found("agent_run_not_found", err.to_string()),
        McpError::WorktreeRequired => HttpError::conflict("worktree_not_ready", err.to_string()),
        McpError::DuplicateRun(_) => HttpError::conflict("duplicate_agent_run", err.to_string()),
        McpError::ShuttingDown => {
            HttpError::service_unavailable("daemon_shutting_down", err.to_string())
        }
        McpError::TransportUnavailable(_) => {
            HttpError::service_unavailable("agent_transport_unavailable", err.to_string())
        }
        other => HttpError::internal("mcp_error", other.to_string()),
    }
}

fn canonical_agent_actor(provider: &str) -> Result<String, McpError> {
    match provider {
        "codex" | "omp" | "agy" => Ok(format!("agent:{provider}")),
        other => Err(McpError::InvalidArgument {
            field: "provider",
            reason: format!("disallowed agent provider `{other}` for audit actor attribution"),
        }),
    }
}

/// SQLite + WebSocket sink invoked by [`coranto_mcp::McpServer`] for every
/// validated `emit_review_comment` and `report_build_result` call.
pub struct SqliteMcpEventSink {
    db: Database,
    events: EventBus,
}

impl SqliteMcpEventSink {
    pub fn new(db: Database, events: EventBus) -> Self {
        Self { db, events }
    }
}

impl McpEventSink for SqliteMcpEventSink {
    fn on_review_comment<'a>(
        &'a self,
        comment: &'a AgentReviewCommentDto,
    ) -> Pin<Box<dyn Future<Output = Result<(), McpError>> + Send + 'a>> {
        Box::pin(async move {
            let actor = canonical_agent_actor(&comment.provider)?;
            let payload_json = serde_json::to_string(comment)?;
            let mut tx = self
                .db
                .begin_immediate()
                .await
                .map_err(|err| McpError::Sink(err.to_string()))?;
            append_audit_log_tx(
                &mut tx,
                &NewAuditLogEntry {
                    created_at: comment.created_at,
                    actor,
                    event_type: AuditEventKind::AiSuggestion,
                    item_id: Some(comment.item_id.clone()),
                    payload_json,
                },
            )
            .await
            .map_err(|err| McpError::Sink(err.to_string()))?;
            tx.commit()
                .await
                .map_err(|err| McpError::Sink(err.to_string()))?;

            self.events
                .publish(WsServerEvent::AgentReviewCommentEmitted {
                    comment: comment.clone(),
                });
            Ok(())
        })
    }

    fn on_build_note<'a>(
        &'a self,
        note: &'a AgentBuildNoteDto,
    ) -> Pin<Box<dyn Future<Output = Result<(), McpError>> + Send + 'a>> {
        Box::pin(async move {
            let actor = canonical_agent_actor(&note.provider)?;
            let mut persisted = note.clone();
            // Enforce untrusted provenance invariant before persisting.
            persisted.source = AGENT_BUILD_NOTE_SOURCE.to_owned();
            persisted.tested_by_eligible = false;

            let payload_json = serde_json::to_string(&persisted)?;
            let mut tx = self
                .db
                .begin_immediate()
                .await
                .map_err(|err| McpError::Sink(err.to_string()))?;
            append_audit_log_tx(
                &mut tx,
                &NewAuditLogEntry {
                    created_at: persisted.created_at,
                    actor,
                    event_type: AuditEventKind::AiBuildNote,
                    item_id: Some(persisted.item_id.clone()),
                    payload_json,
                },
            )
            .await
            .map_err(|err| McpError::Sink(err.to_string()))?;
            tx.commit()
                .await
                .map_err(|err| McpError::Sink(err.to_string()))?;

            self.events
                .publish(WsServerEvent::AgentBuildNoteReported { note: persisted });
            Ok(())
        })
    }
}

/// WebSocket broadcaster wired into [`coranto_mcp::AgentSessionCoordinator`].
pub struct BusAgentRunObserver {
    events: EventBus,
}

impl BusAgentRunObserver {
    pub fn new(events: EventBus) -> Self {
        Self { events }
    }
}

impl AgentRunObserver for BusAgentRunObserver {
    fn on_progress(&self, run: &AgentRunDto) {
        self.events.publish(WsServerEvent::AgentRunProgress {
            run_id: run.run_id.clone(),
            session_id: run.session_id.clone(),
            item_id: run.item_id.clone(),
            revision: run.revision.clone(),
            provider: run.provider,
            stage: run.stage.clone(),
            message: run.progress_message.clone(),
        });
    }

    fn on_completed(&self, run: &AgentRunDto) {
        self.events.publish(WsServerEvent::AgentRunCompleted {
            run_id: run.run_id.clone(),
            session_id: run.session_id.clone(),
            item_id: run.item_id.clone(),
            revision: run.revision.clone(),
            provider: run.provider,
            status: run.status,
            error: run.error.clone(),
            completed_at: run.completed_at.unwrap_or_else(now_i64),
        });
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct AgentSuggestionsQuery {
    pub revision: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct HumanSuggestionDecisionAudit {
    suggestion_id: String,
    item_id: String,
    revision: String,
    decision: AgentSuggestionDecision,
    status: AgentSuggestionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

fn validate_revision_syntax(raw: &str) -> Result<(), HttpError> {
    if raw.is_empty()
        || raw.trim().is_empty()
        || raw.trim() != raw
        || raw.len() > MAX_REVISION_LEN
        || raw.chars().any(char::is_control)
    {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "revision must be a non-empty string up to 128 bytes without leading/trailing whitespace or control characters",
        ));
    }
    Ok(())
}

async fn resolve_and_validate_revision(
    state: &AppState,
    item: &ItemRecord,
    requested_revision: Option<&str>,
) -> Result<String, HttpError> {
    if let Some(raw) = requested_revision {
        validate_revision_syntax(raw)?;
    }

    let available: Vec<String> = match item.protocol {
        ProtocolKind::MailingList => {
            let messages = state
                .db
                .list_mail_messages(&item.id)
                .await
                .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
            let mut versions = BTreeSet::new();
            for msg in &messages {
                if let Some(v) = msg.series_version {
                    versions.insert(v);
                }
            }
            if versions.is_empty() {
                if !item.latest_revision.trim().is_empty() {
                    vec![item.latest_revision.clone()]
                } else {
                    Vec::new()
                }
            } else {
                versions.into_iter().map(|v| format!("v{v}")).collect()
            }
        }
        ProtocolKind::GithubPr => {
            let mut set = BTreeSet::new();
            let metas = state
                .db
                .list_pr_diff_metas(&item.id)
                .await
                .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
            for meta in metas {
                if !meta.head_sha.trim().is_empty() {
                    set.insert(meta.head_sha);
                }
            }
            if let Some(pr) = state
                .db
                .get_pr_record(&item.id)
                .await
                .map_err(|err| HttpError::internal("db_error", err.to_string()))?
            {
                if !pr.head_sha.trim().is_empty() {
                    set.insert(pr.head_sha);
                }
            }
            if set.is_empty() && !item.latest_revision.trim().is_empty() {
                set.insert(item.latest_revision.clone());
            }
            set.into_iter().collect()
        }
    };

    match requested_revision {
        Some(rev) => {
            if !available.iter().any(|candidate| candidate == rev) {
                return Err(HttpError::not_found(
                    "revision_not_found",
                    format!("revision `{rev}` not found for item `{}`", item.id),
                ));
            }
            Ok(rev.to_owned())
        }
        None => {
            if available.iter().any(|c| c == &item.latest_revision) {
                Ok(item.latest_revision.clone())
            } else if let Some(last) = available.last() {
                Ok(last.clone())
            } else if !item.latest_revision.trim().is_empty() {
                Ok(item.latest_revision.clone())
            } else {
                Err(HttpError::not_found(
                    "revision_not_found",
                    format!("no revision found for item `{}`", item.id),
                ))
            }
        }
    }
}

async fn acquire_verified_worktree_lease(
    state: &AppState,
    item_id: &str,
    expected_revision: Option<&str>,
    require_ready: bool,
) -> Result<Option<(PathBuf, WorktreeLease)>, HttpError> {
    let record = state
        .db
        .get_worktree_by_item(item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    let Some(record) = record else {
        if require_ready {
            return Err(HttpError::conflict(
                "worktree_not_ready",
                format!("item `{item_id}` does not have a prepared isolated worktree"),
            ));
        }
        return Ok(None);
    };

    if record.status != WorktreeStatus::Ready {
        if require_ready {
            return Err(HttpError::conflict(
                "worktree_not_ready",
                format!(
                    "worktree `{}` for item `{item_id}` is not ready (status: {:?})",
                    record.id, record.status
                ),
            ));
        }
        return Ok(None);
    }

    if let Some(expected) = expected_revision {
        if record.applied_revision.trim().is_empty() || record.applied_revision != expected {
            return Err(HttpError::conflict(
                "worktree_revision_mismatch",
                format!(
                    "prepared worktree for item `{item_id}` is at revision `{}` but requested revision is `{expected}`",
                    record.applied_revision
                ),
            ));
        }
    }

    let verified_path = verify_leaf_worktree_path(state.worktrees.root(), Path::new(&record.path))
        .map_err(|err| match err {
            WorktreeError::PathEscape { reason, .. } => {
                HttpError::bad_request("worktree_path_escape", reason)
            }
            other => HttpError::conflict("worktree_not_ready", other.to_string()),
        })?;

    if !verified_path.is_dir() {
        if require_ready {
            return Err(HttpError::conflict(
                "worktree_not_ready",
                format!(
                    "prepared worktree directory `{}` does not exist on disk",
                    verified_path.display()
                ),
            ));
        }
        return Ok(None);
    }

    let lease = state
        .worktrees
        .leases()
        .acquire(&record.id, &verified_path)
        .map_err(|err| match err {
            WorktreeError::WorktreeRemoving { .. } => {
                HttpError::conflict("worktree_removing", err.to_string())
            }
            WorktreeError::WorktreeBusy { .. } => {
                HttpError::conflict("worktree_busy", err.to_string())
            }
            other => HttpError::internal("worktree_lease_error", other.to_string()),
        })?;

    Ok(Some((verified_path, lease)))
}

/// `POST /api/v1/items/:item_id/agent/runs`
pub async fn start_agent_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<StartAgentRunRequest>,
) -> Result<(StatusCode, Json<AgentRunDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let revision = resolve_and_validate_revision(&state, &item, req.revision.as_deref()).await?;

    let Some((worktree_path, lease)) =
        acquire_verified_worktree_lease(&state, &item.id, Some(&revision), true).await?
    else {
        return Err(HttpError::conflict(
            "worktree_not_ready",
            format!(
                "item `{}` does not have a prepared isolated worktree",
                item.id
            ),
        ));
    };

    let run_suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    let session_suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    let session_token = generate_random_hex_token()
        .map_err(|err| HttpError::internal("token_error", err.to_string()))?;

    let run = state
        .agent_coordinator
        .start_run(StartAgentSessionInput {
            run_id: format!("run-{}", &run_suffix[..16]),
            session_id: format!("sess-{}", &session_suffix[..16]),
            session_token,
            item_id: item.id,
            revision,
            worktree_path: Some(worktree_path),
            provider: req.provider,
            contexts: req.contexts,
            prompt: req.prompt,
            started_at: now_i64(),
            resource_guard: Some(Box::new(lease)),
        })
        .map_err(map_mcp_error)?;

    Ok((StatusCode::ACCEPTED, Json(run)))
}

/// `POST /api/v1/agent/runs/:run_id/stop`
pub async fn stop_agent_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<AgentRunDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let run = state
        .agent_coordinator
        .stop_run(&run_id)
        .await
        .map_err(map_mcp_error)?;
    Ok(Json(run))
}

/// `GET /api/v1/items/:item_id/agent/suggestions`
pub async fn list_agent_suggestions_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Query(query): Query<AgentSuggestionsQuery>,
) -> Result<Json<AgentSuggestionsResponse>, HttpError> {
    require_session(&state, &headers)?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let revision = resolve_and_validate_revision(&state, &item, query.revision.as_deref()).await?;

    let rows = sqlx::query(
        r#"
        SELECT event_type, payload_json
        FROM audit_log
        WHERE item_id = ?1
          AND event_type IN (?2, ?3, ?4)
        ORDER BY id ASC
        "#,
    )
    .bind(&item.id)
    .bind(AuditEventKind::AiSuggestion.as_str())
    .bind(AuditEventKind::AiBuildNote.as_str())
    .bind(AuditEventKind::HumanEdit.as_str())
    .fetch_all(state.db.pool())
    .await
    .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    let mut comments: Vec<AgentReviewCommentDto> = Vec::new();
    let mut comment_idx: HashMap<String, usize> = HashMap::new();
    let mut build_notes: Vec<AgentBuildNoteDto> = Vec::new();

    for row in rows {
        let event_type: String = row
            .try_get("event_type")
            .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
        let payload_json: String = row
            .try_get("payload_json")
            .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

        if event_type == AuditEventKind::AiSuggestion.as_str() {
            if let Ok(comment) = serde_json::from_str::<AgentReviewCommentDto>(&payload_json) {
                if comment.revision == revision {
                    let idx = comments.len();
                    comment_idx.insert(comment.suggestion_id.clone(), idx);
                    comments.push(comment);
                }
            }
        } else if event_type == AuditEventKind::AiBuildNote.as_str() {
            if let Ok(mut note) = serde_json::from_str::<AgentBuildNoteDto>(&payload_json) {
                if note.revision == revision {
                    // Enforce untrusted provenance invariant on read as well.
                    note.source = AGENT_BUILD_NOTE_SOURCE.to_owned();
                    note.tested_by_eligible = false;
                    build_notes.push(note);
                }
            }
        } else if event_type == AuditEventKind::HumanEdit.as_str() {
            if let Ok(edit) = serde_json::from_str::<HumanSuggestionDecisionAudit>(&payload_json) {
                if let Some(&idx) = comment_idx.get(&edit.suggestion_id) {
                    if let Some(target) = comments.get_mut(idx) {
                        target.status = edit.status;
                        target.decision_note = edit.note;
                    }
                }
            }
        }
    }

    let active_runs = state
        .agent_coordinator
        .runs_for_item(&item.id, Some(&revision));

    Ok(Json(AgentSuggestionsResponse {
        item_id: item.id,
        revision,
        comments,
        build_notes,
        active_runs,
    }))
}

/// `POST /api/v1/agent/suggestions/:suggestion_id/decision`
pub async fn update_agent_suggestion_decision_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(suggestion_id): AxumPath<String>,
    Json(req): Json<UpdateAgentSuggestionRequest>,
) -> Result<Json<UpdateAgentSuggestionResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let rows = sqlx::query(
        r#"
        SELECT payload_json
        FROM audit_log
        WHERE event_type = ?1
        ORDER BY id DESC
        "#,
    )
    .bind(AuditEventKind::AiSuggestion.as_str())
    .fetch_all(state.db.pool())
    .await
    .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    let mut matched: Option<AgentReviewCommentDto> = None;
    for row in rows {
        let payload_json: String = row
            .try_get("payload_json")
            .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
        if let Ok(comment) = serde_json::from_str::<AgentReviewCommentDto>(&payload_json) {
            if comment.suggestion_id == suggestion_id {
                matched = Some(comment);
                break;
            }
        }
    }

    let Some(comment) = matched else {
        return Err(HttpError::not_found(
            "suggestion_not_found",
            format!("suggestion `{suggestion_id}` not found"),
        ));
    };

    let status = req.decision.resulting_status();
    let updated_at = now_i64();
    let decision_record = HumanSuggestionDecisionAudit {
        suggestion_id: comment.suggestion_id.clone(),
        item_id: comment.item_id.clone(),
        revision: comment.revision.clone(),
        decision: req.decision,
        status,
        note: req.note,
    };
    let payload_json = serde_json::to_string(&decision_record)
        .map_err(|err| HttpError::internal("json_error", err.to_string()))?;

    let mut tx = state
        .db
        .begin_immediate()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: updated_at,
            actor: "human".to_owned(),
            event_type: AuditEventKind::HumanEdit,
            item_id: Some(comment.item_id.clone()),
            payload_json,
        },
    )
    .await
    .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    tx.commit()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    Ok(Json(UpdateAgentSuggestionResponse {
        suggestion_id: comment.suggestion_id,
        item_id: comment.item_id,
        revision: comment.revision,
        decision: req.decision,
        status,
        audit_id,
        updated_at,
    }))
}

/// `POST /api/v1/items/:item_id/agent/translate`
pub async fn translate_draft_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<TranslateDraftRequest>,
) -> Result<Json<TranslateDraftResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let leased_worktree = acquire_verified_worktree_lease(&state, &item.id, None, false).await?;
    let worktree_path = leased_worktree.as_ref().map(|(p, _)| p.as_path());
    let factory = state.agent_coordinator.transport_factory();
    let cancel = state.shutdown.child_token();

    let resp = translate_draft(factory.as_deref(), &item.id, worktree_path, &req, &cancel)
        .await
        .map_err(map_mcp_error)?;

    // Explicitly hold the worktree lease until after translation completes.
    drop(leased_worktree);

    Ok(Json(resp))
}

fn extract_bearer_token(raw_auth: &str) -> Option<&str> {
    let (scheme, rest) = raw_auth.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() || token.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    Some(token)
}

/// `POST /api/v1/mcp/rpc`
///
/// Loopback session-token-authenticated MCP JSON-RPC 2.0 endpoint scoped strictly
/// to one active Coding Agent run's `(session_id, item_id, revision, provider, worktree_path)`.
pub async fn mcp_rpc_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(frame): Json<Value>,
) -> Response {
    let auth_header = extract_single_header(&headers, header::AUTHORIZATION);
    let Some(raw_auth) = auth_header else {
        return HttpError::unauthorized(
            "mcp_token_required",
            "Authorization: Bearer <session_token> is required",
        )
        .into_response();
    };
    let Some(token) = extract_bearer_token(raw_auth) else {
        return HttpError::unauthorized(
            "invalid_mcp_token",
            "Authorization header must use Bearer scheme",
        )
        .into_response();
    };

    let binding = match state.agent_coordinator.verify_session_token(token) {
        Ok(b) => b,
        Err(err) => return map_mcp_error(err).into_response(),
    };

    match state.mcp_server.handle_rpc(frame, &binding).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

/// Builds the paired SQLite/WS MCP server and session coordinator.
pub fn build_mcp_components(
    db: Database,
    events: EventBus,
    transport_factory: Option<Arc<dyn coranto_mcp::AgentTransportFactory>>,
) -> (
    Arc<coranto_mcp::McpServer>,
    Arc<coranto_mcp::AgentSessionCoordinator>,
) {
    let sink = Arc::new(SqliteMcpEventSink::new(db, events.clone()));
    let observer = Arc::new(BusAgentRunObserver::new(events));
    let mcp_server = Arc::new(coranto_mcp::McpServer::new(sink));
    let coordinator = Arc::new(coranto_mcp::AgentSessionCoordinator::new(
        transport_factory,
        Some(observer),
    ));
    (mcp_server, coordinator)
}
