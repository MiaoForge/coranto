pub mod api;
pub mod domain;
pub mod ws;

#[cfg(test)]
mod ts_export;

pub use api::{
    ApiErrorBody, ConfirmCheckResponse, CreateSessionRequest, DaemonHealth, DaemonInfo,
    SessionInfo, API_VERSION,
};
pub use domain::{AuditEventKind, FileLineRef, ItemRole, MailTrailer, ProtocolKind, TriageState};
pub use ws::{WsClientMessage, WsServerEvent};

/// Core domain error shared across Coranto crates.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("internal error: {0}")]
    Internal(String),
}
