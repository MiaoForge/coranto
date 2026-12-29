use coranto_acp::AcpError;

/// Typed errors emitted by `coranto-mcp`.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("invalid argument `{field}`: {reason}")]
    InvalidArgument { field: &'static str, reason: String },

    #[error("revision mismatch: expected `{expected}`, got `{actual}`")]
    RevisionMismatch { expected: String, actual: String },

    #[error("item mismatch: expected `{expected}`, got `{actual}`")]
    ItemMismatch { expected: String, actual: String },

    #[error(
        "forbidden trailer `{trailer}` in `{field}`: agent output may not sign or attest trailers"
    )]
    ForbiddenTrailer {
        field: &'static str,
        trailer: String,
    },

    #[error("unauthorized MCP session token")]
    Unauthorized,

    #[error("unknown MCP method `{0}`")]
    MethodNotFound(String),

    #[error("unknown MCP tool `{0}`")]
    ToolNotFound(String),

    #[error("run `{0}` not found")]
    RunNotFound(String),

    #[error("no agent transport configured for provider `{0}`")]
    TransportUnavailable(String),

    #[error("{0}")]
    ProviderNotConfigured(String),

    #[error("{0}")]
    ProviderUnavailable(String),

    #[error("{0}")]
    SandboxUnavailable(String),

    #[error("prepared isolated worktree is required before starting an agent run")]
    WorktreeRequired,

    #[error("duplicate agent run id `{0}`")]
    DuplicateRun(String),

    #[error("agent coordinator is shutting down")]
    ShuttingDown,

    #[error("ACP error: {0}")]
    Acp(#[from] AcpError),

    #[error("audit sink error: {0}")]
    Sink(String),

    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}
