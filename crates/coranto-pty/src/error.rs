use std::path::PathBuf;

/// Typed errors returned by `coranto-pty` validation, spawn, and I/O operations.
#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("PTY working directory root does not exist or is invalid `{path}`: {message}")]
    InvalidRoot { path: PathBuf, message: String },
    #[error("invalid PTY working directory `{requested}`: {reason}")]
    InvalidCwd { requested: String, reason: String },
    #[error("PTY session limit reached ({max} concurrent sessions)")]
    SessionLimitReached { max: usize },
    #[error("PTY manager is shutting down")]
    ShuttingDown,
    #[error("PTY session is closed")]
    SessionClosed,
    #[error("PTY spawn failed: {0}")]
    SpawnFailed(String),
    #[error("PTY resize failed: {0}")]
    ResizeFailed(String),
    #[error("PTY input write failed: {0}")]
    WriteFailed(String),
    #[error("PTY input buffer is full")]
    InputBufferFull,
    #[error("failed to generate session identifier: {0}")]
    Rng(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}
