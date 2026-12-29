use std::str::FromStr;

use coranto_core::{
    BuildRecipeKind, VerificationRunStatus, VerificationSource, VerificationStepStatus,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;
use crate::models::{BuildRecipeRecord, VerificationRunRecord, VerificationRunStepRecord};

fn recipe_from_row(row: SqliteRow) -> Result<BuildRecipeRecord, DbError> {
    let kind_raw: String = row.try_get("kind")?;
    let enabled: i64 = row.try_get("enabled")?;
    Ok(BuildRecipeRecord {
        id: row.try_get("id")?,
        repo_id: row.try_get("repo_id")?,
        name: row.try_get("name")?,
        kind: BuildRecipeKind::from_str(&kind_raw).map_err(DbError::InvalidData)?,
        steps_json: row.try_get("steps_json")?,
        enabled: enabled != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn run_from_row(row: SqliteRow) -> Result<VerificationRunRecord, DbError> {
    let status_raw: String = row.try_get("status")?;
    let source_raw: String = row.try_get("source")?;
    let mutated_raw: i64 = row.try_get("worktree_mutated_during_run")?;
    Ok(VerificationRunRecord {
        id: row.try_get("id")?,
        item_id: row.try_get("item_id")?,
        repo_id: row.try_get("repo_id")?,
        recipe_id: row.try_get("recipe_id")?,
        recipe_name: row.try_get("recipe_name")?,
        worktree_id: row.try_get("worktree_id")?,
        worktree_path: row.try_get("worktree_path")?,
        revision: row.try_get("revision")?,
        git_head_sha: row.try_get("git_head_sha")?,
        worktree_tree_digest: row.try_get("worktree_tree_digest")?,
        post_tree_digest: row.try_get("post_tree_digest")?,
        worktree_mutated_during_run: mutated_raw != 0,
        status: VerificationRunStatus::from_str(&status_raw).map_err(DbError::InvalidData)?,
        source: VerificationSource::from_str(&source_raw).map_err(DbError::InvalidData)?,
        started_at: row.try_get("started_at")?,
        completed_at: row.try_get("completed_at")?,
        summary_text: row.try_get("summary_text")?,
        failure_attribution: row.try_get("failure_attribution")?,
    })
}

fn step_from_row(row: SqliteRow) -> Result<VerificationRunStepRecord, DbError> {
    let status_raw: String = row.try_get("status")?;
    Ok(VerificationRunStepRecord {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        step_index: row.try_get("step_index")?,
        step_id: row.try_get("step_id")?,
        name: row.try_get("name")?,
        program: row.try_get("program")?,
        args_json: row.try_get("args_json")?,
        status: VerificationStepStatus::from_str(&status_raw).map_err(DbError::InvalidData)?,
        exit_code: row.try_get("exit_code")?,
        duration_ms: row.try_get("duration_ms")?,
        stdout_log: row.try_get("stdout_log")?,
        stderr_log: row.try_get("stderr_log")?,
        started_at: row.try_get("started_at")?,
        completed_at: row.try_get("completed_at")?,
    })
}

pub async fn insert_build_recipe_tx(
    tx: &mut Transaction<'_, Sqlite>,
    recipe: &BuildRecipeRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO build_recipes (
          id, repo_id, name, kind, steps_json, enabled, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        "#,
    )
    .bind(&recipe.id)
    .bind(&recipe.repo_id)
    .bind(&recipe.name)
    .bind(recipe.kind.as_str())
    .bind(&recipe.steps_json)
    .bind(i64::from(recipe.enabled))
    .bind(recipe.created_at)
    .bind(recipe.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn update_build_recipe_tx(
    tx: &mut Transaction<'_, Sqlite>,
    recipe: &BuildRecipeRecord,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE build_recipes
        SET name = ?1, kind = ?2, steps_json = ?3, enabled = ?4, updated_at = ?5
        WHERE id = ?6
        "#,
    )
    .bind(&recipe.name)
    .bind(recipe.kind.as_str())
    .bind(&recipe.steps_json)
    .bind(i64::from(recipe.enabled))
    .bind(recipe.updated_at)
    .bind(&recipe.id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn delete_build_recipe_tx(
    tx: &mut Transaction<'_, Sqlite>,
    recipe_id: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query("DELETE FROM build_recipes WHERE id = ?1")
        .bind(recipe_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected())
}

pub async fn get_build_recipe(
    pool: &SqlitePool,
    recipe_id: &str,
) -> Result<Option<BuildRecipeRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, repo_id, name, kind, steps_json, enabled, created_at, updated_at
        FROM build_recipes
        WHERE id = ?1
        "#,
    )
    .bind(recipe_id)
    .fetch_optional(pool)
    .await?;
    row.map(recipe_from_row).transpose()
}

pub async fn list_build_recipes_for_repo(
    pool: &SqlitePool,
    repo_id: &str,
) -> Result<Vec<BuildRecipeRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, repo_id, name, kind, steps_json, enabled, created_at, updated_at
        FROM build_recipes
        WHERE repo_id = ?1
        ORDER BY name ASC, id ASC
        "#,
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(recipe_from_row).collect()
}

pub async fn list_all_build_recipes_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<BuildRecipeRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, repo_id, name, kind, steps_json, enabled, created_at, updated_at
        FROM build_recipes
        ORDER BY repo_id ASC, name ASC, id ASC
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().map(recipe_from_row).collect()
}

pub async fn insert_verification_run_tx(
    tx: &mut Transaction<'_, Sqlite>,
    run: &VerificationRunRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO verification_runs (
          id, item_id, repo_id, recipe_id, recipe_name, worktree_id, worktree_path,
          revision, git_head_sha, worktree_tree_digest, post_tree_digest,
          worktree_mutated_during_run, status, source,
          started_at, completed_at, summary_text, failure_attribution
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
        "#,
    )
    .bind(&run.id)
    .bind(&run.item_id)
    .bind(&run.repo_id)
    .bind(&run.recipe_id)
    .bind(&run.recipe_name)
    .bind(&run.worktree_id)
    .bind(&run.worktree_path)
    .bind(&run.revision)
    .bind(&run.git_head_sha)
    .bind(&run.worktree_tree_digest)
    .bind(&run.post_tree_digest)
    .bind(i64::from(run.worktree_mutated_during_run))
    .bind(run.status.as_str())
    .bind(run.source.as_str())
    .bind(run.started_at)
    .bind(run.completed_at)
    .bind(&run.summary_text)
    .bind(&run.failure_attribution)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct VerificationRunFinalUpdate<'a> {
    pub run_id: &'a str,
    pub status: VerificationRunStatus,
    pub post_tree_digest: Option<&'a str>,
    pub worktree_mutated_during_run: bool,
    pub completed_at: i64,
    pub summary_text: &'a str,
    pub failure_attribution: Option<&'a str>,
}

/// Finalizes a verification run WITHOUT ever overwriting the pre-run
/// `worktree_tree_digest` or `git_head_sha`.
pub async fn finalize_verification_run_tx(
    tx: &mut Transaction<'_, Sqlite>,
    update: &VerificationRunFinalUpdate<'_>,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE verification_runs
        SET status = ?1,
            post_tree_digest = ?2,
            worktree_mutated_during_run = ?3,
            completed_at = ?4,
            summary_text = ?5,
            failure_attribution = ?6
        WHERE id = ?7 AND status = 'running'
        "#,
    )
    .bind(update.status.as_str())
    .bind(update.post_tree_digest)
    .bind(i64::from(update.worktree_mutated_during_run))
    .bind(update.completed_at)
    .bind(update.summary_text)
    .bind(update.failure_attribution)
    .bind(update.run_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn get_verification_run(
    pool: &SqlitePool,
    run_id: &str,
) -> Result<Option<VerificationRunRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, recipe_id, recipe_name, worktree_id, worktree_path,
               revision, git_head_sha, worktree_tree_digest, post_tree_digest,
               worktree_mutated_during_run, status, source,
               started_at, completed_at, summary_text, failure_attribution
        FROM verification_runs
        WHERE id = ?1
        "#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.map(run_from_row).transpose()
}

pub async fn list_verification_runs_for_item(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<VerificationRunRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, recipe_id, recipe_name, worktree_id, worktree_path,
               revision, git_head_sha, worktree_tree_digest, post_tree_digest,
               worktree_mutated_during_run, status, source,
               started_at, completed_at, summary_text, failure_attribution
        FROM verification_runs
        WHERE item_id = ?1
        ORDER BY started_at DESC, id DESC
        "#,
    )
    .bind(item_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(run_from_row).collect()
}

/// Lists passing, unmutated daemon-executed verification runs matching the
/// exact `(item_id, revision)` pair, newest first.
///
/// Strictly excludes untrusted `agent_mcp_note` records and runs without a
/// recorded pre-run worktree tree digest. Callers must still verify the live
/// worktree digest before treating a run as `Tested-by:` eligible.
pub async fn list_passing_verification_runs_for_item_and_revision(
    pool: &SqlitePool,
    item_id: &str,
    revision: &str,
) -> Result<Vec<VerificationRunRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, repo_id, recipe_id, recipe_name, worktree_id, worktree_path,
               revision, git_head_sha, worktree_tree_digest, post_tree_digest,
               worktree_mutated_during_run, status, source,
               started_at, completed_at, summary_text, failure_attribution
        FROM verification_runs
        WHERE item_id = ?1
          AND revision = ?2
          AND status = 'passed'
          AND source = 'daemon_recipe_runner'
          AND worktree_mutated_during_run = 0
          AND worktree_tree_digest != ''
        ORDER BY started_at DESC, id DESC
        "#,
    )
    .bind(item_id)
    .bind(revision)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(run_from_row).collect()
}

pub async fn insert_verification_run_step_tx(
    tx: &mut Transaction<'_, Sqlite>,
    step: &VerificationRunStepRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO verification_run_steps (
          id, run_id, step_index, step_id, name, program, args_json, status,
          exit_code, duration_ms, stdout_log, stderr_log, started_at, completed_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        "#,
    )
    .bind(&step.id)
    .bind(&step.run_id)
    .bind(step.step_index)
    .bind(&step.step_id)
    .bind(&step.name)
    .bind(&step.program)
    .bind(&step.args_json)
    .bind(step.status.as_str())
    .bind(step.exit_code)
    .bind(step.duration_ms)
    .bind(&step.stdout_log)
    .bind(&step.stderr_log)
    .bind(step.started_at)
    .bind(step.completed_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct VerificationStepUpdate<'a> {
    pub id: &'a str,
    pub status: VerificationStepStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub stdout_log: &'a str,
    pub stderr_log: &'a str,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
}

pub async fn update_verification_run_step_tx(
    tx: &mut Transaction<'_, Sqlite>,
    update: &VerificationStepUpdate<'_>,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE verification_run_steps
        SET status = ?1,
            exit_code = ?2,
            duration_ms = ?3,
            stdout_log = ?4,
            stderr_log = ?5,
            started_at = ?6,
            completed_at = ?7
        WHERE id = ?8
        "#,
    )
    .bind(update.status.as_str())
    .bind(update.exit_code)
    .bind(update.duration_ms)
    .bind(update.stdout_log)
    .bind(update.stderr_log)
    .bind(update.started_at)
    .bind(update.completed_at)
    .bind(update.id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn list_verification_run_steps(
    pool: &SqlitePool,
    run_id: &str,
) -> Result<Vec<VerificationRunStepRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, run_id, step_index, step_id, name, program, args_json, status,
               exit_code, duration_ms, stdout_log, stderr_log, started_at, completed_at
        FROM verification_run_steps
        WHERE run_id = ?1
        ORDER BY step_index ASC
        "#,
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(step_from_row).collect()
}

/// Reconciles `verification_runs` (and child `verification_run_steps`) left in
/// `running` status by an unclean daemon exit, transitioning them to `error`
/// while preserving all captured logs and setting `completed_at` and an
/// explicit interruption reason.
pub async fn reconcile_interrupted_verification_runs(
    pool: &SqlitePool,
    now_unix_secs: i64,
) -> Result<u64, DbError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let reason = "interrupted by daemon restart";

    sqlx::query(
        r#"
        UPDATE verification_run_steps
        SET status = 'error',
            completed_at = COALESCE(completed_at, ?1)
        WHERE status = 'running'
          AND run_id IN (SELECT id FROM verification_runs WHERE status = 'running')
        "#,
    )
    .bind(now_unix_secs)
    .execute(&mut *tx)
    .await?;

    let runs_updated = sqlx::query(
        r#"
        UPDATE verification_runs
        SET status = 'error',
            worktree_mutated_during_run = 1,
            completed_at = COALESCE(completed_at, ?1),
            summary_text = CASE
              WHEN TRIM(summary_text) = '' THEN ?2
              ELSE summary_text || ' (' || ?2 || ')'
            END,
            failure_attribution = COALESCE(NULLIF(TRIM(failure_attribution), ''), ?2)
        WHERE status = 'running'
        "#,
    )
    .bind(now_unix_secs)
    .bind(reason)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    tx.commit().await?;
    Ok(runs_updated)
}
