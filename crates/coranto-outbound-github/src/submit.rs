use std::path::PathBuf;
use std::time::Duration;

use coranto_approval::{
    canonical_payload_sha256, consume_token_and_audit_tx, pre_send_dry_run, ApprovalTokenStore,
};
use coranto_cli::{CliError, CliRunner, CliSpec};
use coranto_core::{
    AuditEventKind, GithubHeadFreshnessDto, GithubReviewSubmissionDto,
    GithubReviewSubmissionStatus, OutboundPayloadDto, PreSendValidationOptionsDto, ProtocolKind,
    SubmitGithubPrReviewResponse,
};
use coranto_db::github_review::{
    find_blocking_submission_by_sha_tx, insert_submission_tx, mark_submission_failed_tx,
    mark_submission_indeterminate_tx, mark_submission_submitted_tx,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{sha256_hex, Database, DbError, GithubReviewSubmissionRecord, NewAuditLogEntry};
use coranto_github::GithubRepoSlug;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{GithubOutboundError, StaleHeadShaDetails};
use crate::redact::redact_secrets;
use crate::validate::{
    build_github_review_api_body, validate_commit_sha_40, validate_github_review_input,
    ValidatedGithubReview,
};

/// Default timeout for outbound `gh api` review calls.
pub const DEFAULT_GH_TIMEOUT: Duration = Duration::from_secs(60);

const MAX_ERROR_MESSAGE_CHARS: usize = 2048;

/// Runtime configuration for [`GithubReviewSubmitter`].
///
/// The `gh_bin` path is daemon-configured and must never be accepted from HTTP
/// request payloads.
#[derive(Debug, Clone)]
pub struct GithubReviewSubmitConfig {
    pub gh_bin: PathBuf,
    pub timeout: Duration,
    pub check_live_head_sha: bool,
}

impl Default for GithubReviewSubmitConfig {
    fn default() -> Self {
        Self {
            gh_bin: PathBuf::from("gh"),
            timeout: DEFAULT_GH_TIMEOUT,
            check_live_head_sha: true,
        }
    }
}

/// Parameters for executing a single approval-gated GitHub PR review submission.
#[derive(Debug, Clone)]
pub struct SubmitGithubReviewParams<'a> {
    pub raw_token: &'a str,
    pub payload: &'a OutboundPayloadDto,
    pub options: PreSendValidationOptionsDto,
    pub now_unix_secs: i64,
    pub actor: &'a str,
    pub cancel: CancellationToken,
}

/// Orchestrates strict validation, head SHA freshness checks, atomic
/// single-use `approval_token` consumption, non-duplication enforcement, and
/// single-shot `gh api` batched PR review submission.
#[derive(Debug, Clone)]
pub struct GithubReviewSubmitter {
    config: GithubReviewSubmitConfig,
    cli: CliRunner,
}

impl GithubReviewSubmitter {
    pub fn new(config: GithubReviewSubmitConfig, cli: CliRunner) -> Self {
        Self { config, cli }
    }

    pub fn config(&self) -> &GithubReviewSubmitConfig {
        &self.config
    }

    /// Compares `payload_head_sha` against cached `pr_records.head_sha` and,
    /// when `check_live_head_sha` is enabled and the DB check passes, against
    /// the live PR HEAD returned by `gh api repos/{owner}/{name}/pulls/{number} --jq .head.sha`.
    pub async fn check_head_freshness(
        &self,
        db: &Database,
        item_id: &str,
        slug: &GithubRepoSlug,
        pr_number: u64,
        payload_head_sha: &str,
        cancel: CancellationToken,
    ) -> Result<GithubHeadFreshnessDto, GithubOutboundError> {
        let db_head_sha = db.get_pr_record(item_id).await?.map(|r| r.head_sha);

        if let Some(ref db_sha) = db_head_sha {
            if !db_sha.eq_ignore_ascii_case(payload_head_sha) {
                return Ok(GithubHeadFreshnessDto {
                    payload_head_sha: payload_head_sha.to_owned(),
                    db_head_sha: Some(db_sha.clone()),
                    live_head_sha: None,
                    is_fresh: false,
                    warning: Some(format!(
                        "PR head SHA changed in local cache: review targets `{payload_head_sha}`, cached head is `{db_sha}`"
                    )),
                });
            }
        }

        if !self.config.check_live_head_sha {
            return Ok(GithubHeadFreshnessDto {
                payload_head_sha: payload_head_sha.to_owned(),
                db_head_sha,
                live_head_sha: None,
                is_fresh: true,
                warning: None,
            });
        }

        let live_head_sha = self.fetch_live_head_sha(slug, pr_number, cancel).await?;
        if !live_head_sha.eq_ignore_ascii_case(payload_head_sha) {
            return Ok(GithubHeadFreshnessDto {
                payload_head_sha: payload_head_sha.to_owned(),
                db_head_sha,
                live_head_sha: Some(live_head_sha.clone()),
                is_fresh: false,
                warning: Some(format!(
                    "PR head SHA changed remotely: review targets `{payload_head_sha}`, live head is `{live_head_sha}`"
                )),
            });
        }

        Ok(GithubHeadFreshnessDto {
            payload_head_sha: payload_head_sha.to_owned(),
            db_head_sha,
            live_head_sha: Some(live_head_sha),
            is_fresh: true,
            warning: None,
        })
    }

    /// Executes the full gated batched GitHub PR review submission pipeline.
    ///
    /// Guarantees:
    /// - Validation, DB freshness, non-duplication, and read-only token checks
    ///   all run BEFORE any `gh` invocation.
    /// - Token consumption and `github_review_submissions` (`in_progress`)
    ///   insertion commit atomically in a single `BEGIN IMMEDIATE` transaction.
    /// - The review POST is executed via stdin JSON (`--input -`) exactly once
    ///   and is never auto-retried on failure.
    pub async fn submit_review(
        &self,
        db: &Database,
        params: SubmitGithubReviewParams<'_>,
    ) -> Result<SubmitGithubPrReviewResponse, GithubOutboundError> {
        let fixed_now = params.now_unix_secs;
        self.submit_review_with_clock(db, params, || fixed_now)
            .await
    }

    /// Variant of [`Self::submit_review`] that re-samples `now_fn` right inside
    /// the `BEGIN IMMEDIATE` transaction after any live `gh` head check so a
    /// token that expired during a slow network round-trip cannot be consumed.
    pub async fn submit_review_with_clock<F>(
        &self,
        db: &Database,
        params: SubmitGithubReviewParams<'_>,
        now_fn: F,
    ) -> Result<SubmitGithubPrReviewResponse, GithubOutboundError>
    where
        F: Fn() -> i64,
    {
        let validated = validate_github_review_input(params.payload)?;
        let payload_sha256 = canonical_payload_sha256(params.payload);

        // Verify item, repository slug, protocol, and PR number exist and match
        // BEFORE calling `pre_send_dry_run` so unknown items return 404 instead
        // of triggering SQLite FK violations in `audit_log`.
        verify_item_matches_review(db, &validated).await?;

        let start_now = params.now_unix_secs;
        // Always re-run pre-send dry-run and persist dry_run_snapshot audit row.
        let dry_run = pre_send_dry_run(
            db,
            params.payload,
            params.options,
            None,
            Some(&validated.item_id),
            params.actor,
            start_now,
        )
        .await?;
        if !dry_run.report.ok {
            record_rejection_audit(
                db,
                Some(&validated.item_id),
                params.actor,
                start_now,
                "pre_send_validation_failed",
                &payload_sha256,
                "pre-send validation returned errors",
            )
            .await;
            return Err(GithubOutboundError::ValidationFailed(dry_run.report));
        }

        // Check cached DB head_sha BEFORE calling `gh` or consuming the token.
        let db_head_sha = db
            .get_pr_record(&validated.item_id)
            .await?
            .map(|r| r.head_sha);
        if let Some(ref db_sha) = db_head_sha {
            if !db_sha.eq_ignore_ascii_case(&validated.head_sha) {
                let message = format!(
                    "stale_head_sha: review targets `{}` but cached PR head is `{db_sha}`",
                    validated.head_sha
                );
                let freshness = GithubHeadFreshnessDto {
                    payload_head_sha: validated.head_sha.clone(),
                    db_head_sha: Some(db_sha.clone()),
                    live_head_sha: None,
                    is_fresh: false,
                    warning: Some(message.clone()),
                };
                record_rejection_audit(
                    db,
                    Some(&validated.item_id),
                    params.actor,
                    params.now_unix_secs,
                    "stale_head_sha",
                    &payload_sha256,
                    &message,
                )
                .await;
                return Err(GithubOutboundError::StaleHeadSha(Box::new(
                    StaleHeadShaDetails { freshness, message },
                )));
            }
        }

        // Pre-check non-duplication guard BEFORE calling `gh` or consuming token.
        if let Some(existing) = db
            .find_blocking_github_review_submission(&payload_sha256)
            .await?
        {
            let msg = format!(
                "duplicate submission blocked: existing `{}` is `{}`",
                existing.id,
                existing.status.as_str()
            );
            record_rejection_audit(
                db,
                Some(&validated.item_id),
                params.actor,
                params.now_unix_secs,
                "duplicate_review_submission_blocked",
                &payload_sha256,
                &msg,
            )
            .await;
            return Err(GithubOutboundError::DuplicateSubmission {
                payload_sha256,
                existing_id: existing.id,
                existing_status: existing.status.as_str().to_owned(),
            });
        }

        // Read-only token verification BEFORE any live `gh` call so invalid,
        // replayed, expired, wrong-item, wrong-action, or tampered tokens never
        // invoke `gh`.
        let token_store = ApprovalTokenStore::new(db.clone());
        if let Err(err) = token_store
            .verify_token_unconsumed(
                params.raw_token,
                params.payload,
                params.now_unix_secs,
                Some(&validated.item_id),
            )
            .await
        {
            let reason = approval_err_code(&err);
            record_rejection_audit(
                db,
                Some(&validated.item_id),
                params.actor,
                params.now_unix_secs,
                reason,
                &payload_sha256,
                &err.to_string(),
            )
            .await;
            return Err(GithubOutboundError::Approval(err));
        }

        // Live head SHA freshness check via `gh api ... --jq .head.sha`.
        let live_head_sha = if self.config.check_live_head_sha {
            match self
                .fetch_live_head_sha(
                    &validated.repo_slug,
                    validated.pr_number,
                    params.cancel.clone(),
                )
                .await
            {
                Ok(sha) => {
                    if !sha.eq_ignore_ascii_case(&validated.head_sha) {
                        let message = format!(
                            "stale_head_sha: review targets `{}` but live PR head is `{sha}`",
                            validated.head_sha
                        );
                        let freshness = GithubHeadFreshnessDto {
                            payload_head_sha: validated.head_sha.clone(),
                            db_head_sha,
                            live_head_sha: Some(sha),
                            is_fresh: false,
                            warning: Some(message.clone()),
                        };
                        record_rejection_audit(
                            db,
                            Some(&validated.item_id),
                            params.actor,
                            params.now_unix_secs,
                            "stale_head_sha",
                            &payload_sha256,
                            &message,
                        )
                        .await;
                        return Err(GithubOutboundError::StaleHeadSha(Box::new(
                            StaleHeadShaDetails { freshness, message },
                        )));
                    }
                    Some(sha)
                }
                Err(err) => {
                    let clean_msg = redact_secrets(&err.to_string());
                    record_rejection_audit(
                        db,
                        Some(&validated.item_id),
                        params.actor,
                        params.now_unix_secs,
                        "live_head_sha_check_failed",
                        &payload_sha256,
                        &clean_msg,
                    )
                    .await;
                    return Err(err);
                }
            }
        } else {
            None
        };

        let head_freshness = GithubHeadFreshnessDto {
            payload_head_sha: validated.head_sha.clone(),
            db_head_sha,
            live_head_sha,
            is_fresh: true,
            warning: None,
        };

        // Atomically check non-duplication, consume single-use approval_token,
        // and insert `github_review_submissions` (`in_progress`) in ONE tx.
        let mut tx = db.begin_immediate().await?;

        // Re-sample clock after any live `gh` round-trip so tokens expiring
        // during the preflight check cannot pass `expires_at > ?1`.
        let tx_now = now_fn();

        if let Some(existing) = find_blocking_submission_by_sha_tx(&mut tx, &payload_sha256).await?
        {
            let _ = tx.rollback().await;
            let msg = format!(
                "duplicate submission blocked: existing `{}` is `{}`",
                existing.id,
                existing.status.as_str()
            );
            record_rejection_audit(
                db,
                Some(&validated.item_id),
                params.actor,
                tx_now,
                "duplicate_review_submission_blocked",
                &payload_sha256,
                &msg,
            )
            .await;
            return Err(GithubOutboundError::DuplicateSubmission {
                payload_sha256,
                existing_id: existing.id,
                existing_status: existing.status.as_str().to_owned(),
            });
        }

        let consumed = match consume_token_and_audit_tx(
            &mut tx,
            params.raw_token,
            params.payload,
            Some(&validated.item_id),
            tx_now,
            params.actor,
            serde_json::json!({
                "sender": "coranto-outbound-github",
                "repo_slug": validated.repo_slug.full_name(),
                "pr_number": validated.pr_number,
                "head_sha": validated.head_sha,
                "decision": validated.decision,
                "inline_comment_count": validated.inline_comments.len(),
            }),
        )
        .await
        {
            Ok(c) => c,
            Err(err) => {
                let _ = tx.rollback().await;
                let reason = approval_err_code(&err);
                record_rejection_audit(
                    db,
                    Some(&validated.item_id),
                    params.actor,
                    tx_now,
                    reason,
                    &payload_sha256,
                    &err.to_string(),
                )
                .await;
                return Err(GithubOutboundError::Approval(err));
            }
        };

        let submission_id = format!(
            "ghr-{}",
            &sha256_hex(&format!(
                "{}:{}:{}",
                consumed.token_id, payload_sha256, tx_now
            ))[..16]
        );
        let inline_count_i64 = i64::try_from(validated.inline_comments.len()).unwrap_or(i64::MAX);
        let initial_record = GithubReviewSubmissionRecord {
            id: submission_id.clone(),
            item_id: validated.item_id.clone(),
            repo_slug: validated.repo_slug.full_name(),
            pr_number: i64::try_from(validated.pr_number).map_err(|_| {
                GithubOutboundError::InvalidInput("pr_number exceeds i64::MAX".to_owned())
            })?,
            head_sha: validated.head_sha.clone(),
            decision: validated.decision,
            payload_sha256: payload_sha256.clone(),
            approval_token_id: consumed.token_id.clone(),
            status: GithubReviewSubmissionStatus::InProgress,
            github_review_id: None,
            github_html_url: None,
            inline_comment_count: inline_count_i64,
            error_message: None,
            created_at: tx_now,
            updated_at: tx_now,
        };

        if let Err(err) = insert_submission_tx(&mut tx, &initial_record).await {
            let _ = tx.rollback().await;
            if err.is_unique_violation() {
                return Err(GithubOutboundError::DuplicateSubmission {
                    payload_sha256,
                    existing_id: "concurrent".to_owned(),
                    existing_status: "in_progress".to_owned(),
                });
            }
            return Err(GithubOutboundError::Db(err));
        }

        tx.commit().await.map_err(DbError::from)?;

        // Build JSON payload piped over stdin (`--input -`) so review content
        // never appears in argv / `ps` and cannot inject CLI flags.
        let api_body = build_github_review_api_body(&validated);
        let body_bytes = match serde_json::to_vec(&api_body) {
            Ok(bytes) => bytes,
            Err(err) => {
                let msg = format!("failed to serialize review payload: {err}");
                let _ = persist_outcome(
                    db,
                    &submission_id,
                    &validated.item_id,
                    &payload_sha256,
                    params.actor,
                    now_fn(),
                    GithubReviewSubmissionStatus::Failed,
                    &msg,
                    None,
                )
                .await;
                return Err(GithubOutboundError::Json(err));
            }
        };

        let endpoint = format!(
            "repos/{}/{}/pulls/{}/reviews",
            validated.repo_slug.owner(),
            validated.repo_slug.repo(),
            validated.pr_number
        );
        let spec = CliSpec::new(&self.config.gh_bin)
            .args(["api", "--method", "POST", &endpoint, "--input", "-"])
            .stdin_bytes(body_bytes)
            .timeout(self.config.timeout);

        // Single-shot invocation: NEVER auto-retry on any error or timeout.
        match self.cli.run_checked_with_cancel(&spec, params.cancel).await {
            Ok(output) => {
                let finish_now = now_fn();
                match parse_review_response(&output.stdout) {
                    Ok((review_id, html_url)) => {
                        let result_audit_id = persist_success(
                            db,
                            &submission_id,
                            &validated.item_id,
                            &payload_sha256,
                            params.actor,
                            finish_now,
                            Some(&review_id),
                            html_url.as_deref(),
                        )
                        .await?;

                        let mut final_record = initial_record;
                        final_record.status = GithubReviewSubmissionStatus::Submitted;
                        final_record.github_review_id = Some(review_id);
                        final_record.github_html_url = html_url;
                        final_record.error_message = None;
                        final_record.updated_at = finish_now;

                        Ok(SubmitGithubPrReviewResponse {
                            submission: record_to_dto(final_record),
                            head_freshness,
                            approval_audit_id: consumed.audit_id,
                            result_audit_id,
                        })
                    }
                    Err(parse_err) => {
                        let clean_msg = sanitize_error_msg(&format!(
                            "indeterminate delivery: invalid review response from gh: {parse_err}; verify review state on GitHub before retrying"
                        ));
                        let _ = persist_outcome(
                            db,
                            &submission_id,
                            &validated.item_id,
                            &payload_sha256,
                            params.actor,
                            finish_now,
                            GithubReviewSubmissionStatus::Indeterminate,
                            &clean_msg,
                            None,
                        )
                        .await;
                        Err(GithubOutboundError::GithubApiFailed {
                            submission_id: Some(submission_id),
                            status: None,
                            message: clean_msg,
                        })
                    }
                }
            }
            Err(cli_err) => {
                let finish_now = now_fn();
                let (mapped_err, status_code, final_status, clean_msg) =
                    classify_post_cli_error(cli_err, &submission_id);
                let _ = persist_outcome(
                    db,
                    &submission_id,
                    &validated.item_id,
                    &payload_sha256,
                    params.actor,
                    finish_now,
                    final_status,
                    &clean_msg,
                    status_code,
                )
                .await;
                Err(mapped_err)
            }
        }
    }

    async fn fetch_live_head_sha(
        &self,
        slug: &GithubRepoSlug,
        pr_number: u64,
        cancel: CancellationToken,
    ) -> Result<String, GithubOutboundError> {
        let endpoint = format!("repos/{}/{}/pulls/{}", slug.owner(), slug.repo(), pr_number);
        let spec = CliSpec::new(&self.config.gh_bin)
            .args(["api", &endpoint, "--jq", ".head.sha"])
            .timeout(self.config.timeout);

        let output = self
            .cli
            .run_checked_with_cancel(&spec, cancel)
            .await
            .map_err(classify_get_cli_error)?;
        let raw_sha = output.stdout_lossy().trim().to_owned();
        validate_commit_sha_40(&raw_sha).map_err(|_| GithubOutboundError::GithubApiFailed {
            submission_id: None,
            status: None,
            message: sanitize_error_msg(&format!(
                "live PR head SHA response was not a valid 40-hex commit SHA: `{raw_sha}`"
            )),
        })
    }
}

/// Converts a database [`GithubReviewSubmissionRecord`] into the shared DTO.
pub fn record_to_dto(record: GithubReviewSubmissionRecord) -> GithubReviewSubmissionDto {
    GithubReviewSubmissionDto {
        id: record.id,
        item_id: record.item_id,
        repo_slug: record.repo_slug,
        pr_number: u64::try_from(record.pr_number).unwrap_or(0),
        head_sha: record.head_sha,
        decision: record.decision,
        payload_sha256: record.payload_sha256,
        approval_token_id: record.approval_token_id,
        status: record.status,
        github_review_id: record.github_review_id,
        github_html_url: record.github_html_url,
        inline_comment_count: u32::try_from(record.inline_comment_count).unwrap_or(u32::MAX),
        error_message: record.error_message,
        created_at: record.created_at,
        updated_at: record.updated_at,
    }
}

async fn verify_item_matches_review(
    db: &Database,
    validated: &ValidatedGithubReview,
) -> Result<(), GithubOutboundError> {
    let item = db
        .get_item(&validated.item_id)
        .await?
        .ok_or_else(|| GithubOutboundError::ItemNotFound(validated.item_id.clone()))?;

    if item.protocol != ProtocolKind::GithubPr {
        return Err(GithubOutboundError::ProtocolMismatch {
            item_id: item.id,
            actual: item.protocol.to_string(),
        });
    }

    let repo = db
        .get_repository(&item.repo_id)
        .await?
        .ok_or_else(|| GithubOutboundError::RepoNotFound(item.repo_id.clone()))?;

    let full_slug = validated.repo_slug.full_name();
    if !repo.slug.eq_ignore_ascii_case(&full_slug) {
        return Err(GithubOutboundError::RepoSlugMismatch {
            payload: full_slug,
            repo: repo.slug,
        });
    }

    let expected_pr = item
        .external_id
        .strip_prefix("pr:")
        .and_then(|s| s.parse::<u64>().ok());
    if expected_pr != Some(validated.pr_number) {
        return Err(GithubOutboundError::PrNumberMismatch {
            payload: validated.pr_number,
            external_id: item.external_id,
        });
    }
    Ok(())
}

fn parse_review_response(stdout: &[u8]) -> Result<(String, Option<String>), String> {
    let text = std::str::from_utf8(stdout).map_err(|err| err.to_string())?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("empty response body".to_owned());
    }
    let val: Value = serde_json::from_str(trimmed).map_err(|err| err.to_string())?;
    if !val.is_object() {
        return Err("expected JSON object response".to_owned());
    }
    let review_id = match val.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => return Err("missing review id in response".to_owned()),
    };
    let html_url = val
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok((review_id, html_url))
}

#[allow(clippy::too_many_arguments)]
async fn persist_success(
    db: &Database,
    submission_id: &str,
    item_id: &str,
    payload_sha256: &str,
    actor: &str,
    now_unix_secs: i64,
    github_review_id: Option<&str>,
    github_html_url: Option<&str>,
) -> Result<i64, GithubOutboundError> {
    let mut tx = db.begin_immediate().await?;
    mark_submission_submitted_tx(
        &mut tx,
        submission_id,
        github_review_id,
        github_html_url,
        now_unix_secs,
    )
    .await?;
    let audit_payload = serde_json::to_string(&serde_json::json!({
        "submission_id": submission_id,
        "payload_sha256": payload_sha256,
        "github_review_id": github_review_id,
        "github_html_url": github_html_url,
    }))?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now_unix_secs,
            actor: actor.to_owned(),
            event_type: AuditEventKind::GithubReviewSubmitted,
            item_id: Some(item_id.to_owned()),
            payload_json: audit_payload,
        },
    )
    .await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(audit_id)
}

#[allow(clippy::too_many_arguments)]
async fn persist_outcome(
    db: &Database,
    submission_id: &str,
    item_id: &str,
    payload_sha256: &str,
    actor: &str,
    now_unix_secs: i64,
    status: GithubReviewSubmissionStatus,
    error_message: &str,
    http_status: Option<u16>,
) -> Result<i64, GithubOutboundError> {
    let mut tx = db.begin_immediate().await?;
    if status == GithubReviewSubmissionStatus::Indeterminate {
        mark_submission_indeterminate_tx(&mut tx, submission_id, error_message, now_unix_secs)
            .await?;
    } else {
        mark_submission_failed_tx(&mut tx, submission_id, error_message, now_unix_secs).await?;
    }
    let audit_payload = serde_json::to_string(&serde_json::json!({
        "submission_id": submission_id,
        "payload_sha256": payload_sha256,
        "status": status.as_str(),
        "http_status": http_status,
        "error_message": error_message,
    }))?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now_unix_secs,
            actor: actor.to_owned(),
            event_type: AuditEventKind::GithubReviewFailed,
            item_id: Some(item_id.to_owned()),
            payload_json: audit_payload,
        },
    )
    .await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(audit_id)
}

async fn record_rejection_audit(
    db: &Database,
    item_id: Option<&str>,
    actor: &str,
    now_unix_secs: i64,
    reason_code: &str,
    payload_sha256: &str,
    detail: &str,
) {
    let clean_detail = sanitize_error_msg(detail);
    let Ok(payload_json) = serde_json::to_string(&serde_json::json!({
        "reason_code": reason_code,
        "payload_sha256": payload_sha256,
        "detail": clean_detail,
    })) else {
        return;
    };
    let Ok(mut tx) = db.begin_immediate().await else {
        return;
    };
    if append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now_unix_secs,
            actor: actor.to_owned(),
            event_type: AuditEventKind::GithubReviewRejected,
            item_id: item_id.map(str::to_owned),
            payload_json,
        },
    )
    .await
    .is_ok()
    {
        let _ = tx.commit().await;
    }
}

fn approval_err_code(err: &coranto_approval::ApprovalError) -> &'static str {
    use coranto_approval::ApprovalError;
    match err {
        ApprovalError::MissingToken => "missing_token",
        ApprovalError::InvalidToken => "invalid_token",
        ApprovalError::ExpiredToken => "expired_token",
        ApprovalError::AlreadyConsumed => "token_already_consumed",
        ApprovalError::PayloadMismatch => "payload_sha256_mismatch",
        ApprovalError::ValidationFailed(_) => "pre_send_validation_failed",
        _ => "approval_error",
    }
}

fn classify_get_cli_error(err: CliError) -> GithubOutboundError {
    match err {
        CliError::Timeout {
            program, timeout, ..
        } => GithubOutboundError::GithubTimeout {
            submission_id: None,
            message: format!("`{program}` timed out after {timeout:?}"),
        },
        CliError::Cancelled { .. } => GithubOutboundError::GithubCancelled {
            submission_id: None,
        },
        CliError::Spawn { program, source } | CliError::Io { program, source } => {
            GithubOutboundError::GithubApiFailed {
                submission_id: None,
                status: None,
                message: sanitize_error_msg(&format!("failed to run `{program}`: {source}")),
            }
        }
        CliError::NonZeroExit {
            exit_code,
            stdout,
            stderr,
            ..
        } => {
            let (status, raw_msg) = extract_status_and_message(&stdout, &stderr, exit_code);
            let clean = sanitize_error_msg(&raw_msg);
            let lower = clean.to_ascii_lowercase();
            // Classify 5xx before text heuristics, and check rate limits before
            // HTTP 403 auth handling so GitHub primary/secondary 403 rate limits
            // map to HTTP 429 (`github_rate_limited`) instead of HTTP 401.
            if status.is_some_and(|s| (500..=599).contains(&s)) {
                GithubOutboundError::GithubApiFailed {
                    submission_id: None,
                    status,
                    message: clean,
                }
            } else if status == Some(429) || is_rate_limit_text(&lower) {
                GithubOutboundError::GithubRateLimited(clean)
            } else if status == Some(401)
                || status == Some(403)
                || is_auth_text(&lower)
                || exit_code == Some(4)
            {
                GithubOutboundError::GithubAuthRequired(clean)
            } else if status == Some(404) || is_not_found_text(&lower) {
                GithubOutboundError::GithubNotFound(clean)
            } else {
                GithubOutboundError::GithubApiFailed {
                    submission_id: None,
                    status,
                    message: clean,
                }
            }
        }
    }
}

fn classify_post_cli_error(
    err: CliError,
    submission_id: &str,
) -> (
    GithubOutboundError,
    Option<u16>,
    GithubReviewSubmissionStatus,
    String,
) {
    let sub_id = Some(submission_id.to_owned());
    match err {
        CliError::Timeout {
            program, timeout, ..
        } => {
            let msg = format!(
                "indeterminate delivery: `{program}` timed out after {timeout:?}; verify review state on GitHub before retrying"
            );
            (
                GithubOutboundError::GithubTimeout {
                    submission_id: sub_id,
                    message: msg.clone(),
                },
                None,
                GithubReviewSubmissionStatus::Indeterminate,
                msg,
            )
        }
        CliError::Cancelled { .. } => {
            let msg = "indeterminate delivery: GitHub review submission cancelled; verify review state on GitHub before retrying".to_owned();
            (
                GithubOutboundError::GithubCancelled {
                    submission_id: sub_id,
                },
                None,
                GithubReviewSubmissionStatus::Indeterminate,
                msg,
            )
        }
        CliError::Spawn { program, source } => {
            let msg = sanitize_error_msg(&format!("failed to spawn `{program}`: {source}"));
            (
                GithubOutboundError::GithubApiFailed {
                    submission_id: sub_id,
                    status: None,
                    message: msg.clone(),
                },
                None,
                GithubReviewSubmissionStatus::Failed,
                msg,
            )
        }
        CliError::Io { program, source } => {
            let msg = sanitize_error_msg(&format!(
                "indeterminate delivery: i/o error running `{program}`: {source}; verify review state on GitHub before retrying"
            ));
            (
                GithubOutboundError::GithubApiFailed {
                    submission_id: sub_id,
                    status: None,
                    message: msg.clone(),
                },
                None,
                GithubReviewSubmissionStatus::Indeterminate,
                msg,
            )
        }
        CliError::NonZeroExit {
            exit_code,
            stdout,
            stderr,
            ..
        } => {
            let (status, raw_msg) = extract_status_and_message(&stdout, &stderr, exit_code);
            let clean = sanitize_error_msg(&raw_msg);
            let lower = clean.to_ascii_lowercase();
            // Classify 5xx before text heuristics so server errors can never
            // be misclassified as definite 4xx rejections.
            let (mapped, final_status) = if status.is_some_and(|s| (500..=599).contains(&s)) {
                (
                    GithubOutboundError::GithubApiFailed {
                        submission_id: sub_id,
                        status,
                        message: format!(
                            "indeterminate delivery: {clean}; verify review state on GitHub before retrying"
                        ),
                    },
                    GithubReviewSubmissionStatus::Indeterminate,
                )
            } else if status == Some(422)
                || lower.contains("http 422")
                || lower.contains("unprocessable")
            {
                (
                    GithubOutboundError::GithubUnprocessable {
                        submission_id: sub_id,
                        message: clean.clone(),
                    },
                    GithubReviewSubmissionStatus::Failed,
                )
            } else if status == Some(429) || is_rate_limit_text(&lower) {
                (
                    GithubOutboundError::GithubRateLimited(clean.clone()),
                    GithubReviewSubmissionStatus::Failed,
                )
            } else if status == Some(401)
                || status == Some(403)
                || is_auth_text(&lower)
                || exit_code == Some(4)
            {
                (
                    GithubOutboundError::GithubAuthRequired(clean.clone()),
                    GithubReviewSubmissionStatus::Failed,
                )
            } else if status == Some(404) || is_not_found_text(&lower) {
                (
                    GithubOutboundError::GithubNotFound(clean.clone()),
                    GithubReviewSubmissionStatus::Failed,
                )
            } else {
                (
                    GithubOutboundError::GithubApiFailed {
                        submission_id: sub_id,
                        status,
                        message: format!(
                            "indeterminate delivery: {clean}; verify review state on GitHub before retrying"
                        ),
                    },
                    GithubReviewSubmissionStatus::Indeterminate,
                )
            };
            (mapped, status, final_status, clean)
        }
    }
}

fn extract_status_and_message(
    stdout: &[u8],
    stderr: &[u8],
    exit_code: Option<i32>,
) -> (Option<u16>, String) {
    let out_text = String::from_utf8_lossy(stdout).trim().to_owned();
    let err_text = String::from_utf8_lossy(stderr).trim().to_owned();

    if let Some(pair) = parse_json_error(&out_text) {
        return pair;
    }
    if let Some(pair) = parse_json_error(&err_text) {
        return pair;
    }

    let combined = if !err_text.is_empty() {
        err_text
    } else if !out_text.is_empty() {
        out_text
    } else {
        format!("gh exited with code {exit_code:?}")
    };
    let status = detect_http_status(&combined);
    (status, combined)
}

fn parse_json_error(text: &str) -> Option<(Option<u16>, String)> {
    if !text.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(text).ok()?;
    let status = val.get("status").and_then(|s| {
        s.as_u64()
            .or_else(|| s.as_str().and_then(|raw| raw.trim().parse::<u64>().ok()))
            .and_then(|n| u16::try_from(n).ok())
    });
    let message = val
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_owned)?;
    let errors_detail = val
        .get("errors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    e.as_str()
                        .map(str::to_owned)
                        .or_else(|| e.get("message").and_then(Value::as_str).map(str::to_owned))
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    let full = if errors_detail.is_empty() {
        message
    } else {
        format!("{message} ({errors_detail})")
    };
    Some((status, full))
}

fn detect_http_status(text: &str) -> Option<u16> {
    let lower = text.to_ascii_lowercase();
    for code in [401u16, 403, 404, 422, 429, 500, 502, 503, 504] {
        let needle = format!("http {code}");
        if lower.contains(&needle) {
            return Some(code);
        }
    }
    None
}

fn is_auth_text(lower: &str) -> bool {
    lower.contains("bad credentials")
        || lower.contains("requires authentication")
        || lower.contains("not logged into")
        || lower.contains("gh auth login")
        || lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("forbidden")
}

fn is_rate_limit_text(lower: &str) -> bool {
    lower.contains("rate limit") || lower.contains("abuse detection") || lower.contains("http 429")
}

fn is_not_found_text(lower: &str) -> bool {
    lower.contains("not found") || lower.contains("http 404")
}

fn sanitize_error_msg(raw: &str) -> String {
    let redacted = redact_secrets(raw);
    if redacted.chars().count() <= MAX_ERROR_MESSAGE_CHARS {
        redacted
    } else {
        let truncated: String = redacted.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
        format!("{truncated}...")
    }
}
