use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Typed client-to-daemon WebSocket messages sent over `GET /api/v1/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum WsClientMessage {
    Ping {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        nonce: Option<String>,
    },
}

/// Typed daemon-to-client WebSocket events pushed over `GET /api/v1/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum WsServerEvent {
    Ready {
        version: String,
        api_version: String,
    },
    Pong {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        nonce: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}
