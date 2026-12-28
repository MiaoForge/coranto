use std::time::Duration;

/// Typed errors emitted by `coranto-acp`.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// Refused to spawn a real provider because one or more mandatory
    /// runtime preconditions (worktree isolation, OS sandbox, credential
    /// scrubbing, or ACP permission policy hook) were absent or invalid.
    #[error("live ACP execution blocked (missing: {missing_joined}): {reason}", missing_joined = .missing.join(", "))]
    ExecutionGateBlocked {
        missing: Vec<String>,
        reason: String,
    },

    #[error("failed to spawn ACP process `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },

    #[error("ACP transport I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ACP JSON-RPC line exceeded limit of {limit} bytes")]
    OversizedLine { limit: usize },

    #[error("malformed ACP JSON-RPC message: {reason}")]
    MalformedMessage { reason: String },

    #[error("unexpected EOF from ACP transport (stderr: {stderr})")]
    UnexpectedEof { stderr: String },

    #[error("ACP RPC error ({code}): {message}")]
    RpcError {
        code: i64,
        message: String,
        data: Option<serde_json::Value>,
    },

    #[error("ACP operation `{operation}` timed out after {timeout:?}")]
    Timeout {
        operation: String,
        timeout: Duration,
    },

    #[error("ACP operation `{operation}` was cancelled")]
    Cancelled { operation: String },

    #[error("ACP protocol error: {0}")]
    Protocol(String),

    #[error("ACP client is closed")]
    Closed,
}
