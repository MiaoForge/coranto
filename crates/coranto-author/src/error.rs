use std::path::PathBuf;

use coranto_acp::AcpError;
use coranto_cli::CliError;
use coranto_worktree::WorktreeError;

/// Typed errors emitted by the author iteration loop and `b4 trailers -u` collector.
#[derive(Debug, thiserror::Error)]
pub enum AuthorError {
    #[error("invalid author iteration configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid worktree path `{path}`: {reason}")]
    InvalidWorktree { path: PathBuf, reason: String },
    #[error("sandbox confinement unavailable: {reason}")]
    SandboxUnavailable { reason: String },
    #[error("worktree `{path}` has uncommitted or untracked changes; commit or clean before running this operation")]
    DirtyWorktree { path: PathBuf },
    #[error("worktree error: {0}")]
    Worktree(#[from] WorktreeError),
    #[error("ACP execution error: {0}")]
    Acp(#[from] AcpError),
    #[error("CLI execution failed: {0}")]
    Cli(#[from] CliError),
    #[error("author guardrail blocked forbidden action(s): {reasons:?}")]
    GateBlocked { reasons: Vec<String> },
    #[error("forbidden agent-written trailer `{trailer}` detected in {context}: `{line}`")]
    ForbiddenTrailerDetected {
        trailer: String,
        context: String,
        line: String,
    },
    #[error("b4 trailers -u failed (exit_code={exit_code:?}): {detail}")]
    B4TrailersFailed {
        exit_code: Option<i32>,
        detail: String,
    },
    #[error("git command failed: {0}")]
    GitFailed(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
