use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::Json;
use coranto_core::{
    strip_patch_subject_prefix, AuditEventKind, CoverLetterDraftDto, MailTrailer, ProtocolKind,
    SaveCoverLetterRequest, SaveCoverLetterResponse, SeriesChangelogEntryDto,
    SeriesCheckpatchRequest, SeriesCheckpatchResponse, SeriesMaintainersRequest,
    SeriesMaintainersResponse, SeriesPreflightRequest, SeriesPreflightResponse, SeriesPrepResponse,
    SeriesReorderRequest, SeriesReorderResponse, WorktreeStatus,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{DbError, DraftKind, DraftRecord, ItemRecord, NewAuditLogEntry, WorktreeRecord};
use coranto_series::{
    format_patches_to_dir, list_series_commits, probe_tools, reorder_series_commits,
    run_checkpatch, run_get_maintainer, run_series_preflight, validate_cover_letter_draft,
    verify_worktree_dir, SeriesConfig, SeriesError, SeriesPreflightInput,
};
use coranto_worktree::verify_leaf_worktree_path;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::server::AppState;
use crate::session::unix_secs_now;

const COVER_LETTER_DRAFT_PREFIX: &str = "cover-letter:";

#[derive(Debug, Default, Serialize, Deserialize)]
struct CoverLetterMeta {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    changelog: Vec<SeriesChangelogEntryDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_ref: Option<String>,
}

fn default_version() -> u32 {
    1
}

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn cover_letter_draft_id(item_id: &str) -> String {
    format!("{COVER_LETTER_DRAFT_PREFIX}{item_id}")
}

pub(crate) fn series_config(state: &AppState) -> SeriesConfig {
    SeriesConfig {
        git_bin: state.git_bin.clone(),
        b4_bin: state.b4_bin.clone(),
        timeout: state.cli_timeout,
        wt_root: Some(state.worktrees.root().to_path_buf()),
        sandbox: state.sandbox_config.clone(),
        ..SeriesConfig::default()
    }
}

fn map_db_err(err: DbError) -> HttpError {
    HttpError::internal("db_error", err.to_string())
}

fn map_series_err(err: SeriesError) -> HttpError {
    match err {
        SeriesError::InvalidConfig(msg) => HttpError::bad_request("invalid_series_config", msg),
        SeriesError::InvalidCoverLetter(msg) => HttpError::bad_request("invalid_cover_letter", msg),
        SeriesError::PathEscape { reason, .. } => {
            HttpError::bad_request("series_path_escape", reason)
        }
        SeriesError::InvalidGitRef { git_ref, reason } => HttpError::bad_request(
            "invalid_git_ref",
            format!("invalid ref `{git_ref}`: {reason}"),
        ),
        SeriesError::DirtyWorktree => HttpError::conflict(
            "dirty_worktree",
            "worktree has uncommitted changes; clean or stash before reordering",
        ),
        SeriesError::InvalidReorder(msg) => HttpError::bad_request("invalid_reorder", msg),
        SeriesError::ReorderConflict(msg) => HttpError::conflict("reorder_conflict", msg),
        SeriesError::ReorderRollbackFailed {
            cause,
            rollback_error,
        } => HttpError::internal(
            "reorder_rollback_failed",
            format!("reorder failed ({cause}) and rollback also failed: {rollback_error}"),
        ),
        SeriesError::HeaderInjection {
            source_name,
            reason,
        } => HttpError::bad_request(
            "header_injection",
            format!("header injection rejected in `{source_name}`: {reason}"),
        ),
        SeriesError::ToolFailed { tool, message } => {
            HttpError::internal("series_tool_failed", format!("{tool}: {message}"))
        }
        SeriesError::GitFailed(msg) => HttpError::internal("git_command_failed", msg),
        SeriesError::Approval(err) => HttpError::internal("approval_error", err.to_string()),
        SeriesError::Cli(err) => HttpError::internal("cli_error", err.to_string()),
        SeriesError::Sandbox(err) => {
            HttpError::service_unavailable("sandbox_unavailable", err.to_string())
        }
        SeriesError::Io(err) => HttpError::internal("io_error", err.to_string()),
    }
}

fn parse_optional_json<T: Default + DeserializeOwned>(body: &[u8]) -> Result<T, HttpError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body)
        .map_err(|err| HttpError::bad_request("invalid_json", format!("invalid JSON body: {err}")))
}

async fn require_mailing_list_item(
    state: &AppState,
    item_id: &str,
) -> Result<ItemRecord, HttpError> {
    let item = state
        .db
        .get_item(item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    if item.protocol != ProtocolKind::MailingList {
        return Err(HttpError::bad_request(
            "protocol_mismatch",
            format!(
                "series preparation requires a mailing_list item, got `{}`",
                item.protocol
            ),
        ));
    }
    Ok(item)
}

async fn load_cover_letter_draft(
    state: &AppState,
    item: &ItemRecord,
) -> Result<CoverLetterDraftDto, HttpError> {
    let draft_id = cover_letter_draft_id(&item.id);
    let Some(row) = state
        .db
        .get_draft(&draft_id)
        .await
        .map_err(map_db_err)?
        .filter(|d| d.draft_kind == DraftKind::CoverLetter)
    else {
        let stripped = strip_patch_subject_prefix(&item.title);
        let base_subject = if stripped.is_empty() {
            item.title.clone()
        } else {
            stripped
        };
        return Ok(CoverLetterDraftDto {
            subject: base_subject,
            version: 1,
            ..CoverLetterDraftDto::default()
        });
    };
    let meta: CoverLetterMeta = serde_json::from_str(&row.inline_comments_json).unwrap_or_default();
    let to: Vec<String> = serde_json::from_str(&row.to_json).unwrap_or_default();
    let cc: Vec<String> = serde_json::from_str(&row.cc_json).unwrap_or_default();
    let trailers: Vec<MailTrailer> = serde_json::from_str(&row.trailers_json).unwrap_or_default();

    Ok(CoverLetterDraftDto {
        subject: row.subject.unwrap_or_else(|| {
            let stripped = strip_patch_subject_prefix(&item.title);
            if stripped.is_empty() {
                item.title.clone()
            } else {
                stripped
            }
        }),
        version: meta.version.max(1),
        body_72col: row.body_text,
        changelog: meta.changelog,
        to,
        cc,
        trailers,
        base_ref: meta.base_ref,
        updated_at: Some(row.updated_at),
    })
}

async fn resolve_verified_worktree(
    state: &AppState,
    item_id: &str,
) -> Result<(WorktreeRecord, PathBuf), HttpError> {
    let wt = state
        .db
        .get_worktree_by_item(item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "worktree_not_prepared",
                format!("no prepared worktree found for item `{item_id}`"),
            )
        })?;
    if wt.status != WorktreeStatus::Ready {
        return Err(HttpError::conflict(
            "worktree_not_ready",
            format!("worktree `{}` is not ready (status={})", wt.id, wt.status),
        ));
    }

    let wt_path = PathBuf::from(&wt.path);
    verify_leaf_worktree_path(state.worktrees.root(), &wt_path)
        .map_err(|err| HttpError::bad_request("worktree_path_escape", err.to_string()))?;
    let canon =
        verify_worktree_dir(&wt_path, Some(state.worktrees.root())).map_err(map_series_err)?;
    Ok((wt, canon))
}

fn select_base_ref(
    requested: Option<&str>,
    draft: &CoverLetterDraftDto,
    wt: &WorktreeRecord,
) -> String {
    requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            draft
                .base_ref
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(wt.base_commit.as_str())
        .to_owned()
}

/// `GET /api/v1/items/:item_id/series/prep`
pub async fn get_series_prep_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> Result<Json<SeriesPrepResponse>, HttpError> {
    require_session(&state, &headers)?;
    let item = require_mailing_list_item(&state, &item_id).await?;
    let cover_letter = load_cover_letter_draft(&state, &item).await?;
    let cfg = series_config(&state);

    let wt_opt = state
        .db
        .get_worktree_by_item(&item.id)
        .await
        .map_err(map_db_err)?;

    let Some(wt) = wt_opt else {
        let tools = probe_tools(&state.cli_runner, &cfg, None).await;
        return Ok(Json(SeriesPrepResponse {
            item_id: item.id,
            worktree_available: false,
            worktree_path: None,
            worktree_reason: Some("worktree not prepared for this item".to_owned()),
            base_commit: None,
            commits: Vec::new(),
            cover_letter,
            tools,
        }));
    };

    if wt.status != WorktreeStatus::Ready {
        let tools = probe_tools(&state.cli_runner, &cfg, None).await;
        return Ok(Json(SeriesPrepResponse {
            item_id: item.id,
            worktree_available: false,
            worktree_path: None,
            worktree_reason: Some(format!("worktree is not ready (status={})", wt.status)),
            base_commit: Some(wt.base_commit),
            commits: Vec::new(),
            cover_letter,
            tools,
        }));
    }

    let wt_path = PathBuf::from(&wt.path);
    let canon = match verify_leaf_worktree_path(state.worktrees.root(), &wt_path)
        .ok()
        .and_then(|_| verify_worktree_dir(&wt_path, Some(state.worktrees.root())).ok())
    {
        Some(path) => path,
        None => {
            let tools = probe_tools(&state.cli_runner, &cfg, None).await;
            return Ok(Json(SeriesPrepResponse {
                item_id: item.id,
                worktree_available: false,
                worktree_path: None,
                worktree_reason: Some("worktree directory is missing or outside root".to_owned()),
                base_commit: Some(wt.base_commit),
                commits: Vec::new(),
                cover_letter,
                tools,
            }));
        }
    };

    let _lease = state
        .worktrees
        .leases()
        .acquire(&wt.id, &canon)
        .map_err(|err| HttpError::conflict("worktree_busy", err.to_string()))?;

    let base_ref = select_base_ref(None, &cover_letter, &wt);
    let commits = list_series_commits(&state.cli_runner, &cfg, &canon, &base_ref)
        .await
        .map_err(map_series_err)?;
    let tools = probe_tools(&state.cli_runner, &cfg, Some(&canon)).await;

    Ok(Json(SeriesPrepResponse {
        item_id: item.id,
        worktree_available: true,
        worktree_path: Some(canon.display().to_string()),
        worktree_reason: None,
        base_commit: Some(wt.base_commit),
        commits,
        cover_letter,
        tools,
    }))
}

/// `PUT /api/v1/items/:item_id/series/cover-letter`
pub async fn save_cover_letter_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<SaveCoverLetterRequest>,
) -> Result<Json<SaveCoverLetterResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item = require_mailing_list_item(&state, &item_id).await?;
    let now = now_i64();

    let draft_dto = CoverLetterDraftDto {
        subject: req.subject,
        version: req.version,
        body_72col: req.body_72col,
        changelog: req.changelog,
        to: req.to,
        cc: req.cc,
        trailers: req.trailers,
        base_ref: req.base_ref,
        updated_at: Some(now),
    };
    let line_warnings = validate_cover_letter_draft(&draft_dto).map_err(map_series_err)?;

    let meta = CoverLetterMeta {
        version: draft_dto.version,
        changelog: draft_dto.changelog.clone(),
        base_ref: draft_dto.base_ref.clone(),
    };
    let draft_id = cover_letter_draft_id(&item.id);
    let record = DraftRecord {
        id: draft_id.clone(),
        item_id: item.id.clone(),
        protocol: ProtocolKind::MailingList,
        draft_kind: DraftKind::CoverLetter,
        target_revision: Some(format!("v{}", draft_dto.version)),
        target_message_id: None,
        reply_to_addr: None,
        subject: Some(draft_dto.subject.clone()),
        to_json: serde_json::to_string(&draft_dto.to)
            .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?,
        cc_json: serde_json::to_string(&draft_dto.cc)
            .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?,
        review_decision: None,
        body_text: draft_dto.body_72col.clone(),
        inline_comments_json: serde_json::to_string(&meta)
            .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?,
        trim_context: false,
        trailers_json: serde_json::to_string(&draft_dto.trailers)
            .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?,
        updated_at: now,
    };
    let audit_payload = serde_json::to_string(&serde_json::json!({
        "action": "cover_letter_saved",
        "draft_id": draft_id,
        "version": draft_dto.version,
        "subject": draft_dto.subject,
        "to_count": draft_dto.to.len(),
        "cc_count": draft_dto.cc.len(),
        "changelog_entries": draft_dto.changelog.len(),
        "line_warnings": line_warnings.len(),
    }))
    .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?;

    let audit_id = state
        .db
        .save_draft_with_audit(&record, "human", &audit_payload)
        .await
        .map_err(map_db_err)?;

    Ok(Json(SaveCoverLetterResponse {
        draft_id,
        audit_id,
        cover_letter: draft_dto,
        line_warnings,
    }))
}

/// `POST /api/v1/items/:item_id/series/reorder`
pub async fn reorder_series_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<SeriesReorderRequest>,
) -> Result<Json<SeriesReorderResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item = require_mailing_list_item(&state, &item_id).await?;
    let cover_letter = load_cover_letter_draft(&state, &item).await?;
    let (wt, canon) = resolve_verified_worktree(&state, &item.id).await?;

    // Hold an exclusive worktree guard across the entire reorder so neither
    // deletion nor concurrent PTY/build/reorder operations can race.
    let _guard = state
        .worktrees
        .try_begin_exclusive(&wt.id, &canon)
        .map_err(|err| HttpError::conflict("worktree_busy", err.to_string()))?;

    // Re-verify the worktree DB row after acquiring the exclusive guard so a
    // concurrent deletion or path change cannot race past the initial lookup.
    let rechecked = state
        .db
        .get_worktree_by_item(&item.id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "worktree_not_prepared",
                format!("worktree for item `{}` was removed", item.id),
            )
        })?;
    if rechecked.status != WorktreeStatus::Ready {
        return Err(HttpError::conflict(
            "worktree_not_ready",
            format!(
                "worktree `{}` is not ready (status={})",
                rechecked.id, rechecked.status
            ),
        ));
    }
    if rechecked.id != wt.id || rechecked.path != wt.path {
        return Err(HttpError::conflict(
            "worktree_changed",
            "worktree metadata changed concurrently; retry reorder",
        ));
    }

    let cfg = series_config(&state);
    let base_ref = select_base_ref(req.base_commit.as_deref(), &cover_letter, &rechecked);
    let outcome = reorder_series_commits(
        &state.cli_runner,
        &cfg,
        &canon,
        &base_ref,
        &req.ordered_oids,
    )
    .await
    .map_err(map_series_err)?;

    let new_oids: Vec<&str> = outcome.commits.iter().map(|c| c.oid.as_str()).collect();
    let audit_payload = serde_json::to_string(&serde_json::json!({
        "action": "series_reorder",
        "method": outcome.method,
        "b4_prep_detected": outcome.b4_prep_detected,
        "previous_oids": outcome.previous_oids,
        "new_oids": new_oids,
        "base_ref": base_ref,
    }))
    .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?;

    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now_i64(),
            actor: "human".to_owned(),
            event_type: AuditEventKind::HumanDraftEdit,
            item_id: Some(item.id),
            payload_json: audit_payload,
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    Ok(Json(SeriesReorderResponse {
        commits: outcome.commits,
        method: outcome.method,
        b4_prep_detected: outcome.b4_prep_detected,
        audit_id,
    }))
}

/// `POST /api/v1/items/:item_id/series/maintainers`
pub async fn run_series_maintainers_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<SeriesMaintainersResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let req: SeriesMaintainersRequest = parse_optional_json(&body)?;
    let item = require_mailing_list_item(&state, &item_id).await?;
    let cover_letter = load_cover_letter_draft(&state, &item).await?;
    let (wt, canon) = resolve_verified_worktree(&state, &item.id).await?;

    let _lease = state
        .worktrees
        .leases()
        .acquire(&wt.id, &canon)
        .map_err(|err| HttpError::conflict("worktree_busy", err.to_string()))?;

    let cfg = series_config(&state);
    let base_ref = select_base_ref(req.base_commit.as_deref(), &cover_letter, &wt);
    let (_temp_dir, patch_files) = format_patches_to_dir(
        &state.cli_runner,
        &cfg,
        &canon,
        &base_ref,
        cover_letter.version,
    )
    .await
    .map_err(map_series_err)?;
    let result = run_get_maintainer(&state.cli_runner, &cfg, &canon, &patch_files)
        .await
        .map_err(map_series_err)?;

    Ok(Json(result))
}

/// `POST /api/v1/items/:item_id/series/checkpatch`
pub async fn run_series_checkpatch_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<SeriesCheckpatchResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let req: SeriesCheckpatchRequest = parse_optional_json(&body)?;
    let item = require_mailing_list_item(&state, &item_id).await?;
    let cover_letter = load_cover_letter_draft(&state, &item).await?;
    let (wt, canon) = resolve_verified_worktree(&state, &item.id).await?;

    let _lease = state
        .worktrees
        .leases()
        .acquire(&wt.id, &canon)
        .map_err(|err| HttpError::conflict("worktree_busy", err.to_string()))?;

    let cfg = series_config(&state);
    let base_ref = select_base_ref(req.base_commit.as_deref(), &cover_letter, &wt);
    let (_temp_dir, patch_files) = format_patches_to_dir(
        &state.cli_runner,
        &cfg,
        &canon,
        &base_ref,
        cover_letter.version,
    )
    .await
    .map_err(map_series_err)?;
    let result = run_checkpatch(&state.cli_runner, &cfg, &canon, &patch_files)
        .await
        .map_err(map_series_err)?;

    Ok(Json(result))
}

/// `POST /api/v1/items/:item_id/series/preflight`
pub async fn run_series_preflight_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<SeriesPreflightResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let req: SeriesPreflightRequest = parse_optional_json(&body)?;
    let item = require_mailing_list_item(&state, &item_id).await?;
    let cover_letter = load_cover_letter_draft(&state, &item).await?;
    let (wt, canon) = resolve_verified_worktree(&state, &item.id).await?;

    let _lease = state
        .worktrees
        .leases()
        .acquire(&wt.id, &canon)
        .map_err(|err| HttpError::conflict("worktree_busy", err.to_string()))?;

    let cfg = series_config(&state);
    let base_ref = select_base_ref(req.base_commit.as_deref(), &cover_letter, &wt);
    let result = run_series_preflight(
        &state.cli_runner,
        &cfg,
        &state.db,
        SeriesPreflightInput {
            item_id: &item.id,
            canonical_worktree: &canon,
            base_ref: &base_ref,
            cover_letter: &cover_letter,
            options: req.options.unwrap_or_default(),
            include_maintainers: req.include_maintainers.unwrap_or(true),
            include_checkpatch: req.include_checkpatch.unwrap_or(true),
            actor: "human",
            now_unix_secs: now_i64(),
        },
    )
    .await
    .map_err(map_series_err)?;

    Ok(Json(result))
}
