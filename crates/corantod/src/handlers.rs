use std::str::FromStr;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::Json;
use coranto_core::{
    AuditEventKind, AuthorFeedbackChecklistDto, CreateRepositoryRequest, CreateSubscriptionRequest,
    InboxItemSummaryDto, InboxListResponse, InboxTriageFilter, InboxView, ItemDetailResponse,
    ItemRole, NavigationTargetDto, PinnedRepoTileDto, PinnedRepoTilesResponse, ProtocolKind,
    RepositoryDto, SubscriptionDto, SubscriptionKind, SyncRunResultDto, SyncStatus, TriageAction,
    TriageActionRequest, TriageMutationResponse, TriageState, UpdateItemRoleRequest,
    UpdateRepositoryRequest, UpdateSubscriptionRequest, WsServerEvent,
};
use coranto_db::inbox::{
    delete_repository_tx, delete_subscription_tx, get_inbox_item_summary_tx, get_subscription_tx,
    insert_repository_tx, insert_subscription_tx, list_worktree_refs_for_repo_tx,
    repo_has_local_user_state_tx, update_repository_tx, update_subscription_tx, InboxItemRow,
    InboxQueryParams,
};
use coranto_db::store::{
    append_audit_log_tx, get_repository_tx, update_item_role_tx, update_item_triage_tx,
};
use coranto_db::{DbError, ItemRecord, NewAuditLogEntry, RepositoryRecord, SubscriptionRecord};
use serde::Deserialize;

use crate::checklist::build_author_checklist;

use crate::diff_parser::parse_unified_diff;
use crate::error::HttpError;
use crate::security::{extract_session_cookie, extract_single_header, validate_required_origin};
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now, CSRF_HEADER_NAME};
use crate::sync::validate_repo_slug;

const DEFAULT_INBOX_LIMIT: u32 = 50;
const MAX_INBOX_LIMIT: u32 = 200;
const EXPORT_SCHEMA_VERSION: u32 = 1;

/// Query parameters accepted by `GET /api/v1/inbox`.
#[derive(Debug, Default, Deserialize)]
pub struct InboxQuery {
    pub filters: Option<String>,
    pub author: Option<String>,
    pub path: Option<String>,
    pub open_only: Option<bool>,
    pub pr_number: Option<u64>,
    pub view: Option<String>,
    pub repo_id: Option<String>,
    pub triage: Option<String>,
    pub q: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// Query parameters accepted by `GET /api/v1/subscriptions`.
#[derive(Debug, Default, Deserialize)]
pub struct SubscriptionsQuery {
    pub repo_id: Option<String>,
}

/// Query parameters accepted by `POST /api/v1/repos/:repo_id/sync` and
/// `POST /api/v1/subscriptions/:sub_id/sync`.
#[derive(Debug, Default, Deserialize)]
pub struct SyncQuery {
    /// When `true`, returns `202 Accepted` immediately with `status: "running"`
    /// while the daemon-owned background sync continues and reports completion
    /// over WebSocket.
    #[serde(rename = "async", default)]
    pub async_mode: bool,
}

#[derive(Debug, Default, Deserialize)]
struct StoredMailMetaPartial {
    #[serde(default)]
    is_reply: bool,
}

pub fn require_session(state: &AppState, headers: &HeaderMap) -> Result<String, HttpError> {
    let session_id = extract_session_cookie(headers)
        .ok_or_else(|| HttpError::unauthorized("unauthorized", "valid session cookie required"))?;
    if state.http.sessions.get(&session_id).is_none() {
        return Err(HttpError::unauthorized(
            "unauthorized",
            "session is invalid or expired",
        ));
    }
    Ok(session_id)
}

pub fn require_mutation_auth(state: &AppState, headers: &HeaderMap) -> Result<String, HttpError> {
    validate_required_origin(headers, &state.http.trusted_origins)?;
    let session_id = require_session(state, headers)?;
    let csrf_header_name = HeaderName::from_static(CSRF_HEADER_NAME);
    let csrf_token = extract_single_header(headers, csrf_header_name).ok_or_else(|| {
        HttpError::forbidden("csrf_required", "missing or invalid X-Coranto-Csrf header")
    })?;
    if !state.http.sessions.verify_csrf(&session_id, csrf_token) {
        return Err(HttpError::forbidden(
            "invalid_csrf",
            "CSRF token does not match active session",
        ));
    }
    Ok(session_id)
}

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

pub(crate) fn map_db_error(err: DbError) -> HttpError {
    if err.is_unique_violation() {
        return HttpError::conflict("conflict", err.to_string());
    }
    if err.is_foreign_key_violation() {
        return HttpError::bad_request("foreign_key_violation", err.to_string());
    }
    HttpError::internal("db_error", err.to_string())
}

fn row_to_inbox_dto(row: InboxItemRow) -> InboxItemSummaryDto {
    let labels = row
        .labels_json
        .map(|raw| serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default());
    InboxItemSummaryDto {
        detail_pending: row.detail_pending,
        cached_revision: row.cached_revision,
        id: row.id,
        repo_id: row.repo_id,
        repo_slug: row.repo_slug,
        repo_display_name: row.repo_display_name,
        protocol: row.protocol,
        external_id: row.external_id,
        role: row.role,
        title: row.title,
        author_name: row.author_name,
        author_email: row.author_email,
        latest_revision: row.latest_revision,
        status: row.status,
        triage_state: row.triage_state,
        snooze_until: row.snooze_until,
        ci_summary: row.ci_summary,
        message_or_comment_count: row.message_or_comment_count,
        search_snippet: row.search_snippet,
        search_score: row.search_score,
        pr_number: row.pr_number,
        is_draft: row.is_draft,
        has_conflicts: row.has_conflicts,
        review_decision: row.review_decision,
        labels,
        additions: row.additions,
        deletions: row.deletions,
        checks_state: row.checks_state,
        checks_passed: row.checks_passed,
        checks_total: row.checks_total,
        approval_count: row.approval_count,
        review_requested_for_me: row.review_requested_for_me,
        has_unread_updates: Some(row.has_unread_updates),
        unread_comment_count: Some(row.unread_comment_count),
        has_new_commits: Some(row.has_new_commits),
        last_seen_updated_at: row.last_seen_updated_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn repo_to_dto(repo: RepositoryRecord) -> RepositoryDto {
    let managed = crate::managed_git::managed_path(&repo);
    RepositoryDto {
        managed: managed.as_ref().map(|_| true),
        mainline: managed.as_deref().and_then(crate::managed_git::mainline),
        id: repo.id,
        slug: repo.slug,
        display_name: repo.display_name,
        protocol: repo.protocol,
        local_git_path: repo.local_git_path,
        pinned_slot: repo.pinned_slot,
        created_at: repo.created_at,
        updated_at: repo.updated_at,
    }
}

fn sub_to_dto(sub: SubscriptionRecord) -> Result<SubscriptionDto, HttpError> {
    let kind = SubscriptionKind::from_str(&sub.kind)
        .map_err(|err| HttpError::internal("invalid_subscription_kind", err))?;
    Ok(SubscriptionDto {
        id: sub.id,
        repo_id: sub.repo_id,
        kind,
        query: sub.query,
        enabled: sub.enabled,
        last_synced_at: sub.last_synced_at,
        created_at: sub.created_at,
        updated_at: sub.updated_at,
    })
}

fn validate_pinned_slot(slot: Option<i64>) -> Result<(), HttpError> {
    if let Some(s) = slot {
        if !(0..=3).contains(&s) {
            return Err(HttpError::bad_request(
                "invalid_pinned_slot",
                "pinned_slot must be between 0 and 3",
            ));
        }
    }
    Ok(())
}

fn validate_display_name(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 120 || trimmed.contains('\0') {
        return Err(HttpError::bad_request(
            "invalid_display_name",
            "display_name must be non-empty and at most 120 bytes",
        ));
    }
    Ok(trimmed.to_owned())
}

mod export;
mod url;

pub use self::export::export_state_handler;
use self::url::validate_subscription_query;
pub(crate) use self::url::{redact_sensitive_url_parts, validate_local_git_path};

pub(crate) fn inbox_row_to_item_record(row: &InboxItemRow) -> ItemRecord {
    ItemRecord {
        id: row.id.clone(),
        repo_id: row.repo_id.clone(),
        protocol: row.protocol,
        external_id: row.external_id.clone(),
        role: row.role,
        title: row.title.clone(),
        author_name: row.author_name.clone(),
        author_email: row.author_email.clone(),
        latest_revision: row.latest_revision.clone(),
        status: row.status.clone(),
        triage_state: row.triage_state,
        snooze_until: row.snooze_until,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// `GET /api/v1/inbox`
pub async fn list_inbox_handler(
    State(state): State<AppState>,
    Query(query): Query<InboxQuery>,
) -> Result<Json<InboxListResponse>, HttpError> {
    let view = match query.view.as_deref() {
        Some(raw) => {
            InboxView::from_str(raw).map_err(|err| HttpError::bad_request("invalid_view", err))?
        }
        None => InboxView::All,
    };
    let triage = match query.triage.as_deref() {
        Some(raw) => InboxTriageFilter::from_str(raw)
            .map_err(|err| HttpError::bad_request("invalid_triage_filter", err))?,
        None => InboxTriageFilter::Active,
    };
    let limit = query
        .limit
        .unwrap_or(DEFAULT_INBOX_LIMIT)
        .clamp(1, MAX_INBOX_LIMIT);
    let offset = query.offset.unwrap_or(0);

    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct QueueFilters {
        labels: Vec<String>,
        exact_labels: Vec<String>,
        authors: Vec<String>,
        repos: Vec<String>,
        checks: Vec<String>,
        draft: Option<bool>,
        conflict: Option<bool>,
        review: Option<String>,
        sort: Option<String>,
        unread: bool,
    }
    let filters: QueueFilters = query
        .filters
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| HttpError::bad_request("invalid_filters", "无效的收件箱筛选条件"))?
        .unwrap_or_default();
    if filters.exact_labels.len()
        + filters.labels.len()
        + filters.authors.len()
        + filters.repos.len()
        + filters.checks.len()
        > 64
    {
        return Err(HttpError::bad_request("invalid_filters", "筛选条件过多"));
    }
    // Legacy rows predate the paths index. Only scan those older diffs.
    let path_item_ids_json = if let Some(path) = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        use futures_util::TryStreamExt;
        let needle = path.to_lowercase();
        let mut ids = Vec::new();
        let mut diffs = sqlx::query_as::<_, (String, String)>(
            "SELECT d.item_id, d.raw_diff FROM pr_diffs d JOIN items i ON i.id=d.item_id AND i.latest_revision=d.head_sha WHERE (?1 IS NULL OR i.repo_id=?1) AND NOT EXISTS (SELECT 1 FROM pr_list_cache lc WHERE lc.item_id=i.id)"
        ).bind(query.repo_id.as_deref()).fetch(state.db.pool());
        while let Some((id, diff)) = diffs.try_next().await.map_err(|e| map_db_error(e.into()))? {
            if diff
                .lines()
                .filter_map(|line| line.strip_prefix("diff --git "))
                .any(|args| {
                    let (old, new) = crate::diff_parser::parse_diff_git_paths(args);
                    old.iter()
                        .chain(new.iter())
                        .any(|name| name.to_lowercase().contains(&needle))
                })
            {
                ids.push(id);
            }
        }
        Some(serde_json::json!(ids).to_string())
    } else {
        None
    };

    let (rows, total) = state
        .db
        .query_inbox(&InboxQueryParams {
            filters: coranto_db::inbox::InboxFilters {
                author: query.author,
                path_item_ids_json,
                path: query.path.filter(|p| !p.trim().is_empty()),
                labels: filters.labels,
                exact_labels: filters.exact_labels,
                authors: filters.authors,
                repos: filters.repos,
                checks: filters.checks,
                draft: filters.draft,
                conflict: filters.conflict,
                review: filters.review,
                sort: filters.sort,
                open_only: query.open_only.unwrap_or(false),
                pr_number: query.pr_number,
                unread_only: filters.unread,
            },
            view,
            repo_id: query.repo_id.filter(|s| !s.trim().is_empty()),
            triage,
            q: query.q,
            limit,
            offset,
            now_unix_secs: now_i64(),
        })
        .await
        .map_err(map_db_error)?;

    let items: Vec<InboxItemSummaryDto> = rows.into_iter().map(row_to_inbox_dto).collect();
    let has_more =
        u64::from(offset).saturating_add(u64::try_from(items.len()).unwrap_or(0)) < total;

    Ok(Json(InboxListResponse {
        items,
        total,
        limit,
        offset,
        has_more,
    }))
}

/// `GET /api/v1/repos/pinned`
pub async fn list_pinned_repos_handler(
    State(state): State<AppState>,
) -> Result<Json<PinnedRepoTilesResponse>, HttpError> {
    let rows = state
        .db
        .list_pinned_repo_tiles(now_i64())
        .await
        .map_err(map_db_error)?;

    let tiles = rows
        .into_iter()
        .map(|row| {
            let sync_status = state.services.sync.status_for(&row.repo_id);
            PinnedRepoTileDto {
                slot: row.slot,
                repo_id: row.repo_id,
                slug: row.slug,
                display_name: row.display_name,
                protocol: row.protocol,
                to_review_count: row.to_review_count,
                authored_count: row.authored_count,
                active_count: row.active_count,
                snoozed_count: row.snoozed_count,
                archived_count: row.archived_count,
                muted_count: row.muted_count,
                failing_checks_count: row.failing_checks_count,
                last_synced_at: row.last_synced_at,
                sync_status,
            }
        })
        .collect();

    Ok(Json(PinnedRepoTilesResponse { tiles }))
}

/// Only the explicit open action can fetch a missing snapshot. GETs stay local.
pub async fn open_item_handler(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<ItemDetailResponse>, HttpError> {
    ensure_pr_detail(&state, &item_id).await?;
    get_item_detail_handler(State(state), Path(item_id)).await
}

pub(crate) async fn ensure_pr_detail(state: &AppState, item_id: &str) -> Result<(), HttpError> {
    refresh_pr_detail(
        state,
        item_id,
        &state.services.sync.github(&state.runtime.cli_runner),
        false,
        state.shutdown.child_token(),
    )
    .await
}

pub(crate) async fn refresh_pr_detail(
    state: &AppState,
    item_id: &str,
    client: &coranto_github::GhClient,
    force: bool,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<(), HttpError> {
    use coranto_github::{GithubIngestRequest, GithubIngestor, GithubRepoSlug};
    let lock = state.services.sync.detail_lock(item_id);
    let _guard = lock.lock().await;
    let role = sqlx::query_scalar::<_, String>(
        "SELECT coalesce(i.synced_role,i.role) FROM items i
         LEFT JOIN pr_list_cache c ON i.id=c.item_id
         WHERE i.id=? AND (c.detail_pending=1 OR ?)",
    )
    .bind(item_id)
    .bind(force)
    .fetch_optional(state.db.pool())
    .await
    .map_err(|e| map_db_error(e.into()))?;
    let Some(role) = role else { return Ok(()) };
    let role = ItemRole::from_str(&role).map_err(|e| HttpError::internal("invalid_role", e))?;
    let missing = || HttpError::not_found("missing_listing", "PR 或仓库记录已移除");
    let item = state
        .db
        .get_item(item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(missing)?;
    let listed = state
        .db
        .get_pr_record(item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(missing)?;
    let repo = state
        .db
        .get_repository(&item.repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(missing)?;
    let slug = GithubRepoSlug::parse(&repo.slug)
        .map_err(|e| HttpError::bad_request("invalid_slug", e.to_string()))?;
    let cached = state
        .db
        .get_pr_diff(item_id, &listed.head_sha)
        .await
        .map_err(map_db_error)?;
    let n = u64::try_from(listed.pr_number).map_err(|_| missing())?;
    let pr = client
        .fetch_with_cached_diff(&slug, n, cached, cancel.clone())
        .await
        .map_err(|e| {
            HttpError::service_unavailable(
                "pr_detail_failed",
                format!("无法获取 PR #{n} 详情：{e}"),
            )
        })?;
    if cancel.is_cancelled() {
        return Err(HttpError::service_unavailable("cancelled", "已取消刷新"));
    }
    GithubIngestor::ingest_snapshot(
        &state.db,
        &GithubIngestRequest {
            repo_id: repo.id.clone(),
            subscription_id: None,
            synced_at: now_i64(),
        },
        &pr,
        role,
        Some(listed.review_requested_for_me),
        Some(&listed),
    )
    .await
    .map_err(|e| HttpError::conflict("pr_detail_changed", e.to_string()))?;
    if let Err(err) =
        crate::sync::SyncManager::merge_observed_label_colors(&state.db, &repo, &pr.label_colors)
            .await
    {
        tracing::warn!(repo_id=%repo.id, error=%err, "failed to cache observed label colors");
    }
    Ok(())
}

/// `GET /api/v1/items/:item_id`
pub async fn get_item_detail_handler(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<ItemDetailResponse>, HttpError> {
    let item = state
        .db
        .get_inbox_item_summary(&item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let (pr_rec, mail_count, pr_comment_count, pr_check_count, navigation_targets) = match item
        .protocol
    {
        ProtocolKind::GithubPr => {
            let pr = state
                .db
                .get_pr_record(&item.id)
                .await
                .map_err(map_db_error)?;
            let comments = state
                .db
                .list_pr_comments(&item.id)
                .await
                .map_err(map_db_error)?;
            let checks = state
                .db
                .list_pr_checks(&item.id)
                .await
                .map_err(map_db_error)?;
            let metas = state
                .db
                .list_pr_diff_metas(&item.id)
                .await
                .map_err(map_db_error)?;
            let target_sha = if metas.iter().any(|m| m.head_sha == item.latest_revision) {
                Some(item.latest_revision.clone())
            } else {
                metas.last().map(|m| m.head_sha.clone())
            };
            let targets = match target_sha {
                Some(sha) => state
                    .db
                    .get_pr_diff(&item.id, &sha)
                    .await
                    .map_err(map_db_error)?
                    .map(|diff| {
                        parse_unified_diff(&diff.raw_diff)
                            .into_iter()
                            .map(|file| NavigationTargetDto {
                                id: file.display_path.clone(),
                                label: file.display_path.clone(),
                                subtitle: Some(format!("+{} -{}", file.additions, file.deletions)),
                                patch_index: None,
                                message_id: None,
                                file_path: Some(file.display_path),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            (
                pr,
                0u32,
                u32::try_from(comments.len()).unwrap_or(u32::MAX),
                u32::try_from(checks.len()).unwrap_or(u32::MAX),
                targets,
            )
        }
        ProtocolKind::MailingList => {
            let msgs = state
                .db
                .list_mail_messages(&item.id)
                .await
                .map_err(map_db_error)?;
            let target_ver = item
                .latest_revision
                .strip_prefix('v')
                .and_then(|d| d.parse::<i64>().ok())
                .or_else(|| msgs.iter().filter_map(|m| m.series_version).max());

            let mut patch_msgs: Vec<_> = msgs
                .iter()
                .filter(|m| {
                    let meta: StoredMailMetaPartial =
                        serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
                    if meta.is_reply {
                        return false;
                    }
                    if target_ver.is_some() && m.series_version != target_ver {
                        return false;
                    }
                    match m.patch_index {
                        // Exclude cover letters (`0/N`).
                        Some(0) => false,
                        Some(_) => true,
                        // Include single non-reply patches only if they actually contain a diff.
                        None => !parse_unified_diff(&m.body_text).is_empty(),
                    }
                })
                .collect();
            patch_msgs.sort_by(|a, b| {
                a.patch_index
                    .unwrap_or(i64::MAX)
                    .cmp(&b.patch_index.unwrap_or(i64::MAX))
                    .then_with(|| a.sent_at.cmp(&b.sent_at))
                    .then_with(|| a.message_id.cmp(&b.message_id))
            });
            let targets = patch_msgs
                .into_iter()
                .map(|msg| NavigationTargetDto {
                    id: msg.message_id.clone(),
                    label: msg.subject.clone(),
                    subtitle: msg.patch_index.map(|idx| format!("Patch {idx}")),
                    patch_index: msg.patch_index,
                    message_id: Some(msg.message_id.clone()),
                    file_path: None,
                })
                .collect();
            (
                None,
                u32::try_from(msgs.len()).unwrap_or(u32::MAX),
                0u32,
                0u32,
                targets,
            )
        }
    };

    let author_checklist = if item.role == ItemRole::Authored {
        let item_record = inbox_row_to_item_record(&item);
        Some(
            build_author_checklist(&state.db, &item_record)
                .await
                .map_err(map_db_error)?,
        )
    } else {
        None
    };

    Ok(Json(ItemDetailResponse {
        item: row_to_inbox_dto(item),
        pr_author_login: pr_rec.as_ref().map(|p| p.author_login.clone()),
        pr_body_markdown: pr_rec.as_ref().map(|p| p.body_markdown.clone()),
        base_ref: pr_rec.as_ref().map(|p| p.base_ref.clone()),
        base_sha: pr_rec.as_ref().map(|p| p.base_sha.clone()),
        head_ref: pr_rec.as_ref().map(|p| p.head_ref.clone()),
        head_sha: pr_rec.as_ref().map(|p| p.head_sha.clone()),
        mergeable_state: pr_rec.and_then(|p| p.mergeable_state),
        mail_message_count: mail_count,
        pr_comment_count,
        pr_check_count,
        author_checklist,
        navigation_targets,
    }))
}

/// `GET /api/v1/items/:item_id/checklist`
///
/// Consistent with `GET /api/v1/items/:item_id`: author feedback entries are
/// populated only for `authored` items (returning an empty checklist otherwise).
pub async fn get_item_checklist_handler(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<AuthorFeedbackChecklistDto>, HttpError> {
    let item = state
        .db
        .get_inbox_item_summary(&item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    if item.role != ItemRole::Authored {
        return Ok(Json(AuthorFeedbackChecklistDto {
            item_id: item.id,
            protocol: item.protocol,
            entries: Vec::new(),
            failing_check_count: 0,
            feedback_comment_count: 0,
        }));
    }
    let item_record = inbox_row_to_item_record(&item);
    let checklist = build_author_checklist(&state.db, &item_record)
        .await
        .map_err(map_db_error)?;
    Ok(Json(checklist))
}

/// `POST /api/v1/items/:item_id/read`
pub async fn mutate_read_state_handler(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Json(payload): Json<coranto_core::UpdateItemReadStateRequest>,
) -> Result<Json<coranto_core::UpdateItemReadStateResponse>, HttpError> {
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let Some((has_unread_updates, last_seen_updated_at)) =
        coranto_db::inbox::set_item_read_state_tx(&mut tx, &item_id, payload.read, now_i64())
            .await
            .map_err(map_db_error)?
    else {
        return Err(HttpError::not_found(
            "item_not_found",
            format!("item `{item_id}` not found"),
        ));
    };
    tx.commit().await.map_err(|e| map_db_error(e.into()))?;
    Ok(Json(coranto_core::UpdateItemReadStateResponse {
        item_id,
        has_unread_updates,
        last_seen_updated_at,
    }))
}

/// `POST /api/v1/items/:item_id/triage`
pub async fn mutate_triage_handler(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Json(req): Json<TriageActionRequest>,
) -> Result<Json<TriageMutationResponse>, HttpError> {
    let (new_state, snooze_until) = match req.action {
        TriageAction::Snooze => {
            let Some(until) = req.snooze_until.filter(|ts| *ts > 0) else {
                return Err(HttpError::bad_request(
                    "invalid_snooze_until",
                    "snooze action requires a positive snooze_until unix timestamp",
                ));
            };
            (TriageState::Snoozed, Some(until))
        }
        TriageAction::Mute => (TriageState::Muted, None),
        TriageAction::Archive => (TriageState::Archived, None),
        TriageAction::Restore => (TriageState::Inbox, None),
    };

    let updated_at = now_i64();
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let affected = update_item_triage_tx(&mut tx, &item_id, new_state, snooze_until, updated_at)
        .await
        .map_err(map_db_error)?;
    if affected == 0 {
        return Err(HttpError::not_found(
            "item_not_found",
            format!("item `{item_id}` not found"),
        ));
    }

    let audit_payload = serde_json::to_string(&serde_json::json!({
        "action": req.action,
        "triage_state": new_state,
        "snooze_until": snooze_until,
    }))
    .unwrap_or_else(|_| "{}".to_owned());
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: updated_at,
            actor: "human".to_owned(),
            event_type: AuditEventKind::TriageChanged,
            item_id: Some(item_id.clone()),
            payload_json: audit_payload,
        },
    )
    .await
    .map_err(map_db_error)?;

    // Read committed snapshot inside the same transaction so response and WS
    // broadcast always describe this exact mutation.
    let summary = get_inbox_item_summary_tx(&mut tx, &item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::TriageUpdated {
        item_id: summary.id.clone(),
        repo_id: summary.repo_id.clone(),
        triage_state: summary.triage_state,
        snooze_until: summary.snooze_until,
        updated_at: summary.updated_at,
    });

    Ok(Json(TriageMutationResponse {
        item: row_to_inbox_dto(summary),
    }))
}

/// `PATCH /api/v1/items/:item_id/role`
pub async fn update_item_role_handler(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Json(req): Json<UpdateItemRoleRequest>,
) -> Result<Json<TriageMutationResponse>, HttpError> {
    let updated_at = now_i64();

    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let affected = update_item_role_tx(&mut tx, &item_id, req.role, updated_at)
        .await
        .map_err(map_db_error)?;
    if affected == 0 {
        return Err(HttpError::not_found(
            "item_not_found",
            format!("item `{item_id}` not found"),
        ));
    }

    let audit_payload = serde_json::to_string(&serde_json::json!({
        "role": req.role,
    }))
    .unwrap_or_else(|_| "{}".to_owned());
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: updated_at,
            actor: "human".to_owned(),
            event_type: AuditEventKind::RoleChanged,
            item_id: Some(item_id.clone()),
            payload_json: audit_payload,
        },
    )
    .await
    .map_err(map_db_error)?;

    let summary = get_inbox_item_summary_tx(&mut tx, &item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::RoleUpdated {
        item_id: summary.id.clone(),
        repo_id: summary.repo_id.clone(),
        role: summary.role,
        updated_at: summary.updated_at,
    });

    Ok(Json(TriageMutationResponse {
        item: row_to_inbox_dto(summary),
    }))
}

/// `GET /api/v1/repos`
pub async fn list_repos_handler(
    State(state): State<AppState>,
) -> Result<Json<Vec<RepositoryDto>>, HttpError> {
    let repos = state.db.list_repositories().await.map_err(map_db_error)?;
    Ok(Json(repos.into_iter().map(repo_to_dto).collect()))
}

/// `GET /api/v1/repos/:repo_id`
pub async fn get_repo_handler(
    State(state): State<AppState>,
    Path(repo_id): Path<String>,
) -> Result<Json<RepositoryDto>, HttpError> {
    Ok(Json(repo_to_dto(load_repo(&state, &repo_id).await?)))
}

pub(crate) async fn load_repo(
    state: &AppState,
    repo_id: &str,
) -> Result<RepositoryRecord, HttpError> {
    state
        .db
        .get_repository(repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{repo_id}` not found"),
            )
        })
}

/// `POST /api/v1/repos`
pub async fn create_repo_handler(
    State(state): State<AppState>,
    Json(req): Json<CreateRepositoryRequest>,
) -> Result<(StatusCode, Json<RepositoryDto>), HttpError> {
    let slug = validate_repo_slug(req.protocol, &req.slug)?;
    let display_name = validate_display_name(&req.display_name)?;
    let local_git_path = validate_local_git_path(req.local_git_path)?;
    validate_pinned_slot(req.pinned_slot)?;

    let rand_suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("rng_error", err.to_string()))?;
    let repo_id = format!("repo-{}", &rand_suffix[..16]);
    let local_git_path = if req.managed == Some(true) {
        if req.protocol != ProtocolKind::GithubPr || local_git_path.is_some() {
            return Err(HttpError::bad_request(
                "invalid_managed_repository",
                "托管模式仅适用于未指定本地路径的 GitHub 仓库",
            ));
        }
        let path = crate::managed_git::path_for(&repo_id).ok_or_else(|| {
            HttpError::internal("managed_path_unavailable", "无法确定用户数据目录")
        })?;
        if state
            .runtime
            .sandbox_config
            .coranto_home
            .as_ref()
            .is_some_and(|root| path.starts_with(root))
        {
            return Err(HttpError::bad_request(
                "managed_path_conflict",
                "托管代码目录不能位于守护进程的受保护状态目录内",
            ));
        }
        Some(
            path.to_str()
                .ok_or_else(|| {
                    HttpError::internal("invalid_managed_path", "托管路径需要 UTF-8 编码")
                })?
                .to_owned(),
        )
    } else {
        local_git_path
    };
    let now = now_i64();
    let record = RepositoryRecord {
        id: repo_id,
        slug,
        display_name,
        protocol: req.protocol,
        local_git_path,
        pinned_slot: req.pinned_slot,
        created_at: now,
        updated_at: now,
    };

    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    insert_repository_tx(&mut tx, &record)
        .await
        .map_err(map_db_error)?;
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::RepoUpdated {
        repo_id: record.id.clone(),
        action: "created".to_owned(),
    });

    Ok((StatusCode::CREATED, Json(repo_to_dto(record))))
}

/// `PATCH /api/v1/repos/:repo_id`
pub async fn update_repo_handler(
    State(state): State<AppState>,
    Path(repo_id): Path<String>,
    Json(req): Json<UpdateRepositoryRequest>,
) -> Result<Json<RepositoryDto>, HttpError> {
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let mut existing = get_repository_tx(&mut tx, &repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{repo_id}` not found"),
            )
        })?;

    if let Some(name) = req.display_name {
        existing.display_name = validate_display_name(&name)?;
    }
    if req.clear_local_git_path {
        existing.local_git_path = None;
    } else if req.local_git_path.is_some() {
        existing.local_git_path = validate_local_git_path(req.local_git_path)?;
    }
    if req.clear_pinned_slot {
        existing.pinned_slot = None;
    } else if req.pinned_slot.is_some() {
        validate_pinned_slot(req.pinned_slot)?;
        existing.pinned_slot = req.pinned_slot;
    }
    existing.updated_at = now_i64();

    let affected = update_repository_tx(&mut tx, &existing)
        .await
        .map_err(map_db_error)?;
    if affected == 0 {
        return Err(HttpError::not_found(
            "repo_not_found",
            format!("repository `{repo_id}` not found"),
        ));
    }
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::RepoUpdated {
        repo_id: existing.id.clone(),
        action: "updated".to_owned(),
    });

    Ok(Json(repo_to_dto(existing)))
}

/// `DELETE /api/v1/repos/:repo_id`
///
/// Refuses deletion with `409 Conflict` when any item in the repository carries
/// local user state (`drafts`, `file_viewed_states`, or non-default triage overrides).
pub async fn delete_repo_handler(
    State(state): State<AppState>,
    Path(repo_id): Path<String>,
) -> Result<StatusCode, HttpError> {
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    if get_repository_tx(&mut tx, &repo_id)
        .await
        .map_err(map_db_error)?
        .is_none()
    {
        return Err(HttpError::not_found(
            "repo_not_found",
            format!("repository `{repo_id}` not found"),
        ));
    }
    if state.review.builds.has_active_for_repo(&repo_id) {
        return Err(HttpError::conflict(
            "repo_has_active_build",
            format!("refusing to delete repository `{repo_id}` while a build is running"),
        ));
    }
    if state.services.sync.status_for(&repo_id) == SyncStatus::Running {
        return Err(HttpError::conflict(
            "repo_sync_in_progress",
            format!("refusing to delete repository `{repo_id}` while a sync is running"),
        ));
    }
    let worktree_refs = list_worktree_refs_for_repo_tx(&mut tx, &repo_id)
        .await
        .map_err(map_db_error)?;
    for (wt_id, wt_path) in &worktree_refs {
        if state
            .review
            .worktrees
            .leases()
            .is_busy(wt_id, std::path::Path::new(wt_path))
        {
            return Err(HttpError::conflict(
                "repo_has_active_worktree_lease",
                format!(
                    "refusing to delete repository `{repo_id}` while worktree `{wt_id}` has an active lease"
                ),
            ));
        }
    }
    if repo_has_local_user_state_tx(&mut tx, &repo_id)
        .await
        .map_err(map_db_error)?
    {
        return Err(HttpError::conflict(
            "repo_has_local_state",
            format!(
                "refusing to delete repository `{repo_id}` because it has drafts, viewed states, triage overrides, role overrides, worktrees, build recipes, verification runs, ensemble runs, or persisted GitHub review submissions"
            ),
        ));
    }

    let deleted = delete_repository_tx(&mut tx, &repo_id)
        .await
        .map_err(map_db_error)?;
    if deleted == 0 {
        return Err(HttpError::not_found(
            "repo_not_found",
            format!("repository `{repo_id}` not found"),
        ));
    }
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::RepoUpdated {
        repo_id,
        action: "deleted".to_owned(),
    });

    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/subscriptions`
pub async fn list_subscriptions_handler(
    State(state): State<AppState>,
    Query(query): Query<SubscriptionsQuery>,
) -> Result<Json<Vec<SubscriptionDto>>, HttpError> {
    let subs = match query.repo_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(repo_id) => state
            .db
            .list_subscriptions(repo_id)
            .await
            .map_err(map_db_error)?,
        None => state
            .db
            .list_all_subscriptions()
            .await
            .map_err(map_db_error)?,
    };
    let mut out = Vec::with_capacity(subs.len());
    for sub in subs {
        out.push(sub_to_dto(sub)?);
    }
    Ok(Json(out))
}

/// `GET /api/v1/subscriptions/:sub_id`
pub async fn get_subscription_handler(
    State(state): State<AppState>,
    Path(sub_id): Path<String>,
) -> Result<Json<SubscriptionDto>, HttpError> {
    let sub = state
        .db
        .get_subscription(&sub_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "subscription_not_found",
                format!("subscription `{sub_id}` not found"),
            )
        })?;
    Ok(Json(sub_to_dto(sub)?))
}

/// `POST /api/v1/subscriptions`
pub async fn create_subscription_handler(
    State(state): State<AppState>,
    Json(req): Json<CreateSubscriptionRequest>,
) -> Result<(StatusCode, Json<SubscriptionDto>), HttpError> {
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let repo = get_repository_tx(&mut tx, &req.repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{}` not found", req.repo_id),
            )
        })?;
    let query = validate_subscription_query(repo.protocol, req.kind, &req.query)?;

    let rand_suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("rng_error", err.to_string()))?;
    let sub_id = format!("sub-{}", &rand_suffix[..16]);
    let now = now_i64();
    let record = SubscriptionRecord {
        id: sub_id,
        repo_id: repo.id,
        kind: req.kind.as_str().to_owned(),
        query,
        enabled: req.enabled,
        last_synced_at: None,
        created_at: now,
        updated_at: now,
    };

    insert_subscription_tx(&mut tx, &record)
        .await
        .map_err(map_db_error)?;
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::SubscriptionUpdated {
        subscription_id: record.id.clone(),
        repo_id: record.repo_id.clone(),
        action: "created".to_owned(),
    });

    Ok((StatusCode::CREATED, Json(sub_to_dto(record)?)))
}

/// `PATCH /api/v1/subscriptions/:sub_id`
pub async fn update_subscription_handler(
    State(state): State<AppState>,
    Path(sub_id): Path<String>,
    Json(req): Json<UpdateSubscriptionRequest>,
) -> Result<Json<SubscriptionDto>, HttpError> {
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let mut existing = get_subscription_tx(&mut tx, &sub_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "subscription_not_found",
                format!("subscription `{sub_id}` not found"),
            )
        })?;
    let repo = get_repository_tx(&mut tx, &existing.repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{}` not found", existing.repo_id),
            )
        })?;
    let kind = SubscriptionKind::from_str(&existing.kind)
        .map_err(|err| HttpError::internal("invalid_subscription_kind", err))?;
    // Normalize legacy subscription kind values (`lei`/`github_pr`) on write.
    existing.kind = kind.as_str().to_owned();

    if let Some(raw_q) = req.query {
        let validated_q = validate_subscription_query(repo.protocol, kind, &raw_q)?;
        if validated_q != existing.query {
            existing.query = validated_q;
            existing.last_synced_at = None;
        }
    }
    if let Some(enabled) = req.enabled {
        existing.enabled = enabled;
    }
    existing.updated_at = now_i64();

    let affected = update_subscription_tx(&mut tx, &existing)
        .await
        .map_err(map_db_error)?;
    if affected == 0 {
        return Err(HttpError::not_found(
            "subscription_not_found",
            format!("subscription `{sub_id}` not found"),
        ));
    }
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::SubscriptionUpdated {
        subscription_id: existing.id.clone(),
        repo_id: existing.repo_id.clone(),
        action: "updated".to_owned(),
    });

    Ok(Json(sub_to_dto(existing)?))
}

/// `DELETE /api/v1/subscriptions/:sub_id`
pub async fn delete_subscription_handler(
    State(state): State<AppState>,
    Path(sub_id): Path<String>,
) -> Result<StatusCode, HttpError> {
    let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
    let existing = get_subscription_tx(&mut tx, &sub_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "subscription_not_found",
                format!("subscription `{sub_id}` not found"),
            )
        })?;
    delete_subscription_tx(&mut tx, &sub_id)
        .await
        .map_err(map_db_error)?;
    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    state.events.publish(WsServerEvent::SubscriptionUpdated {
        subscription_id: sub_id,
        repo_id: existing.repo_id,
        action: "deleted".to_owned(),
    });

    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/repos/:repo_id/sync`
pub async fn sync_repo_handler(
    State(state): State<AppState>,
    Path(repo_id): Path<String>,
    Query(query): Query<SyncQuery>,
) -> Result<(StatusCode, Json<SyncRunResultDto>), HttpError> {
    let repo = state
        .db
        .get_repository(&repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{repo_id}` not found"),
            )
        })?;
    let subs = state
        .db
        .list_subscriptions(&repo_id)
        .await
        .map_err(map_db_error)?;
    let (initial, rx) = state.services.sync.spawn_repository_sync(
        state.db.clone(),
        state.runtime.cli_runner.clone(),
        state.events.clone(),
        state.shutdown.child_token(),
        repo,
        subs,
    )?;
    if query.async_mode {
        return Ok((StatusCode::ACCEPTED, Json(initial)));
    }
    let result = rx.await.map_err(|_| {
        HttpError::internal(
            "sync_task_aborted",
            "background sync task terminated unexpectedly",
        )
    })?;
    Ok((StatusCode::OK, Json(result)))
}

/// `POST /api/v1/subscriptions/:sub_id/sync`
pub async fn sync_subscription_handler(
    State(state): State<AppState>,
    Path(sub_id): Path<String>,
    Query(query): Query<SyncQuery>,
) -> Result<(StatusCode, Json<SyncRunResultDto>), HttpError> {
    let sub = state
        .db
        .get_subscription(&sub_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "subscription_not_found",
                format!("subscription `{sub_id}` not found"),
            )
        })?;
    let repo = state
        .db
        .get_repository(&sub.repo_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{}` not found", sub.repo_id),
            )
        })?;
    let (initial, rx) = state.services.sync.spawn_subscription_sync(
        state.db.clone(),
        state.runtime.cli_runner.clone(),
        state.events.clone(),
        state.shutdown.child_token(),
        repo,
        sub,
    )?;
    if query.async_mode {
        return Ok((StatusCode::ACCEPTED, Json(initial)));
    }
    let result = rx.await.map_err(|_| {
        HttpError::internal(
            "sync_task_aborted",
            "background sync task terminated unexpectedly",
        )
    })?;
    Ok((StatusCode::OK, Json(result)))
}

pub async fn stop_sync_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<bool>, HttpError> {
    state.services.sync.stop(&id)?;
    Ok(Json(true))
}

async fn github_repo(state: &AppState, id: &str) -> Result<RepositoryRecord, HttpError> {
    state
        .db
        .get_repository(id)
        .await
        .map_err(map_db_error)?
        .filter(|r| r.protocol == ProtocolKind::GithubPr)
        .ok_or_else(|| HttpError::not_found("repo_not_found", "GitHub 仓库不存在"))
}

pub async fn pr_refresh_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<coranto_core::inbox::PrRefreshRequest>,
) -> Result<Json<coranto_core::inbox::PrRefreshStatus>, HttpError> {
    let repo = github_repo(&state, &id).await?;
    state
        .services
        .sync
        .refresh_active(&state, &repo, req)
        .await
        .map(Json)
}

#[derive(Deserialize)]
pub struct CacheQuery {
    #[serde(default)]
    local: bool,
}

pub async fn pr_page_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<CacheQuery>,
    Json(req): Json<coranto_core::inbox::PrPageRequest>,
) -> Result<Json<Option<coranto_core::inbox::PrPageResponse>>, HttpError> {
    let repo = github_repo(&state, &id).await?;
    if query.local {
        let key =
            crate::sync::page_key(&repo, &req).map_err(|e| HttpError::bad_request("pr_page", e))?;
        return crate::sync::cached_page(&state.db, &repo, &key, crate::sync::PAGE_RETENTION)
            .await
            .map(|load| Json(load.map(|l| l.page)))
            .map_err(|e| HttpError::bad_request("pr_page", e));
    }
    let max_age = if req.cursor.is_some() {
        crate::sync::CURSOR_TTL
    } else {
        crate::sync::PAGE_TTL
    };
    let cancel = state.shutdown.child_token();
    let _guard = cancel.clone().drop_guard();
    let load = state
        .services
        .sync
        .load_page(
            &state.db,
            &state.services.sync.github(&state.runtime.cli_runner),
            &repo,
            req,
            max_age,
            cancel,
            &mut Default::default(),
        )
        .await
        .map_err(|e| HttpError::bad_request("pr_page", e))?;
    Ok(Json(Some(load.page)))
}

#[derive(Deserialize)]
pub struct LabelQuery {
    #[serde(default)]
    local: bool,
    #[serde(default)]
    term: String,
}

pub async fn labels_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<LabelQuery>,
) -> Result<Json<Vec<coranto_core::inbox::PrLabelDto>>, HttpError> {
    let repo = github_repo(&state, &id).await?;
    if q.term.len() > 256 || q.term.chars().any(char::is_control) {
        return Err(HttpError::bad_request("labels", "invalid label query"));
    }
    let mut labels = if q.local {
        crate::sync::SyncManager::cached_labels(&state.db, &repo)
            .await
            .map_err(|e| HttpError::bad_request("labels", e.to_string()))?
            .map(|(labels, _)| labels)
            .unwrap_or_default()
    } else {
        state
            .services
            .sync
            .label_catalog(
                &state.db,
                &state.services.sync.github(&state.runtime.cli_runner),
                &repo,
                state.shutdown.child_token(),
            )
            .await
            .map_err(|e| HttpError::bad_request("labels", e.to_string()))?
    };
    let term = q.term.to_lowercase();

    let counts = sqlx::query_as::<_, (String, i64)>(
        "SELECT label.value, COUNT(DISTINCT i.id) FROM items i
         JOIN pr_records pr ON pr.item_id=i.id JOIN json_each(pr.labels_json) label
         WHERE i.repo_id=? AND i.status IN ('open','draft') AND label.type='text'
         GROUP BY label.value",
    )
    .bind(&repo.id)
    .fetch_all(state.db.pool())
    .await
    .map_err(|e| map_db_error(e.into()))?
    .into_iter()
    .collect::<std::collections::HashMap<_, _>>();
    if q.local {
        // Even a cold catalog can offer names and colors already seen on local PRs.
        let observed_colors =
            crate::sync::SyncManager::cached_observed_label_colors(&state.db, &repo)
                .await
                .map_err(|e| HttpError::bad_request("labels", e.to_string()))?;
        let known: std::collections::HashSet<_> = labels.iter().map(|l| l.name.clone()).collect();
        labels.extend(
            counts
                .keys()
                .filter(|name| !known.contains(*name))
                .map(|name| coranto_core::inbox::PrLabelDto {
                    name: name.clone(),
                    color: observed_colors
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| "94a3b8".into()),
                    local_count: 0,
                }),
        );
        labels.sort_by(|a, b| a.name.cmp(&b.name));
    }
    labels.retain(|label| label.name.to_lowercase().contains(&term));
    for label in &mut labels {
        label.local_count = counts.get(&label.name).copied().unwrap_or_default() as u32;
    }
    labels.sort_by_key(|label| std::cmp::Reverse(label.local_count));
    Ok(Json(labels))
}
