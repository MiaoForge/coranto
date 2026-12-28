use std::borrow::Cow;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use coranto_core::{WsClientMessage, WsServerEvent, API_VERSION};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::error::HttpError;
use crate::security::{extract_session_cookie, validate_required_origin};
use crate::server::AppState;

/// Authenticated WebSocket upgrade endpoint (`GET /api/v1/ws`).
///
/// Browsers cannot attach custom CSRF headers to `new WebSocket(...)`, so WebSocket
/// security relies on:
/// 1. Mandatory `Origin` matching `Host` (host + effective port) or explicit trusted origins.
/// 2. Valid `HttpOnly; SameSite=Strict` `coranto_session` cookie, continuously enforced
///    until the session expires.
pub async fn ws_handler(State(state): State<AppState>, mut parts: Parts) -> Response {
    if let Err(err) = validate_required_origin(&parts.headers, &state.trusted_origins) {
        return err.into_response();
    }

    let Some(session_id) = extract_session_cookie(&parts.headers) else {
        return HttpError::unauthorized("unauthorized", "valid session cookie required")
            .into_response();
    };
    let Some(session) = state.sessions.get(&session_id) else {
        return HttpError::unauthorized("unauthorized", "session is invalid or expired")
            .into_response();
    };

    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };

    let shutdown = state.shutdown.clone();
    let expires_at = session.expires_at;
    ws.on_upgrade(move |socket| handle_socket(socket, shutdown, expires_at))
}

async fn handle_socket(mut socket: WebSocket, shutdown: CancellationToken, expires_at: Instant) {
    let ready = WsServerEvent::Ready {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        api_version: API_VERSION.to_owned(),
    };
    if send_event(&mut socket, &ready).await.is_err() {
        return;
    }

    let expiry = tokio::time::sleep_until(expires_at);
    tokio::pin!(expiry);

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                let _ = socket
                    .send(Message::Close(Some(CloseFrame {
                        code: 1001,
                        reason: Cow::Borrowed("daemon shutting down"),
                    })))
                    .await;
                let _ = socket.close().await;
                break;
            }
            _ = &mut expiry => {
                let _ = socket
                    .send(Message::Close(Some(CloseFrame {
                        code: 1008,
                        reason: Cow::Borrowed("session expired"),
                    })))
                    .await;
                let _ = socket.close().await;
                break;
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else {
                    break;
                };
                match message {
                    Message::Text(text) => {
                        match serde_json::from_str::<WsClientMessage>(&text) {
                            Ok(WsClientMessage::Ping { nonce }) => {
                                let pong = WsServerEvent::Pong { nonce };
                                if send_event(&mut socket, &pong).await.is_err() {
                                    break;
                                }
                            }
                            Err(err) => {
                                let err_event = WsServerEvent::Error {
                                    code: "invalid_message".to_owned(),
                                    message: err.to_string(),
                                };
                                if send_event(&mut socket, &err_event).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Message::Ping(payload) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Binary(_) => {
                        let err_event = WsServerEvent::Error {
                            code: "unsupported_frame".to_owned(),
                            message: "binary WebSocket frames are not supported".to_owned(),
                        };
                        if send_event(&mut socket, &err_event).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    Message::Pong(_) => {}
                }
            }
        }
    }
}

async fn send_event(socket: &mut WebSocket, event: &WsServerEvent) -> Result<(), ()> {
    let Ok(payload) = serde_json::to_string(event) else {
        return Err(());
    };
    socket.send(Message::Text(payload)).await.map_err(|_| ())
}
