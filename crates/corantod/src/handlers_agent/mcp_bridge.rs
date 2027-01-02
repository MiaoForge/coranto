use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use coranto_core::{
    AgentBuildNoteDto, AgentReviewCommentDto, AgentRunDto, AuditEventKind, WsServerEvent,
    AGENT_BUILD_NOTE_SOURCE,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{Database, NewAuditLogEntry};
use coranto_guardrail::redact_json_secrets;
use coranto_mcp::{AgentRunObserver, McpEnsembleFinding, McpError, McpEventSink};
use serde::Serialize;
use serde_json::Value;

use crate::broadcast::EventBus;
use crate::ensemble_acp::EnsembleMcpRegistry;
use crate::error::HttpError;
use crate::security::extract_single_header;
use crate::server::AppState;

use super::{canonical_agent_actor, map_mcp_error, now_i64};

/// SQLite + WebSocket sink invoked by [`coranto_mcp::McpServer`] for every
/// validated `emit_review_comment`, `report_build_result`, and
/// `emit_ensemble_finding` call.
pub struct SqliteMcpEventSink {
    db: Database,
    events: EventBus,
    ensemble_mcp: Arc<EnsembleMcpRegistry>,
}

impl SqliteMcpEventSink {
    pub fn new(db: Database, events: EventBus, ensemble_mcp: Arc<EnsembleMcpRegistry>) -> Self {
        Self {
            db,
            events,
            ensemble_mcp,
        }
    }
}

pub(super) fn serialize_redacted_json<T: Serialize>(
    value: &T,
) -> Result<String, serde_json::Error> {
    let mut json = serde_json::to_value(value)?;
    redact_json_secrets(&mut json);
    serde_json::to_string(&json)
}

impl McpEventSink for SqliteMcpEventSink {
    fn on_review_comment<'a>(
        &'a self,
        comment: &'a AgentReviewCommentDto,
    ) -> Pin<Box<dyn Future<Output = Result<(), McpError>> + Send + 'a>> {
        Box::pin(async move {
            let actor = canonical_agent_actor(&comment.provider)?;
            let payload_json = serialize_redacted_json(comment)?;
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

            let payload_json = serialize_redacted_json(&persisted)?;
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

    fn on_ensemble_finding<'a>(
        &'a self,
        finding: &'a McpEnsembleFinding,
    ) -> Pin<Box<dyn Future<Output = Result<(), McpError>> + Send + 'a>> {
        Box::pin(async move {
            let _actor = canonical_agent_actor(&finding.provider)?;
            self.ensemble_mcp.record_finding(finding)
        })
    }
}

/// WebSocket broadcaster wired into [`coranto_mcp::AgentSessionCoordinator`].
pub struct BusAgentRunObserver {
    home: Option<PathBuf>,
    db: Database,
    events: EventBus,
}

impl BusAgentRunObserver {
    pub fn new(db: Database, events: EventBus, home: Option<PathBuf>) -> Self {
        Self { db, events, home }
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

    fn on_completed<'a>(
        &'a self,
        run: &'a AgentRunDto,
        native: Option<&'a coranto_mcp::NativeSession>,
    ) -> coranto_acp::BoxFuture<'a, ()> {
        Box::pin(async move {
            let mut snapshot = run.clone();
            snapshot.worktree_path = None;
            let archived = crate::usage::archive(
                self.home.as_deref(),
                native,
                run.started_at,
                snapshot.token_usage.as_deref().unwrap_or_default(),
            )
            .await;
            let native = archived.as_ref().map(|(s, _)| s).or(native);
            let payload = serialize_redacted_json(&snapshot).and_then(|mut json| {
                if let Some((_, samples)) = &archived {
                    if !samples.is_empty() {
                        let mut value: Value = serde_json::from_str(&json)?;
                        value["token_usage"] = Value::Array(samples.clone());
                        json = serde_json::to_string(&value)?;
                    }
                }
                let cursor = native.map(serde_json::to_string).transpose()?;
                Ok((json, cursor))
            });
            match payload {
                Ok((json, cursor)) => {
                    let result = sqlx::query(
                        "INSERT INTO agent_runs(run_id,item_id,revision,started_at,snapshot_json,native_session)
                         VALUES(?,?,?,?,?,?)"
                    ).bind(&run.run_id).bind(&run.item_id).bind(&run.revision)
                        .bind(run.started_at).bind(json).bind(cursor)
                        .execute(self.db.pool()).await;
                    if let Err(error) = result {
                        tracing::warn!(%error, "Failed to save agent history");
                    } else if let (Some(home), Some((stored, _))) = (&self.home, &archived) {
                        stored.remove_staging(home);
                    }
                }
                Err(error) => tracing::warn!(%error, "Failed to serialize agent history"),
            }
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
        })
    }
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

    let binding = match state.agent.agent_coordinator.verify_session_token(token) {
        Ok(b) => b,
        Err(_) => match state.agent.ensemble_mcp.verify_session_token(token) {
            Ok(b) => b,
            Err(err) => return map_mcp_error(err).into_response(),
        },
    };

    let verification = state.agent.agent_coordinator.verification(token);
    match state
        .agent
        .mcp_server
        .handle_rpc_with_verification(frame, &binding, verification.as_deref())
        .await
    {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

/// Builds the paired SQLite/WS MCP server and session coordinator.
pub fn build_mcp_components(
    home: Option<PathBuf>,
    db: Database,
    events: EventBus,
    transport_factory: Option<Arc<dyn coranto_mcp::AgentTransportFactory>>,
    ensemble_mcp: Arc<EnsembleMcpRegistry>,
) -> (
    Arc<coranto_mcp::McpServer>,
    Arc<coranto_mcp::AgentSessionCoordinator>,
) {
    let sink = Arc::new(SqliteMcpEventSink::new(
        db.clone(),
        events.clone(),
        ensemble_mcp,
    ));
    let observer = Arc::new(BusAgentRunObserver::new(db, events, home));
    let mcp_server = Arc::new(coranto_mcp::McpServer::new(sink));
    let coordinator = Arc::new(coranto_mcp::AgentSessionCoordinator::new(
        transport_factory,
        Some(observer),
    ));
    (mcp_server, coordinator)
}
