use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_core::{
    PrepareWorktreeRequest, ProtocolKind, WorktreeDiskSummaryDto, WorktreeDto,
    WorktreeListResponse, WorktreeStatus,
};
use coranto_db::worktree::{delete_worktree_tx, get_worktree_tx, upsert_worktree_tx};
use coranto_db::{DbError, MailMessageRecord, WorktreeRecord};
use coranto_worktree::{
    normalize_lease_path, verify_leaf_worktree_path, MailPatchSource, PatchEmail,
    PrepareMailWorktreeRequest, PreparePrWorktreeRequest, RemoveWorktreeRequest, WorktreeError,
};
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::revision::resolve_mail_version;
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now};

#[derive(Debug, Default, Deserialize)]
struct StoredMailPatchFlags {
    #[serde(default)]
    is_reply: bool,
    #[serde(default)]
    is_cover_letter: bool,
    #[serde(default)]
    has_diff_hunk: bool,
}

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn map_db_err(err: DbError) -> HttpError {
    if err.is_unique_violation() {
        return HttpError::conflict("conflict", err.to_string());
    }
    if err.is_foreign_key_violation() {
        return HttpError::bad_request("foreign_key_violation", err.to_string());
    }
    HttpError::internal("db_error", err.to_string())
}

fn map_worktree_err(err: WorktreeError) -> HttpError {
    match err {
        WorktreeError::InvalidConfig(msg) => HttpError::bad_request("invalid_worktree_config", msg),
        WorktreeError::InvalidGitRef { git_ref, reason } => HttpError::bad_request(
            "invalid_git_ref",
            format!("invalid ref `{git_ref}`: {reason}"),
        ),
        WorktreeError::InvalidRepository { path } => HttpError::bad_request(
            "invalid_repository",
            format!(
                "local repository `{}` is missing or invalid",
                path.display()
            ),
        ),
        WorktreeError::MissingCommit { commit, .. } => HttpError::not_found(
            "commit_not_found",
            format!("commit `{commit}` not found in local repository"),
        ),
        WorktreeError::PathEscape { reason, .. } => {
            HttpError::bad_request("worktree_path_escape", reason)
        }
        WorktreeError::Pinned => HttpError::conflict("pinned", "工作树已固定，无法替换"),
        WorktreeError::WorktreeBusy {
            worktree_id,
            active_leases,
            ..
        } => HttpError::conflict(
            "worktree_busy",
            format!("worktree `{worktree_id}` has {active_leases} active lease(s)"),
        ),
        WorktreeError::WorktreeRemoving { worktree_id } => HttpError::conflict(
            "worktree_removing",
            format!("worktree `{worktree_id}` is already being removed"),
        ),
        WorktreeError::NoPatchesToApply { revision } => HttpError::bad_request(
            "no_patches_to_apply",
            format!("no patch messages available for revision `{revision}`"),
        ),
        WorktreeError::PatchApplyFailed { stderr, .. } => {
            HttpError::conflict("patch_apply_failed", stderr)
        }
        WorktreeError::Cancelled => {
            HttpError::conflict("worktree_cancelled", "worktree operation was cancelled")
        }
        WorktreeError::Timeout => {
            HttpError::service_unavailable("worktree_timeout", "worktree operation timed out")
        }
        WorktreeError::GitCommandFailed(msg) => HttpError::internal("git_command_failed", msg),
        WorktreeError::Io(err) => HttpError::internal("io_error", err.to_string()),
    }
}

fn record_to_dto(state: &AppState, row: WorktreeRecord) -> WorktreeDto {
    let active_leases = state
        .worktrees
        .leases()
        .lease_count(&row.id, Path::new(&row.path));
    WorktreeDto {
        id: row.id,
        item_id: row.item_id,
        repo_id: row.repo_id,
        path: row.path,
        base_commit: row.base_commit,
        applied_revision: row.applied_revision,
        status: row.status,
        disk_bytes: u64::try_from(row.disk_bytes).unwrap_or(0),
        active_leases: u32::try_from(active_leases).unwrap_or(u32::MAX),
        last_used_at: row.last_used_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn parse_optional_prepare_request(body: &[u8]) -> Result<PrepareWorktreeRequest, HttpError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(PrepareWorktreeRequest::default());
    }
    serde_json::from_slice(body).map_err(|err| {
        HttpError::bad_request(
            "invalid_json",
            format!("invalid PrepareWorktreeRequest JSON: {err}"),
        )
    })
}

fn body_contains_unified_diff(body: &str) -> bool {
    body.contains("\ndiff --git ")
        || body.starts_with("diff --git ")
        || (body.contains("\n--- ") && body.contains("\n+++ ") && body.contains("\n@@ "))
}

fn is_applicable_patch_message(msg: &MailMessageRecord) -> bool {
    let meta: StoredMailPatchFlags =
        serde_json::from_str(&msg.raw_headers_json).unwrap_or_default();
    let is_patch = meta.has_diff_hunk || body_contains_unified_diff(&msg.body_text);
    !meta.is_reply && !meta.is_cover_letter && msg.patch_index != Some(0) && is_patch
}

fn select_mail_patch_messages(
    item_id: &str,
    messages: &[MailMessageRecord],
    latest_revision: &str,
    requested_revision: Option<&str>,
) -> Result<(String, Vec<PatchEmail>), HttpError> {
    let (revision, target_ver) =
        resolve_mail_version(item_id, messages, latest_revision, requested_revision, true)?;

    let mut patch_msgs: Vec<&MailMessageRecord> = messages
        .iter()
        .filter(|m| m.series_version == target_ver && is_applicable_patch_message(m))
        .collect();

    patch_msgs.sort_by(|a, b| {
        a.patch_index
            .unwrap_or(i64::MAX)
            .cmp(&b.patch_index.unwrap_or(i64::MAX))
            .then_with(|| a.sent_at.cmp(&b.sent_at))
            .then_with(|| a.message_id.cmp(&b.message_id))
    });

    if patch_msgs.is_empty() {
        return Err(HttpError::bad_request(
            "no_patches_to_apply",
            format!("no patch messages found for revision `{revision}`"),
        ));
    }

    // Collect non-reply cover-letter totals for the same revision so a series
    // whose cover letter declared `0/N` is validated even if a patch lacks `patch_total`.
    let revision_totals: BTreeSet<i64> = messages
        .iter()
        .filter(|m| {
            let meta: StoredMailPatchFlags =
                serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
            m.series_version == target_ver && !meta.is_reply
        })
        .filter_map(|m| m.patch_total)
        .collect();

    validate_numbered_patch_series(&revision, &patch_msgs, &revision_totals)?;

    let patches = patch_msgs
        .into_iter()
        .map(|m| PatchEmail {
            from_name: m.from_name.clone(),
            from_addr: m.from_addr.clone(),
            subject: m.subject.clone(),
            message_id: m.message_id.clone(),
            sent_at: m.sent_at,
            body_text: m.body_text.clone(),
        })
        .collect();
    Ok((revision, patches))
}

fn validate_numbered_patch_series(
    revision: &str,
    patch_msgs: &[&MailMessageRecord],
    revision_totals: &BTreeSet<i64>,
) -> Result<(), HttpError> {
    if !revision_totals.is_empty() {
        if revision_totals.len() > 1 {
            return Err(HttpError::conflict(
                "incomplete_patch_series",
                format!(
                    "revision `{revision}` has conflicting patch_total values: {revision_totals:?}"
                ),
            ));
        }
        let expected_total = *revision_totals.iter().next().unwrap_or(&0);
        if expected_total < 1 {
            return Err(HttpError::conflict(
                "incomplete_patch_series",
                format!("revision `{revision}` has invalid patch_total `{expected_total}`"),
            ));
        }

        let mut seen = BTreeSet::new();
        for msg in patch_msgs {
            if let Some(total) = msg.patch_total {
                if total != expected_total {
                    return Err(HttpError::conflict(
                        "incomplete_patch_series",
                        format!(
                            "revision `{revision}` has conflicting patch_total `{total}` (expected `{expected_total}`)"
                        ),
                    ));
                }
            } else if expected_total > 1 {
                return Err(HttpError::conflict(
                    "incomplete_patch_series",
                    format!(
                        "revision `{revision}` mixes numbered and unnumbered patches (expected {expected_total})"
                    ),
                ));
            }
            let Some(idx) = msg.patch_index else {
                if expected_total == 1 && patch_msgs.len() == 1 {
                    return Ok(());
                }
                return Err(HttpError::conflict(
                    "incomplete_patch_series",
                    format!(
                        "revision `{revision}` has a patch missing patch_index in a {expected_total}-patch series"
                    ),
                ));
            };
            if idx < 1 || idx > expected_total {
                return Err(HttpError::conflict(
                    "incomplete_patch_series",
                    format!(
                        "revision `{revision}` has out-of-range patch index {idx}/{expected_total}"
                    ),
                ));
            }
            if !seen.insert(idx) {
                return Err(HttpError::conflict(
                    "incomplete_patch_series",
                    format!(
                        "revision `{revision}` has duplicate patch index {idx}/{expected_total}"
                    ),
                ));
            }
        }

        let missing: Vec<String> = (1..=expected_total)
            .filter(|idx| !seen.contains(idx))
            .map(|idx| format!("{idx}/{expected_total}"))
            .collect();
        if !missing.is_empty() {
            return Err(HttpError::conflict(
                "incomplete_patch_series",
                format!(
                    "revision `{revision}` is incomplete; missing patch(es): {}",
                    missing.join(", ")
                ),
            ));
        }
        return Ok(());
    }

    // No `patch_total` declared anywhere in this revision: allow a single
    // unnumbered patch (`[PATCH]`), or reject duplicates / missing indices if
    // multiple patches declare `patch_index`.
    if patch_msgs.len() > 1 && patch_msgs.iter().any(|m| m.patch_index.is_some()) {
        let mut seen = BTreeSet::new();
        for msg in patch_msgs {
            let Some(idx) = msg.patch_index else {
                return Err(HttpError::conflict(
                    "incomplete_patch_series",
                    format!("revision `{revision}` mixes indexed and unindexed patches"),
                ));
            };
            if idx < 1 || !seen.insert(idx) {
                return Err(HttpError::conflict(
                    "incomplete_patch_series",
                    format!("revision `{revision}` has invalid or duplicate patch index `{idx}`"),
                ));
            }
        }
    }
    Ok(())
}

/// `GET /api/v1/worktrees`
pub async fn list_worktrees_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<WorktreeListResponse>, HttpError> {
    require_session(&state, &headers)?;
    let rows = state.db.list_worktrees().await.map_err(map_db_err)?;
    let mut worktrees = Vec::with_capacity(rows.len());
    let mut total_disk_bytes: u64 = 0;
    for row in rows {
        let dto = record_to_dto(&state, row);
        total_disk_bytes = total_disk_bytes.saturating_add(dto.disk_bytes);
        worktrees.push(dto);
    }
    let worktree_count = u64::try_from(worktrees.len()).unwrap_or(u64::MAX);
    Ok(Json(WorktreeListResponse {
        worktrees,
        disk_summary: WorktreeDiskSummaryDto {
            worktree_count,
            total_disk_bytes,
        },
    }))
}

/// `POST /api/v1/items/:item_id/worktree`
pub async fn prepare_worktree_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<WorktreeDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let req = parse_optional_prepare_request(&body)?;
    prepare_worktree(&state, item_id, req, state.shutdown.child_token(), false)
        .await
        .map(Json)
}

pub(crate) async fn prepare_worktree(
    state: &AppState,
    item_id: String,
    req: PrepareWorktreeRequest,
    cancel: tokio_util::sync::CancellationToken,
    create_only: bool,
) -> Result<WorktreeDto, HttpError> {
    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    let repo = state
        .db
        .get_repository(&item.repo_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repository_not_found",
                format!("repository `{}` not found", item.repo_id),
            )
        })?;
    let local_git_path = repo
        .local_git_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            HttpError::bad_request(
                "local_repo_unset",
                format!(
                    "repository `{}` has no configured local_git_path",
                    repo.slug
                ),
            )
        })?;
    let repo_path = PathBuf::from(local_git_path);

    let planned_path = state
        .worktrees
        .planned_path(&repo.slug, &item.id)
        .map_err(map_worktree_err)?;

    // Determine worktree ID for lease check, then acquire the exclusive guard
    // BEFORE reading mutable state, touching git/filesystem, or writing SQLite.
    // Match strictly by `planned_path` so preparing a worktree for a merged
    // primary item never hijacks (and orphans) a reparented secondary worktree.
    let norm_planned = normalize_lease_path(&planned_path);
    let initial_existing = state
        .db
        .list_worktrees_by_item(&item.id)
        .await
        .map_err(map_db_err)?
        .into_iter()
        .find(|row| normalize_lease_path(Path::new(&row.path)) == norm_planned);
    let mut worktree_id = match &initial_existing {
        Some(row) => row.id.clone(),
        None => {
            let suffix = generate_random_hex_token()
                .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
            format!("wt-{}", &suffix[..16])
        }
    };
    let mut guard = state
        .worktrees
        .try_begin_exclusive(&worktree_id, &planned_path)
        .map_err(map_worktree_err)?;

    // Automatic reviews must never replace untracked or concurrently prepared trees.
    if create_only
        && !matches!(std::fs::symlink_metadata(&planned_path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(HttpError::conflict(
            "worktree_exists",
            "工作树目录已存在，请先检查本地改动".to_owned(),
        ));
    }
    // Re-read existing row under the held exclusive guard to avoid stale metadata.
    let existing = state
        .db
        .list_worktrees_by_item(&item.id)
        .await
        .map_err(map_db_err)?
        .into_iter()
        .find(|row| normalize_lease_path(Path::new(&row.path)) == norm_planned);
    if let Some(row) = &existing {
        if row.id != worktree_id {
            // Reconcile the locked worktree_id atomically while continuously
            // holding the exclusive lock on `planned_path`.
            guard.try_rebind_id(&row.id).map_err(map_worktree_err)?;
            worktree_id = row.id.clone();
        }
    }

    if existing.is_some() && crate::storage::manage::pinned(state, &worktree_id).await? {
        guard.restrict_to_reuse();
    }
    let prepared = match item.protocol {
        ProtocolKind::GithubPr => {
            let pr_record = state.db.get_pr_record(&item.id).await.map_err(map_db_err)?;
            let commit_ref = req
                .revision
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    pr_record
                        .as_ref()
                        .map(|pr| pr.head_sha.trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| {
                    let rev = item.latest_revision.trim();
                    if rev.is_empty() {
                        None
                    } else {
                        Some(rev.to_owned())
                    }
                })
                .ok_or_else(|| {
                    HttpError::bad_request(
                        "missing_commit_ref",
                        "GitHub PR item has no head_sha or latest_revision",
                    )
                })?;
            if let Some(store) = crate::managed_git::ManagedGit::for_repo(
                &repo,
                &state.cli_runner,
                &state.git_bin,
                state.cli_timeout,
                cancel.child_token(),
            )
            .map_err(|e| HttpError::bad_request("invalid_managed_repo", e.to_string()))?
            {
                let pr = pr_record
                    .as_ref()
                    .filter(|pr| pr.head_sha == commit_ref)
                    .ok_or_else(|| HttpError::conflict("stale_pr", "PR 已更新，请同步后重试"))?;
                store
                    .prepare_pr(pr.pr_number, &commit_ref)
                    .await
                    .map_err(|e| match e {
                        crate::managed_git::ManagedError::Stale => {
                            HttpError::conflict("stale_pr", e.to_string())
                        }
                        _ => HttpError::service_unavailable("managed_pr_fetch", e.to_string()),
                    })?;
            } else if let Some(pr) = pr_record.as_ref().filter(|pr| pr.head_sha == commit_ref) {
                crate::managed_git::ManagedGit::ensure_attached(
                    state,
                    &repo,
                    pr,
                    cancel.child_token(),
                )
                .await
                .map_err(|e| match e {
                    crate::managed_git::ManagedError::Stale => {
                        HttpError::conflict("stale_pr", e.to_string())
                    }
                    _ => HttpError::service_unavailable("attached_pr_fetch", e.to_string()),
                })?;
            }
            state
                .worktrees
                .prepare_github_pr_with_guard(
                    &guard,
                    PreparePrWorktreeRequest {
                        worktree_id: worktree_id.clone(),
                        repo_path,
                        repo_key: repo.slug.clone(),
                        item_id: item.id.clone(),
                        commit_ref: commit_ref.clone(),
                        revision_label: commit_ref,
                        recreate: req.recreate.unwrap_or(false),
                    },
                    cancel,
                )
                .await
                .map_err(map_worktree_err)?
        }
        ProtocolKind::MailingList => {
            let messages = state
                .db
                .list_mail_messages(&item.id)
                .await
                .map_err(map_db_err)?;
            let (revision, patches) = select_mail_patch_messages(
                &item.id,
                &messages,
                &item.latest_revision,
                req.revision.as_deref(),
            )?;
            state
                .worktrees
                .prepare_mailing_list_with_guard(
                    &guard,
                    PrepareMailWorktreeRequest {
                        worktree_id: worktree_id.clone(),
                        repo_path,
                        repo_key: repo.slug.clone(),
                        item_id: item.id.clone(),
                        base_ref: req.base_ref,
                        revision_label: revision,
                        previous_applied_revision: existing
                            .as_ref()
                            .map(|row| row.applied_revision.clone()),
                        previous_base_commit: existing.as_ref().map(|row| row.base_commit.clone()),
                        patches: MailPatchSource::Messages(patches),
                        recreate: req.recreate.unwrap_or(false),
                    },
                    cancel,
                )
                .await
                .map_err(map_worktree_err)?
        }
    };

    let now = now_i64();
    let disk_bytes_i64 = i64::try_from(prepared.disk_bytes).unwrap_or(i64::MAX);
    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let persisted = upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: worktree_id,
            item_id: item.id,
            repo_id: item.repo_id,
            path: prepared.path.display().to_string(),
            base_commit: prepared.base_commit,
            applied_revision: prepared.applied_revision,
            status: WorktreeStatus::Ready,
            disk_bytes: disk_bytes_i64,
            last_used_at: now,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;
    // Explicitly keep `guard` alive until after the SQLite commit completes.
    drop(guard);
    state.storage.invalidate().await;

    Ok(record_to_dto(state, persisted))
}

/// `DELETE /api/v1/worktrees/:worktree_id`
pub async fn delete_worktree_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(worktree_id): AxumPath<String>,
) -> Result<StatusCode, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let existing = state
        .db
        .get_worktree(&worktree_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "worktree_not_found",
                format!("worktree `{worktree_id}` not found"),
            )
        })?;

    let target_path = PathBuf::from(&existing.path);
    let verified_target = verify_leaf_worktree_path(state.worktrees.root(), &target_path)
        .map_err(map_worktree_err)?;

    let repo = state
        .db
        .get_repository(&existing.repo_id)
        .await
        .map_err(map_db_err)?;
    let origin_item_id = state
        .db
        .get_worktree_origin_item_id(&existing.id)
        .await
        .map_err(map_db_err)?
        .unwrap_or_else(|| existing.item_id.clone());
    if let Some(repo_row) = &repo {
        let planned = state
            .worktrees
            .planned_path(&repo_row.slug, &origin_item_id)
            .map_err(map_worktree_err)?;
        if normalize_lease_path(&verified_target) != normalize_lease_path(&planned) {
            return Err(HttpError::bad_request(
                "worktree_path_escape",
                "stored worktree path does not match expected item path",
            ));
        }
    }

    // Hold the exclusive guard across BOTH filesystem removal AND DB delete.
    let guard = state
        .worktrees
        .try_begin_exclusive(&existing.id, &verified_target)
        .map_err(map_worktree_err)?;

    // Re-check row existence under the held guard so a concurrent delete that
    // already committed returns 404 instead of 204.
    let still_exists = state
        .db
        .get_worktree(&worktree_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "worktree_not_found",
                format!("worktree `{worktree_id}` not found"),
            )
        })?;

    if crate::storage::manage::pinned(&state, &worktree_id).await? {
        return Err(HttpError::conflict("pinned", "工作树已固定"));
    }
    if let Some(managed) = repo
        .as_ref()
        .filter(|r| crate::managed_git::managed_path(r).is_some())
    {
        if still_exists.path != existing.path || still_exists.repo_id != existing.repo_id {
            return Err(HttpError::conflict("worktree_changed", "工作树已变化"));
        }
        crate::storage::manage::remove(&state, managed, &still_exists).await?;
    } else {
        let repo_path = repo
            .and_then(|r| r.local_git_path)
            .map(|raw| raw.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        state
            .worktrees
            .remove_worktree_with_guard(
                &guard,
                RemoveWorktreeRequest {
                    worktree_id: still_exists.id,
                    repo_path,
                    worktree_path: verified_target,
                },
                state.shutdown.child_token(),
            )
            .await
            .map_err(map_worktree_err)?;
    }
    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let Some(_) = get_worktree_tx(&mut tx, &worktree_id)
        .await
        .map_err(map_db_err)?
    else {
        return Err(HttpError::not_found(
            "worktree_not_found",
            format!("worktree `{worktree_id}` not found"),
        ));
    };
    let deleted = delete_worktree_tx(&mut tx, &worktree_id)
        .await
        .map_err(map_db_err)?;
    if deleted == 0 {
        return Err(HttpError::not_found(
            "worktree_not_found",
            format!("worktree `{worktree_id}` not found"),
        ));
    }
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;
    // Keep `guard` alive until after the SQLite commit completes.
    drop(guard);
    state.storage.invalidate().await;

    Ok(StatusCode::NO_CONTENT)
}
