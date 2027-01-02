pub(crate) mod review;
mod submitted;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use coranto_acp::{discover_providers, DiscoveryConfig, WorktreeIsolation};
use coranto_core::{
    AgentBuildNoteDto, AgentContextAttachment, AgentProviderChoice, AgentProvidersResponse,
    AgentReviewCommentDto, AgentRunDto, AgentSuggestionDecision, AgentSuggestionStatus,
    AgentSuggestionsResponse, AuditEventKind, ProtocolKind, ProviderKind, StartAgentRunRequest,
    TranslateDraftRequest, TranslateDraftResponse, UpdateAgentSuggestionRequest,
    UpdateAgentSuggestionResponse, WorktreeStatus, AGENT_BUILD_NOTE_SOURCE,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::NewAuditLogEntry;
use coranto_mcp::{translate_draft, McpError, StartAgentSessionInput};
use coranto_worktree::{verify_leaf_worktree_path, WorktreeError, WorktreeLease};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::error::HttpError;
use crate::revision::resolve_item_revision;
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now};

pub(super) fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

pub(super) fn map_mcp_error(err: McpError) -> HttpError {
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
        McpError::ProviderNotConfigured(msg) => {
            HttpError::service_unavailable("provider_not_configured", msg)
        }
        McpError::ProviderUnavailable(msg) => {
            HttpError::service_unavailable("provider_unavailable", msg)
        }
        McpError::SandboxUnavailable(msg) => {
            HttpError::service_unavailable("sandbox_unavailable", msg)
        }
        other => HttpError::internal("mcp_error", other.to_string()),
    }
}

pub(super) fn canonical_agent_actor(provider: &str) -> Result<String, McpError> {
    ProviderKind::from_str(provider)
        .map(|kind| format!("agent:{}", kind.as_str()))
        .map_err(|_| McpError::InvalidArgument {
            field: "provider",
            reason: format!("disallowed agent provider `{provider}` for audit actor attribution"),
        })
}

mod context;
mod mcp_bridge;

use self::context::resolve_mounted_contexts;
use self::mcp_bridge::serialize_redacted_json;
pub use self::mcp_bridge::{
    build_mcp_components, mcp_rpc_handler, BusAgentRunObserver, SqliteMcpEventSink,
};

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

    let verified_path =
        verify_leaf_worktree_path(state.review.worktrees.root(), Path::new(&record.path)).map_err(
            |err| match err {
                WorktreeError::PathEscape { reason, .. } => {
                    HttpError::bad_request("worktree_path_escape", reason)
                }
                other => HttpError::conflict("worktree_not_ready", other.to_string()),
            },
        )?;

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
        .review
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

fn create_ephemeral_agent_workspace(
    wt_root: &Path,
) -> Result<(tempfile::TempDir, PathBuf), HttpError> {
    std::fs::create_dir_all(wt_root).map_err(|err| {
        HttpError::internal(
            "ephemeral_workspace_error",
            format!("failed to create worktree root: {err}"),
        )
    })?;
    let dir = tempfile::Builder::new()
        .prefix(".coranto-agent-")
        .tempdir_in(wt_root)
        .map_err(|err| {
            HttpError::internal(
                "ephemeral_workspace_error",
                format!("failed to allocate ephemeral agent workspace: {err}"),
            )
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).map_err(
            |err| {
                HttpError::internal(
                    "ephemeral_workspace_error",
                    format!("failed to secure ephemeral agent workspace: {err}"),
                )
            },
        )?;
    }
    let meta = std::fs::symlink_metadata(dir.path()).map_err(|err| {
        HttpError::internal(
            "ephemeral_workspace_error",
            format!("failed to inspect ephemeral agent workspace: {err}"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(HttpError::internal(
            "ephemeral_workspace_error",
            "ephemeral agent workspace must be a non-symlink directory",
        ));
    }
    let isolation = WorktreeIsolation::new(wt_root, dir.path()).map_err(|err| {
        HttpError::internal(
            "ephemeral_workspace_error",
            format!("failed to validate ephemeral agent workspace: {err}"),
        )
    })?;
    let canonical = isolation.worktree_path().to_path_buf();
    Ok((dir, canonical))
}

async fn agent_history(
    state: &AppState,
    item: &str,
    revision: &str,
) -> Result<Vec<AgentRunDto>, HttpError> {
    let rows = sqlx::query_scalar::<_,String>("SELECT snapshot_json FROM agent_runs WHERE item_id=? AND revision=? ORDER BY started_at DESC,rowid DESC LIMIT 100")
        .bind(item).bind(revision).fetch_all(state.db.pool()).await
        .map_err(|e| HttpError::internal("agent_history",e.to_string()))?;
    let mut runs: Vec<AgentRunDto> = rows
        .iter()
        .rev()
        .map(|row| serde_json::from_str(row))
        .collect::<Result<_, _>>()
        .map_err(|e| HttpError::internal("agent_history", e.to_string()))?;
    for live in state
        .agent
        .agent_coordinator
        .runs_for_item(item, Some(revision))
    {
        if !runs.iter().any(|r| r.run_id == live.run_id) {
            runs.push(live);
        }
    }
    runs.sort_by_key(|r| r.started_at);
    Ok(runs)
}

/// `POST /api/v1/items/:item_id/agent/runs`
pub async fn start_agent_run_handler(
    State(state): State<AppState>,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<StartAgentRunRequest>,
) -> Result<(StatusCode, Json<AgentRunDto>), HttpError> {
    if item_id.starts_with("workspace-") {
        return Err(HttpError::bad_request(
            "workspace_required",
            "Use the workspace chat route",
        ));
    }
    start_run(state, item_id, req, None).await
}

pub(crate) async fn start_run(
    state: AppState,
    item_id: String,
    req: StartAgentRunRequest,
    workspace: Option<crate::workbench::chat::LiveCheckout>,
) -> Result<(StatusCode, Json<AgentRunDto>), HttpError> {
    let live = workspace.is_some();
    crate::providers::check_enabled(&state, req.provider.as_str()).await?;
    if let Some(selection) = &req.model_selection {
        if !crate::providers::valid(selection)
            || (req.provider == AgentProviderChoice::Codex
                && !crate::agent_models::supports(&crate::agent_models::catalog().await, selection))
        {
            return Err(HttpError::bad_request(
                "invalid_model_selection",
                "Model or reasoning effort unavailable. Refresh the provider list.",
            ));
        }
    }

    if req.provider == AgentProviderChoice::Ensemble {
        return Err(HttpError::bad_request(
            "invalid_provider",
            "provider `ensemble` is not supported on single-agent runs; use POST /api/v1/items/:item_id/ensemble/run instead",
        ));
    }

    if !live {
        crate::handlers::ensure_pr_detail(&state, &item_id).await?;
    }
    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let revision =
        resolve_item_revision(&state.db, &item, req.revision.as_deref(), false, false).await?;

    let intent = if live {
        None
    } else {
        review::intent(&req.prompt)
    };
    let mut contexts = req.contexts;
    if live {
        contexts.clear();
    } else if intent.is_some() || item.status == "local_snapshot" {
        // Independent review must not inherit the previous session's findings.
        contexts.retain(|c| *c != AgentContextAttachment::WorktreeLogs);
        if !contexts.contains(&AgentContextAttachment::CurrentDiff) {
            contexts.insert(0, AgentContextAttachment::CurrentDiff);
        }
    }
    let mut history = Vec::new();
    if let Some(parent) = req.parent_run_id.as_deref().filter(|_| intent.is_none()) {
        let runs = agent_history(&state, &item.id, &revision).await?;
        let mut next = Some(parent);
        while let Some(id) = next {
            let Some(turn) = runs.iter().find(|r| {
                r.run_id == id
                    && r.provider == req.provider
                    && r.status == coranto_core::AgentRunStatus::Completed
            }) else {
                if !history.is_empty() {
                    break;
                }
                return Err(HttpError::conflict(
                    "invalid_parent_run",
                    "Follow-up requires a completed run for this item, revision and provider"
                        .to_owned(),
                ));
            };
            history.push(turn.clone());
            if history.len() == 8 {
                break;
            }
            next = turn.parent_run_id.as_deref();
        }
        history.reverse();
    }
    let leased_worktree = if live {
        None
    } else {
        acquire_verified_worktree_lease(&state, &item.id, Some(&revision), false).await?
    };

    let create = leased_worktree.is_none() && intent.is_some();
    let (worktree_path, read_only, resource_guard): (
        PathBuf,
        bool,
        Box<dyn std::any::Any + Send + Sync>,
    ) = if let Some(checkout) = workspace {
        (checkout.path, false, Box::new(()))
    } else {
        match leased_worktree {
            Some((wt_path, lease)) => (
                wt_path,
                intent == Some(review::Intent::Static),
                Box::new(lease),
            ),
            None if create => {
                let repo = state
                    .db
                    .get_repository(&item.repo_id)
                    .await
                    .map_err(|e| HttpError::internal("db_error", e.to_string()))?
                    .ok_or_else(|| {
                        HttpError::not_found("repository_not_found", "未找到仓库".to_owned())
                    })?;
                // The lease acquired after checkout uses a canonical path, even
                // when the configured root is under an OS alias such as /var.
                let planned =
                    coranto_worktree::path::ensure_worktree_root(state.review.worktrees.root())
                        .and_then(|root| {
                            coranto_worktree::build_worktree_path(&root, &repo.slug, &item.id)
                        })
                        .map_err(|e| HttpError::bad_request("worktree_path", e.to_string()))?;
                (
                    planned,
                    intent == Some(review::Intent::Static),
                    Box::new(()),
                )
            }
            None => {
                let (dir, path) = create_ephemeral_agent_workspace(state.review.worktrees.root())?;
                (path, true, Box::new(dir))
            }
        }
    };
    if let Some(factory) = state
        .agent
        .agent_coordinator
        .transport_factory()
        .filter(|_| !(live && !read_only && coranto_acp::client::developer_access_enabled()))
    {
        factory
            .preflight(
                req.provider,
                (!create && !live).then_some(worktree_path.as_path()),
            )
            .await
            .map_err(map_mcp_error)?;
    }
    let run_suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    let run_id = format!("run-{}", &run_suffix[..16]);
    let review = intent.map(|intent| {
        review::Review {
            snapshot: Default::default(),
            run_id: run_id.clone(),
            state: state.clone(),
            item: item.clone(),
            revision: revision.clone(),
            path: worktree_path.clone(),
            create,
            intent,
            contexts: contexts.clone(),
        }
        .task()
    });
    let context_contents = if live || review.is_some() {
        Vec::new()
    } else {
        resolve_mounted_contexts(
            &state,
            &item,
            &revision,
            (!read_only).then_some(worktree_path.as_path()),
            &contexts,
        )
        .await
    };

    let session_suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    let session_token = generate_random_hex_token()
        .map_err(|err| HttpError::internal("token_error", err.to_string()))?;

    // Returning to CLI defaults must not revive an explicit choice from a native session.
    let native = if let Some(parent) = history
        .last()
        .filter(|p| req.model_selection.is_some() || p.model_selection.is_none())
    {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT native_session FROM agent_runs WHERE run_id=? AND item_id=? AND revision=?",
        )
        .bind(&parent.run_id)
        .bind(&item.id)
        .bind(&revision)
        .fetch_optional(state.db.pool())
        .await
        .map_err(|e| HttpError::internal("agent_history", e.to_string()))?
        .flatten()
        .and_then(|v| serde_json::from_str::<coranto_mcp::NativeSession>(&v).ok())
        .map(|s| s.with_home(state.runtime.sandbox_config.coranto_home.clone()))
    } else {
        None
    };

    let run = state
        .agent
        .agent_coordinator
        .start_scoped(
            StartAgentSessionInput {
                model_selection: req.model_selection,
                run_id,
                session_id: format!("sess-{}", &session_suffix[..16]),
                session_token,
                item_id: item.id,
                revision,
                worktree_path: Some(worktree_path),
                read_only,
                provider: req.provider,
                contexts,
                context_contents,
                prompt: req.prompt,
                started_at: now_i64(),
                resource_guard: Some(resource_guard),
            },
            &history,
            native,
            review,
            live,
        )
        .map_err(map_mcp_error)?;

    tracing::info!(
        component = "agent",
        item_id = %run.item_id,
        run_id = %run.run_id,
        provider = %run.provider.as_str(),
        "started agent run"
    );

    Ok((StatusCode::ACCEPTED, Json(run)))
}

/// `GET /api/v1/agent/providers`
///
/// Discovers installed local ACP coding-agent CLIs concurrently using the
/// cached login-shell `PATH` and bounded non-secret probes, including the
/// configured `generic_acp` status.
pub async fn list_agent_providers_handler(
    State(state): State<AppState>,
) -> Result<Json<AgentProvidersResponse>, HttpError> {
    let cfg = DiscoveryConfig {
        drivers: crate::agent_acp::build_discovery_drivers(
            state.runtime.generic_acp_bin.as_deref(),
        ),
        runner: state.runtime.cli_runner.clone(),
        ..DiscoveryConfig::default()
    };
    let mut providers = discover_providers(&cfg).await;
    let preferences = crate::providers::load(&state.runtime.sandbox_config).await?;
    crate::providers::enrich_discovered_providers(&state, &mut providers, &preferences).await;
    Ok(Json(AgentProvidersResponse {
        providers,
        preferences: Some(preferences),
        codex_models: crate::agent_models::catalog().await,
    }))
}

/// `POST /api/v1/agent/runs/:run_id/stop`
pub async fn stop_agent_run_handler(
    State(state): State<AppState>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<AgentRunDto>, HttpError> {
    let run = state
        .agent
        .agent_coordinator
        .stop_run(&run_id)
        .await
        .map_err(map_mcp_error)?;
    tracing::info!(
        component = "agent",
        item_id = %run.item_id,
        run_id = %run.run_id,
        "stopped agent run"
    );
    Ok(Json(run))
}

/// `GET /api/v1/items/:item_id/agent/suggestions`
pub async fn list_agent_suggestions_handler(
    State(state): State<AppState>,
    AxumPath(item_id): AxumPath<String>,
    Query(query): Query<AgentSuggestionsQuery>,
) -> Result<Json<AgentSuggestionsResponse>, HttpError> {
    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let revision =
        resolve_item_revision(&state.db, &item, query.revision.as_deref(), false, false).await?;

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

    if item.protocol == ProtocolKind::GithubPr && !comments.is_empty() {
        let mut conn = state
            .db
            .pool()
            .acquire()
            .await
            .map_err(|e| HttpError::internal("db_error", e.to_string()))?;
        let mut receipts = submitted::receipts(&mut conn, &item.id, &revision)
            .await
            .map_err(|e| HttpError::internal("db_error", e.to_string()))?;
        for comment in &mut comments {
            if let Some(receipt) = receipts.remove(&comment.suggestion_id) {
                comment.status = AgentSuggestionStatus::Submitted;
                comment.submitted_url = receipt.url;
                comment.submitted_author = receipt.author;
                comment.submitted_at = receipt.created_at;
                comment.submitted_body = Some(receipt.body);
            }
        }
    }
    let active_runs = agent_history(&state, &item.id, &revision).await?;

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
    AxumPath(suggestion_id): AxumPath<String>,
    Json(req): Json<UpdateAgentSuggestionRequest>,
) -> Result<Json<UpdateAgentSuggestionResponse>, HttpError> {
    let matched = state
        .db
        .find_latest_ai_suggestion_by_id(&suggestion_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .and_then(|row| serde_json::from_str::<AgentReviewCommentDto>(&row.payload_json).ok())
        .filter(|comment| comment.suggestion_id == suggestion_id);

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
    let payload_json = serialize_redacted_json(&decision_record)
        .map_err(|err| HttpError::internal("json_error", err.to_string()))?;

    let mut tx = state
        .db
        .begin_immediate()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    if submitted::receipts(&mut tx, &comment.item_id, &comment.revision)
        .await
        .map_err(|e| HttpError::internal("db_error", e.to_string()))?
        .contains_key(&suggestion_id)
    {
        return Err(HttpError::conflict(
            "suggestion_submitted",
            "该建议已提交到 GitHub，无法退回或修改采纳状态",
        ));
    }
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
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<TranslateDraftRequest>,
) -> Result<Json<TranslateDraftResponse>, HttpError> {
    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    if let Some(resp) =
        crate::translation::try_translate_draft_via_direct_provider(&state, &item.id, &req).await?
    {
        return Ok(Json(resp));
    }

    let leased_worktree = acquire_verified_worktree_lease(&state, &item.id, None, false).await?;
    let worktree_path = leased_worktree.as_ref().map(|(p, _)| p.as_path());
    let factory = state.agent.agent_coordinator.transport_factory();
    let cancel = state.shutdown.child_token();

    let resp = translate_draft(
        factory.as_deref(),
        &item.id,
        state.review.worktrees.root(),
        worktree_path,
        &req,
        &cancel,
    )
    .await
    .map_err(map_mcp_error)?;

    // Explicitly hold the worktree lease until after translation completes.
    drop(leased_worktree);

    Ok(Json(resp))
}
