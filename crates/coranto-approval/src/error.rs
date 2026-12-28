use crate::validate::PreSendValidationReport;

/// Typed errors returned by `coranto-approval`.
#[derive(Debug, thiserror::Error)]
pub enum ApprovalError {
    #[error("approval token is required")]
    MissingToken,
    #[error("approval token is invalid")]
    InvalidToken,
    #[error("approval token has expired")]
    ExpiredToken,
    #[error("approval token has already been consumed")]
    AlreadyConsumed,
    #[error("approval token does not match the outbound payload SHA-256")]
    PayloadMismatch,
    #[error("approval token belongs to a different item")]
    ItemMismatch,
    #[error("approval token is bound to a different outbound action kind")]
    ActionMismatch,
    #[error("approval token TTL must be positive and within allowed bounds")]
    InvalidTtl,
    #[error("outbound payload failed pre-send validation")]
    ValidationFailed(PreSendValidationReport),
    #[error("random number generator failed: {0}")]
    Rng(String),
    #[error("database error: {0}")]
    Db(#[from] coranto_db::DbError),
    #[error("failed to serialize audit payload: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("outbound sender failed: {0}")]
    SenderFailed(String),
}
