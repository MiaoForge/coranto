use std::path::PathBuf;

use coranto_cli::CliError;

/// Typed errors emitted by `coranto-worktree`.
#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("worktree is pinned")]
    Pinned,
    #[error("invalid worktree configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid git ref `{git_ref}`: {reason}")]
    InvalidGitRef { git_ref: String, reason: String },
    #[error("repository path `{path}` does not exist or is not a git repository")]
    InvalidRepository { path: PathBuf },
    #[error("commit `{commit}` does not exist in repository `{repo_path}`")]
    MissingCommit { repo_path: PathBuf, commit: String },
    #[error("refusing worktree operation: path `{path}` escapes root `{root}` ({reason})")]
    PathEscape {
        root: PathBuf,
        path: PathBuf,
        reason: String,
    },
    #[error("worktree `{worktree_id}` at `{path}` is busy ({active_leases} active lease(s))")]
    WorktreeBusy {
        worktree_id: String,
        path: PathBuf,
        active_leases: usize,
    },
    #[error("worktree `{worktree_id}` is currently being removed")]
    WorktreeRemoving { worktree_id: String },
    #[error("no applicable patch messages found for revision `{revision}`")]
    NoPatchesToApply { revision: String },
    #[error("failed to apply mailing list patches in `{path}`: {stderr}")]
    PatchApplyFailed { path: PathBuf, stderr: String },
    #[error("git command failed: {0}")]
    GitCommandFailed(String),
    #[error("worktree operation cancelled")]
    Cancelled,
    #[error("worktree operation timed out")]
    Timeout,
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl WorktreeError {
    pub(crate) fn from_cli(err: CliError) -> Self {
        match err {
            CliError::Cancelled { .. } => Self::Cancelled,
            CliError::Timeout { .. } => Self::Timeout,
            CliError::NonZeroExit {
                program,
                exit_code,
                stderr,
                ..
            } => {
                let stderr_text = String::from_utf8_lossy(&stderr).trim().to_owned();
                if stderr_text.is_empty() {
                    Self::GitCommandFailed(format!("`{program}` exited with {exit_code:?}"))
                } else {
                    Self::GitCommandFailed(format!("`{program}` failed: {stderr_text}"))
                }
            }
            other => Self::GitCommandFailed(other.to_string()),
        }
    }
}
