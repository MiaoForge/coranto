use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Current HTTP/WS API version served by `corantod`.
pub const API_VERSION: &str = "v1";

/// Minimal unauthenticated liveness payload returned by `GET /api/v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DaemonHealth {
    pub status: String,
    pub version: String,
}

/// Authenticated daemon metadata returned by `GET /api/v1/info`.
///
/// `git_identity` holds the local reviewer identity resolved from
/// `git config user.name` and `git config user.email` (`Name <email>`),
/// omitted when unset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DaemonInfo {
    pub name: String,
    pub version: String,
    pub api_version: String,
    pub bind_addr: String,
    pub static_assets_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub git_identity: Option<String>,
}

/// Structured error body returned by all HTTP API error responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
}

/// Request payload for establishing a local session.
///
/// On default loopback daemons without an explicit bootstrap secret or
/// `--require-bootstrap-secret`, `bootstrap_secret` may be omitted.
/// When the daemon requires a bootstrap secret (non-loopback bind, explicit
/// `--bootstrap-secret`, or `--require-bootstrap-secret`), callers must
/// supply the matching token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CreateSessionRequest {
    #[serde(default)]
    pub bootstrap_secret: Option<String>,
}

/// Session metadata returned after a successful `POST /api/v1/auth/session`.
///
/// The session identifier itself is stored solely in an `HttpOnly; SameSite=Strict`
/// cookie and is never echoed in the JSON body. State-changing endpoints require
/// the client to echo `csrf_token` in the `X-Coranto-Csrf` header alongside a
/// validated loopback/tauri `Origin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionInfo {
    pub csrf_token: String,
    #[ts(type = "number")]
    pub expires_at_unix_secs: u64,
}

/// Response returned by the guarded `POST /api/v1/confirm/check` endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ConfirmCheckResponse {
    pub ok: bool,
    #[ts(type = "number")]
    pub checked_at_unix_secs: u64,
}
