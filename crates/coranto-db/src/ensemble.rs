use std::str::FromStr;

use coranto_core::EnsembleRunStatus;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;
use crate::models::EnsembleRunRecord;

fn ensemble_run_from_row(row: SqliteRow) -> Result<EnsembleRunRecord, DbError> {
    let status_raw: String = row.try_get("status")?;
    Ok(EnsembleRunRecord {
        id: row.try_get("id")?,
        item_id: row.try_get("item_id")?,
        revision: row.try_get("revision")?,
        status: EnsembleRunStatus::from_str(&status_raw).map_err(DbError::InvalidData)?,
        providers_json: row.try_get("providers_json")?,
        result_json: row.try_get("result_json")?,
        error_message: row.try_get("error_message")?,
        created_at: row.try_get("created_at")?,
        completed_at: row.try_get("completed_at")?,
    })
}

/// Inserts a newly started Ensemble run row (typically in `running` status).
pub async fn insert_ensemble_run_tx(
    tx: &mut Transaction<'_, Sqlite>,
    run: &EnsembleRunRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO ensemble_runs (
          id, item_id, revision, status, providers_json,
          result_json, error_message, created_at, completed_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
        "#,
    )
    .bind(&run.id)
    .bind(&run.item_id)
    .bind(&run.revision)
    .bind(run.status.as_str())
    .bind(&run.providers_json)
    .bind(&run.result_json)
    .bind(&run.error_message)
    .bind(run.created_at)
    .bind(run.completed_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Updates an Ensemble run row to its terminal status and attaches optional
/// serialized result JSON and error details. Only transitions rows currently in
/// `running` status so late cancellations cannot overwrite terminal outcomes.
pub async fn complete_ensemble_run_tx(
    tx: &mut Transaction<'_, Sqlite>,
    run_id: &str,
    status: EnsembleRunStatus,
    result_json: Option<&str>,
    error_message: Option<&str>,
    completed_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE ensemble_runs
        SET status = ?1,
            result_json = ?2,
            error_message = ?3,
            completed_at = ?4
        WHERE id = ?5 AND status = 'running'
        "#,
    )
    .bind(status.as_str())
    .bind(result_json)
    .bind(error_message)
    .bind(completed_at)
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Fetches a single persisted Ensemble run by ID inside a transaction.
pub async fn get_ensemble_run_tx(
    tx: &mut Transaction<'_, Sqlite>,
    run_id: &str,
) -> Result<Option<EnsembleRunRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, revision, status, providers_json,
               result_json, error_message, created_at, completed_at
        FROM ensemble_runs
        WHERE id = ?1
        "#,
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(ensemble_run_from_row).transpose()
}

/// Lists persisted Ensemble runs for an item (optionally filtered by revision),
/// ordered newest-first with `rowid DESC` as a deterministic tie-breaker.
pub async fn list_ensemble_runs_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    revision: Option<&str>,
) -> Result<Vec<EnsembleRunRecord>, DbError> {
    let rows = match revision {
        Some(rev) => {
            sqlx::query(
                r#"
                SELECT id, item_id, revision, status, providers_json,
                       result_json, error_message, created_at, completed_at
                FROM ensemble_runs
                WHERE item_id = ?1 AND revision = ?2
                ORDER BY created_at DESC, rowid DESC
                "#,
            )
            .bind(item_id)
            .bind(rev)
            .fetch_all(&mut **tx)
            .await?
        }
        None => {
            sqlx::query(
                r#"
                SELECT id, item_id, revision, status, providers_json,
                       result_json, error_message, created_at, completed_at
                FROM ensemble_runs
                WHERE item_id = ?1
                ORDER BY created_at DESC, rowid DESC
                "#,
            )
            .bind(item_id)
            .fetch_all(&mut **tx)
            .await?
        }
    };
    rows.into_iter().map(ensemble_run_from_row).collect()
}

pub async fn get_ensemble_run(
    pool: &SqlitePool,
    run_id: &str,
) -> Result<Option<EnsembleRunRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, revision, status, providers_json,
               result_json, error_message, created_at, completed_at
        FROM ensemble_runs
        WHERE id = ?1
        "#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.map(ensemble_run_from_row).transpose()
}

pub async fn list_ensemble_runs(
    pool: &SqlitePool,
    item_id: &str,
    revision: Option<&str>,
) -> Result<Vec<EnsembleRunRecord>, DbError> {
    let rows = match revision {
        Some(rev) => {
            sqlx::query(
                r#"
                SELECT id, item_id, revision, status, providers_json,
                       result_json, error_message, created_at, completed_at
                FROM ensemble_runs
                WHERE item_id = ?1 AND revision = ?2
                ORDER BY created_at DESC, rowid DESC
                "#,
            )
            .bind(item_id)
            .bind(rev)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(
                r#"
                SELECT id, item_id, revision, status, providers_json,
                       result_json, error_message, created_at, completed_at
                FROM ensemble_runs
                WHERE item_id = ?1
                ORDER BY created_at DESC, rowid DESC
                "#,
            )
            .bind(item_id)
            .fetch_all(pool)
            .await?
        }
    };
    rows.into_iter().map(ensemble_run_from_row).collect()
}

/// Reconciles `ensemble_runs` left in `running` status by an unclean daemon
/// exit, transitioning them to `failed` while preserving any non-empty
/// `error_message` or recording `"interrupted by daemon restart"`.
pub async fn reconcile_interrupted_ensemble_runs(
    pool: &SqlitePool,
    now_unix_secs: i64,
) -> Result<u64, DbError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let reason = "interrupted by daemon restart";
    let updated = sqlx::query(
        r#"
        UPDATE ensemble_runs
        SET status = 'failed',
            error_message = COALESCE(NULLIF(TRIM(error_message), ''), ?2),
            completed_at = COALESCE(completed_at, ?1)
        WHERE status = 'running'
        "#,
    )
    .bind(now_unix_secs)
    .bind(reason)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(updated)
}
