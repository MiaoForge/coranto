use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use coranto_core::{PtyClientFrame, PtyServerFrame};
use coranto_pty::{validate_cwd, PtyError, PtyEvent, DEFAULT_COLS, DEFAULT_ROWS};
use coranto_worktree::{verify_leaf_worktree_path, ActiveWorktreeLeases};
use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::error::HttpError;
use crate::security::{extract_session_cookie, validate_required_origin};
use crate::server::AppState;
use crate::ws::{close_with_timeout, send_message_interruptible, SendOutcome};

const CLOSE_NORMAL: u16 = 1000;
const CLOSE_GOING_AWAY: u16 = 1001;
const CLOSE_POLICY_VIOLATION: u16 = 1008;
const CLOSE_INTERNAL_ERROR: u16 = 1011;

pub const MAX_PTY_WS_MESSAGE_SIZE: usize = 64 * 1024;
pub const MAX_PTY_WS_FRAME_SIZE: usize = 64 * 1024;

/// Query parameters accepted by `GET /api/v1/pty/ws`.
#[derive(Debug, Default, Deserialize)]
pub struct PtyWsQuery {
    pub cwd: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
}

/// Human-only authenticated PTY WebSocket upgrade endpoint (`GET /api/v1/pty/ws`).
///
/// Enforces the exact same security guarantees as `GET /api/v1/ws`:
/// 1. Global Host header validation (`host_origin_guard`).
/// 2. Mandatory `Origin` matching `Host` (host + effective port) or explicit trusted origins.
/// 3. Valid `HttpOnly; SameSite=Strict` `coranto_session` cookie, continuously enforced
///    until the session expires.
///
/// Never expose this endpoint or `PtyManager` as an MCP tool or agent-callable API.
pub async fn pty_ws_handler(State(state): State<AppState>, mut parts: Parts) -> Response {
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

    let query = match Query::<PtyWsQuery>::from_request_parts(&mut parts, &state).await {
        Ok(Query(q)) => q,
        Err(rejection) => {
            return HttpError::bad_request("invalid_query", rejection.to_string()).into_response();
        }
    };

    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws
            .max_message_size(MAX_PTY_WS_MESSAGE_SIZE)
            .max_frame_size(MAX_PTY_WS_FRAME_SIZE),
        Err(rejection) => return rejection.into_response(),
    };

    let shutdown = state.shutdown.clone();
    let expires_at = session.expires_at;
    let pty_manager = state.pty_manager.clone();
    let wt_root = state.worktrees.root().to_path_buf();
    let wt_leases = state.worktrees.leases().clone();
    // The HTTP permit ends at upgrade, before the PTY process starts.
    let permit = match state.updates.admit() {
        Ok(permit) => permit,
        Err(err) => return err.into_response(),
    };
    ws.on_upgrade(move |socket| async move {
        let _permit = permit;
        handle_pty_socket(
            socket,
            shutdown,
            expires_at,
            pty_manager,
            wt_root,
            wt_leases,
            query,
        )
        .await
    })
}

fn resolve_managed_leaf_worktree(wt_root: &Path, cwd: &Path) -> Option<PathBuf> {
    let canon_root = std::fs::canonicalize(wt_root).ok()?;
    let rel = cwd.strip_prefix(&canon_root).ok()?;
    let mut components = rel.components();
    let Component::Normal(repo_seg) = components.next()? else {
        return None;
    };
    let Component::Normal(item_seg) = components.next()? else {
        return None;
    };
    let candidate = canon_root.join(repo_seg).join(item_seg);
    verify_leaf_worktree_path(&canon_root, &candidate).ok()
}

async fn handle_pty_socket(
    mut socket: WebSocket,
    shutdown: CancellationToken,
    expires_at: Instant,
    pty_manager: coranto_pty::PtyManager,
    wt_root: PathBuf,
    wt_leases: ActiveWorktreeLeases,
    query: PtyWsQuery,
) {
    let expiry = tokio::time::sleep_until(expires_at);
    tokio::pin!(expiry);

    let cols = query.cols.unwrap_or(DEFAULT_COLS);
    let rows = query.rows.unwrap_or(DEFAULT_ROWS);

    let resolved_cwd = match validate_cwd(pty_manager.root(), query.cwd.as_deref()) {
        Ok(path) => path,
        Err(err) => {
            let (code, close_code, reason) = map_pty_error(&err);
            let frame = PtyServerFrame::Error {
                code: code.to_owned(),
                message: err.to_string(),
            };
            let _ = send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await;
            close_with_timeout(socket, close_code, reason).await;
            return;
        }
    };

    // Hold a shared worktree lease for the entire lifetime of any PTY session
    // rooted at a managed leaf worktree (or a subdirectory inside it) so
    // DELETE, recreate, and exclusive mutating workflows fail with 409 Conflict.
    let worktree_lease = match resolve_managed_leaf_worktree(&wt_root, &resolved_cwd) {
        Some(leaf_path) => match wt_leases.acquire_path(&leaf_path) {
            Ok(lease) => Some(lease),
            Err(err) => {
                let frame = PtyServerFrame::Error {
                    code: "worktree_busy".to_owned(),
                    message: err.to_string(),
                };
                let _ = send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await;
                close_with_timeout(socket, CLOSE_NORMAL, "worktree busy").await;
                return;
            }
        },
        None => None,
    };

    let spawn_cwd = resolved_cwd.to_str().or(query.cwd.as_deref());
    let spawn_res = tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            drop(worktree_lease);
            close_with_timeout(socket, CLOSE_GOING_AWAY, "daemon shutting down").await;
            return;
        }
        _ = &mut expiry => {
            drop(worktree_lease);
            close_with_timeout(socket, CLOSE_POLICY_VIOLATION, "session expired").await;
            return;
        }
        res = pty_manager.spawn(spawn_cwd, cols, rows) => res,
    };

    let (session, mut event_rx) = match spawn_res {
        Ok(pair) => pair,
        Err(err) => {
            let (code, close_code, reason) = map_pty_error(&err);
            let frame = PtyServerFrame::Error {
                code: code.to_owned(),
                message: err.to_string(),
            };
            let _ = send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await;
            close_with_timeout(socket, close_code, reason).await;
            return;
        }
    };

    let (applied_cols, applied_rows) = session.size();
    let ready = PtyServerFrame::Ready {
        session_id: session.id().to_owned(),
        cwd: session.cwd().to_string_lossy().into_owned(),
        cols: applied_cols,
        rows: applied_rows,
    };

    match send_frame_interruptible(&mut socket, &ready, &shutdown, &mut expiry).await {
        SendOutcome::Sent => {}
        SendOutcome::Shutdown => {
            let _ = session.close().await;
            close_with_timeout(socket, CLOSE_GOING_AWAY, "daemon shutting down").await;
            return;
        }
        SendOutcome::Expired => {
            let _ = session.close().await;
            close_with_timeout(socket, CLOSE_POLICY_VIOLATION, "session expired").await;
            return;
        }
        SendOutcome::Closed => {
            let _ = session.close().await;
            return;
        }
    }

    let close_info: Option<(u16, &'static str)>;

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                break;
            }
            _ = &mut expiry => {
                close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                break;
            }
            event = event_rx.recv() => {
                match event {
                    Some(PtyEvent::Output(data)) => {
                        let frame = PtyServerFrame::Output { data };
                        match send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await {
                            SendOutcome::Sent => {}
                            SendOutcome::Shutdown => {
                                close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                                break;
                            }
                            SendOutcome::Expired => {
                                close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                                break;
                            }
                            SendOutcome::Closed => {
                                close_info = None;
                                break;
                            }
                        }
                    }
                    Some(PtyEvent::Exited(status)) => {
                        let frame = PtyServerFrame::Exited {
                            exit_code: status.exit_code,
                            signal: status.signal,
                        };
                        let _ = tokio::time::timeout(
                            Duration::from_millis(250),
                            send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry),
                        )
                        .await;
                        close_info = Some((CLOSE_NORMAL, "pty exited"));
                        break;
                    }
                    None => {
                        close_info = Some((CLOSE_NORMAL, "pty exited"));
                        break;
                    }
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else {
                    close_info = None;
                    break;
                };
                match message {
                    Message::Text(text) => {
                        match serde_json::from_str::<PtyClientFrame>(&text) {
                            Ok(PtyClientFrame::Input { data }) => {
                                match session.try_write_input(&data) {
                                    Ok(()) => {}
                                    Err(PtyError::InputBufferFull) => {
                                        let frame = PtyServerFrame::Error {
                                            code: "input_buffer_full".to_owned(),
                                            message: PtyError::InputBufferFull.to_string(),
                                        };
                                        match send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await {
                                            SendOutcome::Sent => {}
                                            SendOutcome::Shutdown => {
                                                close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                                                break;
                                            }
                                            SendOutcome::Expired => {
                                                close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                                                break;
                                            }
                                            SendOutcome::Closed => {
                                                close_info = None;
                                                break;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        let frame = PtyServerFrame::Error {
                                            code: "write_failed".to_owned(),
                                            message: err.to_string(),
                                        };
                                        let _ = send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await;
                                        close_info = Some((CLOSE_NORMAL, "pty closed"));
                                        break;
                                    }
                                }
                            }
                            Ok(PtyClientFrame::Resize { cols, rows }) => {
                                if let Err(err) = session.resize(cols, rows).await {
                                    let frame = PtyServerFrame::Error {
                                        code: "resize_failed".to_owned(),
                                        message: err.to_string(),
                                    };
                                    match send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await {
                                        SendOutcome::Sent => {}
                                        SendOutcome::Shutdown => {
                                            close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                                            break;
                                        }
                                        SendOutcome::Expired => {
                                            close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                                            break;
                                        }
                                        SendOutcome::Closed => {
                                            close_info = None;
                                            break;
                                        }
                                    }
                                }
                            }
                            Ok(PtyClientFrame::Close) => {
                                close_info = Some((CLOSE_NORMAL, "client closed"));
                                break;
                            }
                            Err(err) => {
                                let frame = PtyServerFrame::Error {
                                    code: "invalid_message".to_owned(),
                                    message: err.to_string(),
                                };
                                match send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await {
                                    SendOutcome::Sent => {}
                                    SendOutcome::Shutdown => {
                                        close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                                        break;
                                    }
                                    SendOutcome::Expired => {
                                        close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                                        break;
                                    }
                                    SendOutcome::Closed => {
                                        close_info = None;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Message::Ping(payload) => {
                        match send_message_interruptible(
                            &mut socket,
                            Message::Pong(payload),
                            &shutdown,
                            &mut expiry,
                        )
                        .await
                        {
                            SendOutcome::Sent => {}
                            SendOutcome::Shutdown => {
                                close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                                break;
                            }
                            SendOutcome::Expired => {
                                close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                                break;
                            }
                            SendOutcome::Closed => {
                                close_info = None;
                                break;
                            }
                        }
                    }
                    Message::Binary(_) => {
                        let frame = PtyServerFrame::Error {
                            code: "unsupported_frame".to_owned(),
                            message: "binary WebSocket frames are not supported".to_owned(),
                        };
                        match send_frame_interruptible(&mut socket, &frame, &shutdown, &mut expiry).await {
                            SendOutcome::Sent => {}
                            SendOutcome::Shutdown => {
                                close_info = Some((CLOSE_GOING_AWAY, "daemon shutting down"));
                                break;
                            }
                            SendOutcome::Expired => {
                                close_info = Some((CLOSE_POLICY_VIOLATION, "session expired"));
                                break;
                            }
                            SendOutcome::Closed => {
                                close_info = None;
                                break;
                            }
                        }
                    }
                    Message::Close(_) => {
                        close_info = None;
                        break;
                    }
                    Message::Pong(_) => {}
                }
            }
        }
    }

    // Always terminate and reap the PTY process group on every exit path,
    // releasing the worktree lease before sending the WebSocket close frame.
    let _ = session.close().await;
    drop(worktree_lease);

    if let Some((code, reason)) = close_info {
        close_with_timeout(socket, code, reason).await;
    }
}

async fn send_frame_interruptible(
    socket: &mut WebSocket,
    frame: &PtyServerFrame,
    shutdown: &CancellationToken,
    expiry: &mut std::pin::Pin<&mut tokio::time::Sleep>,
) -> SendOutcome {
    let Ok(payload) = serde_json::to_string(frame) else {
        return SendOutcome::Closed;
    };
    send_message_interruptible(socket, Message::Text(payload), shutdown, expiry).await
}

fn map_pty_error(err: &PtyError) -> (&'static str, u16, &'static str) {
    match err {
        PtyError::InvalidRoot { .. } => ("invalid_root", CLOSE_NORMAL, "invalid pty root"),
        PtyError::InvalidCwd { .. } => ("invalid_cwd", CLOSE_NORMAL, "invalid cwd"),
        PtyError::SessionLimitReached { .. } => {
            ("session_limit_reached", CLOSE_NORMAL, "pty session limit")
        }
        PtyError::ShuttingDown => ("shutting_down", CLOSE_GOING_AWAY, "daemon shutting down"),
        PtyError::SessionClosed => ("session_closed", CLOSE_NORMAL, "pty session closed"),
        PtyError::InputBufferFull => ("input_buffer_full", CLOSE_NORMAL, "input buffer full"),
        PtyError::WriteFailed(_)
        | PtyError::SpawnFailed(_)
        | PtyError::ResizeFailed(_)
        | PtyError::Rng(_)
        | PtyError::Io(_) => ("spawn_failed", CLOSE_INTERNAL_ERROR, "pty spawn failed"),
    }
}
