use coranto_core::{ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{
    get_pr_record_tx, get_repository_tx, mark_subscription_synced_tx, prune_stale_pr_checks_tx,
    prune_stale_pr_comments_tx, replace_pr_commits_tx, upsert_pr_diff_tx, upsert_pr_record_tx,
    upsert_synced_item_tx, upsert_synced_pr_check_tx, upsert_synced_pr_comment_tx,
};
use coranto_db::{
    sha256_hex, Database, ItemRecord, PrCheckRecord, PrCommentRecord, PrCommitRecord, PrDiffRecord,
    PrRecord,
};

use crate::error::GithubError;
use crate::models::FetchedPullRequest;

/// Parameters describing a single GitHub PR ingestion batch.
#[derive(Debug, Clone)]
pub struct GithubIngestRequest {
    pub repo_id: String,
    pub subscription_id: Option<String>,
    pub synced_at: i64,
}

/// Summary counters returned after committing a PR ingestion transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubIngestSummary {
    pub item_id: String,
    pub commits_count: usize,
    pub comments_upserted: usize,
    pub comments_pruned: u64,
    pub checks_upserted: usize,
    pub checks_pruned: u64,
}

/// Transactional, idempotent GitHub PR ingestor persisting into `coranto-db`.
pub struct GithubIngestor;

impl GithubIngestor {
    /// Atomically persists a fully fetched and parsed pull request into SQLite.
    ///
    /// Preserves local user state (`items.id`, `role`, `triage_state`,
    /// `snooze_until`, `created_at`, `drafts`, and `file_viewed_states`), updates
    /// comments/checks in place without duplicates, prunes stale checks, and
    /// validates `subscription_id` belongs to `repo_id`.
    pub async fn ingest_pull_request(
        db: &Database,
        req: &GithubIngestRequest,
        pr: &FetchedPullRequest,
    ) -> Result<GithubIngestSummary, GithubError> {
        Self::ingest_pull_request_with_role(db, req, pr, ItemRole::ToReview).await
    }

    /// Atomically persists a PR and its inferred role, preserving manual overrides.
    pub async fn ingest_pull_request_with_role(
        db: &Database,
        req: &GithubIngestRequest,
        pr: &FetchedPullRequest,
        initial_role: ItemRole,
    ) -> Result<GithubIngestSummary, GithubError> {
        Self::ingest_pull_request_with_options(db, req, pr, initial_role, None).await
    }

    /// Atomically persists a fully fetched PR with explicit optional override
    /// for `review_requested_for_me`. When `review_requested_for_me` is `None`,
    /// an existing stored flag on `pr_records` is preserved.
    pub async fn ingest_pull_request_with_options(
        db: &Database,
        req: &GithubIngestRequest,
        pr: &FetchedPullRequest,
        initial_role: ItemRole,
        review_requested_for_me: Option<bool>,
    ) -> Result<GithubIngestSummary, GithubError> {
        Self::ingest_snapshot(db, req, pr, initial_role, review_requested_for_me, None).await
    }

    pub async fn ingest_snapshot(
        db: &Database,
        req: &GithubIngestRequest,
        pr: &FetchedPullRequest,
        initial_role: ItemRole,
        review_requested_for_me: Option<bool>,
        expected: Option<&PrRecord>,
    ) -> Result<GithubIngestSummary, GithubError> {
        let external_id = format!("pr:{}", pr.number);
        let new_item_id = format!(
            "item-{}",
            &sha256_hex(&format!("gh-item:{}:{external_id}", req.repo_id))[..16]
        );
        let status = if pr.is_draft && pr.state.eq_ignore_ascii_case("OPEN") {
            "draft".to_owned()
        } else {
            pr.state.to_ascii_lowercase()
        };

        let mut tx = db.begin_immediate().await?;

        // The connection may have advanced while the detail request was in flight.
        if let Some(listed) = expected {
            if get_pr_record_tx(&mut tx, &listed.item_id).await?.as_ref() != Some(listed)
                || listed.head_sha != pr.head_sha
                || listed.base_sha != pr.base_sha
                || listed.updated_at > pr.updated_at
            {
                return Err(GithubError::InvalidInput(
                    "PR 已更新，请重新同步仓库".into(),
                ));
            }
        }

        let repo = get_repository_tx(&mut tx, &req.repo_id)
            .await?
            .ok_or_else(|| {
                GithubError::NotFound(format!("repository `{}` not found", req.repo_id))
            })?;
        if repo.protocol != ProtocolKind::GithubPr {
            return Err(GithubError::InvalidInput(format!(
                "repository `{}` uses protocol `{}` (expected `{}`)",
                req.repo_id,
                repo.protocol.as_str(),
                ProtocolKind::GithubPr.as_str()
            )));
        }
        let pr_slug = pr.repo.full_name();
        if !repo.slug.eq_ignore_ascii_case(&pr_slug) {
            return Err(GithubError::InvalidInput(format!(
                "PR repository `{pr_slug}` does not match repository `{}` slug `{}`",
                req.repo_id, repo.slug
            )));
        }

        let item_id = upsert_synced_item_tx(
            &mut tx,
            &ItemRecord {
                id: new_item_id,
                repo_id: req.repo_id.clone(),
                protocol: ProtocolKind::GithubPr,
                external_id,
                role: initial_role,
                title: pr.title.clone(),
                author_name: pr
                    .author_name
                    .clone()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| pr.author_login.clone()),
                author_email: None,
                latest_revision: pr.head_sha.clone(),
                status,
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: pr.created_at,
                // Track remote activity timestamp on the item so unchanged re-syncs
                // do not reorder the inbox.
                updated_at: pr.updated_at,
            },
        )
        .await?;

        let existing_review_requested = if review_requested_for_me.is_none() {
            get_pr_record_tx(&mut tx, &item_id)
                .await?
                .is_some_and(|rec| rec.review_requested_for_me)
        } else {
            false
        };
        let labels_json = serde_json::to_string(&pr.labels)?;

        upsert_pr_record_tx(
            &mut tx,
            &PrRecord {
                item_id: item_id.clone(),
                pr_number: i64::try_from(pr.number).unwrap_or(i64::MAX),
                author_login: pr.author_login.clone(),
                base_ref: pr.base_ref.clone(),
                base_sha: pr.base_sha.clone(),
                head_ref: pr.head_ref.clone(),
                head_sha: pr.head_sha.clone(),
                mergeable_state: pr.mergeable.clone(),
                ci_summary: Some(pr.ci_summary.clone()),
                body_markdown: pr.body.clone(),
                updated_at: pr.updated_at,
                is_draft: pr.is_draft,
                mergeable: pr.mergeable.clone(),
                review_decision: pr.review_decision.clone(),
                additions: i64::try_from(pr.additions).unwrap_or(i64::MAX),
                deletions: i64::try_from(pr.deletions).unwrap_or(i64::MAX),
                labels_json,
                approval_count: i64::try_from(pr.approval_count).unwrap_or(i64::MAX),
                review_requested_for_me: review_requested_for_me
                    .unwrap_or(existing_review_requested),
            },
        )
        .await?;

        let commit_records: Vec<PrCommitRecord> = pr
            .commits
            .iter()
            .enumerate()
            .map(|(idx, commit)| PrCommitRecord {
                item_id: item_id.clone(),
                commit_sha: commit.oid.clone(),
                position: i64::try_from(idx).unwrap_or(i64::MAX),
                author_name: commit.author_name.clone(),
                author_email: commit.author_email.clone(),
                message_headline: commit.headline.clone(),
                message_body: commit.body.clone(),
                committed_at: commit.committed_at,
            })
            .collect();
        replace_pr_commits_tx(&mut tx, &item_id, &commit_records).await?;

        upsert_pr_diff_tx(
            &mut tx,
            &PrDiffRecord {
                item_id: item_id.clone(),
                head_sha: pr.head_sha.clone(),
                base_sha: pr.base_sha.clone(),
                base_ref: pr.base_ref.clone(),
                raw_diff: pr.raw_diff.clone(),
                updated_at: req.synced_at,
            },
        )
        .await?;

        let mut keep_comment_ids = Vec::new();
        let mut comments_upserted = 0usize;
        for review in &pr.reviews {
            let state_upper = review.state.to_ascii_uppercase();
            let body_trimmed = review.body.trim();
            let body_markdown = match state_upper.as_str() {
                "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED" => {
                    if body_trimmed.is_empty() {
                        format!("**Review decision: {state_upper}**")
                    } else {
                        format!("**Review decision: {state_upper}**\n\n{}", review.body)
                    }
                }
                "COMMENTED" if !body_trimmed.is_empty() => review.body.clone(),
                _ => continue,
            };
            let row_id = format!(
                "prc-{}",
                &sha256_hex(&format!("gh-comment:{item_id}:{}", review.id))[..16]
            );
            upsert_synced_pr_comment_tx(
                &mut tx,
                &PrCommentRecord {
                    id: row_id,
                    item_id: item_id.clone(),
                    external_comment_id: review.id.clone(),
                    thread_id: None,
                    in_reply_to_id: None,
                    author_login: review.author_login.clone(),
                    file_path: None,
                    diff_side: None,
                    start_line: None,
                    end_line: None,
                    body_markdown,
                    is_resolved: false,
                    is_outdated: false,
                    created_at: review.submitted_at.unwrap_or(review.created_at),
                    updated_at: review.updated_at,
                },
            )
            .await?;
            coranto_db::store::set_review_context_tx(
                &mut tx,
                &item_id,
                &review.id,
                Some(&review.id),
                None,
                review.url.as_deref(),
                None,
            )
            .await?;
            keep_comment_ids.push(review.id.clone());
            comments_upserted += 1;
        }

        for thread in &pr.review_threads {
            for comment in &thread.comments {
                let row_id = format!(
                    "prc-{}",
                    &sha256_hex(&format!("gh-comment:{item_id}:{}", comment.id))[..16]
                );
                upsert_synced_pr_comment_tx(
                    &mut tx,
                    &PrCommentRecord {
                        id: row_id,
                        item_id: item_id.clone(),
                        external_comment_id: comment.id.clone(),
                        thread_id: Some(thread.id.clone()),
                        in_reply_to_id: comment.reply_to_id.clone(),
                        author_login: comment.author_login.clone(),
                        file_path: thread.path.clone(),
                        diff_side: thread.diff_side.clone(),
                        start_line: thread.start_line.or(thread.line),
                        end_line: thread.line.or(thread.start_line),
                        body_markdown: comment.body.clone(),
                        is_resolved: thread.is_resolved,
                        is_outdated: thread.is_outdated,
                        created_at: comment.created_at,
                        updated_at: comment.updated_at,
                    },
                )
                .await?;
                coranto_db::store::set_review_context_tx(
                    &mut tx,
                    &item_id,
                    &comment.id,
                    comment.review_id.as_deref(),
                    comment.diff_hunk.as_deref(),
                    comment.review_url.as_deref(),
                    comment.comment_url.as_deref(),
                )
                .await?;
                keep_comment_ids.push(comment.id.clone());
                comments_upserted += 1;
            }
        }

        for comment in &pr.issue_comments {
            let row_id = format!(
                "prc-{}",
                &sha256_hex(&format!("gh-comment:{item_id}:{}", comment.id))[..16]
            );
            upsert_synced_pr_comment_tx(
                &mut tx,
                &PrCommentRecord {
                    id: row_id,
                    item_id: item_id.clone(),
                    external_comment_id: comment.id.clone(),
                    thread_id: None,
                    in_reply_to_id: None,
                    author_login: comment.author_login.clone(),
                    file_path: None,
                    diff_side: None,
                    start_line: None,
                    end_line: None,
                    body_markdown: comment.body.clone(),
                    is_resolved: false,
                    is_outdated: false,
                    created_at: comment.created_at,
                    updated_at: comment.updated_at,
                },
            )
            .await?;
            keep_comment_ids.push(comment.id.clone());
            comments_upserted += 1;
        }

        let keep_comments_json = serde_json::to_string(&keep_comment_ids)?;
        let comments_pruned =
            prune_stale_pr_comments_tx(&mut tx, &item_id, &keep_comments_json).await?;

        let mut keep_check_ids = Vec::with_capacity(pr.checks.len());
        for check in &pr.checks {
            let row_id = format!(
                "chk-{}",
                &sha256_hex(&format!("gh-check:{item_id}:{}", check.external_check_id))[..16]
            );
            upsert_synced_pr_check_tx(
                &mut tx,
                &PrCheckRecord {
                    id: row_id,
                    item_id: item_id.clone(),
                    external_check_id: check.external_check_id.clone(),
                    name: check.name.clone(),
                    status: check.status.clone(),
                    conclusion: check.conclusion.clone(),
                    details_url: check.details_url.clone(),
                    updated_at: check.updated_at,
                },
            )
            .await?;
            keep_check_ids.push(check.external_check_id.clone());
        }

        let keep_json = serde_json::to_string(&keep_check_ids)?;
        let checks_pruned = prune_stale_pr_checks_tx(&mut tx, &item_id, &keep_json).await?;

        if let Some(sub_id) = req.subscription_id.as_deref() {
            let updated =
                mark_subscription_synced_tx(&mut tx, &req.repo_id, sub_id, req.synced_at).await?;
            if updated != 1 {
                return Err(GithubError::InvalidInput(format!(
                    "subscription `{sub_id}` not found in repository `{}`",
                    req.repo_id
                )));
            }
        }

        tx.commit().await.map_err(coranto_db::DbError::from)?;

        Ok(GithubIngestSummary {
            item_id,
            commits_count: commit_records.len(),
            comments_upserted,
            comments_pruned,
            checks_upserted: keep_check_ids.len(),
            checks_pruned,
        })
    }
}
