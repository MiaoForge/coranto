use coranto_approval::{ApprovalError, PreSendValidationReport};
use coranto_cli::CliError;
use coranto_core::{OutboundActionKind, OutboundMailDeliveryStatus, ProtocolKind};
use coranto_db::{DbError, OutboundMailDeliveryMessageRecord, OutboundMailDeliveryRecord};

/// Typed errors emitted by `coranto-outbound-mail`.
#[derive(Debug, thiserror::Error)]
pub enum OutboundMailError {
    #[error("unsupported outbound action kind for mailing list delivery: {0}")]
    UnsupportedActionKind(OutboundActionKind),
    #[error("item `{0}` not found")]
    ItemNotFound(String),
    #[error("item `{item_id}` has protocol `{actual}` (expected `mailing_list`)")]
    ProtocolMismatch {
        item_id: String,
        actual: ProtocolKind,
    },
    #[error(
        "transport `b4_send` does not support single mailing list replies; use `git_send_email`"
    )]
    UnsupportedTransportForAction,
    #[error("transport `b4_send` requires a prepared b4 worktree branch and cannot send raw .eml files: {0}")]
    UnsupportedTransportForRawEml(String),
    #[error("generated b4 series does not match the approved payload: {0}")]
    B4SeriesMismatch(String),
    #[error("outbound mailing list payload failed pre-send validation")]
    ValidationFailed(PreSendValidationReport),
    #[error("header or CLI flag injection rejected in `{field}`: {reason}")]
    FlagInjection { field: String, reason: String },
    #[error("invalid outbound mailing list payload: {0}")]
    InvalidPayload(String),
    #[error("failed to format RFC 2822 message: {0}")]
    MessageFormatting(String),
    #[error("duplicate or partial delivery already exists for payload SHA-256 `{payload_sha256}`")]
    DuplicateOrPartialDelivery {
        payload_sha256: String,
        existing: Box<OutboundMailDeliveryRecord>,
        messages: Vec<OutboundMailDeliveryMessageRecord>,
    },
    #[error("outbound mail delivery `{0}` not found")]
    DeliveryNotFound(String),
    #[error("outbound mail delivery `{delivery_id}` has status `{status}` and cannot be resumed (expected `partial_failure`)")]
    DeliveryNotResumable {
        delivery_id: String,
        status: OutboundMailDeliveryStatus,
    },
    #[error("no unsent messages remain to resume")]
    ResumeNothingUnsent,
    #[error("resume payload mismatch: {0}")]
    ResumeMismatch(String),
    #[error("approval gate rejected outbound mail delivery: {0}")]
    Approval(#[from] ApprovalError),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("transport CLI error: {0}")]
    Cli(CliError),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}
