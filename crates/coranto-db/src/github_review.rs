use std::str::FromStr;

use coranto_core::{GithubReviewDecision, GithubReviewSubmissionStatus};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;
use crate::models::GithubReviewSubmissionRecord;

const SELECT_COLUMNS: &str = "\
  id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256, \
  approval_token_id, status, github_review_id, github_html_url, \
  inline_comment_count, error_message, created_at, updated_at";

pub async fn insert_submission_tx(
    tx: &mut Transaction<'_, Sqlite>,
    record: &GithubReviewSubmissionRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO github_review_submissions (
          id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256,
          approval_token_id, status, github_review_id, github_html_url,
          inline_comment_count, error_message, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        "#,
    )
    .bind(&record.id)
    .bind(&record.item_id)
    .bind(&record.repo_slug)
    .bind(record.pr_number)
    .bind(&record.head_sha)
    .bind(record.decision.as_str())
    .bind(&record.payload_sha256)
    .bind(&record.approval_token_id)
    .bind(record.status.as_str())
    .bind(&record.github_review_id)
    .bind(&record.github_html_url)
    .bind(record.inline_comment_count)
    .bind(&record.error_message)
    .bind(record.created_at)
    .bind(record.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn mark_submission_submitted_tx(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    github_review_id: Option<&str>,
    github_html_url: Option<&str>,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE github_review_submissions
        SET status = 'submitted',
            github_review_id = ?2,
            github_html_url = ?3,
            error_message = NULL,
            updated_at = ?4
        WHERE id = ?1 AND status = 'in_progress'
        "#,
    )
    .bind(id)
    .bind(github_review_id)
    .bind(github_html_url)
    .bind(updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn mark_submission_indeterminate_tx(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    error_message: &str,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE github_review_submissions
        SET status = 'indeterminate',
            error_message = ?2,
            updated_at = ?3
        WHERE id = ?1 AND status = 'in_progress'
        "#,
    )
    .bind(id)
    .bind(error_message)
    .bind(updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn mark_submission_failed_tx(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    error_message: &str,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE github_review_submissions
        SET status = 'failed',
            error_message = ?2,
            updated_at = ?3
        WHERE id = ?1 AND status = 'in_progress'
        "#,
    )
    .bind(id)
    .bind(error_message)
    .bind(updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Returns an existing `in_progress`, `indeterminate`, or `submitted` record
/// for `payload_sha256` if present, preventing duplicate blind resubmission.
pub async fn find_blocking_submission_by_sha(
    pool: &SqlitePool,
    payload_sha256: &str,
) -> Result<Option<GithubReviewSubmissionRecord>, DbError> {
    let sql = format!(
        "SELECT {SELECT_COLUMNS} FROM github_review_submissions \
         WHERE payload_sha256 = ?1 AND status IN ('in_progress', 'indeterminate', 'submitted') \
         ORDER BY created_at DESC, rowid DESC LIMIT 1"
    );
    let row = sqlx::query(&sql)
        .bind(payload_sha256)
        .fetch_optional(pool)
        .await?;
    row.map(row_to_record).transpose()
}

/// Transactional variant of [`find_blocking_submission_by_sha`].
pub async fn find_blocking_submission_by_sha_tx(
    tx: &mut Transaction<'_, Sqlite>,
    payload_sha256: &str,
) -> Result<Option<GithubReviewSubmissionRecord>, DbError> {
    let sql = format!(
        "SELECT {SELECT_COLUMNS} FROM github_review_submissions \
         WHERE payload_sha256 = ?1 AND status IN ('in_progress', 'indeterminate', 'submitted') \
         ORDER BY created_at DESC, rowid DESC LIMIT 1"
    );
    let row = sqlx::query(&sql)
        .bind(payload_sha256)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(row_to_record).transpose()
}

pub async fn get_submission(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<GithubReviewSubmissionRecord>, DbError> {
    let sql = format!("SELECT {SELECT_COLUMNS} FROM github_review_submissions WHERE id = ?1");
    let row = sqlx::query(&sql).bind(id).fetch_optional(pool).await?;
    row.map(row_to_record).transpose()
}

pub async fn list_submissions_for_item(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<GithubReviewSubmissionRecord>, DbError> {
    let sql = format!(
        "SELECT {SELECT_COLUMNS} FROM github_review_submissions \
         WHERE item_id = ?1 ORDER BY created_at DESC, rowid DESC"
    );
    let rows = sqlx::query(&sql).bind(item_id).fetch_all(pool).await?;
    rows.into_iter().map(row_to_record).collect()
}

fn row_to_record(row: sqlx::sqlite::SqliteRow) -> Result<GithubReviewSubmissionRecord, DbError> {
    let decision_raw: String = row.try_get("decision")?;
    let status_raw: String = row.try_get("status")?;
    Ok(GithubReviewSubmissionRecord {
        id: row.try_get("id")?,
        item_id: row.try_get("item_id")?,
        repo_slug: row.try_get("repo_slug")?,
        pr_number: row.try_get("pr_number")?,
        head_sha: row.try_get("head_sha")?,
        decision: GithubReviewDecision::from_str(&decision_raw).map_err(DbError::InvalidData)?,
        payload_sha256: row.try_get("payload_sha256")?,
        approval_token_id: row.try_get("approval_token_id")?,
        status: GithubReviewSubmissionStatus::from_str(&status_raw)
            .map_err(DbError::InvalidData)?,
        github_review_id: row.try_get("github_review_id")?,
        github_html_url: row.try_get("github_html_url")?,
        inline_comment_count: row.try_get("inline_comment_count")?,
        error_message: row.try_get("error_message")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
