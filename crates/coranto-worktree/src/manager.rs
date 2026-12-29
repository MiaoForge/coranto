use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_cli::{CliRunner, CliSpec};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

use crate::error::WorktreeError;
use crate::leases::{ActiveWorktreeLeases, RemovalGuard};
use crate::mbox::{format_messages_as_mboxrd, MailPatchSource};
use crate::path::{
    build_worktree_path, compute_dir_disk_bytes, ensure_subdir_within_root, ensure_worktree_root,
    validate_git_ref, verify_leaf_worktree_path, verify_path_within_root,
};

const CLEANUP_TIMEOUT: Duration = Duration::from_secs(15);

async fn compute_dir_disk_bytes_async(path: PathBuf) -> Result<u64, WorktreeError> {
    tokio::task::spawn_blocking(move || compute_dir_disk_bytes(&path))
        .await
        .map_err(|err| {
            WorktreeError::Io(std::io::Error::other(format!(
                "worktree disk usage task failed: {err}"
            )))
        })?
}

async fn remove_dir_all_async(path: PathBuf) -> Result<(), WorktreeError> {
    tokio::task::spawn_blocking(move || fs::remove_dir_all(&path))
        .await
        .map_err(|err| {
            WorktreeError::Io(std::io::Error::other(format!(
                "worktree directory removal task failed: {err}"
            )))
        })??;
    Ok(())
}

/// Configuration for [`WorktreeManager`].
#[derive(Debug, Clone)]
pub struct WorktreeConfig {
    pub wt_root: PathBuf,
    pub git_bin: PathBuf,
    pub timeout: Duration,
}

impl WorktreeConfig {
    pub fn new(wt_root: PathBuf, git_bin: PathBuf, timeout: Duration) -> Self {
        Self {
            wt_root,
            git_bin,
            timeout,
        }
    }
}

/// Request to prepare a detached worktree checked out at a GitHub PR commit.
#[derive(Debug, Clone)]
pub struct PreparePrWorktreeRequest {
    pub worktree_id: String,
    pub repo_path: PathBuf,
    pub repo_key: String,
    pub item_id: String,
    pub commit_ref: String,
    pub revision_label: String,
    pub recreate: bool,
}

/// Request to prepare a detached worktree with a Mailing List patch series applied.
#[derive(Debug, Clone)]
pub struct PrepareMailWorktreeRequest {
    pub worktree_id: String,
    pub repo_path: PathBuf,
    pub repo_key: String,
    pub item_id: String,
    pub base_ref: Option<String>,
    pub revision_label: String,
    pub previous_applied_revision: Option<String>,
    /// Original pre-patch `base_commit` recorded when the worktree was prepared,
    /// preserved across idempotent reuse (`recreate: false`).
    pub previous_base_commit: Option<String>,
    pub patches: MailPatchSource,
    pub recreate: bool,
}

/// Request to safely remove an isolated worktree and prune git metadata.
#[derive(Debug, Clone)]
pub struct RemoveWorktreeRequest {
    pub worktree_id: String,
    pub repo_path: Option<PathBuf>,
    pub worktree_path: PathBuf,
}

/// Outcome returned after creating or reusing a detached review worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedWorktree {
    pub path: PathBuf,
    pub base_commit: String,
    pub applied_revision: String,
    pub disk_bytes: u64,
    pub reused: bool,
}

/// Outcome returned after removing a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalOutcome {
    pub removed_path: PathBuf,
    pub dir_existed: bool,
    pub pruned: bool,
}

/// Orchestrates isolated detached git worktrees under a single configured root
/// using system `git` via [`CliRunner`].
///
/// Guarantees:
/// - Worktrees live strictly at depth 2: `<wt_root>/<sanitized_repo>/<sanitized_item_id>/`.
/// - The user's primary checkout, active branch, and working tree are never modified.
/// - Active leases and overlapping in-flight operations block prepare/remove atomically.
/// - Path traversal (`..`), non-depth-2 targets, and symlinks at or below `<wt_root>` are rejected.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    config: WorktreeConfig,
    runner: CliRunner,
    leases: ActiveWorktreeLeases,
}

impl WorktreeManager {
    pub fn new(config: WorktreeConfig, runner: CliRunner, leases: ActiveWorktreeLeases) -> Self {
        Self {
            config,
            runner,
            leases,
        }
    }

    pub fn root(&self) -> &Path {
        &self.config.wt_root
    }

    pub fn leases(&self) -> &ActiveWorktreeLeases {
        &self.leases
    }

    /// Computes the deterministic detached worktree path for `(repo_key, item_id)`.
    pub fn planned_path(&self, repo_key: &str, item_id: &str) -> Result<PathBuf, WorktreeError> {
        build_worktree_path(&self.config.wt_root, repo_key, item_id)
    }

    /// Acquires an exclusive guard for `(worktree_id, path)` so callers such as
    /// `corantod` can serialize filesystem operations together with SQLite writes.
    pub fn try_begin_exclusive(
        &self,
        worktree_id: &str,
        path: &Path,
    ) -> Result<RemovalGuard, WorktreeError> {
        self.leases.try_begin_removal(worktree_id, path)
    }

    /// Checks out a local commit/ref for a GitHub PR into a detached worktree
    /// without mutating the repository's primary checkout or active branch.
    pub async fn prepare_github_pr(
        &self,
        req: PreparePrWorktreeRequest,
        cancel: CancellationToken,
    ) -> Result<PreparedWorktree, WorktreeError> {
        let planned = self.planned_path(&req.repo_key, &req.item_id)?;
        let guard = self.try_begin_exclusive(&req.worktree_id, &planned)?;
        self.prepare_github_pr_with_guard(&guard, req, cancel).await
    }

    /// Variant of [`Self::prepare_github_pr`] requiring a caller-held exclusive
    /// [`RemovalGuard`] covering `(req.worktree_id, planned_path)`.
    pub async fn prepare_github_pr_with_guard(
        &self,
        guard: &RemovalGuard,
        req: PreparePrWorktreeRequest,
        cancel: CancellationToken,
    ) -> Result<PreparedWorktree, WorktreeError> {
        let planned_raw = self.planned_path(&req.repo_key, &req.item_id)?;
        if !guard.matches(&req.worktree_id, &planned_raw) {
            return Err(WorktreeError::InvalidConfig(
                "exclusive guard does not match target PR worktree".to_owned(),
            ));
        }

        let commit_ref = validate_git_ref(&req.commit_ref)?;
        self.verify_git_repo(&req.repo_path, cancel.clone()).await?;
        let commit_sha = self
            .resolve_commit(&req.repo_path, &commit_ref, cancel.clone())
            .await?;

        let canon_root = ensure_worktree_root(&self.config.wt_root)?;
        let planned = build_worktree_path(&canon_root, &req.repo_key, &req.item_id)?;
        let target_path = verify_leaf_worktree_path(&canon_root, &planned)?;

        // Idempotent reuse check runs strictly while holding the exclusive guard.
        if !req.recreate && target_path.exists() {
            if let Some(current_head) = self
                .inspect_detached_head(&target_path, cancel.clone())
                .await
            {
                if current_head == commit_sha {
                    let disk_bytes = compute_dir_disk_bytes_async(target_path.clone()).await?;
                    return Ok(PreparedWorktree {
                        path: target_path,
                        base_commit: commit_sha,
                        applied_revision: req.revision_label,
                        disk_bytes,
                        reused: true,
                    });
                }
            }
        }

        self.remove_existing_unlocked(&canon_root, Some(&req.repo_path), &target_path, &cancel)
            .await?;
        if let Some(parent) = target_path.parent() {
            ensure_subdir_within_root(&canon_root, parent)?;
        }

        if let Err(err) = self
            .git_worktree_add_detach(&req.repo_path, &target_path, &commit_sha, cancel)
            .await
        {
            self.cleanup_after_failure(&canon_root, &req.repo_path, &target_path)
                .await;
            return Err(err);
        }
        let disk_bytes = compute_dir_disk_bytes_async(target_path.clone()).await?;

        Ok(PreparedWorktree {
            path: target_path,
            base_commit: commit_sha,
            applied_revision: req.revision_label,
            disk_bytes,
            reused: false,
        })
    }

    /// Creates a detached worktree at `base_ref` (default `HEAD`) and applies a
    /// Mailing List patch series via `git am --patch-format=mboxrd`.
    pub async fn prepare_mailing_list(
        &self,
        req: PrepareMailWorktreeRequest,
        cancel: CancellationToken,
    ) -> Result<PreparedWorktree, WorktreeError> {
        let planned = self.planned_path(&req.repo_key, &req.item_id)?;
        let guard = self.try_begin_exclusive(&req.worktree_id, &planned)?;
        self.prepare_mailing_list_with_guard(&guard, req, cancel)
            .await
    }

    /// Variant of [`Self::prepare_mailing_list`] requiring a caller-held
    /// exclusive [`RemovalGuard`] covering `(req.worktree_id, planned_path)`.
    pub async fn prepare_mailing_list_with_guard(
        &self,
        guard: &RemovalGuard,
        req: PrepareMailWorktreeRequest,
        cancel: CancellationToken,
    ) -> Result<PreparedWorktree, WorktreeError> {
        let planned_raw = self.planned_path(&req.repo_key, &req.item_id)?;
        if !guard.matches(&req.worktree_id, &planned_raw) {
            return Err(WorktreeError::InvalidConfig(
                "exclusive guard does not match target mailing list worktree".to_owned(),
            ));
        }

        let mbox_bytes = match &req.patches {
            MailPatchSource::Messages(messages) => {
                if messages.is_empty() {
                    return Err(WorktreeError::NoPatchesToApply {
                        revision: req.revision_label,
                    });
                }
                format_messages_as_mboxrd(messages)
            }
            MailPatchSource::Mbox(bytes) => {
                if bytes.iter().all(u8::is_ascii_whitespace) {
                    return Err(WorktreeError::NoPatchesToApply {
                        revision: req.revision_label,
                    });
                }
                bytes.clone()
            }
        };

        let base_ref = match req.base_ref.as_deref() {
            Some(raw) => validate_git_ref(raw)?,
            None => "HEAD".to_owned(),
        };
        self.verify_git_repo(&req.repo_path, cancel.clone()).await?;
        let base_commit = self
            .resolve_commit(&req.repo_path, &base_ref, cancel.clone())
            .await?;

        let canon_root = ensure_worktree_root(&self.config.wt_root)?;
        let planned = build_worktree_path(&canon_root, &req.repo_key, &req.item_id)?;
        let target_path = verify_leaf_worktree_path(&canon_root, &planned)?;

        // Reuse check runs strictly while holding the exclusive guard.
        if !req.recreate
            && req.base_ref.is_none()
            && req.previous_applied_revision.as_deref() == Some(req.revision_label.as_str())
            && target_path.exists()
        {
            if let Some(_current_head) = self
                .inspect_detached_head(&target_path, cancel.clone())
                .await
            {
                let preserved_base = req
                    .previous_base_commit
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or(base_commit);
                let disk_bytes = compute_dir_disk_bytes_async(target_path.clone()).await?;
                return Ok(PreparedWorktree {
                    path: target_path,
                    base_commit: preserved_base,
                    applied_revision: req.revision_label,
                    disk_bytes,
                    reused: true,
                });
            }
        }

        self.remove_existing_unlocked(&canon_root, Some(&req.repo_path), &target_path, &cancel)
            .await?;
        if let Some(parent) = target_path.parent() {
            ensure_subdir_within_root(&canon_root, parent)?;
        }

        if let Err(err) = self
            .git_worktree_add_detach(&req.repo_path, &target_path, &base_commit, cancel.clone())
            .await
        {
            self.cleanup_after_failure(&canon_root, &req.repo_path, &target_path)
                .await;
            return Err(err);
        }

        let mbox_file = match write_temp_mbox(&mbox_bytes) {
            Ok(file) => file,
            Err(err) => {
                self.cleanup_after_failure(&canon_root, &req.repo_path, &target_path)
                    .await;
                return Err(err);
            }
        };

        let am_spec = self
            .git_spec(Some(&target_path))
            .args([
                "-c",
                "user.name=Coranto Worktree",
                "-c",
                "user.email=coranto@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "am",
                "--patch-format=mboxrd",
                "--",
            ])
            .arg(mbox_file.path());

        match self.runner.run_with_cancel(&am_spec, cancel).await {
            Ok(output) if output.success() => {}
            Ok(output) => {
                let stderr = output.stderr_lossy().trim().to_owned();
                let stdout = output.stdout_lossy().trim().to_owned();
                let detail = if !stderr.is_empty() { stderr } else { stdout };
                self.cleanup_after_failure(&canon_root, &req.repo_path, &target_path)
                    .await;
                return Err(WorktreeError::PatchApplyFailed {
                    path: target_path,
                    stderr: detail,
                });
            }
            Err(err) => {
                self.cleanup_after_failure(&canon_root, &req.repo_path, &target_path)
                    .await;
                return Err(WorktreeError::from_cli(err));
            }
        }

        drop(mbox_file);
        let disk_bytes = compute_dir_disk_bytes_async(target_path.clone()).await?;

        Ok(PreparedWorktree {
            path: target_path,
            base_commit,
            applied_revision: req.revision_label,
            disk_bytes,
            reused: false,
        })
    }

    /// Safely removes a depth-2 worktree directory strictly inside `wt_root`
    /// while enforcing active-lease and symlink/traversal guards, then prunes
    /// git worktree metadata.
    pub async fn remove_worktree(
        &self,
        req: RemoveWorktreeRequest,
        cancel: CancellationToken,
    ) -> Result<RemovalOutcome, WorktreeError> {
        let verified_target = verify_leaf_worktree_path(&self.config.wt_root, &req.worktree_path)?;
        let guard = self.try_begin_exclusive(&req.worktree_id, &verified_target)?;
        self.remove_worktree_with_guard(&guard, req, cancel).await
    }

    /// Variant of [`Self::remove_worktree`] requiring a caller-held exclusive
    /// [`RemovalGuard`] covering `(req.worktree_id, req.worktree_path)`.
    pub async fn remove_worktree_with_guard(
        &self,
        guard: &RemovalGuard,
        req: RemoveWorktreeRequest,
        cancel: CancellationToken,
    ) -> Result<RemovalOutcome, WorktreeError> {
        let verified_target = verify_leaf_worktree_path(&self.config.wt_root, &req.worktree_path)?;
        if !guard.matches(&req.worktree_id, &verified_target) {
            return Err(WorktreeError::InvalidConfig(
                "exclusive guard does not match target worktree removal".to_owned(),
            ));
        }

        let dir_existed = verified_target.exists();
        let res = self
            .remove_existing_unlocked(
                &self.config.wt_root,
                req.repo_path.as_deref(),
                &verified_target,
                &cancel,
            )
            .await;

        let pruned = match res {
            Ok(pruned) => pruned,
            Err(err) => {
                // Ensure stale git worktree administrative entries are pruned even
                // after cancellation or partial failure.
                if let Some(repo_path) = req.repo_path.as_deref() {
                    let _ = self
                        .git_worktree_prune(repo_path, CancellationToken::new(), CLEANUP_TIMEOUT)
                        .await;
                }
                return Err(err);
            }
        };

        self.remove_empty_repo_parent(&self.config.wt_root, &verified_target);

        Ok(RemovalOutcome {
            removed_path: verified_target,
            dir_existed,
            pruned,
        })
    }

    async fn remove_existing_unlocked(
        &self,
        wt_root: &Path,
        repo_path: Option<&Path>,
        target_path: &Path,
        cancel: &CancellationToken,
    ) -> Result<bool, WorktreeError> {
        let verified = verify_leaf_worktree_path(wt_root, target_path)?;
        let valid_repo = match repo_path {
            Some(repo) if repo.exists() => self.verify_git_repo(repo, cancel.clone()).await.is_ok(),
            _ => false,
        };

        if verified.exists() {
            if valid_repo {
                if let Some(repo) = repo_path {
                    let spec = self
                        .git_spec(Some(repo))
                        .args(["worktree", "remove", "--force"])
                        .arg(&verified);
                    match self.runner.run_with_cancel(&spec, cancel.clone()).await {
                        Ok(_) => {}
                        Err(
                            err @ (coranto_cli::CliError::Cancelled { .. }
                            | coranto_cli::CliError::Timeout { .. }),
                        ) => {
                            return Err(WorktreeError::from_cli(err));
                        }
                        Err(_) => {
                            // Fall through to safe directory removal if git no longer tracks it.
                        }
                    }
                }
            }
            if verified.exists() {
                // Re-verify strict depth-2 target immediately before recursive deletion.
                let rechecked = verify_leaf_worktree_path(wt_root, &verified)?;
                remove_dir_all_async(rechecked).await?;
            }
        }

        if valid_repo {
            if let Some(repo) = repo_path {
                self.git_worktree_prune(repo, cancel.clone(), self.config.timeout)
                    .await?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn cleanup_after_failure(&self, canon_root: &Path, repo_path: &Path, target_path: &Path) {
        let fresh = CancellationToken::new();
        if target_path.exists() {
            let abort_spec = self
                .git_spec(Some(target_path))
                .timeout(CLEANUP_TIMEOUT)
                .args(["am", "--abort"]);
            let _ = self
                .runner
                .run_with_cancel(&abort_spec, fresh.clone())
                .await;
        }

        let remove_spec = self
            .git_spec(Some(repo_path))
            .timeout(CLEANUP_TIMEOUT)
            .args(["worktree", "remove", "--force"])
            .arg(target_path);
        let _ = self
            .runner
            .run_with_cancel(&remove_spec, fresh.clone())
            .await;

        if target_path.exists() {
            if let Ok(rechecked) = verify_leaf_worktree_path(canon_root, target_path) {
                let _ = remove_dir_all_async(rechecked).await;
            }
        }
        let _ = self
            .git_worktree_prune(repo_path, fresh, CLEANUP_TIMEOUT)
            .await;
        self.remove_empty_repo_parent(canon_root, target_path);
    }

    fn remove_empty_repo_parent(&self, wt_root: &Path, leaf_target: &Path) {
        if let Some(parent) = leaf_target.parent() {
            if let Ok(verified_parent) = verify_path_within_root(wt_root, parent) {
                let _ = fs::remove_dir(&verified_parent);
            }
        }
    }

    async fn verify_git_repo(
        &self,
        repo_path: &Path,
        cancel: CancellationToken,
    ) -> Result<(), WorktreeError> {
        if !repo_path.exists() {
            return Err(WorktreeError::InvalidRepository {
                path: repo_path.to_path_buf(),
            });
        }
        let spec = self
            .git_spec(Some(repo_path))
            .args(["rev-parse", "--git-dir"]);
        match self.runner.run_checked_with_cancel(&spec, cancel).await {
            Ok(_) => Ok(()),
            Err(err @ coranto_cli::CliError::Cancelled { .. })
            | Err(err @ coranto_cli::CliError::Timeout { .. }) => Err(WorktreeError::from_cli(err)),
            Err(_) => Err(WorktreeError::InvalidRepository {
                path: repo_path.to_path_buf(),
            }),
        }
    }

    async fn resolve_commit(
        &self,
        repo_path: &Path,
        commit_ref: &str,
        cancel: CancellationToken,
    ) -> Result<String, WorktreeError> {
        let verify_expr = format!("{commit_ref}^{{commit}}");
        let spec = self
            .git_spec(Some(repo_path))
            .args(["rev-parse", "--verify", &verify_expr]);
        let output = match self.runner.run_checked_with_cancel(&spec, cancel).await {
            Ok(out) => out,
            Err(err @ coranto_cli::CliError::Cancelled { .. })
            | Err(err @ coranto_cli::CliError::Timeout { .. }) => {
                return Err(WorktreeError::from_cli(err));
            }
            Err(_) => {
                return Err(WorktreeError::MissingCommit {
                    repo_path: repo_path.to_path_buf(),
                    commit: commit_ref.to_owned(),
                });
            }
        };
        let sha = output.stdout_lossy().trim().to_owned();
        validate_git_ref(&sha)
    }

    async fn inspect_detached_head(
        &self,
        worktree_path: &Path,
        cancel: CancellationToken,
    ) -> Option<String> {
        // Must be detached (symbolic-ref HEAD fails when detached).
        let sym_spec = self
            .git_spec(Some(worktree_path))
            .args(["symbolic-ref", "-q", "HEAD"]);
        let sym_out = self
            .runner
            .run_with_cancel(&sym_spec, cancel.clone())
            .await
            .ok()?;
        if sym_out.success() {
            return None;
        }
        let head_spec =
            self.git_spec(Some(worktree_path))
                .args(["rev-parse", "--verify", "HEAD^{commit}"]);
        let head_out = self
            .runner
            .run_checked_with_cancel(&head_spec, cancel)
            .await
            .ok()?;
        let sha = head_out.stdout_lossy().trim().to_owned();
        if sha.is_empty() {
            None
        } else {
            Some(sha)
        }
    }

    async fn git_worktree_add_detach(
        &self,
        repo_path: &Path,
        target_path: &Path,
        commit_sha: &str,
        cancel: CancellationToken,
    ) -> Result<(), WorktreeError> {
        let _ = self
            .git_worktree_prune(repo_path, cancel.clone(), self.config.timeout)
            .await;

        let spec = self
            .git_spec(Some(repo_path))
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "worktree",
                "add",
                "--detach",
            ])
            .arg(target_path)
            .arg(commit_sha);
        self.runner
            .run_checked_with_cancel(&spec, cancel)
            .await
            .map_err(WorktreeError::from_cli)?;
        Ok(())
    }

    async fn git_worktree_prune(
        &self,
        repo_path: &Path,
        cancel: CancellationToken,
        timeout: Duration,
    ) -> Result<(), WorktreeError> {
        let spec = self
            .git_spec(Some(repo_path))
            .timeout(timeout)
            .args(["worktree", "prune"]);
        self.runner
            .run_checked_with_cancel(&spec, cancel)
            .await
            .map_err(WorktreeError::from_cli)?;
        Ok(())
    }

    fn git_spec(&self, repo_path: Option<&Path>) -> CliSpec {
        let mut spec = CliSpec::new(&self.config.git_bin)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("SSH_AUTH_SOCK")
            .env_remove("GPG_AGENT_INFO")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env_remove("SMTP_USER")
            .env_remove("SMTP_PASSWORD")
            .env_remove("SMTP_PASS")
            .env_remove("GIT_SEND_EMAIL_SMTP_USER")
            .env_remove("GIT_SEND_EMAIL_SMTP_PASS")
            .env_remove("GIT_PAGER")
            .env_remove("PAGER")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_CONFIG")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_CONFIG_SYSTEM")
            .env_remove("GIT_CONFIG_COUNT")
            .timeout(self.config.timeout);

        for (key, _) in std::env::vars_os() {
            let upper = key.as_encoded_bytes().to_ascii_uppercase();
            if upper != b"GIT_CONFIG_NOSYSTEM"
                && (upper == b"GIT_CONFIG" || upper.starts_with(b"GIT_CONFIG_"))
            {
                spec = spec.env_remove(key);
            }
        }

        if let Some(path) = repo_path {
            spec = spec.arg("-C").arg(path);
        }
        spec
    }
}

fn write_temp_mbox(bytes: &[u8]) -> Result<NamedTempFile, WorktreeError> {
    use std::io::Write;
    let mut file = NamedTempFile::new()?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn git_spec_strips_config_overrides_and_pins_nosystem() {
        let dir = tempfile::tempdir().expect("tempdir");
        let manager = WorktreeManager::new(
            WorktreeConfig::new(
                dir.path().join("wt"),
                PathBuf::from("git"),
                Duration::from_secs(5),
            ),
            CliRunner::new(),
            ActiveWorktreeLeases::new(),
        );
        let spec = manager.git_spec(None);
        assert_eq!(
            spec.env_set.get(OsStr::new("GIT_CONFIG_NOSYSTEM")),
            Some(&std::ffi::OsString::from("1"))
        );
        for key in [
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(
                spec.env_remove.contains(OsStr::new(key)),
                "git_spec must remove `{key}`"
            );
        }
    }
}
