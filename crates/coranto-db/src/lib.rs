use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Connection, Sqlite, SqlitePool, Transaction};

pub mod build;
pub mod ensemble;
pub mod error;
pub mod github_review;
pub mod inbox;
pub mod models;
pub mod outbound_mail;
pub mod search;
pub mod store;
pub mod worktree;

pub use error::DbError;
pub use inbox::{
    CachedPrSyncState, InboxItemRow, InboxQueryParams, PinnedRepoTileRow, PrDiffMetaRow,
};
pub use models::{
    AuditLogRecord, BuildRecipeRecord, DraftKind, DraftRecord, EnsembleRunRecord,
    FileViewedStateRecord, GithubReviewSubmissionRecord, ItemRecord, MailMessageRecord,
    NewAuditLogEntry, PrCheckRecord, PrCommentRecord, PrCommitRecord, PrDiffRecord, PrRecord,
    RepositoryRecord, SearchHit, SubscriptionRecord, VerificationRunRecord,
    VerificationRunStepRecord, WorktreeRecord,
};
pub use outbound_mail::{OutboundMailDeliveryMessageRecord, OutboundMailDeliveryRecord};
pub use search::sanitize_fts_query;
pub use store::{sha256_bytes_hex, sha256_hex};

const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_CONNECTIONS: u32 = 5;

/// Handle to Coranto's local SQLite WAL + FTS5 database.
#[derive(Debug, Clone)]
pub struct Database {
    pool: SqlitePool,
}

/// Resolves the default SQLite path: `~/.coranto/coranto.db`.
pub fn default_db_path() -> Result<PathBuf, DbError> {
    let Some(home) = std::env::var_os("HOME") else {
        return Err(DbError::InvalidConfig(
            "cannot determine HOME directory; specify --db-path".to_owned(),
        ));
    };
    let home_path = PathBuf::from(home);
    if !home_path.is_absolute() {
        return Err(DbError::InvalidConfig(
            "HOME directory must be an absolute path; specify --db-path".to_owned(),
        ));
    }
    Ok(home_path.join(".coranto").join("coranto.db"))
}

impl Database {
    /// Opens a file-backed SQLite database with WAL mode, foreign keys,
    /// `recursive_triggers`, `NORMAL` sync, busy timeout, and runs embedded
    /// forward migrations idempotently.
    pub async fn open(path: &Path) -> Result<Self, DbError> {
        Self::open_internal(path, false).await
    }

    /// Opens the database enforcing that its parent directory is owned by the
    /// current user and tightened to mode `0700` on Unix (used for the default
    /// `~/.coranto/coranto.db` path).
    pub async fn open_private(path: &Path) -> Result<Self, DbError> {
        Self::open_internal(path, true).await
    }

    async fn open_internal(path: &Path, enforce_parent_0700: bool) -> Result<Self, DbError> {
        let resolved_path = prepare_parent_dir(path, enforce_parent_0700)?;

        let options = SqliteConnectOptions::new()
            .filename(&resolved_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(DEFAULT_BUSY_TIMEOUT)
            .pragma("recursive_triggers", "ON");

        let pool = SqlitePoolOptions::new()
            .max_connections(DEFAULT_MAX_CONNECTIONS)
            .connect_with(options)
            .await?;

        let db = Self { pool };
        db.verify_pragmas().await?;
        db.run_migrations().await?;
        Ok(db)
    }

    /// Runs embedded forward migrations idempotently without dropping existing data.
    ///
    /// Executes migrations on a dedicated connection with `PRAGMA foreign_keys = OFF`
    /// outside SQLx's per-migration transaction so table-rebuild migrations (such as
    /// `0010`) preserve referencing FK values (e.g. `verification_runs.worktree_id`),
    /// then unconditionally restores `PRAGMA foreign_keys = ON` and verifies
    /// `PRAGMA foreign_key_check` is clean.
    pub async fn run_migrations(&self) -> Result<(), DbError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("PRAGMA foreign_keys = OFF")
            .execute(&mut *conn)
            .await?;

        let migrate_res = sqlx::migrate!("./migrations").run(&mut *conn).await;

        let restore_res = sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&mut *conn)
            .await;
        if let Err(err) = restore_res {
            // Never return a connection with `foreign_keys = OFF` to the pool.
            let _ = conn.detach().close().await;
            return Err(err.into());
        }
        migrate_res?;

        let fk_violations: Vec<(String, i64, String, i64)> =
            sqlx::query_as("PRAGMA foreign_key_check")
                .fetch_all(&mut *conn)
                .await?;
        if !fk_violations.is_empty() {
            return Err(DbError::InvalidData(format!(
                "foreign key check failed after migrations: {fk_violations:?}"
            )));
        }
        Ok(())
    }

    /// Returns the underlying SQLite connection pool.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Begins a `DEFERRED` SQLite transaction suitable for read-only snapshots.
    ///
    /// For any transaction that writes (especially read-then-write flows), use
    /// [`Self::begin_immediate`] instead: upgrading a deferred read transaction
    /// in WAL mode bypasses `busy_timeout` and fails immediately with
    /// `SQLITE_BUSY` when another connection holds the write lock.
    pub async fn begin(&self) -> Result<Transaction<'_, Sqlite>, DbError> {
        Ok(self.pool.begin().await?)
    }

    /// Begins a `BEGIN IMMEDIATE` SQLite transaction that acquires the write
    /// reservation up front so concurrent writers wait up to `busy_timeout`
    /// instead of failing immediately with `SQLITE_BUSY` during lock upgrade.
    ///
    /// Drop-without-commit rolls back the transaction automatically.
    pub async fn begin_immediate(&self) -> Result<Transaction<'_, Sqlite>, DbError> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// Closes all pooled SQLite connections cleanly during daemon shutdown.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Returns the active `PRAGMA journal_mode` value (lowercased).
    pub async fn journal_mode(&self) -> Result<String, DbError> {
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&self.pool)
            .await?;
        Ok(mode.to_ascii_lowercase())
    }

    /// Returns whether `PRAGMA foreign_keys` is enabled on connections.
    pub async fn foreign_keys_enabled(&self) -> Result<bool, DbError> {
        let enabled: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&self.pool)
            .await?;
        Ok(enabled != 0)
    }

    /// Returns whether `PRAGMA recursive_triggers` is enabled on connections.
    pub async fn recursive_triggers_enabled(&self) -> Result<bool, DbError> {
        let enabled: i64 = sqlx::query_scalar("PRAGMA recursive_triggers")
            .fetch_one(&self.pool)
            .await?;
        Ok(enabled != 0)
    }

    /// Performs a cross-protocol FTS5 search ranked by `bm25()`.
    pub async fn search(&self, raw_query: &str, limit: u32) -> Result<Vec<SearchHit>, DbError> {
        search::search_fts(&self.pool, raw_query, limit).await
    }

    pub async fn list_repositories(&self) -> Result<Vec<RepositoryRecord>, DbError> {
        store::list_repositories(&self.pool).await
    }

    pub async fn get_repository(&self, repo_id: &str) -> Result<Option<RepositoryRecord>, DbError> {
        inbox::get_repository(&self.pool, repo_id).await
    }

    pub async fn get_repository_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<RepositoryRecord>, DbError> {
        inbox::get_repository_by_slug(&self.pool, slug).await
    }

    pub async fn list_subscriptions(
        &self,
        repo_id: &str,
    ) -> Result<Vec<SubscriptionRecord>, DbError> {
        store::list_subscriptions(&self.pool, repo_id).await
    }

    pub async fn list_all_subscriptions(&self) -> Result<Vec<SubscriptionRecord>, DbError> {
        inbox::list_all_subscriptions(&self.pool).await
    }

    pub async fn get_subscription(
        &self,
        sub_id: &str,
    ) -> Result<Option<SubscriptionRecord>, DbError> {
        inbox::get_subscription(&self.pool, sub_id).await
    }

    pub async fn list_all_drafts(&self) -> Result<Vec<DraftRecord>, DbError> {
        inbox::list_all_drafts(&self.pool).await
    }

    pub async fn list_all_viewed_files(&self) -> Result<Vec<FileViewedStateRecord>, DbError> {
        inbox::list_all_viewed_files(&self.pool).await
    }

    pub async fn list_triage_overrides(&self) -> Result<Vec<ItemRecord>, DbError> {
        inbox::list_triage_overrides(&self.pool).await
    }

    pub async fn query_inbox(
        &self,
        params: &InboxQueryParams,
    ) -> Result<(Vec<InboxItemRow>, u64), DbError> {
        inbox::query_inbox(&self.pool, params).await
    }

    pub async fn get_inbox_item_summary(
        &self,
        item_id: &str,
    ) -> Result<Option<InboxItemRow>, DbError> {
        inbox::get_inbox_item_summary(&self.pool, item_id).await
    }

    pub async fn list_pinned_repo_tiles(
        &self,
        now_unix_secs: i64,
    ) -> Result<Vec<PinnedRepoTileRow>, DbError> {
        inbox::list_pinned_repo_tiles(&self.pool, now_unix_secs).await
    }

    pub async fn get_item(&self, item_id: &str) -> Result<Option<ItemRecord>, DbError> {
        store::get_item(&self.pool, item_id).await
    }

    pub async fn list_items(
        &self,
        triage_state: Option<coranto_core::TriageState>,
    ) -> Result<Vec<ItemRecord>, DbError> {
        store::list_items(&self.pool, triage_state).await
    }

    pub async fn list_mail_messages(
        &self,
        item_id: &str,
    ) -> Result<Vec<MailMessageRecord>, DbError> {
        store::list_mail_messages(&self.pool, item_id).await
    }

    pub async fn get_pr_record(&self, item_id: &str) -> Result<Option<PrRecord>, DbError> {
        store::get_pr_record(&self.pool, item_id).await
    }

    pub async fn list_open_pr_numbers_for_repo(&self, repo_id: &str) -> Result<Vec<u64>, DbError> {
        inbox::list_open_pr_numbers_for_repo(&self.pool, repo_id).await
    }

    pub async fn list_cached_pr_sync_states_for_repo(
        &self,
        repo_id: &str,
    ) -> Result<Vec<CachedPrSyncState>, DbError> {
        inbox::list_cached_pr_sync_states_for_repo(&self.pool, repo_id).await
    }

    pub async fn list_pr_comments(&self, item_id: &str) -> Result<Vec<PrCommentRecord>, DbError> {
        store::list_pr_comments(&self.pool, item_id).await
    }

    pub async fn list_pr_checks(&self, item_id: &str) -> Result<Vec<PrCheckRecord>, DbError> {
        store::list_pr_checks(&self.pool, item_id).await
    }

    pub async fn list_pr_commits(&self, item_id: &str) -> Result<Vec<PrCommitRecord>, DbError> {
        store::list_pr_commits(&self.pool, item_id).await
    }

    pub async fn get_pr_diff(
        &self,
        item_id: &str,
        head_sha: &str,
    ) -> Result<Option<PrDiffRecord>, DbError> {
        store::get_pr_diff(&self.pool, item_id, head_sha).await
    }

    pub async fn list_pr_diff_metas(&self, item_id: &str) -> Result<Vec<PrDiffMetaRow>, DbError> {
        inbox::list_pr_diff_metas(&self.pool, item_id).await
    }

    pub async fn get_draft(&self, draft_id: &str) -> Result<Option<DraftRecord>, DbError> {
        store::get_draft(&self.pool, draft_id).await
    }

    pub async fn get_latest_draft_for_item(
        &self,
        item_id: &str,
    ) -> Result<Option<DraftRecord>, DbError> {
        store::get_latest_draft_for_item(&self.pool, item_id).await
    }

    pub async fn get_latest_draft_for_item_by_kind(
        &self,
        item_id: &str,
        draft_kind: DraftKind,
    ) -> Result<Option<DraftRecord>, DbError> {
        store::get_latest_draft_for_item_by_kind(&self.pool, item_id, draft_kind).await
    }

    pub async fn delete_latest_draft_for_item_with_audit(
        &self,
        item_id: &str,
        actor: &str,
        now_unix_secs: i64,
        audit_payload_for_draft: impl FnOnce(&str) -> String,
    ) -> Result<(Option<String>, Option<i64>), DbError> {
        store::delete_latest_draft_for_item_with_audit(
            &self.pool,
            item_id,
            actor,
            now_unix_secs,
            audit_payload_for_draft,
        )
        .await
    }

    pub async fn delete_latest_draft_for_item_by_kind_with_audit(
        &self,
        item_id: &str,
        draft_kind: DraftKind,
        actor: &str,
        now_unix_secs: i64,
        audit_payload_for_draft: impl FnOnce(&str) -> String,
    ) -> Result<(Option<String>, Option<i64>), DbError> {
        store::delete_latest_draft_for_item_by_kind_with_audit(
            &self.pool,
            item_id,
            draft_kind,
            actor,
            now_unix_secs,
            audit_payload_for_draft,
        )
        .await
    }

    pub async fn find_latest_ai_suggestion_by_id(
        &self,
        suggestion_id: &str,
    ) -> Result<Option<AuditLogRecord>, DbError> {
        store::find_latest_ai_suggestion_by_id(&self.pool, suggestion_id).await
    }

    pub async fn list_file_viewed_states(
        &self,
        item_id: &str,
        revision: &str,
    ) -> Result<Vec<FileViewedStateRecord>, DbError> {
        store::list_file_viewed_states(&self.pool, item_id, revision).await
    }

    pub async fn list_audit_logs(&self) -> Result<Vec<AuditLogRecord>, DbError> {
        store::list_audit_logs(&self.pool).await
    }

    pub async fn list_outbound_mail_deliveries_for_item(
        &self,
        item_id: &str,
    ) -> Result<
        Vec<(
            OutboundMailDeliveryRecord,
            Vec<OutboundMailDeliveryMessageRecord>,
        )>,
        DbError,
    > {
        outbound_mail::list_deliveries_for_item(&self.pool, item_id).await
    }

    pub async fn list_worktrees(&self) -> Result<Vec<WorktreeRecord>, DbError> {
        worktree::list_worktrees(&self.pool).await
    }

    pub async fn get_worktree(&self, worktree_id: &str) -> Result<Option<WorktreeRecord>, DbError> {
        worktree::get_worktree(&self.pool, worktree_id).await
    }

    pub async fn get_worktree_by_item(
        &self,
        item_id: &str,
    ) -> Result<Option<WorktreeRecord>, DbError> {
        worktree::get_worktree_by_item(&self.pool, item_id).await
    }

    pub async fn list_worktrees_by_item(
        &self,
        item_id: &str,
    ) -> Result<Vec<WorktreeRecord>, DbError> {
        worktree::list_worktrees_by_item(&self.pool, item_id).await
    }

    pub async fn get_worktree_origin_item_id(
        &self,
        worktree_id: &str,
    ) -> Result<Option<String>, DbError> {
        worktree::get_worktree_origin_item_id(&self.pool, worktree_id).await
    }

    pub async fn get_build_recipe(
        &self,
        recipe_id: &str,
    ) -> Result<Option<BuildRecipeRecord>, DbError> {
        build::get_build_recipe(&self.pool, recipe_id).await
    }

    pub async fn list_build_recipes_for_repo(
        &self,
        repo_id: &str,
    ) -> Result<Vec<BuildRecipeRecord>, DbError> {
        build::list_build_recipes_for_repo(&self.pool, repo_id).await
    }

    pub async fn get_verification_run(
        &self,
        run_id: &str,
    ) -> Result<Option<VerificationRunRecord>, DbError> {
        build::get_verification_run(&self.pool, run_id).await
    }

    pub async fn list_verification_runs_for_item(
        &self,
        item_id: &str,
    ) -> Result<Vec<VerificationRunRecord>, DbError> {
        build::list_verification_runs_for_item(&self.pool, item_id).await
    }

    pub async fn list_passing_verification_runs_for_item_and_revision(
        &self,
        item_id: &str,
        revision: &str,
    ) -> Result<Vec<VerificationRunRecord>, DbError> {
        build::list_passing_verification_runs_for_item_and_revision(&self.pool, item_id, revision)
            .await
    }

    pub async fn list_verification_run_steps(
        &self,
        run_id: &str,
    ) -> Result<Vec<VerificationRunStepRecord>, DbError> {
        build::list_verification_run_steps(&self.pool, run_id).await
    }

    pub async fn list_github_review_submissions(
        &self,
        item_id: &str,
    ) -> Result<Vec<GithubReviewSubmissionRecord>, DbError> {
        github_review::list_submissions_for_item(&self.pool, item_id).await
    }

    pub async fn get_github_review_submission(
        &self,
        id: &str,
    ) -> Result<Option<GithubReviewSubmissionRecord>, DbError> {
        github_review::get_submission(&self.pool, id).await
    }

    pub async fn find_blocking_github_review_submission(
        &self,
        payload_sha256: &str,
    ) -> Result<Option<GithubReviewSubmissionRecord>, DbError> {
        github_review::find_blocking_submission_by_sha(&self.pool, payload_sha256).await
    }

    pub async fn get_ensemble_run(
        &self,
        run_id: &str,
    ) -> Result<Option<EnsembleRunRecord>, DbError> {
        ensemble::get_ensemble_run(&self.pool, run_id).await
    }

    pub async fn list_ensemble_runs(
        &self,
        item_id: &str,
        revision: Option<&str>,
    ) -> Result<Vec<EnsembleRunRecord>, DbError> {
        ensemble::list_ensemble_runs(&self.pool, item_id, revision).await
    }

    pub async fn save_draft_with_audit(
        &self,
        draft: &DraftRecord,
        actor: &str,
        payload_json: &str,
    ) -> Result<i64, DbError> {
        store::save_draft_with_audit(&self.pool, draft, actor, payload_json).await
    }

    async fn verify_pragmas(&self) -> Result<(), DbError> {
        let mode = self.journal_mode().await?;
        if mode != "wal" {
            return Err(DbError::PragmaMismatch {
                pragma: "journal_mode",
                expected: "wal",
                actual: mode,
            });
        }
        if !self.foreign_keys_enabled().await? {
            return Err(DbError::PragmaMismatch {
                pragma: "foreign_keys",
                expected: "1",
                actual: "0".to_owned(),
            });
        }
        if !self.recursive_triggers_enabled().await? {
            return Err(DbError::PragmaMismatch {
                pragma: "recursive_triggers",
                expected: "1",
                actual: "0".to_owned(),
            });
        }
        Ok(())
    }
}

/// Tightens an existing private directory to mode `0700` on Unix after verifying
/// it is not a symlink and is owned by the current effective user.
///
/// Upstream symlink ancestors (such as macOS `/tmp -> /private/tmp`,
/// `/var -> /private/var`, or Linux `/home -> /var/home`) are canonicalized,
/// while a symlink at `dir` itself is always rejected.
pub fn ensure_private_dir_owned(dir: &Path) -> Result<(), DbError> {
    let _ = ensure_dir_inner(dir, true)?;
    Ok(())
}

fn ensure_dir_inner(dir: &Path, enforce_0700: bool) -> Result<PathBuf, DbError> {
    let (base, missing) = split_existing_parent(dir, enforce_0700)?;
    let existed = missing.is_empty();
    let mut current = base;

    for segment in missing {
        current.push(segment);
        fs::create_dir(&current)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&current, fs::Permissions::from_mode(0o700))?;
        }
    }

    if enforce_0700 || !existed {
        let meta = fs::symlink_metadata(&current)?;
        if meta.file_type().is_symlink() {
            return Err(DbError::InvalidConfig(format!(
                "refusing to use symlink database directory `{}`",
                current.display()
            )));
        }
        if !meta.is_dir() {
            return Err(DbError::InvalidConfig(format!(
                "database directory path `{}` is not a directory",
                current.display()
            )));
        }
        #[cfg(unix)]
        if enforce_0700 {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};

            // SAFETY: `geteuid` has no preconditions and cannot fail.
            let euid = unsafe { libc::geteuid() };
            if meta.uid() != euid {
                return Err(DbError::InvalidConfig(format!(
                    "refusing to use database directory `{}` owned by uid {} (expected {})",
                    current.display(),
                    meta.uid(),
                    euid
                )));
            }
            if meta.permissions().mode() & 0o077 != 0 {
                fs::set_permissions(&current, fs::Permissions::from_mode(0o700))?;
            }
        }
    }

    Ok(current)
}

fn prepare_parent_dir(path: &Path, enforce_parent_0700: bool) -> Result<PathBuf, DbError> {
    let Some(file_name) = path.file_name() else {
        return Err(DbError::InvalidConfig(format!(
            "database path `{}` must reference a file",
            path.display()
        )));
    };

    let resolved_path = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => {
            let resolved_parent = ensure_dir_inner(parent, enforce_parent_0700)?;
            resolved_parent.join(file_name)
        }
        None => path.to_path_buf(),
    };

    reject_symlink_db_files(&resolved_path)?;
    Ok(resolved_path)
}

/// Standard OS-level compatibility symlinks (macOS `/tmp -> /private/tmp`,
/// `/var -> /private/var`, Linux FHS `/var/run`, `/var/lock`) that may appear
/// as the direct parent of an explicit `--db-path` when `0700` ownership is
/// not being enforced on that shared directory.
fn is_os_compat_symlink_dir(dir: &Path) -> bool {
    matches!(
        dir.to_str(),
        Some("/tmp" | "/var" | "/var/run" | "/var/lock")
    )
}

/// Resolves upstream symlinks (e.g. macOS `/tmp -> /private/tmp`,
/// `/var -> /private/var`, Linux `/home -> /var/home`, or a symlinked home
/// directory) while strictly rejecting a symlink at the Coranto-owned target
/// directory `dir` itself.
fn split_existing_parent(
    dir: &Path,
    enforce_0700: bool,
) -> Result<(PathBuf, Vec<OsString>), DbError> {
    // `components().as_path()` strips trailing separators so `symlink_metadata`
    // does not dereference a trailing `/` on a symlinked directory.
    let dir = dir.components().as_path();

    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() && (enforce_0700 || !is_os_compat_symlink_dir(dir)) {
                return Err(DbError::InvalidConfig(format!(
                    "refusing to use symlink database directory `{}`",
                    dir.display()
                )));
            }
            if !meta.file_type().is_symlink() && !meta.is_dir() {
                return Err(DbError::InvalidConfig(format!(
                    "database directory path `{}` is not a directory",
                    dir.display()
                )));
            }
            let canonical = fs::canonicalize(dir).map_err(|err| {
                DbError::InvalidConfig(format!(
                    "failed to resolve database directory `{}`: {err}",
                    dir.display()
                ))
            })?;
            if !canonical.is_dir() {
                return Err(DbError::InvalidConfig(format!(
                    "database directory path `{}` is not a directory",
                    dir.display()
                )));
            }
            return Ok((canonical, Vec::new()));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(DbError::Io(err)),
    }

    let mut missing = Vec::new();
    let mut cursor = dir;
    while let Some(name) = cursor.file_name() {
        let Some(next_parent) = cursor.parent() else {
            break;
        };
        missing.push(name.to_os_string());
        if next_parent.as_os_str().is_empty() {
            let cwd = std::env::current_dir()?;
            missing.reverse();
            return Ok((cwd, missing));
        }
        match fs::symlink_metadata(next_parent) {
            Ok(meta) => {
                if !meta.file_type().is_symlink() && !meta.is_dir() {
                    return Err(DbError::InvalidConfig(format!(
                        "database ancestor path `{}` is not a directory",
                        next_parent.display()
                    )));
                }
                let canonical = fs::canonicalize(next_parent).map_err(|err| {
                    DbError::InvalidConfig(format!(
                        "failed to resolve database ancestor `{}`: {err}",
                        next_parent.display()
                    ))
                })?;
                if !canonical.is_dir() {
                    return Err(DbError::InvalidConfig(format!(
                        "resolved database ancestor `{}` is not a directory",
                        canonical.display()
                    )));
                }
                missing.reverse();
                return Ok((canonical, missing));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                cursor = next_parent;
            }
            Err(err) => return Err(DbError::Io(err)),
        }
    }

    Err(DbError::InvalidConfig(format!(
        "cannot resolve parent directory for `{}`",
        dir.display()
    )))
}

fn reject_symlink_db_files(db_path: &Path) -> Result<(), DbError> {
    let mut candidates = vec![db_path.to_path_buf()];
    if let Some(file_name) = db_path.file_name() {
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = file_name.to_os_string();
            sidecar.push(suffix);
            candidates.push(db_path.with_file_name(sidecar));
        }
    }

    for candidate in candidates {
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(DbError::InvalidConfig(format!(
                    "refusing to use symlink database file `{}`",
                    candidate.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(DbError::Io(err)),
        }
    }
    Ok(())
}
