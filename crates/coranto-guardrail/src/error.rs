use serde::{Deserialize, Serialize};

/// Structured guardrail rejection describing which Gate 1 or Gate 2 rule failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuardrailViolation {
    #[error(
        "path escape outside worktree `{worktree}`: requested `{requested}` (resolved: `{resolved}`): {reason}"
    )]
    PathEscape {
        requested: String,
        resolved: String,
        worktree: String,
        reason: String,
    },
    #[error("agent-authored Signed-off-by trailer is forbidden on line {line}")]
    AgentSignedOffByForbidden { line: usize, value: String },
    #[error("Tested-by trailer rejected on line {line}: {reason}")]
    TestedByRejected {
        line: usize,
        value: String,
        reason: String,
    },
}

/// Top-level error type returned by `coranto-guardrail`.
#[derive(Debug, thiserror::Error)]
pub enum GuardrailError {
    #[error("database error: {0}")]
    Db(#[from] coranto_db::DbError),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid guardrail configuration: {0}")]
    InvalidConfig(String),
}
