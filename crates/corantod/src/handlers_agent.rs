pub(crate) mod review;
mod submitted;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use coranto_acp::{discover_providers, DiscoveryConfig, WorktreeIsolation};
use coranto_core::{
    AgentBuildNoteDto, AgentContextAttachment, AgentProviderChoice, AgentProvidersResponse,
    AgentReviewCommentDto, AgentRunDto, AgentSuggestionDecision, AgentSuggestionStatus,
    AgentSuggestionsResponse, AuditEventKind, ProtocolKind, ProviderKind, StartAgentRunRequest,
    TranslateDraftRequest, TranslateDraftResponse, UpdateAgentSuggestionRequest,
    UpdateAgentSuggestionResponse, WorktreeStatus, WsServerEvent, AGENT_BUILD_NOTE_SOURCE,
};
use coranto_db::build::{list_verification_run_steps, list_verification_runs_for_item};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{Database, ItemRecord, MailMessageRecord, NewAuditLogEntry};
use coranto_guardrail::redact_json_secrets;
use coranto_mcp::{
    translate_draft, truncate_utf8_bounded, AgentRunObserver, McpEnsembleFinding, McpError,
    McpEventSink, MountedContextSection, StartAgentSessionInput, MAX_MOUNTED_CONTEXT_BYTES,
};
use coranto_worktree::{verify_leaf_worktree_path, WorktreeError, WorktreeLease};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::broadcast::EventBus;
use crate::ensemble_acp::EnsembleMcpRegistry;
use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::revision::{extract_mail_series_versions, resolve_item_revision, resolve_mail_version};
use crate::security::extract_single_header;
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now};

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

fn canonical_agent_actor(provider: &str) -> Result<String, McpError> {
    ProviderKind::from_str(provider)
        .map(|kind| format!("agent:{}", kind.as_str()))
        .map_err(|_| McpError::InvalidArgument {
            field: "provider",
            reason: format!("disallowed agent provider `{provider}` for audit actor attribution"),
        })
}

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

fn serialize_redacted_json<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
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

#[derive(Debug, Default, Deserialize)]
struct MailMetaReplyFlag {
    #[serde(default)]
    is_reply: bool,
}

async fn resolve_mounted_contexts(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
    worktree_path: Option<&Path>,
    requested: &[AgentContextAttachment],
) -> Vec<MountedContextSection> {
    let effective: Vec<AgentContextAttachment> = if requested.is_empty() {
        vec![AgentContextAttachment::CurrentDiff]
    } else {
        requested.to_vec()
    };

    let mut sections = Vec::with_capacity(effective.len());
    for attachment in effective {
        let section = match attachment {
            AgentContextAttachment::CurrentDiff => {
                resolve_current_diff_context(state, item, revision).await
            }
            AgentContextAttachment::WorktreeLogs => {
                resolve_worktree_logs_context(state, item, revision).await
            }
            AgentContextAttachment::InterVersionDiff => {
                resolve_inter_version_diff_context(state, item, revision).await
            }
            AgentContextAttachment::RepoSymbolIndex => match worktree_path {
                Some(wt_path) => {
                    let wt = wt_path.to_path_buf();
                    tokio::task::spawn_blocking(move || resolve_repo_symbol_index_context(&wt))
                        .await
                        .unwrap_or_else(|err| MountedContextSection {
                            attachment: AgentContextAttachment::RepoSymbolIndex,
                            content: None,
                            note: Some(format!("symbol index scan task failed: {err}")),
                            truncated: false,
                            total_bytes: 0,
                        })
                }
                None => MountedContextSection {
                    attachment: AgentContextAttachment::RepoSymbolIndex,
                    content: None,
                    note: Some(
                        "no prepared isolated worktree is available for repository symbol indexing"
                            .to_owned(),
                    ),
                    truncated: false,
                    total_bytes: 0,
                },
            },
        };
        sections.push(section);
    }
    sections
}

fn bounded_section(
    attachment: AgentContextAttachment,
    raw: String,
    empty_note: &str,
) -> MountedContextSection {
    if raw.trim().is_empty() {
        return MountedContextSection {
            attachment,
            content: None,
            note: Some(empty_note.to_owned()),
            truncated: false,
            total_bytes: 0,
        };
    }
    let total_bytes = raw.len();
    let (bounded, truncated) = truncate_utf8_bounded(&raw, MAX_MOUNTED_CONTEXT_BYTES);
    MountedContextSection {
        attachment,
        content: Some(bounded),
        note: None,
        truncated,
        total_bytes,
    }
}

async fn resolve_current_diff_context(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
) -> MountedContextSection {
    match item.protocol {
        ProtocolKind::GithubPr => match state.db.get_pr_diff(&item.id, revision).await {
            Ok(Some(diff)) => bounded_section(
                AgentContextAttachment::CurrentDiff,
                diff.raw_diff,
                "stored PR diff is empty for this revision",
            ),
            Ok(None) => MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: None,
                note: Some(format!("no stored PR diff found for revision `{revision}`")),
                truncated: false,
                total_bytes: 0,
            },
            Err(err) => MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: None,
                note: Some(format!("failed to read stored PR diff: {err}")),
                truncated: false,
                total_bytes: 0,
            },
        },
        ProtocolKind::MailingList => match state.db.list_mail_messages(&item.id).await {
            Ok(messages) => {
                let target_ver = resolve_mail_version(
                    &item.id,
                    &messages,
                    &item.latest_revision,
                    Some(revision),
                    true,
                )
                .ok()
                .and_then(|(_, v)| v);
                let mut patches: Vec<&MailMessageRecord> = messages
                    .iter()
                    .filter(|m| {
                        let meta: MailMetaReplyFlag =
                            serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
                        !meta.is_reply && m.series_version == target_ver
                    })
                    .collect();
                patches.sort_by(|a, b| {
                    a.patch_index
                        .unwrap_or(i64::MAX)
                        .cmp(&b.patch_index.unwrap_or(i64::MAX))
                        .then_with(|| a.sent_at.cmp(&b.sent_at))
                        .then_with(|| a.message_id.cmp(&b.message_id))
                });
                let mut combined = String::new();
                for patch in patches {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(&patch.body_text);
                }
                bounded_section(
                    AgentContextAttachment::CurrentDiff,
                    combined,
                    "no stored patch diff found for this mailing-list revision",
                )
            }
            Err(err) => MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: None,
                note: Some(format!("failed to read mailing-list messages: {err}")),
                truncated: false,
                total_bytes: 0,
            },
        },
    }
}

async fn resolve_worktree_logs_context(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
) -> MountedContextSection {
    let runs = match list_verification_runs_for_item(state.db.pool(), &item.id).await {
        Ok(runs) => runs,
        Err(err) => {
            return MountedContextSection {
                attachment: AgentContextAttachment::WorktreeLogs,
                content: None,
                note: Some(format!("failed to load build logs: {err}")),
                truncated: false,
                total_bytes: 0,
            };
        }
    };

    let Some(run) = runs
        .iter()
        .find(|r| r.revision == revision)
        .or_else(|| runs.first())
    else {
        return MountedContextSection {
            attachment: AgentContextAttachment::WorktreeLogs,
            content: None,
            note: Some("no build/verification runs recorded for this item".to_owned()),
            truncated: false,
            total_bytes: 0,
        };
    };

    let mut out = format!(
        "Build run {} (recipe={}, revision={}, status={})\n",
        run.id, run.recipe_name, run.revision, run.status
    );
    if !run.summary_text.trim().is_empty() {
        out.push_str(&format!("Summary: {}\n", run.summary_text.trim()));
    }
    if let Ok(steps) = list_verification_run_steps(state.db.pool(), &run.id).await {
        for step in steps {
            out.push_str(&format!(
                "\n--- Step {} ({}) [status={}, exit_code={:?}] ---\n",
                step.name, step.program, step.status, step.exit_code
            ));
            if !step.stdout_log.trim().is_empty() {
                out.push_str("stdout:\n");
                out.push_str(step.stdout_log.trim_end());
                out.push('\n');
            }
            if !step.stderr_log.trim().is_empty() {
                out.push_str("stderr:\n");
                out.push_str(step.stderr_log.trim_end());
                out.push('\n');
            }
        }
    }

    bounded_section(
        AgentContextAttachment::WorktreeLogs,
        out,
        "build run recorded no output logs",
    )
}

async fn resolve_inter_version_diff_context(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
) -> MountedContextSection {
    match item.protocol {
        ProtocolKind::GithubPr => {
            let metas = match state.db.list_pr_diff_metas(&item.id).await {
                Ok(m) => m,
                Err(err) => {
                    return MountedContextSection {
                        attachment: AgentContextAttachment::InterVersionDiff,
                        content: None,
                        note: Some(format!("failed to list PR revisions: {err}")),
                        truncated: false,
                        total_bytes: 0,
                    };
                }
            };
            let prev = metas
                .iter()
                .rev()
                .find(|m| !m.head_sha.trim().is_empty() && m.head_sha != revision);
            let Some(prev_meta) = prev else {
                return MountedContextSection {
                    attachment: AgentContextAttachment::InterVersionDiff,
                    content: None,
                    note: Some(
                        "no previous PR revision stored for inter-version comparison".to_owned(),
                    ),
                    truncated: false,
                    total_bytes: 0,
                };
            };
            let prev_diff = state
                .db
                .get_pr_diff(&item.id, &prev_meta.head_sha)
                .await
                .ok()
                .flatten();
            let curr_diff = state
                .db
                .get_pr_diff(&item.id, revision)
                .await
                .ok()
                .flatten();
            let prev_files = prev_diff
                .as_ref()
                .map(|d| extract_diff_file_headers(&d.raw_diff))
                .unwrap_or_default();
            let curr_files = curr_diff
                .as_ref()
                .map(|d| extract_diff_file_headers(&d.raw_diff))
                .unwrap_or_default();
            let text = format!(
                "Comparing previous revision `{}` ({} bytes) -> current revision `{}` ({} bytes)\n\
                 Previous files: {}\n\
                 Current files: {}\n",
                prev_meta.head_sha,
                prev_diff.as_ref().map_or(0, |d| d.raw_diff.len()),
                revision,
                curr_diff.as_ref().map_or(0, |d| d.raw_diff.len()),
                if prev_files.is_empty() {
                    "(none)".to_owned()
                } else {
                    prev_files.join(", ")
                },
                if curr_files.is_empty() {
                    "(none)".to_owned()
                } else {
                    curr_files.join(", ")
                },
            );
            bounded_section(
                AgentContextAttachment::InterVersionDiff,
                text,
                "no inter-version comparison data available",
            )
        }
        ProtocolKind::MailingList => {
            let messages = match state.db.list_mail_messages(&item.id).await {
                Ok(m) => m,
                Err(err) => {
                    return MountedContextSection {
                        attachment: AgentContextAttachment::InterVersionDiff,
                        content: None,
                        note: Some(format!("failed to list mailing-list messages: {err}")),
                        truncated: false,
                        total_bytes: 0,
                    };
                }
            };
            let versions = extract_mail_series_versions(&messages);
            let cur_ver = revision
                .strip_prefix('v')
                .and_then(|d| d.parse::<i64>().ok());
            let prev_ver = cur_ver.and_then(|cv| versions.range(..cv).next_back().copied());
            let (Some(prev_v), Some(curr_v)) = (prev_ver, cur_ver) else {
                return MountedContextSection {
                    attachment: AgentContextAttachment::InterVersionDiff,
                    content: None,
                    note: Some(
                        "no earlier series version stored for inter-version comparison".to_owned(),
                    ),
                    truncated: false,
                    total_bytes: 0,
                };
            };
            let format_version = |ver: i64| -> String {
                let mut lines: Vec<String> = messages
                    .iter()
                    .filter(|m| {
                        let meta: MailMetaReplyFlag =
                            serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
                        !meta.is_reply && m.series_version == Some(ver)
                    })
                    .map(|m| {
                        let files = extract_diff_file_headers(&m.body_text);
                        if files.is_empty() {
                            format!("- {}", m.subject)
                        } else {
                            format!("- {} [files: {}]", m.subject, files.join(", "))
                        }
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push("- (no patches)".to_owned());
                }
                lines.join("\n")
            };
            let text = format!(
                "Inter-version summary: v{prev_v} -> v{curr_v}\n\n\
                 Previous (v{prev_v}):\n{}\n\n\
                 Current (v{curr_v}):\n{}\n",
                format_version(prev_v),
                format_version(curr_v),
            );
            bounded_section(
                AgentContextAttachment::InterVersionDiff,
                text,
                "no inter-version comparison data available",
            )
        }
    }
}

fn extract_diff_file_headers(diff_text: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in diff_text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(b_path) = rest.split_whitespace().nth(1) {
                let cleaned = b_path.strip_prefix("b/").unwrap_or(b_path);
                if !cleaned.is_empty() && !files.iter().any(|f: &String| f == cleaned) {
                    files.push(cleaned.to_owned());
                }
            }
        }
    }
    files
}

fn resolve_repo_symbol_index_context(worktree_path: &Path) -> MountedContextSection {
    const MAX_FILES: usize = 200;
    const MAX_SYMBOLS_PER_FILE: usize = 20;
    const MAX_FILE_READ_BYTES: u64 = 128 * 1024;

    let mut stack = vec![worktree_path.to_path_buf()];
    let mut file_count = 0usize;
    let mut lines = Vec::new();

    while let Some(dir) = stack.pop() {
        if file_count >= MAX_FILES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .collect();
        children.sort();
        for path in children {
            if file_count >= MAX_FILES {
                break;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if meta.is_dir() {
                if matches!(
                    name,
                    ".git" | "target" | "node_modules" | ".coranto" | "dist"
                ) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            file_count += 1;
            let rel = path
                .strip_prefix(worktree_path)
                .unwrap_or(&path)
                .display()
                .to_string();
            let mut symbols = Vec::new();
            if meta.len() <= MAX_FILE_READ_BYTES {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    for line in text.lines() {
                        let trimmed = line.trim_start();
                        if is_symbol_declaration_line(trimmed) {
                            let short = trimmed.chars().take(100).collect::<String>();
                            symbols.push(short);
                            if symbols.len() >= MAX_SYMBOLS_PER_FILE {
                                break;
                            }
                        }
                    }
                }
            }
            if symbols.is_empty() {
                lines.push(rel);
            } else {
                lines.push(format!("{rel}: {}", symbols.join(" | ")));
            }
        }
    }

    bounded_section(
        AgentContextAttachment::RepoSymbolIndex,
        lines.join("\n"),
        "worktree contains no indexable files",
    )
}

fn is_symbol_declaration_line(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "pub fn ",
        "pub async fn ",
        "fn ",
        "async fn ",
        "pub struct ",
        "struct ",
        "pub enum ",
        "enum ",
        "pub trait ",
        "trait ",
        "impl ",
        "export function ",
        "export class ",
        "export interface ",
        "export type ",
        "function ",
        "class ",
        "def ",
    ];
    PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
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
    for live in state.agent_coordinator.runs_for_item(item, Some(revision)) {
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
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<StartAgentRunRequest>,
) -> Result<(StatusCode, Json<AgentRunDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;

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
                let planned = coranto_worktree::path::ensure_worktree_root(state.worktrees.root())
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
                let (dir, path) = create_ephemeral_agent_workspace(state.worktrees.root())?;
                (path, true, Box::new(dir))
            }
        }
    };
    if let Some(factory) = state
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
        .map(|s| s.with_home(state.sandbox_config.coranto_home.clone()))
    } else {
        None
    };

    let run = state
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
    headers: HeaderMap,
) -> Result<Json<AgentProvidersResponse>, HttpError> {
    require_session(&state, &headers)?;
    let cfg = DiscoveryConfig {
        drivers: crate::agent_acp::build_discovery_drivers(state.generic_acp_bin.as_deref()),
        runner: state.cli_runner.clone(),
        ..DiscoveryConfig::default()
    };
    let providers = discover_providers(&cfg).await;
    Ok(Json(AgentProvidersResponse {
        providers,
        preferences: Some(crate::providers::load(&state.sandbox_config).await?),
        codex_models: crate::agent_models::catalog().await,
    }))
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
    headers: HeaderMap,
    AxumPath(suggestion_id): AxumPath<String>,
    Json(req): Json<UpdateAgentSuggestionRequest>,
) -> Result<Json<UpdateAgentSuggestionResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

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

    if let Some(resp) =
        crate::translation::try_translate_draft_via_direct_provider(&state, &item.id, &req).await?
    {
        return Ok(Json(resp));
    }

    let leased_worktree = acquire_verified_worktree_lease(&state, &item.id, None, false).await?;
    let worktree_path = leased_worktree.as_ref().map(|(p, _)| p.as_path());
    let factory = state.agent_coordinator.transport_factory();
    let cancel = state.shutdown.child_token();

    let resp = translate_draft(
        factory.as_deref(),
        &item.id,
        state.worktrees.root(),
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
        Err(_) => match state.ensemble_mcp.verify_session_token(token) {
            Ok(b) => b,
            Err(err) => return map_mcp_error(err).into_response(),
        },
    };

    let verification = state.agent_coordinator.verification(token);
    match state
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
