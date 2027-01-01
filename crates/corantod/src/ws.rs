use std::borrow::Cow;
use std::pin::Pin;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use coranto_core::{WsClientMessage, WsServerEvent, API_VERSION};
use tokio::time::{Instant, Sleep};
use tokio_util::sync::CancellationToken;

use crate::error::HttpError;
use crate::security::{extract_session_cookie, validate_required_origin};
use crate::server::AppState;

const CLOSE_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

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

    let expires_at = session.expires_at;
    let events_rx = state.events.subscribe();
    let app_state = state.clone();
    ws.on_upgrade(move |socket| handle_socket(socket, app_state, expires_at, events_rx))
}

pub(crate) enum SendOutcome {
    Sent,
    Shutdown,
    Expired,
    Closed,
}

async fn handle_socket(
    mut socket: WebSocket,
    state: AppState,
    expires_at: Instant,
    mut events_rx: tokio::sync::broadcast::Receiver<WsServerEvent>,
) {
    let shutdown = state.shutdown.clone();
    let mut _watch_lease: Option<crate::workbench::watch::WatchLease> = None;
    let expiry = tokio::time::sleep_until(expires_at);
    tokio::pin!(expiry);

    let ready = WsServerEvent::Ready {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        api_version: API_VERSION.to_owned(),
    };
    match send_event_interruptible(&mut socket, &ready, &shutdown, &mut expiry).await {
        SendOutcome::Sent => {}
        SendOutcome::Shutdown => {
            close_with_timeout(socket, 1001, "daemon shutting down").await;
            return;
        }
        SendOutcome::Expired => {
            close_with_timeout(socket, 1008, "session expired").await;
            return;
        }
        SendOutcome::Closed => return,
    }

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                close_with_timeout(socket, 1001, "daemon shutting down").await;
                break;
            }
            _ = &mut expiry => {
                close_with_timeout(socket, 1008, "session expired").await;
                break;
            }
            broadcast_res = events_rx.recv() => {
                let event = match broadcast_res {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        WsServerEvent::Error {
                            code: "events_lagged".to_owned(),
                            message: format!("dropped {skipped} slow broadcast events"),
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                match send_event_interruptible(&mut socket, &event, &shutdown, &mut expiry).await {
                    SendOutcome::Sent => {}
                    SendOutcome::Shutdown => {
                        close_with_timeout(socket, 1001, "daemon shutting down").await;
                        break;
                    }
                    SendOutcome::Expired => {
                        close_with_timeout(socket, 1008, "session expired").await;
                        break;
                    }
                    SendOutcome::Closed => break,
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else {
                    break;
                };
                let outcome = match message {
                    Message::Text(text) => {
                        match serde_json::from_str::<WsClientMessage>(&text) {
                            Ok(WsClientMessage::Ping { nonce }) => {
                                let pong = WsServerEvent::Pong { nonce };
                                send_event_interruptible(&mut socket, &pong, &shutdown, &mut expiry).await
                            }
                            Ok(WsClientMessage::WatchWorkbench { repo_id, checkout }) => {
                                // Drop previous lease before acquiring the new one so switching
                                // checkouts immediately frees the old OS watcher.
                                _watch_lease = None;
                                match crate::workbench::checkout_root(&state, &repo_id, checkout.as_ref()).await {
                                    Ok((_repo, _available, path)) => {
                                        match state.workbench_watcher.acquire(
                                            repo_id,
                                            path,
                                            state.events.clone(),
                                            state.shutdown.clone(),
                                        ) {
                                            Ok(lease) => {
                                                _watch_lease = Some(lease);
                                                SendOutcome::Sent
                                            }
                                            Err(err) => {
                                                tracing::warn!(error = %err, "failed to start workbench filesystem watcher");
                                                let err_event = WsServerEvent::Error {
                                                    code: "workbench_watch_unavailable".to_owned(),
                                                    message: "Could not start filesystem watcher for workbench".to_owned(),
                                                };
                                                send_event_interruptible(&mut socket, &err_event, &shutdown, &mut expiry).await
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        let err_event = WsServerEvent::Error {
                                            code: "invalid_workbench_watch".to_owned(),
                                            message: err.message,
                                        };
                                        send_event_interruptible(&mut socket, &err_event, &shutdown, &mut expiry).await
                                    }
                                }
                            }
                            Ok(WsClientMessage::UnwatchWorkbench) => {
                                _watch_lease = None;
                                SendOutcome::Sent
                            }
                            Err(err) => {
                                let err_event = WsServerEvent::Error {
                                    code: "invalid_message".to_owned(),
                                    message: err.to_string(),
                                };
                                send_event_interruptible(&mut socket, &err_event, &shutdown, &mut expiry).await
                            }
                        }
                    }
                    Message::Ping(payload) => {
                        send_message_interruptible(
                            &mut socket,
                            Message::Pong(payload),
                            &shutdown,
                            &mut expiry,
                        )
                        .await
                    }
                    Message::Binary(_) => {
                        let err_event = WsServerEvent::Error {
                            code: "unsupported_frame".to_owned(),
                            message: "binary WebSocket frames are not supported".to_owned(),
                        };
                        send_event_interruptible(&mut socket, &err_event, &shutdown, &mut expiry).await
                    }
                    Message::Close(_) => break,
                    Message::Pong(_) => SendOutcome::Sent,
                };
                match outcome {
                    SendOutcome::Sent => {}
                    SendOutcome::Shutdown => {
                        close_with_timeout(socket, 1001, "daemon shutting down").await;
                        break;
                    }
                    SendOutcome::Expired => {
                        close_with_timeout(socket, 1008, "session expired").await;
                        break;
                    }
                    SendOutcome::Closed => break,
                }
            }
        }
    }
}

async fn send_event_interruptible(
    socket: &mut WebSocket,
    event: &WsServerEvent,
    shutdown: &CancellationToken,
    expiry: &mut Pin<&mut Sleep>,
) -> SendOutcome {
    let Ok(payload) = serde_json::to_string(event) else {
        return SendOutcome::Closed;
    };
    send_message_interruptible(socket, Message::Text(payload), shutdown, expiry).await
}

pub(crate) async fn send_message_interruptible(
    socket: &mut WebSocket,
    message: Message,
    shutdown: &CancellationToken,
    expiry: &mut Pin<&mut Sleep>,
) -> SendOutcome {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => SendOutcome::Shutdown,
        _ = expiry.as_mut() => SendOutcome::Expired,
        res = socket.send(message) => {
            if res.is_ok() {
                SendOutcome::Sent
            } else {
                SendOutcome::Closed
            }
        }
    }
}

pub(crate) async fn close_with_timeout(mut socket: WebSocket, code: u16, reason: &'static str) {
    let _ = tokio::time::timeout(CLOSE_WRITE_TIMEOUT, async move {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: Cow::Borrowed(reason),
            })))
            .await;
        let _ = socket.close().await;
    })
    .await;
}
