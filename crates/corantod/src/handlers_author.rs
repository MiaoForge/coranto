use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::Json;
use coranto_acp::AcpClient;
use coranto_author::{
    collect_b4_trailers, prepare_author_worktree, run_author_iteration_with_prepared, AuthorError,
    AuthorIterationInput, AuthorPermissionGuard, B4TrailersConfig, VerifyHook,
};
use coranto_build::validate_recipe_steps;
use coranto_core::{
    strip_patch_subject_prefix, AuditEventKind, AuthorFeedbackSelectionDto, AuthorIterationRequest,
    AuthorIterationResultDto, B4TrailersUpdateRequest, B4TrailersUpdateResponse, ItemRole,
    ProtocolKind, TrailerProvenance, WorktreeStatus,
};
use coranto_db::inbox::get_inbox_item_summary_tx;
use coranto_db::store::{append_audit_log_tx, get_draft_tx, upsert_draft_tx};
use coranto_db::{DbError, DraftKind, DraftRecord, MailMessageRecord, NewAuditLogEntry};
use coranto_guardrail::redact_json_secrets;
use serde_json::json;

use crate::build_orchestrator::parse_steps_json;
use crate::checklist::build_author_checklist;
use crate::error::HttpError;
use crate::handlers::{inbox_row_to_item_record, require_mutation_auth};
use crate::server::AppState;
use crate::session::unix_secs_now;

/// Injectable factory supplying an ACP client for author iteration runs.
///
/// The default daemon implementation uses [`crate::agent_acp::SandboxedAuthorAgentFactory`],
/// which fails closed when OS sandbox isolation or a configured local provider
/// executable is unavailable. Offline tests may inject a mock factory bound to
/// the item's [`AuthorPermissionGuard`] and detached worktree.
pub trait AuthorAgentFactory: Send + Sync {
    fn open_client(
        &self,
        worktree_path: &Path,
        guard: AuthorPermissionGuard,
    ) -> Result<AcpClient, AuthorError>;

    /// Async variant used by live sandboxed provider factories that probe the
    /// OS sandbox and spawn an ACP subprocess without blocking the runtime.
    fn open_client_async<'a>(
        &'a self,
        worktree_path: &'a Path,
        guard: AuthorPermissionGuard,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> coranto_acp::BoxFuture<'a, Result<AcpClient, AuthorError>> {
        let wt = worktree_path.to_path_buf();
        Box::pin(async move { self.open_client(&wt, guard) })
    }
}

/// Fail-closed default factory used when no sandboxed author provider is configured.
#[derive(Debug, Default)]
pub struct UnavailableAuthorAgentFactory;

impl AuthorAgentFactory for UnavailableAuthorAgentFactory {
    fn open_client(
        &self,
        _worktree_path: &Path,
        _guard: AuthorPermissionGuard,
    ) -> Result<AcpClient, AuthorError> {
        Err(AuthorError::InvalidConfig(
            "no sandboxed coding agent provider is configured for author iteration".to_owned(),
        ))
    }
}

pub fn default_author_agent_factory() -> Arc<dyn AuthorAgentFactory> {
    Arc::new(UnavailableAuthorAgentFactory)
}

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn map_db_err(err: DbError) -> HttpError {
    HttpError::internal("db_error", err.to_string())
}

fn map_author_err(err: AuthorError) -> HttpError {
    match err {
        AuthorError::InvalidConfig(msg) => {
            HttpError::service_unavailable("author_agent_unavailable", msg)
        }
        AuthorError::InvalidWorktree { reason, .. } => {
            HttpError::bad_request("invalid_worktree", reason)
        }
        AuthorError::SandboxUnavailable { reason } => {
            HttpError::service_unavailable("sandbox_unavailable", reason)
        }
        AuthorError::DirtyWorktree { path } => HttpError::conflict(
            "dirty_worktree",
            format!(
                "worktree `{}` has uncommitted or untracked changes; commit or clean before running this operation",
                path.display()
            ),
        ),
        AuthorError::GateBlocked { reasons } => HttpError::forbidden(
            "author_gate_blocked",
            format!(
                "author guardrail blocked forbidden action(s): {}",
                reasons.join("; ")
            ),
        ),
        AuthorError::ForbiddenTrailerDetected {
            trailer,
            context,
            line,
        } => HttpError::forbidden(
            "forbidden_trailer_detected",
            format!("blocked agent-written trailer `{trailer}` in {context}: {line}"),
        ),
        AuthorError::B4TrailersFailed { exit_code, detail } => HttpError::internal(
            "b4_trailers_failed",
            format!("b4 trailers -u failed (exit_code={exit_code:?}): {detail}"),
        ),
        AuthorError::Worktree(
            w @ (coranto_worktree::WorktreeError::WorktreeBusy { .. }
            | coranto_worktree::WorktreeError::WorktreeRemoving { .. }),
        ) => HttpError::conflict("worktree_busy", w.to_string()),
        AuthorError::Worktree(w) => HttpError::conflict("worktree_error", w.to_string()),
        AuthorError::Cancelled => HttpError::conflict("cancelled", "author operation cancelled"),
        AuthorError::Acp(e) => HttpError::internal("acp_error", e.to_string()),
        AuthorError::Cli(e) => HttpError::internal("cli_error", e.to_string()),
        AuthorError::GitFailed(e) => HttpError::internal("git_error", e),
        AuthorError::Io(e) => HttpError::internal("io_error", e.to_string()),
    }
}

fn derive_mail_series_patch_count(messages: &[MailMessageRecord], revision: &str) -> u32 {
    let target_ver = revision
        .strip_prefix('v')
        .or_else(|| revision.strip_prefix('V'))
        .and_then(|d| d.parse::<i64>().ok());

    let mut max_total: Option<i64> = None;
    let mut patch_indices = std::collections::HashSet::new();
    for msg in messages {
        if let Some(tv) = target_ver {
            if msg.series_version.is_some() && msg.series_version != Some(tv) {
                continue;
            }
        }
        if let Some(total) = msg.patch_total.filter(|t| *t >= 1) {
            max_total = Some(max_total.map_or(total, |cur| cur.max(total)));
        }
        if let Some(idx) = msg.patch_index.filter(|i| *i >= 1) {
            patch_indices.insert(idx);
        }
    }
    let count = max_total
        .or_else(|| i64::try_from(patch_indices.len()).ok().filter(|n| *n >= 1))
        .unwrap_or(1);
    u32::try_from(count).unwrap_or(1).max(1)
}

async fn audit_author_block(state: &AppState, item_id: &str, err: &AuthorError) {
    let (reason_kind, detail) = match err {
        AuthorError::GateBlocked { reasons } => ("gate_blocked", json!({ "reasons": reasons })),
        AuthorError::ForbiddenTrailerDetected {
            trailer,
            context,
            line,
        } => (
            "forbidden_trailer_detected",
            json!({ "trailer": trailer, "context": context, "line": line }),
        ),
        _ => return,
    };

    let mut payload = json!({
        "kind": reason_kind,
        "item_id": item_id,
        "outcome": "blocked",
        "detail": detail,
    });
    redact_json_secrets(&mut payload);
    if let Ok(mut tx) = state.db.begin_immediate().await {
        let _ = append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: now_i64(),
                actor: "daemon_guardrail".to_owned(),
                event_type: AuditEventKind::AuthorIterationRun,
                item_id: Some(item_id.to_owned()),
                payload_json: payload.to_string(),
            },
        )
        .await;
        let _ = tx.commit().await;
    }
}

fn merge_changelog_into_body(existing_body: &str, next_revision: &str, changelog: &str) -> String {
    let trimmed_existing = existing_body.trim_end();
    if trimmed_existing.is_empty() {
        return changelog.to_owned();
    }
    format!("{trimmed_existing}\n\n--- Author iteration ({next_revision}) ---\n{changelog}")
}

fn recipe_to_verify_hook(name: &str, steps_json: &str) -> Result<VerifyHook, HttpError> {
    let steps = parse_steps_json(steps_json)
        .map_err(|err| HttpError::internal("invalid_recipe_steps", err.to_string()))?;
    validate_recipe_steps(&steps)
        .map_err(|err| HttpError::bad_request("invalid_recipe_steps", err.to_string()))?;
    Ok(VerifyHook::Recipe {
        label: name.to_owned(),
        steps,
    })
}

async fn resolve_author_verify_hook(
    state: &AppState,
    repo_id: &str,
    requested_recipe_id: Option<&str>,
) -> Result<VerifyHook, HttpError> {
    if let Some(raw_id) = requested_recipe_id {
        if raw_id.contains('\0') {
            return Err(HttpError::bad_request(
                "invalid_recipe_id",
                "recipe_id must not contain NUL bytes",
            ));
        }
        let recipe_id = raw_id.trim();
        if recipe_id.is_empty() {
            return Err(HttpError::bad_request(
                "invalid_recipe_id",
                "recipe_id must not be empty",
            ));
        }
        let recipe = state
            .db
            .get_build_recipe(recipe_id)
            .await
            .map_err(map_db_err)?
            .ok_or_else(|| {
                HttpError::not_found(
                    "recipe_not_found",
                    format!("build recipe `{recipe_id}` not found"),
                )
            })?;
        if recipe.repo_id != repo_id {
            return Err(HttpError::bad_request(
                "recipe_repo_mismatch",
                format!(
                    "recipe `{}` does not belong to repository `{repo_id}`",
                    recipe.id
                ),
            ));
        }
        if !recipe.enabled {
            return Err(HttpError::conflict(
                "recipe_disabled",
                format!("build recipe `{}` is disabled", recipe.name),
            ));
        }
        return recipe_to_verify_hook(&recipe.name, &recipe.steps_json);
    }

    if !matches!(state.author_verify_hook, VerifyHook::None) {
        return Ok(state.author_verify_hook.clone());
    }

    let recipes = state
        .db
        .list_build_recipes_for_repo(repo_id)
        .await
        .map_err(map_db_err)?;
    if let Some(default_recipe) = recipes.into_iter().find(|r| r.enabled) {
        return recipe_to_verify_hook(&default_recipe.name, &default_recipe.steps_json);
    }

    Ok(VerifyHook::None)
}

/// `POST /api/v1/items/:item_id/author/iterate`
///
/// Runs the local author iteration loop strictly inside the item's prepared
/// detached worktree (holding a `WorktreeLease`), enforces Gate 1 & Gate 2
/// guardrails, executes the daemon-configured local verification hook, computes
/// the version bump (`vN -> v(N+1)` or `Commit #N -> #(N+1)`), and merges the
/// generated changelog non-destructively into SQLite `drafts` + `audit_log`
/// without ever pushing or sending.
pub async fn author_iterate_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<AuthorIterationRequest>,
) -> Result<Json<AuthorIterationResultDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let mut tx = state.db.begin().await.map_err(map_db_err)?;
    let item = get_inbox_item_summary_tx(&mut tx, &item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    tx.commit()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    if item.role != ItemRole::Authored && !req.explicit_confirm {
        return Err(HttpError::forbidden(
            "authored_role_required",
            "item is not marked as authored; set explicit_confirm=true to run author iteration",
        ));
    }

    let wt = state
        .db
        .get_worktree_by_item(&item.id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::conflict(
                "worktree_not_prepared",
                format!(
                    "prepare an isolated worktree for item `{}` before iterating",
                    item.id
                ),
            )
        })?;

    if wt.status != WorktreeStatus::Ready {
        return Err(HttpError::conflict(
            "worktree_not_ready",
            format!("worktree `{}` is not ready (status={})", wt.id, wt.status),
        ));
    }

    let item_record = inbox_row_to_item_record(&item);
    let checklist = build_author_checklist(&state.db, &item_record)
        .await
        .map_err(map_db_err)?;
    let entry_map: HashMap<&str, _> = checklist
        .entries
        .iter()
        .map(|e| (e.id.as_str(), e))
        .collect();

    let mut selected_feedback = Vec::with_capacity(req.selected_feedback_ids.len());
    for id in &req.selected_feedback_ids {
        let Some(entry) = entry_map.get(id.as_str()) else {
            return Err(HttpError::bad_request(
                "unknown_feedback_id",
                format!(
                    "checklist feedback id `{id}` does not exist on item `{}`",
                    item.id
                ),
            ));
        };
        selected_feedback.push(AuthorFeedbackSelectionDto {
            id: entry.id.clone(),
            kind: entry.kind,
            title: entry.title.clone(),
            author: entry.author.clone(),
            body: if entry.body.is_empty() {
                None
            } else {
                Some(entry.body.clone())
            },
            file_path: entry.file_path.clone(),
            start_line: entry.start_line,
            end_line: entry.end_line,
        });
    }

    let has_extra = req
        .extra_instruction
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if selected_feedback.is_empty() && !has_extra {
        return Err(HttpError::bad_request(
            "empty_feedback_selection",
            "select at least one checklist item or provide an extra_instruction",
        ));
    }

    let current_commit_index = match item.protocol {
        ProtocolKind::GithubPr => {
            let commits = state
                .db
                .list_pr_commits(&item.id)
                .await
                .map_err(map_db_err)?;
            u32::try_from(commits.len()).ok().filter(|n| *n >= 1)
        }
        ProtocolKind::MailingList => None,
    };

    let mail_patch_count = match item.protocol {
        ProtocolKind::MailingList => {
            let msgs = state
                .db
                .list_mail_messages(&item.id)
                .await
                .map_err(map_db_err)?;
            derive_mail_series_patch_count(&msgs, &item.latest_revision)
        }
        ProtocolKind::GithubPr => 1,
    };

    let verify_hook =
        resolve_author_verify_hook(&state, &item.repo_id, req.recipe_id.as_deref()).await?;

    let wt_path = PathBuf::from(&wt.path);
    let wt_root = state.worktrees.root().to_path_buf();
    let cancel = state.shutdown.child_token();

    // Validate containment, acquire exclusive guard, verify `.git` integrity,
    // and check cleanliness BEFORE spawning any external author ACP client.
    let prepared = prepare_author_worktree(
        &wt.id,
        &wt_root,
        &wt_path,
        &state.git_bin,
        state.cli_timeout,
        state.worktrees.leases(),
        &state.cli_runner,
        cancel.clone(),
    )
    .await
    .map_err(map_author_err)?;

    let canon_wt_path = prepared.worktree_path().to_path_buf();
    let guard = AuthorPermissionGuard::new(&canon_wt_path).map_err(map_author_err)?;
    let mut client = state
        .author_agent_factory
        .open_client_async(&canon_wt_path, guard.clone(), &cancel)
        .await
        .map_err(map_author_err)?;

    let sandbox = state.sandbox_config.clone();

    let input = AuthorIterationInput {
        item_id: item.id.clone(),
        protocol: item.protocol,
        current_revision: item.latest_revision.clone(),
        current_commit_index,
        worktree_id: wt.id.clone(),
        worktree_root: wt_root,
        worktree_path: canon_wt_path,
        selected_feedback,
        extra_instruction: req.extra_instruction,
        git_bin: state.git_bin.clone(),
        verify_hook,
        sandbox,
        cli_timeout: state.cli_timeout,
    };

    let output = match run_author_iteration_with_prepared(
        prepared,
        &input,
        &mut client,
        &guard,
        &state.cli_runner,
        cancel,
    )
    .await
    {
        Ok(out) => out,
        Err(err) => {
            audit_author_block(&state, &item.id, &err).await;
            return Err(map_author_err(err));
        }
    };

    let now = now_i64();
    let draft_id = format!("draft-author-{}", item.id);
    let default_subject = match item.protocol {
        ProtocolKind::MailingList => {
            let stripped = strip_patch_subject_prefix(&item.title);
            let base_title = if stripped.is_empty() {
                item.title.trim()
            } else {
                stripped.as_str()
            };
            if mail_patch_count > 1 {
                Some(format!(
                    "[PATCH {} 0/{}] {}",
                    output.version_bump.next_revision, mail_patch_count, base_title
                ))
            } else {
                Some(format!(
                    "[PATCH {}] {}",
                    output.version_bump.next_revision, base_title
                ))
            }
        }
        ProtocolKind::GithubPr => Some(format!(
            "{} ({})",
            item.title, output.version_bump.next_revision
        )),
    };

    let mut ai_payload = json!({
        "kind": "author_iteration_ai_suggestion",
        "item_id": item.id,
        "protocol": item.protocol,
        "version_bump": output.version_bump,
        "modified_files": output.modified_files,
        "verification": output.verification,
        "agent_summary": output.agent_summary,
        "changelog_text": output.changelog_text,
        "never_pushed_or_sent": true,
    });
    redact_json_secrets(&mut ai_payload);
    let mut run_payload = json!({
        "kind": "author_iteration_draft_prefill",
        "draft_id": draft_id,
        "item_id": item.id,
        "target_revision": output.version_bump.next_revision,
        "addressed_feedback_count": output.addressed_feedback_count,
        "outcome": "succeeded",
        "never_pushed_or_sent": true,
    });
    redact_json_secrets(&mut run_payload);

    // Non-destructive draft merge inside a single SQLite transaction.
    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let existing = get_draft_tx(&mut tx, &draft_id)
        .await
        .map_err(map_db_err)?
        .filter(|d| d.draft_kind == DraftKind::AuthorIteration);
    let draft = match existing {
        Some(prev) => DraftRecord {
            id: prev.id,
            item_id: prev.item_id,
            protocol: prev.protocol,
            draft_kind: DraftKind::AuthorIteration,
            target_revision: Some(output.version_bump.next_revision.clone()),
            target_message_id: prev.target_message_id,
            reply_to_addr: prev.reply_to_addr,
            subject: prev
                .subject
                .filter(|s| !s.trim().is_empty())
                .or(default_subject),
            to_json: prev.to_json,
            cc_json: prev.cc_json,
            review_decision: prev.review_decision,
            body_text: merge_changelog_into_body(
                &prev.body_text,
                &output.version_bump.next_revision,
                &output.changelog_text,
            ),
            inline_comments_json: prev.inline_comments_json,
            trim_context: prev.trim_context,
            trailers_json: prev.trailers_json,
            updated_at: now,
        },
        None => DraftRecord {
            id: draft_id.clone(),
            item_id: item.id.clone(),
            protocol: item.protocol,
            draft_kind: DraftKind::AuthorIteration,
            target_revision: Some(output.version_bump.next_revision.clone()),
            target_message_id: None,
            reply_to_addr: None,
            subject: default_subject,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: output.changelog_text.clone(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: now,
        },
    };
    upsert_draft_tx(&mut tx, &draft).await.map_err(map_db_err)?;
    let ai_suggestion_audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "author_agent".to_owned(),
            event_type: AuditEventKind::AiSuggestion,
            item_id: Some(item.id.clone()),
            payload_json: ai_payload.to_string(),
        },
    )
    .await
    .map_err(map_db_err)?;
    let run_audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "daemon".to_owned(),
            event_type: AuditEventKind::AuthorIterationRun,
            item_id: Some(item.id.clone()),
            payload_json: run_payload.to_string(),
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    tracing::info!(
        component = "author",
        item_id = %output.item_id,
        next_revision = %output.version_bump.next_revision,
        addressed_feedback_count = output.addressed_feedback_count,
        "author iteration completed"
    );

    Ok(Json(AuthorIterationResultDto {
        item_id: output.item_id,
        protocol: output.protocol,
        version_bump: output.version_bump,
        changelog_text: output.changelog_text,
        draft_id,
        human_edit_audit_id: run_audit_id,
        ai_suggestion_audit_id,
        worktree_path: output.worktree_path.display().to_string(),
        modified_files: output.modified_files,
        verification: output.verification,
        agent_summary: output.agent_summary,
        addressed_feedback_count: output.addressed_feedback_count,
        rejected_actions: output.rejected_actions,
        trailers: Vec::new(),
        never_pushed_or_sent: true,
    }))
}

/// `POST /api/v1/items/:item_id/author/trailers/update`
///
/// Runs the Rust-configured `b4 trailers -u` inside the item's isolated detached
/// worktree with credentials and git config overrides stripped, preserving strict
/// `CommunityCollectedViaB4` provenance distinct from `LocalDaemonVerified`.
pub async fn b4_trailers_update_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<B4TrailersUpdateRequest>,
) -> Result<Json<B4TrailersUpdateResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    if item.protocol != ProtocolKind::MailingList {
        return Err(HttpError::bad_request(
            "protocol_not_supported",
            "`b4 trailers -u` is only supported for mailing list patch series",
        ));
    }

    if item.role != ItemRole::Authored && !req.explicit_confirm {
        return Err(HttpError::forbidden(
            "authored_role_required",
            "item is not marked as authored; set explicit_confirm=true to run `b4 trailers -u`",
        ));
    }

    let wt = state
        .db
        .get_worktree_by_item(&item.id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::conflict(
                "worktree_not_prepared",
                format!(
                    "prepare an isolated worktree for item `{}` before collecting trailers",
                    item.id
                ),
            )
        })?;

    if wt.status != WorktreeStatus::Ready {
        return Err(HttpError::conflict(
            "worktree_not_ready",
            format!("worktree `{}` is not ready (status={})", wt.id, wt.status),
        ));
    }

    let messages = state
        .db
        .list_mail_messages(&item.id)
        .await
        .map_err(map_db_err)?;
    let series_commit_count = derive_mail_series_patch_count(&messages, &item.latest_revision);

    let cfg = B4TrailersConfig::new(
        state.b4_bin.clone(),
        state.git_bin.clone(),
        state.cli_timeout,
    );
    let wt_path = PathBuf::from(&wt.path);
    let collection = collect_b4_trailers(
        &cfg,
        &state.cli_runner,
        state.worktrees.leases(),
        &wt.id,
        state.worktrees.root(),
        &wt_path,
        req.since_commit.as_deref(),
        Some(series_commit_count),
        state.shutdown.child_token(),
    )
    .await
    .map_err(map_author_err)?;

    let community_count = u32::try_from(
        collection
            .trailers
            .iter()
            .filter(|t| t.provenance == TrailerProvenance::CommunityCollectedViaB4)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let local_verified_count = u32::try_from(
        collection
            .trailers
            .iter()
            .filter(|t| t.provenance == TrailerProvenance::LocalDaemonVerified)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let human_manual_count = u32::try_from(
        collection
            .trailers
            .iter()
            .filter(|t| t.provenance == TrailerProvenance::HumanManual)
            .count(),
    )
    .unwrap_or(u32::MAX);

    let now = now_i64();
    let mut audit_payload = json!({
        "kind": "b4_trailers_update",
        "item_id": item.id,
        "worktree_path": collection.worktree_path.display().to_string(),
        "since_commit": req.since_commit,
        "series_commit_count": series_commit_count,
        "trailers": collection.trailers,
        "community_count": community_count,
        "local_verified_count": local_verified_count,
        "human_manual_count": human_manual_count,
    });
    redact_json_secrets(&mut audit_payload);

    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "b4_trailers".to_owned(),
            event_type: AuditEventKind::B4TrailersCollected,
            item_id: Some(item.id.clone()),
            payload_json: audit_payload.to_string(),
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    Ok(Json(B4TrailersUpdateResponse {
        item_id: item.id,
        worktree_path: collection.worktree_path.display().to_string(),
        trailers: collection.trailers,
        community_count,
        local_verified_count,
        human_manual_count,
        raw_output_summary: collection.raw_output_summary,
        audit_id,
        updated_at: now,
    }))
}
