use std::collections::HashSet;

use coranto_core::inbox::{PrPageRequest, PrPageResponse};
use coranto_core::{ItemRole, ProtocolKind};
use coranto_db::inbox::mark_subscription_synced_guarded_tx;
use coranto_db::{CachedPrSyncState, Database, RepositoryRecord, SubscriptionRecord};
use coranto_github::{GhClient, GithubError, GithubRepoSlug, PullRequestSummary};
use tokio_util::sync::CancellationToken;

use crate::error::HttpError;
use crate::session::unix_secs_now;

use super::SyncManager;

pub(crate) const PAGE_TTL: i64 = 300;
pub(crate) const CURSOR_TTL: i64 = 1800;
pub(crate) const PAGE_RETENTION: i64 = 86400;

pub(crate) fn page_key(repo: &RepositoryRecord, request: &PrPageRequest) -> Result<String, String> {
    let mut req = request.clone();
    req.refresh = false;
    if req.sort.as_deref() == Some("updated") {
        req.sort = None;
    }
    req.labels.sort();
    Ok(coranto_db::sha256_hex(
        &serde_json::to_string(&("repository-label-v1", &repo.slug, &req))
            .map_err(|e| e.to_string())?,
    ))
}

pub(crate) struct PageLoad {
    pub page: PrPageResponse,
    pub(crate) changed: u64,
    pub(crate) fetched_at: u64,
}

pub(crate) async fn cached_page(
    db: &Database,
    repo: &RepositoryRecord,
    key: &str,
    max_age: i64,
) -> Result<Option<PageLoad>, String> {
    let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
    let row = sqlx::query_as::<_, (String, i64)>(
        "SELECT result, fetched_at FROM pr_pages
         WHERE repo_id=? AND scope=? AND fetched_at>? AND fetched_at<=?",
    )
    .bind(&repo.id)
    .bind(key)
    .bind(now - max_age)
    .bind(now)
    .fetch_optional(db.pool())
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.and_then(|(raw, fetched)| {
        let mut page = serde_json::from_str::<PrPageResponse>(&raw).ok()?;
        page.cached = true;
        Some(PageLoad {
            page,
            changed: 0,
            fetched_at: u64::try_from(fetched).ok()?,
        })
    }))
}

impl SyncManager {
    // Local reads never queue behind the network lock, even for an expired catalog.
    pub(crate) async fn cached_labels(
        db: &Database,
        repo: &RepositoryRecord,
    ) -> Result<Option<(Vec<coranto_core::inbox::PrLabelDto>, i64)>, GithubError> {
        Ok(sqlx::query_as::<_, (String, i64)>(
            "SELECT result, fetched_at FROM pr_pages WHERE repo_id=? AND scope=?",
        )
        .bind(&repo.id)
        .bind(format!("labels:v1:{}", repo.slug))
        .fetch_optional(db.pool())
        .await
        .map_err(coranto_db::DbError::from)?
        .and_then(|(raw, fetched)| {
            serde_json::from_str::<Vec<coranto_core::inbox::PrLabelDto>>(&raw)
                .ok()
                .map(|rows| (rows, fetched))
        }))
    }

    pub(crate) async fn cached_observed_label_colors(
        db: &Database,
        repo: &RepositoryRecord,
    ) -> Result<std::collections::BTreeMap<String, String>, GithubError> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT result FROM pr_pages WHERE repo_id=? AND scope=?",
        )
        .bind(&repo.id)
        .bind(format!("labels:observed:v1:{}", repo.slug))
        .fetch_optional(db.pool())
        .await
        .map_err(coranto_db::DbError::from)?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default())
    }

    pub(crate) async fn merge_observed_label_colors_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        repo: &RepositoryRecord,
        colors: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), GithubError> {
        if colors.is_empty() {
            return Ok(());
        }
        let key = format!("labels:observed:v1:{}", repo.slug);
        let mut merged: std::collections::BTreeMap<String, String> =
            sqlx::query_scalar::<_, String>(
                "SELECT result FROM pr_pages WHERE repo_id=? AND scope=?",
            )
            .bind(&repo.id)
            .bind(&key)
            .fetch_optional(&mut **tx)
            .await
            .map_err(coranto_db::DbError::from)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut changed = false;
        for (name, color) in colors {
            if merged.get(name) != Some(color) {
                merged.insert(name.clone(), color.clone());
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT OR REPLACE INTO pr_pages(repo_id,scope,result,fetched_at) VALUES(?,?,?,?)",
        )
        .bind(&repo.id)
        .bind(key)
        .bind(serde_json::to_string(&merged)?)
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(coranto_db::DbError::from)?;
        Ok(())
    }

    pub(crate) async fn merge_observed_label_colors(
        db: &Database,
        repo: &RepositoryRecord,
        colors: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), GithubError> {
        if colors.is_empty() {
            return Ok(());
        }
        let mut tx = db.begin_immediate().await.map_err(GithubError::from)?;
        Self::merge_observed_label_colors_tx(&mut tx, repo, colors).await?;
        tx.commit().await.map_err(coranto_db::DbError::from)?;
        Ok(())
    }

    /// Cache the entire catalog, independent of search terms and short-lived PR cursors.
    pub(crate) async fn label_catalog(
        &self,
        db: &Database,
        client: &GhClient,
        repo: &RepositoryRecord,
        shutdown: CancellationToken,
    ) -> Result<Vec<coranto_core::inbox::PrLabelDto>, GithubError> {
        let slug = GithubRepoSlug::parse(&repo.slug)?;
        let key = format!("labels:v1:{}", repo.slug);
        let lock = self.detail_lock(&format!("labels:{}", repo.id));
        let _permit = lock.lock().await;
        let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let cached = Self::cached_labels(db, repo).await?;
        if let Some((rows, fetched)) = &cached {
            if *fetched > now - 86400 {
                return Ok(rows.clone());
            }
        }
        let labels = match client.labels(&slug, shutdown).await {
            Ok(labels) => labels,
            Err(e @ GithubError::Cancelled(_)) => return Err(e),
            Err(e) => return cached.map(|(rows, _)| rows).ok_or(e),
        };
        sqlx::query(
            "INSERT OR REPLACE INTO pr_pages(repo_id,scope,result,fetched_at) VALUES(?,?,?,?)",
        )
        .bind(&repo.id)
        .bind(key)
        .bind(serde_json::to_string(&labels)?)
        .bind(now)
        .execute(db.pool())
        .await
        .map_err(coranto_db::DbError::from)?;
        Ok(labels)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn load_page(
        &self,
        db: &Database,
        client: &GhClient,
        repo: &RepositoryRecord,
        req: PrPageRequest,
        max_age: i64,
        shutdown: CancellationToken,
        processed_prs: &mut HashSet<u64>,
    ) -> Result<PageLoad, String> {
        let slug = GithubRepoSlug::parse(&repo.slug).map_err(|e| e.to_string())?;
        let key = page_key(repo, &req)?;
        let lock = self.detail_lock(&format!("page:{}:{key}", repo.id));
        let _permit = lock.lock().await;
        // Recheck under the lock. The browser and the scheduler often race on startup.
        if !req.refresh {
            if let Some(page) = cached_page(db, repo, &key, max_age).await? {
                return Ok(page);
            }
        }
        let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let page = client
            .open_pr_page(&slug, &req, shutdown.clone())
            .await
            .map_err(|e| e.to_string())?;
        if page.next.is_some() && page.next == req.cursor {
            return Err("GitHub 返回重复的 PR 分页游标".into());
        }
        let result = PrPageResponse {
            total: page.total as u32,
            next: page.next,
            cached: false,
            count: page.entries.len() as u32,
            limited: page.limited,
        };
        let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
        let changed = self
            .store_listings(
                &mut tx,
                repo,
                &page.viewer,
                page.entries,
                false,
                &shutdown,
                processed_prs,
            )
            .await?;
        sqlx::query(
            "INSERT OR REPLACE INTO pr_pages(repo_id,scope,result,fetched_at) VALUES(?,?,?,?)",
        )
        .bind(&repo.id)
        .bind(key)
        .bind(serde_json::to_string(&result).map_err(|e| e.to_string())?)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        // Evict only cursor metadata. Never remove PRs, drafts, or the fallback catalog.
        sqlx::query(
            "DELETE FROM pr_pages WHERE repo_id=?1 AND scope NOT LIKE 'labels:%'
             AND (fetched_at<=?2 OR scope IN (SELECT scope FROM pr_pages
               WHERE repo_id=?1 AND scope NOT LIKE 'labels:%'
               ORDER BY fetched_at DESC, rowid DESC LIMIT -1 OFFSET 256))",
        )
        .bind(&repo.id)
        .bind(now - PAGE_RETENTION)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(PageLoad {
            page: result,
            changed,
            fetched_at: now as u64,
        })
    }
}

// A listing never replaces a discussion, Diff or review draft. A changed
// fingerprint invalidates the detailed snapshot without deleting history.
pub(super) async fn cache_listing(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    repo: &RepositoryRecord,
    entry: coranto_github::cli::PrListing,
    role: ItemRole,
    requested: bool,
) -> Result<bool, coranto_db::DbError> {
    use coranto_db::{
        sha256_hex,
        store::{get_pr_record_tx, upsert_pr_record_tx, upsert_synced_item_tx},
        ItemRecord, PrRecord,
    };
    let pr = entry.summary;
    let status = pr_summary_status(&pr);
    let external_id = format!("pr:{}", pr.number);
    let id = format!(
        "item-{}",
        &sha256_hex(&format!("gh-item:{}:{external_id}", repo.id))[..16]
    );
    let fingerprint = sha256_hex(
        &serde_json::json!([
            pr.updated_at,
            pr.title,
            pr.author_login,
            status,
            entry.head_sha,
            entry.base_sha,
            entry.mergeable,
            entry.review_decision,
            entry.labels,
            entry.checks,
            entry.comments,
            role,
            requested,
            entry.base_ref,
            entry.head_ref,
            entry.author_name,
            entry.paths,
            entry.additions,
            entry.deletions
        ])
        .to_string(),
    );
    let existing = sqlx::query_as::<_, (String, i64, Option<String>, String)>(
        "SELECT i.id, i.updated_at, c.fingerprint, i.status
         FROM items i LEFT JOIN pr_list_cache c ON i.id=c.item_id
         WHERE i.repo_id=? AND i.external_id=?",
    )
    .bind(&repo.id)
    .bind(&external_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((_, updated, key, old_status)) = &existing {
        if *updated > pr.updated_at
            || (*updated == pr.updated_at
                && key.as_ref() == Some(&fingerprint)
                && *old_status == status)
        {
            return Ok(false);
        }
    }
    let item_id = upsert_synced_item_tx(
        tx,
        &ItemRecord {
            id,
            repo_id: repo.id.clone(),
            protocol: ProtocolKind::GithubPr,
            external_id,
            role,
            title: pr.title,
            author_name: entry.author_name.unwrap_or_else(|| pr.author_login.clone()),
            author_email: None,
            latest_revision: entry.head_sha.clone(),
            status,
            triage_state: coranto_core::TriageState::Inbox,
            snooze_until: None,
            created_at: entry.created_at,
            updated_at: pr.updated_at,
        },
    )
    .await?;
    let old = get_pr_record_tx(tx, &item_id).await?;
    // Before the listing index existed, the daemon stored full snapshots.
    // Reuse them when their revision, remote activity and CI still match.
    let mut reuse = false;
    if existing
        .as_ref()
        .is_some_and(|(_, _, key, _)| key.is_none())
    {
        if let Some(old) = old.as_ref() {
            let ci = match old
                .ci_summary
                .as_deref()
                .and_then(|v| v.split_whitespace().next())
            {
                Some("passed") => "passing",
                Some("failed") => "failing",
                Some("pending") => "running",
                _ => "none",
            };
            reuse = old.head_sha==entry.head_sha && old.base_sha==entry.base_sha
                && old.updated_at==pr.updated_at && ci==entry.checks
                && sqlx::query_scalar::<_,bool>(
                    "SELECT EXISTS(SELECT 1 FROM pr_diffs WHERE item_id=? AND head_sha=? AND base_sha=?)"
                ).bind(&item_id).bind(&entry.head_sha).bind(&entry.base_sha)
                 .fetch_one(&mut **tx).await?;
        }
    }
    let approvals = old
        .as_ref()
        .filter(|_| reuse)
        .map_or(0, |v| v.approval_count);
    let ci_summary = old
        .as_ref()
        .filter(|_| reuse)
        .and_then(|v| v.ci_summary.clone())
        .unwrap_or_else(|| entry.checks.to_owned());
    upsert_pr_record_tx(
        tx,
        &PrRecord {
            item_id: item_id.clone(),
            pr_number: i64::try_from(pr.number)
                .map_err(|_| coranto_db::DbError::InvalidData("PR number overflow".into()))?,
            author_login: pr.author_login,
            base_ref: entry.base_ref,
            base_sha: entry.base_sha,
            head_ref: entry.head_ref,
            head_sha: entry.head_sha,
            mergeable_state: entry.mergeable.clone(),
            mergeable: entry.mergeable,
            ci_summary: Some(ci_summary),
            body_markdown: old.map(|v| v.body_markdown).unwrap_or_default(),
            updated_at: pr.updated_at,
            is_draft: pr.is_draft,
            review_decision: entry.review_decision,
            additions: entry.additions,
            deletions: entry.deletions,
            labels_json: serde_json::json!(entry.labels).to_string(),
            approval_count: approvals,
            review_requested_for_me: requested,
        },
    )
    .await?;
    sqlx::query(
        "INSERT INTO pr_list_cache(item_id,fingerprint,paths_json,checks_state,comment_count,detail_pending)
         VALUES(?,?,?,?,?,?) ON CONFLICT(item_id) DO UPDATE SET fingerprint=excluded.fingerprint,
         paths_json=excluded.paths_json,checks_state=excluded.checks_state,
         comment_count=excluded.comment_count,detail_pending=excluded.detail_pending"
    )
    .bind(item_id)
    .bind(fingerprint)
    .bind(serde_json::json!(entry.paths).to_string())
    .bind(entry.checks)
    .bind(entry.comments)
    .bind(!reuse)
    .execute(&mut **tx)
    .await?;
    Ok(!reuse)
}

// A concurrent change to the rule must not be stamped by a stale sync.
pub(super) async fn mark_synced(
    db: &Database,
    repo: &RepositoryRecord,
    sub: &SubscriptionRecord,
    synced_at: i64,
) -> Result<(), String> {
    let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
    mark_subscription_synced_guarded_tx(
        &mut tx, &repo.id, &sub.id, &sub.kind, &sub.query, synced_at,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

/// Maximum age (seconds) for skipping an unchanged GitHub PR snapshot on
/// incremental sync. Bounds check-run staleness because commit check runs can
/// change without bumping the PR's `updatedAt` timestamp.
pub(super) const PR_SKIP_CACHE_TTL_SECS: i64 = 300;

pub(super) fn can_skip_unchanged_pr(
    remote: &PullRequestSummary,
    cached: &CachedPrSyncState,
    synced_at: i64,
) -> bool {
    let remote_status = pr_summary_status(remote);
    let Some(last_synced_at) = cached.last_synced_at else {
        return false;
    };
    let within_ttl = synced_at >= last_synced_at
        && synced_at.saturating_sub(last_synced_at) < PR_SKIP_CACHE_TTL_SECS;
    cached.has_current_diff
        && !cached.has_pending_checks
        && within_ttl
        && remote.updated_at > 0
        && cached.updated_at >= remote.updated_at
        && cached.status.eq_ignore_ascii_case(&remote_status)
}

pub(super) fn pr_summary_status(summary: &PullRequestSummary) -> String {
    if summary.is_draft && summary.state.eq_ignore_ascii_case("OPEN") {
        "draft".to_owned()
    } else {
        summary.state.to_ascii_lowercase()
    }
}

/// Validates repository protocol against a slug when creating or updating repos.
pub fn validate_repo_slug(protocol: ProtocolKind, raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    match protocol {
        ProtocolKind::GithubPr => {
            let parsed = GithubRepoSlug::parse(trimmed)
                .map_err(|err| HttpError::bad_request("invalid_repo_slug", err.to_string()))?;
            Ok(parsed.full_name())
        }
        ProtocolKind::MailingList => {
            if trimmed.is_empty()
                || trimmed.starts_with('-')
                || trimmed.contains("..")
                || !trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
            {
                return Err(HttpError::bad_request(
                    "invalid_repo_slug",
                    format!("invalid mailing list repository slug `{raw}`"),
                ));
            }
            Ok(trimmed.to_owned())
        }
    }
}
