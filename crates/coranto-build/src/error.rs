use coranto_sandbox::SandboxError;
use coranto_worktree::WorktreeError;

/// Typed errors emitted by the build recipe runner and worktree digester.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("invalid build recipe: {0}")]
    InvalidRecipe(String),
    #[error("worktree error: {0}")]
    Worktree(#[from] WorktreeError),
    #[error("sandbox error: {0}")]
    Sandbox(#[from] SandboxError),
    #[error("git command failed while computing worktree digest: {0}")]
    DigestFailed(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}
