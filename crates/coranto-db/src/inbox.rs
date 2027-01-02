use std::str::FromStr;

use coranto_core::{
    InboxTriageFilter, InboxView, ItemRole, PrChecksState, ProtocolKind, TriageState,
};
use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;
use crate::models::{
    DraftKind, DraftRecord, FileViewedStateRecord, ItemRecord, RepositoryRecord, SubscriptionRecord,
};
use crate::search::sanitize_fts_query;

#[derive(Debug, Clone, Default)]
pub struct InboxFilters {
    pub path: Option<String>,
    pub labels: Vec<String>,
    pub exact_labels: Vec<String>,
    pub authors: Vec<String>,
    pub repos: Vec<String>,
    pub checks: Vec<String>,
    pub draft: Option<bool>,
    pub conflict: Option<bool>,
    pub review: Option<String>,
    pub sort: Option<String>,
    pub author: Option<String>,
    pub path_item_ids_json: Option<String>,
    pub open_only: bool,
    pub pr_number: Option<u64>,
    pub unread_only: bool,
}

/// Filter and pagination parameters for unified inbox queries.
#[derive(Debug, Clone)]
pub struct InboxQueryParams {
    pub filters: InboxFilters,
    pub view: InboxView,
    pub repo_id: Option<String>,
    pub triage: InboxTriageFilter,
    pub q: Option<String>,
    pub limit: u32,
    pub offset: u32,
    pub now_unix_secs: i64,
}

/// Denormalized unified inbox row returned from SQLite.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxItemRow {
    pub detail_pending: Option<bool>,
    pub cached_revision: Option<String>,
    pub id: String,
    pub repo_id: String,
    pub repo_slug: String,
    pub repo_display_name: String,
    pub protocol: ProtocolKind,
    pub external_id: String,
    pub role: ItemRole,
    pub title: String,
    pub author_name: String,
    pub author_email: Option<String>,
    pub latest_revision: String,
    pub status: String,
    pub triage_state: TriageState,
    pub snooze_until: Option<i64>,
    pub ci_summary: Option<String>,
    pub message_or_comment_count: u64,
    pub search_snippet: Option<String>,
    pub search_score: Option<f64>,
    pub pr_number: Option<u64>,
    pub is_draft: Option<bool>,
    pub has_conflicts: Option<bool>,
    pub review_decision: Option<String>,
    pub labels_json: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub checks_state: Option<PrChecksState>,
    pub checks_passed: Option<u64>,
    pub checks_total: Option<u64>,
    pub approval_count: Option<u64>,
    pub review_requested_for_me: Option<bool>,
    pub has_unread_updates: bool,
    pub unread_comment_count: u64,
    pub has_new_commits: bool,
    pub last_seen_updated_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Aggregated counts and sync metadata for a pinned repository tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedRepoTileRow {
    pub slot: i64,
    pub repo_id: String,
    pub slug: String,
    pub display_name: String,
    pub protocol: ProtocolKind,
    pub to_review_count: u64,
    pub authored_count: u64,
    pub active_count: u64,
    pub snoozed_count: u64,
    pub archived_count: u64,
    pub muted_count: u64,
    pub failing_checks_count: u64,
    pub last_synced_at: Option<i64>,
}

/// Shared predicate identifying currently snoozed (unexpired) items.
/// Items with `snooze_until <= now` are treated as expired and resurface under `Active`.
const SNOOZED_UNEXPIRED_PRED: &str =
    "(i.triage_state = 'snoozed' AND (i.snooze_until IS NULL OR i.snooze_until > ?1))";

pub async fn get_repository(
    pool: &SqlitePool,
    repo_id: &str,
) -> Result<Option<RepositoryRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, slug, display_name, protocol, local_git_path, pinned_slot, created_at, updated_at
        FROM repositories
        WHERE id = ?1
        "#,
    )
    .bind(repo_id)
    .fetch_optional(pool)
    .await?;

    row.map(repo_from_row).transpose()
}

/// Cached metadata for a GitHub PR used for incremental sync skipping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedPrSyncState {
    pub pr_number: u64,
    pub status: String,
    pub updated_at: i64,
    pub has_current_diff: bool,
    /// Local daemon unix timestamp (`pr_diffs.updated_at`) of the last full PR snapshot sync.
    pub last_synced_at: Option<i64>,
    /// True when cached CI checks are still non-terminal (`queued`/`in_progress`/`pending`).
    pub has_pending_checks: bool,
    /// Cached `review_requested_for_me` flag so changes in review-request status trigger refresh.
    pub review_requested_for_me: bool,
}

/// Returns cached sync state for all PRs stored under `repo_id` so incremental
/// syncs can skip unchanged PRs whose current diff is already persisted.
pub async fn list_cached_pr_sync_states_for_repo(
    pool: &SqlitePool,
    repo_id: &str,
) -> Result<Vec<CachedPrSyncState>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT
          pr.pr_number,
          i.status,
          pr.updated_at,
          (
            SELECT MAX(d.updated_at) FROM pr_diffs d
            WHERE d.item_id = pr.item_id
              AND d.head_sha = pr.head_sha
              AND LENGTH(pr.head_sha) > 0
          ) AS diff_synced_at,
          (
            SELECT MAX(a.created_at) FROM audit_log a
            WHERE a.item_id = pr.item_id AND a.event_type = 'github_review_submitted'
          ) AS last_github_write,
          (
            LOWER(COALESCE(pr.ci_summary, '')) LIKE 'pending%'
            OR EXISTS (
              SELECT 1 FROM pr_checks c
              WHERE c.item_id = pr.item_id
                AND LOWER(c.status) != 'completed'
            )
          ) AS has_pending_checks,
          pr.review_requested_for_me AS review_requested_for_me
        FROM pr_records pr
        JOIN items i ON i.id = pr.item_id
        WHERE i.repo_id = ?1
        ORDER BY pr.pr_number ASC
        "#,
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let num: i64 = row.try_get("pr_number")?;
        let Ok(pr_number) = u64::try_from(num) else {
            continue;
        };
        let diff_synced_at: Option<i64> = row.try_get("diff_synced_at")?;
        let last_write: Option<i64> = row.try_get("last_github_write")?;
        // Resolving/reopening a thread need not advance the PR's updatedAt.
        // A snapshot started in the same second may also predate the write.
        let last_synced_at = diff_synced_at.filter(|ts| last_write.is_none_or(|write| *ts > write));
        let has_pending_i64: i64 = row.try_get("has_pending_checks")?;
        let review_requested_i64: i64 = row.try_get("review_requested_for_me")?;
        out.push(CachedPrSyncState {
            pr_number,
            status: row.try_get("status")?,
            updated_at: row.try_get("updated_at")?,
            has_current_diff: diff_synced_at.is_some(),
            last_synced_at,
            has_pending_checks: has_pending_i64 != 0,
            review_requested_for_me: review_requested_i64 != 0,
        });
    }
    Ok(out)
}

/// Returns PR numbers currently cached as `OPEN` for `repo_id` so subsequent
/// syncs can still refresh PRs that closed or merged remotely and stopped
/// matching an `is:open` discovery query.
pub async fn list_open_pr_numbers_for_repo(
    pool: &SqlitePool,
    repo_id: &str,
) -> Result<Vec<u64>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT pr.pr_number
        FROM pr_records pr
        JOIN items i ON i.id = pr.item_id
        WHERE i.repo_id = ?1
          AND LOWER(i.status) IN ('open', 'draft')
        ORDER BY pr.pr_number ASC
        "#,
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let num: i64 = row.try_get("pr_number")?;
        if let Ok(pr_num) = u64::try_from(num) {
            out.push(pr_num);
        }
    }
    Ok(out)
}

pub async fn list_repositories_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<RepositoryRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, slug, display_name, protocol, local_git_path, pinned_slot, created_at, updated_at
        FROM repositories
        ORDER BY id ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    rows.into_iter().map(repo_from_row).collect()
}

/// Pure `INSERT` for creating a new repository configuration (never overwrites).
pub async fn insert_repository_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo: &RepositoryRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO repositories (
          id, slug, display_name, protocol, local_git_path, pinned_slot, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        "#,
    )
    .bind(&repo.id)
    .bind(&repo.slug)
    .bind(&repo.display_name)
    .bind(repo.protocol.as_str())
    .bind(&repo.local_git_path)
    .bind(repo.pinned_slot)
    .bind(repo.created_at)
    .bind(repo.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Pure `UPDATE` for modifying an existing repository configuration (never resurrects).
pub async fn update_repository_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo: &RepositoryRecord,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE repositories
        SET display_name = ?1, local_git_path = ?2, pinned_slot = ?3, updated_at = ?4
        WHERE id = ?5
        "#,
    )
    .bind(&repo.display_name)
    .bind(&repo.local_git_path)
    .bind(repo.pinned_slot)
    .bind(repo.updated_at)
    .bind(&repo.id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Returns `true` if `repo_id` carries local user state (`drafts`,
/// `file_viewed_states`, `worktrees`, `build_recipes`, `verification_runs`,
/// `ensemble_runs`, persisted GitHub review submissions, outbound mailing list
/// delivery records, non-default triage overrides, or active human role overrides).
pub async fn repo_has_local_user_state_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
) -> Result<bool, DbError> {
    let exists: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT 1
        FROM items i
        WHERE i.repo_id = ?1
          AND (
            i.triage_state != 'inbox'
            OR i.snooze_until IS NOT NULL
            OR i.synced_role IS NULL
            OR i.role != i.synced_role
            OR EXISTS (SELECT 1 FROM drafts d WHERE d.item_id = i.id)
            OR EXISTS (SELECT 1 FROM file_viewed_states v WHERE v.item_id = i.id)
            OR EXISTS (SELECT 1 FROM github_review_submissions g WHERE g.item_id = i.id)
            OR EXISTS (SELECT 1 FROM ensemble_runs e WHERE e.item_id = i.id)
            OR EXISTS (SELECT 1 FROM outbound_mail_deliveries o WHERE o.item_id = i.id)
            OR EXISTS (SELECT 1 FROM worktrees w WHERE w.item_id = i.id)
          )
        UNION ALL
        SELECT 1 FROM worktrees w WHERE w.repo_id = ?1
        UNION ALL
        SELECT 1 FROM build_recipes br WHERE br.repo_id = ?1
        UNION ALL
        SELECT 1 FROM verification_runs vr WHERE vr.repo_id = ?1
        LIMIT 1
        "#,
    )
    .bind(repo_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(exists.is_some())
}

/// Lists `(worktree_id, path)` pairs belonging to `repo_id` (directly or via an
/// item in `repo_id`) so callers can check active worktree leases before deletion.
pub async fn list_worktree_refs_for_repo_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
) -> Result<Vec<(String, String)>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT DISTINCT w.id, w.path
        FROM worktrees w
        LEFT JOIN items i ON i.id = w.item_id
        WHERE w.repo_id = ?1 OR i.repo_id = ?1
        "#,
    )
    .bind(repo_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push((row.try_get("id")?, row.try_get("path")?));
    }
    Ok(out)
}

pub async fn delete_repository_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query("DELETE FROM repositories WHERE id = ?1")
        .bind(repo_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected())
}

pub async fn list_all_subscriptions(pool: &SqlitePool) -> Result<Vec<SubscriptionRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        FROM subscriptions
        ORDER BY repo_id ASC, id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(subscription_from_row).collect()
}

pub async fn list_all_subscriptions_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<SubscriptionRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        FROM subscriptions
        ORDER BY repo_id ASC, id ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    rows.into_iter().map(subscription_from_row).collect()
}

pub async fn get_subscription(
    pool: &SqlitePool,
    sub_id: &str,
) -> Result<Option<SubscriptionRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        FROM subscriptions
        WHERE id = ?1
        "#,
    )
    .bind(sub_id)
    .fetch_optional(pool)
    .await?;

    row.map(subscription_from_row).transpose()
}

pub async fn get_subscription_tx(
    tx: &mut Transaction<'_, Sqlite>,
    sub_id: &str,
) -> Result<Option<SubscriptionRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        FROM subscriptions
        WHERE id = ?1
        "#,
    )
    .bind(sub_id)
    .fetch_optional(&mut **tx)
    .await?;

    row.map(subscription_from_row).transpose()
}

/// Pure `INSERT` for creating a new subscription configuration (never overwrites).
pub async fn insert_subscription_tx(
    tx: &mut Transaction<'_, Sqlite>,
    sub: &SubscriptionRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO subscriptions (
          id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        "#,
    )
    .bind(&sub.id)
    .bind(&sub.repo_id)
    .bind(&sub.kind)
    .bind(&sub.query)
    .bind(i64::from(sub.enabled))
    .bind(sub.last_synced_at)
    .bind(sub.created_at)
    .bind(sub.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Pure `UPDATE` for modifying an existing subscription configuration (never resurrects).
pub async fn update_subscription_tx(
    tx: &mut Transaction<'_, Sqlite>,
    sub: &SubscriptionRecord,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE subscriptions
        SET kind = ?1, query = ?2, enabled = ?3, last_synced_at = ?4, updated_at = ?5
        WHERE id = ?6
        "#,
    )
    .bind(&sub.kind)
    .bind(&sub.query)
    .bind(i64::from(sub.enabled))
    .bind(sub.last_synced_at)
    .bind(sub.updated_at)
    .bind(&sub.id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Updates `subscriptions.last_synced_at` only if its `kind` and `query` still
/// match the snapshot captured when sync started, preventing stale syncs from
/// stamping a concurrently edited subscription.
pub async fn mark_subscription_synced_guarded_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    sub_id: &str,
    expected_kind: &str,
    expected_query: &str,
    synced_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE subscriptions
        SET last_synced_at = ?1, updated_at = ?1
        WHERE id = ?2 AND repo_id = ?3 AND kind = ?4 AND query = ?5
        "#,
    )
    .bind(synced_at)
    .bind(sub_id)
    .bind(repo_id)
    .bind(expected_kind)
    .bind(expected_query)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn delete_subscription_tx(
    tx: &mut Transaction<'_, Sqlite>,
    sub_id: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query("DELETE FROM subscriptions WHERE id = ?1")
        .bind(sub_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected())
}

pub async fn list_all_drafts_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<DraftRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, protocol, draft_kind, target_revision, target_message_id, reply_to_addr,
               subject, to_json, cc_json, review_decision, body_text, inline_comments_json,
               trim_context, trailers_json, updated_at
        FROM drafts
        ORDER BY id ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let protocol_raw: String = row.try_get("protocol")?;
        let draft_kind_raw: String = row.try_get("draft_kind")?;
        let trim_context: i64 = row.try_get("trim_context")?;
        out.push(DraftRecord {
            id: row.try_get("id")?,
            item_id: row.try_get("item_id")?,
            protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
            draft_kind: DraftKind::from_str(&draft_kind_raw).map_err(DbError::InvalidData)?,
            target_revision: row.try_get("target_revision")?,
            target_message_id: row.try_get("target_message_id")?,
            reply_to_addr: row.try_get("reply_to_addr")?,
            subject: row.try_get("subject")?,
            to_json: row.try_get("to_json")?,
            cc_json: row.try_get("cc_json")?,
            review_decision: row.try_get("review_decision")?,
            body_text: row.try_get("body_text")?,
            inline_comments_json: row.try_get("inline_comments_json")?,
            trim_context: trim_context != 0,
            trailers_json: row.try_get("trailers_json")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

pub async fn list_all_viewed_files_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<FileViewedStateRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT item_id, revision, file_path, viewed, updated_at
        FROM file_viewed_states
        ORDER BY item_id ASC, revision ASC, file_path ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let viewed: i64 = row.try_get("viewed")?;
        out.push(FileViewedStateRecord {
            item_id: row.try_get("item_id")?,
            revision: row.try_get("revision")?,
            file_path: row.try_get("file_path")?,
            viewed: viewed != 0,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

/// Lists items whose triage state deviates from default (`inbox` with no snooze).
pub async fn list_triage_overrides_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<ItemRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, repo_id, protocol, external_id, role, title, author_name, author_email,
               latest_revision, status, triage_state, snooze_until, created_at, updated_at
        FROM items
        WHERE triage_state != 'inbox' OR snooze_until IS NOT NULL
        ORDER BY id ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let protocol_raw: String = row.try_get("protocol")?;
        let role_raw: String = row.try_get("role")?;
        let triage_raw: String = row.try_get("triage_state")?;
        out.push(ItemRecord {
            id: row.try_get("id")?,
            repo_id: row.try_get("repo_id")?,
            protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
            external_id: row.try_get("external_id")?,
            role: ItemRole::from_str(&role_raw).map_err(DbError::InvalidData)?,
            title: row.try_get("title")?,
            author_name: row.try_get("author_name")?,
            author_email: row.try_get("author_email")?,
            latest_revision: row.try_get("latest_revision")?,
            status: row.try_get("status")?,
            triage_state: TriageState::from_str(&triage_raw).map_err(DbError::InvalidData)?,
            snooze_until: row.try_get("snooze_until")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

/// Lists items whose current `role` differs from their upstream-inferred
/// `synced_role` (or whose `synced_role` is `NULL` from a pre-0011 human role
/// change that has not yet been re-synced).
pub async fn list_role_overrides_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<ItemRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT i.id, i.repo_id, i.protocol, i.external_id, i.role, i.title, i.author_name,
               i.author_email, i.latest_revision, i.status, i.triage_state, i.snooze_until,
               i.created_at, i.updated_at
        FROM items i
        WHERE i.synced_role IS NULL OR i.role != i.synced_role
        ORDER BY i.id ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let protocol_raw: String = row.try_get("protocol")?;
        let role_raw: String = row.try_get("role")?;
        let triage_raw: String = row.try_get("triage_state")?;
        out.push(ItemRecord {
            id: row.try_get("id")?,
            repo_id: row.try_get("repo_id")?,
            protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
            external_id: row.try_get("external_id")?,
            role: ItemRole::from_str(&role_raw).map_err(DbError::InvalidData)?,
            title: row.try_get("title")?,
            author_name: row.try_get("author_name")?,
            author_email: row.try_get("author_email")?,
            latest_revision: row.try_get("latest_revision")?,
            status: row.try_get("status")?,
            triage_state: TriageState::from_str(&triage_raw).map_err(DbError::InvalidData)?,
            snooze_until: row.try_get("snooze_until")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

/// Queries the interleaved unified inbox in a single read-only SQLite transaction
/// snapshot so `total` and `items` are always consistent under concurrent writes.
pub async fn query_inbox(
    pool: &SqlitePool,
    params: &InboxQueryParams,
) -> Result<(Vec<InboxItemRow>, u64), DbError> {
    let fts_query = match params.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match sanitize_fts_query(raw) {
            Some(sanitized) => Some(sanitized),
            // Query contained only punctuation/NUL bytes: never error and never ignore `q`.
            None => return Ok((Vec::new(), 0)),
        },
        None => None,
    };

    let limit = i64::from(params.limit.clamp(1, 200));
    let offset = i64::from(params.offset);

    let mut tx = pool.begin().await?;

    // Count query
    let mut count_qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new("");
    if let Some(ref fts) = fts_query {
        count_qb.push(
            "WITH fts_raw AS ( \
               SELECT item_id FROM search_index_fts WHERE search_index_fts MATCH ",
        );
        count_qb.push_bind(fts.clone());
        count_qb.push(" GROUP BY item_id) ");
    }
    count_qb.push("SELECT COUNT(*) FROM items i INNER JOIN repositories r ON r.id = i.repo_id LEFT JOIN pr_records pr ON pr.item_id=i.id LEFT JOIN pr_list_cache lc ON lc.item_id=i.id LEFT JOIN item_read_state rs ON rs.item_id=i.id ");
    if fts_query.is_some() {
        count_qb.push("INNER JOIN fts_raw f ON f.item_id = i.id ");
    }
    push_inbox_where(&mut count_qb, params);

    let total_i64: i64 = count_qb.build_query_scalar().fetch_one(&mut *tx).await?;
    let total = u64::try_from(total_i64.max(0)).unwrap_or(0);

    // Data query
    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new("");
    if let Some(ref fts) = fts_query {
        qb.push(
            "WITH fts_raw AS ( \
               SELECT \
                 item_id, \
                 bm25(search_index_fts, 0.0, 0.0, 0.0, 0.0, 3.0, 1.5, 1.0) AS score, \
                 snippet(search_index_fts, -1, '[', ']', '...', 24) AS snippet \
               FROM search_index_fts \
               WHERE search_index_fts MATCH ",
        );
        qb.push_bind(fts.clone());
        qb.push(
            "), fts_ranked AS ( \
               SELECT item_id, score, snippet, \
                 ROW_NUMBER() OVER (PARTITION BY item_id ORDER BY score ASC) AS rn \
               FROM fts_raw \
             ) ",
        );
    }

    qb.push(
        "SELECT \
           i.id, i.repo_id, r.slug AS repo_slug, r.display_name AS repo_display_name, \
           i.protocol, i.external_id, i.role, i.title, i.author_name, i.author_email, \
           i.latest_revision, i.status, i.triage_state, i.snooze_until, \
           lc.detail_pending, lc.checks_state AS list_checks, pr.ci_summary,
           CASE WHEN lc.detail_pending=1 THEN (SELECT d.head_sha FROM pr_diffs d
             WHERE d.item_id=i.id ORDER BY d.updated_at DESC, d.rowid DESC LIMIT 1) END AS cached_revision, \
           pr.pr_number AS pr_number, \
           pr.is_draft AS pr_is_draft, \
           COALESCE(pr.mergeable, pr.mergeable_state) AS pr_mergeable, \
           pr.review_decision AS pr_review_decision, \
           pr.labels_json AS pr_labels_json, \
           pr.additions AS pr_additions, \
           pr.deletions AS pr_deletions, \
           pr.approval_count AS pr_approval_count, \
           pr.review_requested_for_me AS pr_review_requested_for_me, \
           COALESCE(chk.checks_total, 0) AS pr_checks_total, \
           COALESCE(chk.checks_passed, 0) AS pr_checks_passed, \
           COALESCE(chk.checks_failed, 0) AS pr_checks_failed, \
           COALESCE(chk.checks_running, 0) AS pr_checks_running, \
           CASE \
             WHEN i.protocol = 'mailing_list' THEN (SELECT COUNT(*) FROM mail_messages mm WHERE mm.item_id = i.id) \
             WHEN lc.detail_pending=1 THEN lc.comment_count ELSE (SELECT COUNT(*) FROM pr_comments pc WHERE pc.item_id = i.id) \
           END AS message_or_comment_count, \
           rs.last_seen_updated_at AS rs_last_seen_updated_at, \
           rs.last_seen_comment_count AS rs_last_seen_comment_count, \
           rs.last_seen_revision AS rs_last_seen_revision, \
           rs.force_unread AS rs_force_unread, \
           CASE WHEN (EXISTS(SELECT 1 FROM pr_personal p WHERE p.repo_id=i.repo_id AND p.pr_number=pr.pr_number) OR (i.role IN ('authored','to_review') AND (i.protocol='mailing_list' OR i.synced_role IS NULL OR i.role<>i.synced_role OR lc.item_id IS NULL))) THEN 1 ELSE 0 END AS is_involved, ",
    );
    if fts_query.is_some() {
        qb.push("f.snippet AS search_snippet, f.score AS search_score, ");
    } else {
        qb.push("NULL AS search_snippet, NULL AS search_score, ");
    }
    qb.push(
        "i.created_at, i.updated_at \
         FROM items i \
         INNER JOIN repositories r ON r.id = i.repo_id \
         LEFT JOIN pr_records pr ON pr.item_id = i.id LEFT JOIN pr_list_cache lc ON lc.item_id=i.id \
         LEFT JOIN item_read_state rs ON rs.item_id = i.id \
         LEFT JOIN ( \
           SELECT \
             item_id, \
             COUNT(*) AS checks_total, \
             SUM(CASE WHEN LOWER(status) = 'completed' AND LOWER(COALESCE(conclusion, '')) IN ('success', 'neutral', 'skipped') THEN 1 ELSE 0 END) AS checks_passed, \
             SUM(CASE WHEN LOWER(status) = 'completed' AND LOWER(COALESCE(conclusion, '')) IN ('failure', 'error', 'timed_out', 'action_required', 'startup_failure') THEN 1 ELSE 0 END) AS checks_failed, \
             SUM(CASE WHEN (LOWER(status) != 'completed' AND LENGTH(TRIM(status)) > 0) OR (TRIM(status) = '' AND TRIM(COALESCE(conclusion, '')) = '') THEN 1 ELSE 0 END) AS checks_running \
           FROM pr_checks \
           GROUP BY item_id \
         ) chk ON chk.item_id = i.id ",
    );
    if fts_query.is_some() {
        qb.push("INNER JOIN fts_ranked f ON f.item_id = i.id AND f.rn = 1 ");
    }
    push_inbox_where(&mut qb, params);
    // Rank local evidence before LIMIT. A pending detail uses the listing
    // rollup, since its previously stored individual checks may be obsolete.
    const BLOCKED: &str = "upper(coalesce(pr.mergeable,pr.mergeable_state,''))='CONFLICTING'
        OR pr.review_decision='CHANGES_REQUESTED'
        OR CASE WHEN lc.detail_pending=1 THEN lc.checks_state='failing' ELSE chk.checks_failed>0 END";
    if matches!(
        params.filters.sort.as_deref(),
        Some("readiness" | "attention")
    ) {
        qb.push(" ORDER BY CASE WHEN i.status NOT IN ('open','draft') THEN 9 ");
        if params.filters.sort.as_deref() == Some("attention") {
            qb.push(
                "WHEN pr.review_requested_for_me OR i.role='to_review' THEN 0
                     WHEN i.role='authored' AND (",
            )
            .push(BLOCKED)
            .push(") THEN 1 ELSE 2 ");
        } else {
            qb.push("WHEN pr.item_id IS NULL THEN 8 WHEN pr.is_draft OR i.status='draft' THEN 7 WHEN ")
                .push(BLOCKED)
                .push(" THEN 6 ELSE
                    CASE WHEN pr.review_decision='APPROVED' OR
                         (pr.review_decision IS NULL AND pr.approval_count>0) THEN 0
                         WHEN pr.review_decision='REVIEW_REQUIRED' THEN 3 ELSE 2 END
                    + CASE WHEN lc.detail_pending=1 THEN CASE WHEN lc.checks_state='passing' THEN 0 ELSE 1 END
                           WHEN chk.checks_passed>0 AND chk.checks_running=0 THEN 0 ELSE 1 END ");
        }
        qb.push("END, i.updated_at DESC, i.id LIMIT ");
    } else {
        qb.push(match params.filters.sort.as_deref() {
            Some("oldest") => " ORDER BY i.created_at ASC, i.id LIMIT ",
            Some("smallest") => {
                " ORDER BY (pr.additions+pr.deletions) ASC NULLS LAST,i.updated_at DESC,i.id LIMIT "
            }
            Some("created") => " ORDER BY i.created_at DESC, i.updated_at DESC, i.id LIMIT ",
            Some("diff_size") => {
                " ORDER BY coalesce(pr.additions+pr.deletions,0) DESC,i.updated_at DESC,i.id LIMIT "
            }
            Some("title") => " ORDER BY i.title COLLATE NOCASE, i.updated_at DESC,i.id LIMIT ",
            _ if fts_query.is_some() => " ORDER BY f.score ASC, i.updated_at DESC, i.id ASC LIMIT ",
            _ => " ORDER BY i.updated_at DESC, i.id ASC LIMIT ",
        });
    }
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(offset);

    let rows = qb.build().fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let items = rows
        .into_iter()
        .map(inbox_item_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((items, total))
}

pub async fn get_inbox_item_summary_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
) -> Result<Option<InboxItemRow>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT
          i.id, i.repo_id, r.slug AS repo_slug, r.display_name AS repo_display_name,
          i.protocol, i.external_id, i.role, i.title, i.author_name, i.author_email,
          i.latest_revision, i.status, i.triage_state, i.snooze_until,
          lc.detail_pending, lc.checks_state AS list_checks, pr.ci_summary,
           CASE WHEN lc.detail_pending=1 THEN (SELECT d.head_sha FROM pr_diffs d
             WHERE d.item_id=i.id ORDER BY d.updated_at DESC, d.rowid DESC LIMIT 1) END AS cached_revision,
          pr.pr_number AS pr_number,
          pr.is_draft AS pr_is_draft,
          COALESCE(pr.mergeable, pr.mergeable_state) AS pr_mergeable,
          pr.review_decision AS pr_review_decision,
          pr.labels_json AS pr_labels_json,
          pr.additions AS pr_additions,
          pr.deletions AS pr_deletions,
          pr.approval_count AS pr_approval_count,
          pr.review_requested_for_me AS pr_review_requested_for_me,
          COALESCE(chk.checks_total, 0) AS pr_checks_total,
          COALESCE(chk.checks_passed, 0) AS pr_checks_passed,
          COALESCE(chk.checks_failed, 0) AS pr_checks_failed,
          COALESCE(chk.checks_running, 0) AS pr_checks_running,
          CASE
            WHEN i.protocol = 'mailing_list' THEN (SELECT COUNT(*) FROM mail_messages mm WHERE mm.item_id = i.id)
            WHEN lc.detail_pending=1 THEN lc.comment_count ELSE (SELECT COUNT(*) FROM pr_comments pc WHERE pc.item_id = i.id)
          END AS message_or_comment_count,
          rs.last_seen_updated_at AS rs_last_seen_updated_at,
          rs.last_seen_comment_count AS rs_last_seen_comment_count,
          rs.last_seen_revision AS rs_last_seen_revision,
          rs.force_unread AS rs_force_unread,
          CASE WHEN (EXISTS(SELECT 1 FROM pr_personal p WHERE p.repo_id=i.repo_id AND p.pr_number=pr.pr_number) OR (i.role IN ('authored','to_review') AND (i.protocol='mailing_list' OR i.synced_role IS NULL OR i.role<>i.synced_role OR lc.item_id IS NULL))) THEN 1 ELSE 0 END AS is_involved,
          NULL AS search_snippet,
          NULL AS search_score,
          i.created_at, i.updated_at
        FROM items i
        INNER JOIN repositories r ON r.id = i.repo_id
        LEFT JOIN pr_records pr ON pr.item_id = i.id LEFT JOIN pr_list_cache lc ON lc.item_id=i.id
        LEFT JOIN item_read_state rs ON rs.item_id = i.id
        LEFT JOIN (
          SELECT
            item_id,
            COUNT(*) AS checks_total,
            SUM(CASE WHEN LOWER(status) = 'completed' AND LOWER(COALESCE(conclusion, '')) IN ('success', 'neutral', 'skipped') THEN 1 ELSE 0 END) AS checks_passed,
            SUM(CASE WHEN LOWER(status) = 'completed' AND LOWER(COALESCE(conclusion, '')) IN ('failure', 'error', 'timed_out', 'action_required', 'startup_failure') THEN 1 ELSE 0 END) AS checks_failed,
            SUM(CASE WHEN (LOWER(status) != 'completed' AND LENGTH(TRIM(status)) > 0) OR (TRIM(status) = '' AND TRIM(COALESCE(conclusion, '')) = '') THEN 1 ELSE 0 END) AS checks_running
          FROM pr_checks
          GROUP BY item_id
        ) chk ON chk.item_id = i.id
        WHERE i.id = ?1
        "#,
    )
    .bind(item_id)
    .fetch_optional(&mut **tx)
    .await?;

    row.map(inbox_item_from_row).transpose()
}

pub async fn get_inbox_item_summary(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Option<InboxItemRow>, DbError> {
    let mut tx = pool.begin().await?;
    let out = get_inbox_item_summary_tx(&mut tx, item_id).await?;
    tx.commit().await?;
    Ok(out)
}

/// Marks an item as read (snapshotting current updated_at, comment count, and revision)
/// or explicitly unread (`force_unread = 1`).
pub async fn set_item_read_state_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    read: bool,
    now_unix_secs: i64,
) -> Result<Option<(bool, Option<i64>)>, DbError> {
    let current = sqlx::query_as::<_, (i64, String, i64)>(
        r#"
        SELECT
          i.updated_at,
          i.latest_revision,
          CASE
            WHEN i.protocol = 'mailing_list' THEN (SELECT COUNT(*) FROM mail_messages mm WHERE mm.item_id = i.id)
            ELSE MAX(
              COALESCE(lc.comment_count, 0),
              (SELECT COUNT(*) FROM pr_comments pc WHERE pc.item_id = i.id)
            )
          END AS message_or_comment_count
        FROM items i
        LEFT JOIN pr_list_cache lc ON lc.item_id = i.id
        WHERE i.id = ?1
        "#,
    )
    .bind(item_id)
    .fetch_optional(&mut **tx)
    .await?;

    let Some((updated_at, latest_revision, comment_count)) = current else {
        return Ok(None);
    };

    if read {
        sqlx::query(
            r#"
            INSERT INTO item_read_state (
              item_id, last_viewed_at, last_seen_updated_at, last_seen_comment_count, last_seen_revision, force_unread
            ) VALUES (?1, ?2, ?3, ?4, ?5, 0)
            ON CONFLICT(item_id) DO UPDATE SET
              last_viewed_at = excluded.last_viewed_at,
              last_seen_updated_at = excluded.last_seen_updated_at,
              last_seen_comment_count = excluded.last_seen_comment_count,
              last_seen_revision = excluded.last_seen_revision,
              force_unread = 0
            "#,
        )
        .bind(item_id)
        .bind(now_unix_secs)
        .bind(updated_at)
        .bind(comment_count)
        .bind(&latest_revision)
        .execute(&mut **tx)
        .await?;
        Ok(Some((false, Some(updated_at))))
    } else {
        sqlx::query(
            r#"
            INSERT INTO item_read_state (
              item_id, last_viewed_at, last_seen_updated_at, last_seen_comment_count, last_seen_revision, force_unread
            ) VALUES (?1, ?2, 0, 0, '', 1)
            ON CONFLICT(item_id) DO UPDATE SET
              force_unread = 1
            "#,
        )
        .bind(item_id)
        .bind(now_unix_secs)
        .execute(&mut **tx)
        .await?;
        let seen = sqlx::query_scalar::<_, i64>(
            "SELECT last_seen_updated_at FROM item_read_state WHERE item_id = ?1",
        )
        .bind(item_id)
        .fetch_optional(&mut **tx)
        .await?
        .filter(|&v| v > 0);
        Ok(Some((true, seen)))
    }
}

pub async fn list_pinned_repo_tiles(
    pool: &SqlitePool,
    now_unix_secs: i64,
) -> Result<Vec<PinnedRepoTileRow>, DbError> {
    let sql = format!(
        r#"
        SELECT
          r.pinned_slot AS slot,
          r.id AS repo_id,
          r.slug,
          r.display_name,
          r.protocol,
          COALESCE(SUM(CASE
            WHEN i.role = 'to_review'
              AND (i.triage_state = 'inbox' OR (i.triage_state = 'snoozed' AND i.snooze_until IS NOT NULL AND i.snooze_until <= ?1))
            THEN 1 ELSE 0 END), 0) AS to_review_count,
          COALESCE(SUM(CASE
            WHEN i.role = 'authored'
              AND (i.triage_state = 'inbox' OR (i.triage_state = 'snoozed' AND i.snooze_until IS NOT NULL AND i.snooze_until <= ?1))
            THEN 1 ELSE 0 END), 0) AS authored_count,
          COALESCE(SUM(CASE
            WHEN i.triage_state = 'inbox' OR (i.triage_state = 'snoozed' AND i.snooze_until IS NOT NULL AND i.snooze_until <= ?1)
            THEN 1 ELSE 0 END), 0) AS active_count,
          COALESCE(SUM(CASE
            WHEN {SNOOZED_UNEXPIRED_PRED}
            THEN 1 ELSE 0 END), 0) AS snoozed_count,
          COALESCE(SUM(CASE WHEN i.triage_state = 'archived' THEN 1 ELSE 0 END), 0) AS archived_count,
          COALESCE(SUM(CASE WHEN i.triage_state = 'muted' THEN 1 ELSE 0 END), 0) AS muted_count,
          (
            SELECT COUNT(*)
            FROM pr_checks c
            INNER JOIN items ci ON ci.id = c.item_id
            WHERE ci.repo_id = r.id
              AND (ci.triage_state = 'inbox' OR (ci.triage_state = 'snoozed' AND ci.snooze_until IS NOT NULL AND ci.snooze_until <= ?1))
              AND LOWER(COALESCE(c.conclusion, '')) IN ('failure', 'error', 'timed_out', 'action_required', 'startup_failure')
          ) AS failing_checks_count,
          (
            SELECT MAX(s.last_synced_at)
            FROM subscriptions s
            WHERE s.repo_id = r.id
          ) AS last_synced_at
        FROM repositories r
        LEFT JOIN items i ON i.repo_id = r.id AND i.status <> 'local_snapshot'
        WHERE r.pinned_slot IS NOT NULL
        GROUP BY r.id
        ORDER BY r.pinned_slot ASC
        "#
    );

    let rows = sqlx::query(&sql)
        .bind(now_unix_secs)
        .fetch_all(pool)
        .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let protocol_raw: String = row.try_get("protocol")?;
        out.push(PinnedRepoTileRow {
            slot: row.try_get("slot")?,
            repo_id: row.try_get("repo_id")?,
            slug: row.try_get("slug")?,
            display_name: row.try_get("display_name")?,
            protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
            to_review_count: non_neg_u64(row.try_get("to_review_count")?),
            authored_count: non_neg_u64(row.try_get("authored_count")?),
            active_count: non_neg_u64(row.try_get("active_count")?),
            snoozed_count: non_neg_u64(row.try_get("snoozed_count")?),
            archived_count: non_neg_u64(row.try_get("archived_count")?),
            muted_count: non_neg_u64(row.try_get("muted_count")?),
            failing_checks_count: non_neg_u64(row.try_get("failing_checks_count")?),
            last_synced_at: row.try_get("last_synced_at")?,
        });
    }
    Ok(out)
}

fn push_inbox_where(qb: &mut QueryBuilder<'_, Sqlite>, params: &InboxQueryParams) {
    let mut has_cond = false;
    let mut sep = |qb: &mut QueryBuilder<'_, Sqlite>| {
        if has_cond {
            qb.push(" AND ");
        } else {
            qb.push("WHERE ");
            has_cond = true;
        }
    };

    sep(qb);
    qb.push("i.status <> 'local_snapshot'");
    match params.view {
        InboxView::All => {}
        InboxView::Involved => {
            sep(qb);
            // Membership can overlap. EXISTS preserves one row and the requested
            // ordering across all three personal scopes, including in COUNT.
            qb.push("(EXISTS(SELECT 1 FROM pr_personal p WHERE p.repo_id=i.repo_id AND p.pr_number=pr.pr_number) OR (i.role IN ('authored','to_review') AND (i.protocol='mailing_list' OR i.synced_role IS NULL OR i.role<>i.synced_role OR lc.item_id IS NULL)))");
        }
        InboxView::ToReview => {
            sep(qb);
            qb.push("i.role = 'to_review'");
        }
        InboxView::Authored => {
            sep(qb);
            qb.push("i.role = 'authored'");
        }
    }

    if let Some(ref repo_id) = params.repo_id {
        sep(qb);
        qb.push("i.repo_id = ");
        qb.push_bind(repo_id.clone());
    }

    if params.filters.open_only {
        sep(qb);
        qb.push("i.protocol = 'github_pr' AND i.status IN ('open','draft')");
    }
    if let Some(number) = params.filters.pr_number {
        sep(qb);
        qb.push("i.protocol = 'github_pr' AND i.external_id = ")
            .push_bind(format!("pr:{number}"));
    }
    let f = &params.filters;
    for author in f.author.iter().chain(&f.authors) {
        sep(qb);
        qb.push("instr(lower(i.author_name || ' ' || coalesce(i.author_email,'') || ' ' || coalesce(pr.author_login,'')), lower(")
            .push_bind(author.clone()).push(")) > 0");
    }
    for repo in &f.repos {
        sep(qb);
        qb.push("instr(lower(r.slug || ' ' || r.display_name), lower(")
            .push_bind(repo.clone())
            .push("))>0");
    }
    if let Some(path) = &f.path {
        sep(qb);
        qb.push("(EXISTS (SELECT 1 FROM json_each(lc.paths_json) WHERE instr(lower(value),lower(")
            .push_bind(path.clone())
            .push("))>0) OR i.id IN (SELECT value FROM json_each(")
            .push_bind(f.path_item_ids_json.clone())
            .push(")))");
    }
    // Picker entries are exact names. Text qualifiers retain substring matching.
    for label in &f.exact_labels {
        sep(qb);
        qb.push("EXISTS (SELECT 1 FROM json_each(pr.labels_json) WHERE value = ")
            .push_bind(label.clone())
            .push(" COLLATE NOCASE)");
    }
    for label in &f.labels {
        sep(qb);
        qb.push("EXISTS (SELECT 1 FROM json_each(pr.labels_json) WHERE instr(lower(value),lower(")
            .push_bind(label.clone())
            .push("))>0)");
    }
    if let Some(draft) = f.draft {
        sep(qb);
        qb.push("pr.is_draft=").push_bind(draft);
    }
    if let Some(conflict) = f.conflict {
        sep(qb);
        qb.push("pr.item_id IS NOT NULL AND (upper(coalesce(pr.mergeable,pr.mergeable_state,''))='CONFLICTING')=").push_bind(conflict);
    }
    if let Some(review) = &f.review {
        sep(qb);
        qb.push("pr.item_id IS NOT NULL AND CASE WHEN pr.review_decision IN ('APPROVED','CHANGES_REQUESTED','REVIEW_REQUIRED') THEN lower(pr.review_decision) WHEN pr.approval_count>0 THEN 'approved' WHEN pr.review_requested_for_me OR i.role='to_review' THEN 'review_required' END=").push_bind(review.clone());
    }
    if !f.checks.is_empty() {
        sep(qb);
        qb.push("pr.item_id IS NOT NULL AND CASE WHEN lc.detail_pending=1 THEN lc.checks_state
            WHEN EXISTS (SELECT 1 FROM pr_checks x WHERE x.item_id=i.id AND lower(x.conclusion) IN ('failure','error','timed_out','action_required','startup_failure') AND lower(x.status)='completed') THEN 'failing'
            WHEN EXISTS (SELECT 1 FROM pr_checks x WHERE x.item_id=i.id AND lower(x.status)!='completed') THEN 'running'
            WHEN EXISTS (SELECT 1 FROM pr_checks x WHERE x.item_id=i.id AND lower(x.conclusion) IN ('success','neutral','skipped')) THEN 'passing'
            ELSE 'none' END IN (");
        let mut vals = qb.separated(",");
        for value in &f.checks {
            vals.push_bind(value.clone());
        }
        qb.push(")");
    }

    if f.unread_only {
        sep(qb);
        qb.push(
            "(CASE \
               WHEN rs.item_id IS NULL THEN (EXISTS(SELECT 1 FROM pr_personal p WHERE p.repo_id=i.repo_id AND p.pr_number=pr.pr_number) OR (i.role IN ('authored','to_review') AND (i.protocol='mailing_list' OR i.synced_role IS NULL OR i.role<>i.synced_role OR lc.item_id IS NULL))) \
               WHEN rs.force_unread = 1 THEN 1 \
               ELSE ( \
                 (CASE WHEN i.protocol = 'mailing_list' THEN (SELECT COUNT(*) FROM mail_messages mm WHERE mm.item_id = i.id) WHEN lc.detail_pending=1 THEN lc.comment_count ELSE (SELECT COUNT(*) FROM pr_comments pc WHERE pc.item_id = i.id) END) > rs.last_seen_comment_count \
                 OR (rs.last_seen_revision <> '' AND i.latest_revision <> '' AND i.latest_revision <> rs.last_seen_revision) \
               ) \
             END) = 1",
        );
    }

    match params.triage {
        InboxTriageFilter::Active => {
            sep(qb);
            qb.push(
                "(i.triage_state = 'inbox' OR (i.triage_state = 'snoozed' AND i.snooze_until IS NOT NULL AND i.snooze_until <= ",
            );
            qb.push_bind(params.now_unix_secs);
            qb.push("))");
        }
        InboxTriageFilter::Snoozed => {
            sep(qb);
            qb.push("(i.triage_state = 'snoozed' AND (i.snooze_until IS NULL OR i.snooze_until > ");
            qb.push_bind(params.now_unix_secs);
            qb.push("))");
        }
        InboxTriageFilter::Muted => {
            sep(qb);
            qb.push("i.triage_state = 'muted'");
        }
        InboxTriageFilter::Archived => {
            sep(qb);
            qb.push("i.triage_state = 'archived'");
        }
        InboxTriageFilter::All => {}
    }
}

/// Lightweight metadata row for stored GitHub PR diffs (omits `raw_diff` body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrDiffMetaRow {
    pub item_id: String,
    pub head_sha: String,
    pub base_sha: String,
    pub base_ref: String,
    pub updated_at: i64,
}

pub async fn list_pr_diff_metas(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<PrDiffMetaRow>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT item_id, head_sha, base_sha, base_ref, updated_at
        FROM pr_diffs
        WHERE item_id = ?1
        ORDER BY updated_at ASC, head_sha ASC
        "#,
    )
    .bind(item_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(PrDiffMetaRow {
            item_id: row.try_get("item_id")?,
            head_sha: row.try_get("head_sha")?,
            base_sha: row.try_get("base_sha")?,
            base_ref: row.try_get("base_ref")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

fn non_neg_u64(v: i64) -> u64 {
    u64::try_from(v.max(0)).unwrap_or(0)
}

fn repo_from_row(row: sqlx::sqlite::SqliteRow) -> Result<RepositoryRecord, DbError> {
    let protocol_raw: String = row.try_get("protocol")?;
    Ok(RepositoryRecord {
        id: row.try_get("id")?,
        slug: row.try_get("slug")?,
        display_name: row.try_get("display_name")?,
        protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
        local_git_path: row.try_get("local_git_path")?,
        pinned_slot: row.try_get("pinned_slot")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn subscription_from_row(row: sqlx::sqlite::SqliteRow) -> Result<SubscriptionRecord, DbError> {
    let enabled: i64 = row.try_get("enabled")?;
    Ok(SubscriptionRecord {
        id: row.try_get("id")?,
        repo_id: row.try_get("repo_id")?,
        kind: row.try_get("kind")?,
        query: row.try_get("query")?,
        enabled: enabled != 0,
        last_synced_at: row.try_get("last_synced_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn inbox_item_from_row(row: sqlx::sqlite::SqliteRow) -> Result<InboxItemRow, DbError> {
    let protocol_raw: String = row.try_get("protocol")?;
    let protocol = ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?;
    let role_raw: String = row.try_get("role")?;
    let triage_raw: String = row.try_get("triage_state")?;
    let status: String = row.try_get("status")?;
    let pr_number_opt: Option<i64> = row.try_get("pr_number")?;
    let is_pr = protocol == ProtocolKind::GithubPr && pr_number_opt.is_some();
    let detail_pending: Option<bool> = row.try_get("detail_pending")?;
    let pending = detail_pending == Some(true);

    let (
        pr_number,
        is_draft,
        has_conflicts,
        review_decision,
        labels_json,
        additions,
        deletions,
        checks_state,
        checks_passed,
        checks_total,
        approval_count,
        review_requested_for_me,
    ) = if is_pr {
        let num = pr_number_opt.map(non_neg_u64);
        let pr_is_draft: i64 = row.try_get::<Option<i64>, _>("pr_is_draft")?.unwrap_or(0);
        let draft = Some(pr_is_draft != 0 || status.eq_ignore_ascii_case("draft"));
        let mergeable: Option<String> = row.try_get("pr_mergeable")?;
        let conflicts = Some(
            mergeable
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("CONFLICTING")),
        );
        let decision: Option<String> = row
            .try_get::<Option<String>, _>("pr_review_decision")?
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let labels_raw: String = row
            .try_get::<Option<String>, _>("pr_labels_json")?
            .unwrap_or_else(|| "[]".to_owned());
        let additions = Some(non_neg_u64(
            row.try_get::<Option<i64>, _>("pr_additions")?.unwrap_or(0),
        ));
        let deletions = Some(non_neg_u64(
            row.try_get::<Option<i64>, _>("pr_deletions")?.unwrap_or(0),
        ));
        let total = non_neg_u64(row.try_get("pr_checks_total")?);
        let passed = non_neg_u64(row.try_get("pr_checks_passed")?);
        let failed = non_neg_u64(row.try_get("pr_checks_failed")?);
        let running = non_neg_u64(row.try_get("pr_checks_running")?);
        let state = if pending {
            match row.try_get::<String, _>("list_checks")?.as_str() {
                "passing" => PrChecksState::Passing,
                "failing" => PrChecksState::Failing,
                "running" => PrChecksState::Running,
                _ => PrChecksState::None,
            }
        } else if total == 0 {
            PrChecksState::None
        } else if failed > 0 {
            PrChecksState::Failing
        } else if running > 0 {
            PrChecksState::Running
        } else if passed > 0 {
            PrChecksState::Passing
        } else {
            PrChecksState::None
        };
        let approvals = Some(non_neg_u64(
            row.try_get::<Option<i64>, _>("pr_approval_count")?
                .unwrap_or(0),
        ));
        let requested_i64: i64 = row
            .try_get::<Option<i64>, _>("pr_review_requested_for_me")?
            .unwrap_or(0);
        (
            num,
            draft,
            conflicts,
            decision,
            Some(labels_raw),
            additions,
            deletions,
            Some(state),
            (!pending).then_some(passed),
            (!pending).then_some(total),
            approvals,
            Some(requested_i64 != 0),
        )
    } else {
        (
            None, None, None, None, None, None, None, None, None, None, None, None,
        )
    };

    let latest_revision: String = row.try_get("latest_revision")?;
    let updated_at: i64 = row.try_get("updated_at")?;
    let message_or_comment_count = non_neg_u64(row.try_get("message_or_comment_count")?);
    let rs_last_seen_updated_at: Option<i64> = row.try_get("rs_last_seen_updated_at")?;
    let rs_last_seen_comment_count: Option<i64> = row.try_get("rs_last_seen_comment_count")?;
    let rs_last_seen_revision: Option<String> = row.try_get("rs_last_seen_revision")?;
    let rs_force_unread: Option<i64> = row.try_get("rs_force_unread")?;
    let is_involved: i64 = row.try_get("is_involved")?;

    let (has_unread_updates, unread_comment_count, has_new_commits, last_seen_updated_at) =
        match rs_last_seen_updated_at {
            None => {
                if is_involved != 0 {
                    (true, message_or_comment_count, false, None)
                } else {
                    (false, 0, false, None)
                }
            }
            Some(seen_updated) => {
                let seen_comments = non_neg_u64(rs_last_seen_comment_count.unwrap_or(0));
                let unread_comments = message_or_comment_count.saturating_sub(seen_comments);
                let seen_rev = rs_last_seen_revision.as_deref().unwrap_or("");
                let new_commits = !seen_rev.is_empty()
                    && !latest_revision.is_empty()
                    && latest_revision != seen_rev;
                let force_unread = rs_force_unread.unwrap_or(0) != 0;
                // Only treat actual discussion additions, new revisions, or explicit
                // unread markers as new activity; bare `updated_at` bumps (e.g. bot
                // comment edits or label/CI metadata updates) should not re-trigger unread.
                let has_unread = force_unread || unread_comments > 0 || new_commits;
                (
                    has_unread,
                    unread_comments,
                    new_commits,
                    (seen_updated > 0).then_some(seen_updated),
                )
            }
        };

    Ok(InboxItemRow {
        detail_pending,
        cached_revision: row.try_get("cached_revision")?,
        id: row.try_get("id")?,
        repo_id: row.try_get("repo_id")?,
        repo_slug: row.try_get("repo_slug")?,
        repo_display_name: row.try_get("repo_display_name")?,
        protocol,
        external_id: row.try_get("external_id")?,
        role: ItemRole::from_str(&role_raw).map_err(DbError::InvalidData)?,
        title: row.try_get("title")?,
        author_name: row.try_get("author_name")?,
        author_email: row.try_get("author_email")?,
        latest_revision,
        status,
        triage_state: TriageState::from_str(&triage_raw).map_err(DbError::InvalidData)?,
        snooze_until: row.try_get("snooze_until")?,
        ci_summary: row.try_get("ci_summary")?,
        message_or_comment_count,
        search_snippet: row.try_get("search_snippet")?,
        search_score: row.try_get("search_score")?,
        pr_number,
        is_draft,
        has_conflicts,
        review_decision,
        labels_json,
        additions,
        deletions,
        checks_state,
        checks_passed,
        checks_total,
        approval_count,
        review_requested_for_me,
        has_unread_updates,
        unread_comment_count,
        has_new_commits,
        last_seen_updated_at,
        created_at: row.try_get("created_at")?,
        updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    #[tokio::test]
    async fn read_state_ignores_metadata_updated_at_and_list_cache_count_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("unread.db"))
            .await
            .expect("open db");
        let pool = db.pool();

        sqlx::query(
            "INSERT INTO repositories(id, slug, display_name, protocol, created_at, updated_at)
             VALUES('r1', 'org/repo', 'repo', 'github_pr', 100, 100)",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO items(id, repo_id, protocol, external_id, role, synced_role, title, author_name, latest_revision, status, triage_state, created_at, updated_at)
             VALUES('i1', 'r1', 'github_pr', 'pr:242626', 'authored', 'authored', 'Test PR', 'alice', 'sha1', 'open', 'inbox', 100, 200)",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pr_records(item_id, pr_number, base_ref, head_ref, head_sha, body_markdown, updated_at)
             VALUES('i1', 242626, 'main', 'feat', 'sha1', 'body', 200)",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pr_personal(repo_id, pr_number, scope) VALUES('r1', 242626, 'authored')",
        )
        .execute(pool)
        .await
        .unwrap();
        // Simulate GraphQL list count (27) exceeding materialized pr_comments rows (24) while detail_pending = 0.
        sqlx::query(
            "INSERT INTO pr_list_cache(item_id, fingerprint, paths_json, checks_state, comment_count, detail_pending)
             VALUES('i1', 'fp1', '[]', 'passing', 27, 0)",
        )
        .execute(pool)
        .await
        .unwrap();
        for idx in 0..24 {
            sqlx::query(
                "INSERT INTO pr_comments(id, item_id, external_comment_id, author_login, body_markdown, created_at, updated_at)
                 VALUES(?1, 'i1', ?1, 'bob', 'note', 150, 150)",
            )
            .bind(format!("c-{idx}"))
            .execute(pool)
            .await
            .unwrap();
        }

        // Mark item as read while detail_pending = 0.
        let mut tx = db.begin_immediate().await.unwrap();
        let res = set_item_read_state_tx(&mut tx, "i1", true, 300)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert!(!res.0);

        // Simulate a background sync bumping updated_at (e.g. bot edit / label) and setting detail_pending = 1
        // with the same 27 GraphQL comment_count and same revision.
        sqlx::query("UPDATE items SET updated_at = 400 WHERE id = 'i1'")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE pr_list_cache SET detail_pending = 1 WHERE item_id = 'i1'")
            .execute(pool)
            .await
            .unwrap();

        let query = |unread_only: bool| InboxQueryParams {
            view: InboxView::Involved,
            triage: InboxTriageFilter::Active,
            repo_id: None,
            q: None,
            filters: InboxFilters {
                unread_only,
                ..InboxFilters::default()
            },
            limit: 50,
            offset: 0,
            now_unix_secs: 500,
        };

        let (rows, _) = query_inbox(pool, &query(false)).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].has_unread_updates);
        assert_eq!(rows[0].unread_comment_count, 0);
        assert!(!rows[0].has_new_commits);

        let (unread_rows, _) = query_inbox(pool, &query(true)).await.unwrap();
        assert!(unread_rows.is_empty());

        // A real new comment (28) must trigger unread_comment_count = 1.
        sqlx::query("UPDATE pr_list_cache SET comment_count = 28 WHERE item_id = 'i1'")
            .execute(pool)
            .await
            .unwrap();
        let (unread_rows, _) = query_inbox(pool, &query(true)).await.unwrap();
        assert_eq!(unread_rows.len(), 1);
        assert!(unread_rows[0].has_unread_updates);
        assert_eq!(unread_rows[0].unread_comment_count, 1);

        // Reset comment_count back to 27, then push a new commit revision -> must trigger has_new_commits.
        sqlx::query("UPDATE pr_list_cache SET comment_count = 27 WHERE item_id = 'i1'")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE items SET latest_revision = 'sha2' WHERE id = 'i1'")
            .execute(pool)
            .await
            .unwrap();
        let (unread_rows, _) = query_inbox(pool, &query(true)).await.unwrap();
        assert_eq!(unread_rows.len(), 1);
        assert!(unread_rows[0].has_unread_updates);
        assert!(unread_rows[0].has_new_commits);

        db.close().await;
    }
}
