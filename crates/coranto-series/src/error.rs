use std::path::PathBuf;

use coranto_cli::CliError;

/// Typed errors emitted by Mailing List series preparation operations.
#[derive(Debug, thiserror::Error)]
pub enum SeriesError {
    #[error("invalid series configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid cover letter: {0}")]
    InvalidCoverLetter(String),
    #[error("worktree path escape rejected ({path}): {reason}")]
    PathEscape { path: PathBuf, reason: String },
    #[error("invalid git ref `{git_ref}`: {reason}")]
    InvalidGitRef { git_ref: String, reason: String },
    #[error("worktree has uncommitted changes; clean or stash before reordering")]
    DirtyWorktree,
    #[error("series reorder rejected: {0}")]
    InvalidReorder(String),
    #[error("series reorder failed with conflict and was rolled back: {0}")]
    ReorderConflict(String),
    #[error("series reorder failed ({cause}) and rollback also failed: {rollback_error}")]
    ReorderRollbackFailed {
        cause: String,
        rollback_error: String,
    },
    #[error("header injection rejected in `{source_name}`: {reason}")]
    HeaderInjection { source_name: String, reason: String },
    #[error("tool `{tool}` failed: {message}")]
    ToolFailed { tool: String, message: String },
    #[error("git command failed: {0}")]
    GitFailed(String),
    #[error("approval/preflight error: {0}")]
    Approval(#[from] coranto_approval::ApprovalError),
    #[error("cli execution failed: {0}")]
    Cli(#[from] CliError),
    #[error("sandbox confinement failed: {0}")]
    Sandbox(#[from] coranto_sandbox::SandboxError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}
