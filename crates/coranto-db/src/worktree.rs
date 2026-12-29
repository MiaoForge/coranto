use std::str::FromStr;

use coranto_core::WorktreeStatus;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;
use crate::models::WorktreeRecord;

fn worktree_from_row(row: SqliteRow) -> Result<WorktreeRecord, DbError> {
    let status_raw: String = row.try_get("status")?;
    Ok(WorktreeRecord {
        id: row.try_get("id")?,
        item_id: row.try_get("item_id")?,
        repo_id: row.try_get("repo_id")?,
        path: row.try_get("path")?,
        base_commit: row.try_get("base_commit")?,
        applied_revision: row.try_get("applied_revision")?,
        status: WorktreeStatus::from_str(&status_raw).map_err(DbError::InvalidData)?,
        disk_bytes: row.try_get("disk_bytes")?,
        last_used_at: row.try_get("last_used_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Inserts or updates a worktree record keyed by `id` and returns the
/// persisted row (preserving the original `origin_item_id` and `created_at` on conflict).
pub async fn upsert_worktree_tx(
    tx: &mut Transaction<'_, Sqlite>,
    wt: &WorktreeRecord,
) -> Result<WorktreeRecord, DbError> {
    let row = sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, origin_item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
        ON CONFLICT(id) DO UPDATE SET
          item_id = excluded.item_id,
          repo_id = excluded.repo_id,
          path = excluded.path,
          base_commit = excluded.base_commit,
          applied_revision = excluded.applied_revision,
          status = excluded.status,
          disk_bytes = excluded.disk_bytes,
          last_used_at = excluded.last_used_at,
          updated_at = excluded.updated_at
        RETURNING
          id, item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        "#,
    )
    .bind(&wt.id)
    .bind(&wt.item_id)
    .bind(&wt.repo_id)
    .bind(&wt.path)
    .bind(&wt.base_commit)
    .bind(&wt.applied_revision)
    .bind(wt.status.as_str())
    .bind(wt.disk_bytes)
    .bind(wt.last_used_at)
    .bind(wt.created_at)
    .bind(wt.updated_at)
    .fetch_one(&mut **tx)
    .await?;
    worktree_from_row(row)
}

pub async fn get_worktree(
    pool: &SqlitePool,
    worktree_id: &str,
) -> Result<Option<WorktreeRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, path, base_commit, applied_revision,
               status, disk_bytes, last_used_at, created_at, updated_at
        FROM worktrees
        WHERE id = ?1
        "#,
    )
    .bind(worktree_id)
    .fetch_optional(pool)
    .await?;
    row.map(worktree_from_row).transpose()
}

/// Selects the active worktree for `item_id` deterministically when merges have
/// reparented multiple worktrees onto the same item: prefers `ready`, then
/// `preparing`, then `removing`, breaking ties by newest `updated_at DESC, id DESC`.
pub async fn get_worktree_by_item(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Option<WorktreeRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, path, base_commit, applied_revision,
               status, disk_bytes, last_used_at, created_at, updated_at
        FROM worktrees
        WHERE item_id = ?1
        ORDER BY
          CASE status
            WHEN 'ready' THEN 0
            WHEN 'preparing' THEN 1
            WHEN 'removing' THEN 2
            ELSE 3
          END ASC,
          updated_at DESC,
          id DESC
        LIMIT 1
        "#,
    )
    .bind(item_id)
    .fetch_optional(pool)
    .await?;
    row.map(worktree_from_row).transpose()
}

pub async fn list_worktrees_by_item(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<WorktreeRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, path, base_commit, applied_revision,
               status, disk_bytes, last_used_at, created_at, updated_at
        FROM worktrees
        WHERE item_id = ?1
        ORDER BY
          CASE status
            WHEN 'ready' THEN 0
            WHEN 'preparing' THEN 1
            WHEN 'removing' THEN 2
            ELSE 3
          END ASC,
          updated_at DESC,
          id DESC
        "#,
    )
    .bind(item_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(worktree_from_row).collect()
}

/// Returns the original `item_id` whose directory path this worktree row owns
/// (preserved across mailing-list merges for safe deletion path verification).
pub async fn get_worktree_origin_item_id(
    pool: &SqlitePool,
    worktree_id: &str,
) -> Result<Option<String>, DbError> {
    let origin: Option<String> = sqlx::query_scalar(
        r#"
        SELECT COALESCE(NULLIF(origin_item_id, ''), item_id)
        FROM worktrees
        WHERE id = ?1
        "#,
    )
    .bind(worktree_id)
    .fetch_optional(pool)
    .await?;
    Ok(origin)
}

pub async fn list_worktrees(pool: &SqlitePool) -> Result<Vec<WorktreeRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, path, base_commit, applied_revision,
               status, disk_bytes, last_used_at, created_at, updated_at
        FROM worktrees
        ORDER BY last_used_at DESC, id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(worktree_from_row).collect()
}

pub async fn get_worktree_tx(
    tx: &mut Transaction<'_, Sqlite>,
    worktree_id: &str,
) -> Result<Option<WorktreeRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, path, base_commit, applied_revision,
               status, disk_bytes, last_used_at, created_at, updated_at
        FROM worktrees
        WHERE id = ?1
        "#,
    )
    .bind(worktree_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(worktree_from_row).transpose()
}

pub async fn delete_worktree_tx(
    tx: &mut Transaction<'_, Sqlite>,
    worktree_id: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query("DELETE FROM worktrees WHERE id = ?1")
        .bind(worktree_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected())
}

pub async fn update_worktree_status_tx(
    tx: &mut Transaction<'_, Sqlite>,
    worktree_id: &str,
    status: WorktreeStatus,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query("UPDATE worktrees SET status = ?1, updated_at = ?2 WHERE id = ?3")
        .bind(status.as_str())
        .bind(updated_at)
        .bind(worktree_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected())
}

pub async fn update_worktree_disk_bytes_tx(
    tx: &mut Transaction<'_, Sqlite>,
    worktree_id: &str,
    disk_bytes: i64,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        "UPDATE worktrees SET disk_bytes = ?1, last_used_at = ?2, updated_at = ?2 WHERE id = ?3",
    )
    .bind(disk_bytes)
    .bind(updated_at)
    .bind(worktree_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}
