use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use coranto_approval::{canonical_payload_sha256, pre_send_dry_run, ApprovalError};
use coranto_core::{
    OutboundMailDeliveryDto, OutboundMailDeliveryStatus, OutboundMailMessageRecordDto,
    OutboundMailTransport, OutboundPayloadDto, ProtocolKind, ResumeOutboundMailPreflightRequest,
    ResumeOutboundMailPreflightResponse, ResumeOutboundMailRequest, SendOutboundMailRequest,
    SendOutboundMailResponse, WorktreeStatus, WsServerEvent,
};
use coranto_db::outbound_mail::get_delivery_with_messages;
use coranto_db::{OutboundMailDeliveryMessageRecord, OutboundMailDeliveryRecord};
use coranto_outbound_mail::{
    resume_unsent_payload, OutboundMailError, ResumeOutboundMailInput, SendOutboundMailInput,
};
use coranto_worktree::{verify_leaf_worktree_path, ExclusiveWorktreeGuard, WorktreeError};
use serde::Deserialize;
use sqlx::Row;

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::handlers_outbound::resolve_verified_build_evidence;
use crate::server::AppState;
use crate::session::unix_secs_now;

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn delivery_to_dto(
    delivery: OutboundMailDeliveryRecord,
    messages: Vec<OutboundMailDeliveryMessageRecord>,
) -> OutboundMailDeliveryDto {
    let message_dtos = messages
        .into_iter()
        .map(|m| {
            let recipients: Vec<String> =
                serde_json::from_str(&m.recipients_json).unwrap_or_default();
            OutboundMailMessageRecordDto {
                id: m.id,
                delivery_id: m.delivery_id,
                sequence_index: m.sequence_index,
                label: m.label,
                message_id: m.message_id,
                subject: m.subject,
                recipients,
                status: m.status,
                transport_output: m.transport_output,
                error_message: m.error_message,
                sent_at: m.sent_at,
            }
        })
        .collect();

    OutboundMailDeliveryDto {
        id: delivery.id,
        item_id: delivery.item_id,
        action_kind: delivery.action_kind,
        transport: delivery.transport,
        payload_sha256: delivery.payload_sha256,
        approval_token_id: delivery.approval_token_id,
        status: delivery.status,
        total_messages: delivery.total_messages,
        sent_count: delivery.sent_count,
        failed_count: delivery.failed_count,
        error_summary: delivery.error_summary,
        created_at: delivery.created_at,
        updated_at: delivery.updated_at,
        messages: message_dtos,
    }
}

fn map_outbound_mail_error(err: OutboundMailError) -> Response {
    match err {
        OutboundMailError::UnsupportedActionKind(kind) => HttpError::bad_request(
            "unsupported_action_kind",
            format!("action kind `{kind}` is not supported by mailing list delivery"),
        )
        .into_response(),
        OutboundMailError::ItemNotFound(item_id) => {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
                .into_response()
        }
        OutboundMailError::ProtocolMismatch { item_id, actual } => HttpError::bad_request(
            "protocol_mismatch",
            format!("item `{item_id}` has protocol `{actual}` (expected `mailing_list`)"),
        )
        .into_response(),
        OutboundMailError::UnsupportedTransportForAction => {
            HttpError::bad_request("unsupported_transport_for_action", err.to_string())
                .into_response()
        }
        OutboundMailError::UnsupportedTransportForRawEml(msg) => {
            HttpError::bad_request("unsupported_transport_for_raw_eml", msg).into_response()
        }
        OutboundMailError::B4SeriesMismatch(msg) => {
            HttpError::conflict("b4_series_payload_mismatch", msg).into_response()
        }
        OutboundMailError::ValidationFailed(report) => {
            let body = serde_json::json!({
                "code": "pre_send_validation_failed",
                "message": format!(
                    "outbound mailing list payload failed pre-send validation with {} error(s)",
                    report.errors.len()
                ),
                "errors": report.errors,
                "warnings": report.warnings,
            });
            (StatusCode::BAD_REQUEST, Json(body)).into_response()
        }
        OutboundMailError::FlagInjection { field, reason } => HttpError::bad_request(
            "flag_or_header_injection",
            format!("rejected `{field}`: {reason}"),
        )
        .into_response(),
        OutboundMailError::InvalidPayload(msg) => {
            HttpError::bad_request("invalid_payload", msg).into_response()
        }
        OutboundMailError::MessageFormatting(msg) => {
            HttpError::bad_request("message_format_error", msg).into_response()
        }
        OutboundMailError::DuplicateOrPartialDelivery {
            payload_sha256,
            existing,
            messages,
        } => {
            let existing_dto = delivery_to_dto(*existing, messages);
            let body = serde_json::json!({
                "code": "duplicate_or_partial_delivery_blocked",
                "message": format!(
                    "refusing blind retry for payload SHA-256 `{payload_sha256}`: existing delivery `{}` has status `{}` ({} sent, {} failed)",
                    existing_dto.id,
                    existing_dto.status,
                    existing_dto.sent_count,
                    existing_dto.failed_count
                ),
                "existing_delivery": existing_dto,
            });
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
        OutboundMailError::Approval(approval_err) => match approval_err {
            ApprovalError::MissingToken => {
                HttpError::unauthorized("missing_token", approval_err.to_string())
            }
            ApprovalError::InvalidToken => {
                HttpError::unauthorized("invalid_token", approval_err.to_string())
            }
            ApprovalError::ExpiredToken => {
                HttpError::unauthorized("expired_token", approval_err.to_string())
            }
            ApprovalError::AlreadyConsumed => {
                HttpError::conflict("token_already_consumed", approval_err.to_string())
            }
            ApprovalError::PayloadMismatch => {
                HttpError::conflict("payload_sha256_mismatch", approval_err.to_string())
            }
            ApprovalError::ItemMismatch => {
                HttpError::conflict("token_item_mismatch", approval_err.to_string())
            }
            ApprovalError::ActionMismatch => {
                HttpError::conflict("token_action_mismatch", approval_err.to_string())
            }
            ApprovalError::InvalidTtl => {
                HttpError::bad_request("invalid_ttl", approval_err.to_string())
            }
            ApprovalError::ValidationFailed(_) => {
                HttpError::bad_request("pre_send_validation_failed", approval_err.to_string())
            }
            other => HttpError::internal("approval_error", other.to_string()),
        }
        .into_response(),
        OutboundMailError::DeliveryNotFound(delivery_id) => HttpError::not_found(
            "delivery_not_found",
            format!("outbound mail delivery `{delivery_id}` not found"),
        )
        .into_response(),
        OutboundMailError::DeliveryNotResumable {
            delivery_id,
            status,
        } => HttpError::conflict(
            "delivery_not_resumable",
            format!(
                "outbound mail delivery `{delivery_id}` has status `{status}` and cannot be resumed (expected `partial_failure`)"
            ),
        )
        .into_response(),
        OutboundMailError::ResumeNothingUnsent => {
            HttpError::conflict("nothing_unsent", err.to_string()).into_response()
        }
        OutboundMailError::ResumeMismatch(msg) => {
            HttpError::bad_request("resume_mismatch", msg).into_response()
        }
        OutboundMailError::Db(db_err) => {
            HttpError::internal("db_error", db_err.to_string()).into_response()
        }
        OutboundMailError::Io(io_err) => {
            HttpError::internal("io_error", io_err.to_string()).into_response()
        }
        OutboundMailError::Cli(cli_err) => {
            HttpError::internal("transport_cli_error", cli_err.to_string()).into_response()
        }
        OutboundMailError::Serialization(ser_err) => {
            HttpError::internal("serialization_error", ser_err.to_string()).into_response()
        }
    }
}

async fn acquire_b4_worktree_guard(
    state: &AppState,
    item_id: &str,
    transport: OutboundMailTransport,
) -> Result<(Option<PathBuf>, Option<ExclusiveWorktreeGuard>), Response> {
    if transport != OutboundMailTransport::B4Send {
        return Ok((None, None));
    }

    match state.db.get_worktree_by_item(item_id).await {
        Ok(Some(wt)) => {
            if wt.status != WorktreeStatus::Ready {
                return Err(HttpError::conflict(
                    "worktree_not_ready",
                    format!("worktree `{}` is not ready (status={})", wt.id, wt.status),
                )
                .into_response());
            }
            let verified =
                match verify_leaf_worktree_path(state.worktrees.root(), Path::new(&wt.path)) {
                    Ok(path) => path,
                    Err(err) => {
                        return Err(HttpError::bad_request(
                            "unsupported_transport_for_raw_eml",
                            format!("prepared b4 worktree path failed validation: {err}"),
                        )
                        .into_response());
                    }
                };
            let guard = match state.worktrees.try_begin_exclusive(&wt.id, &verified) {
                Ok(guard) => guard,
                Err(
                    WorktreeError::WorktreeBusy { .. } | WorktreeError::WorktreeRemoving { .. },
                ) => {
                    return Err(HttpError::conflict(
                        "worktree_busy",
                        format!("worktree `{}` is currently busy or being removed", wt.id),
                    )
                    .into_response());
                }
                Err(err) => {
                    return Err(
                        HttpError::internal("worktree_error", err.to_string()).into_response()
                    );
                }
            };
            Ok((Some(verified), Some(guard)))
        }
        Ok(None) => Ok((None, None)),
        Err(err) => Err(HttpError::internal("db_error", err.to_string()).into_response()),
    }
}

/// `POST /api/v1/outbound/mail/send`
///
/// Delivers a single Mailing List reply or multi-patch series via daemon-configured
/// `git send-email` or `b4 send`, strictly gated by a single-use SHA-256-bound
/// `approval_token` and partial-failure ledger protection.
pub async fn send_outbound_mail_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SendOutboundMailRequest>,
) -> Response {
    if let Err(err) = require_mutation_auth(&state, &headers) {
        return err.into_response();
    }

    let item_id = req.payload.item_id();
    let item = match state.db.get_item(item_id).await {
        Ok(Some(item)) => item,
        Ok(None) => {
            return HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
                .into_response();
        }
        Err(err) => {
            return HttpError::internal("db_error", err.to_string()).into_response();
        }
    };
    if item.protocol != ProtocolKind::MailingList {
        return HttpError::bad_request(
            "protocol_mismatch",
            format!(
                "item `{item_id}` has protocol `{}` (expected `mailing_list`)",
                item.protocol
            ),
        )
        .into_response();
    }

    // Daemon resolves any prepared `b4 prep` worktree from SQLite, verifies it
    // is Ready and a non-symlinked depth-2 leaf inside `state.worktrees.root()`,
    // and holds an exclusive worktree guard across delivery so cleanup, PTYs,
    // builds, or concurrent mutations cannot race `b4 send`.
    let (b4_worktree_dir, _worktree_guard) =
        match acquire_b4_worktree_guard(&state, item_id, req.transport).await {
            Ok(pair) => pair,
            Err(resp) => return resp,
        };

    let verified_build_evidence = match resolve_verified_build_evidence(&state, &req.payload).await
    {
        Ok(evidence) => evidence,
        Err(err) => return err.into_response(),
    };
    let outcome = state
        .outbound_mail
        .send_with_approval(SendOutboundMailInput {
            raw_token: &req.approval_token,
            transport: req.transport,
            payload: &req.payload,
            options: req.options,
            verified_build_evidence: verified_build_evidence.as_ref(),
            b4_worktree_dir: b4_worktree_dir.as_deref(),
            actor: "human",
            now_unix_secs: now_i64(),
            cancel: state.shutdown.child_token(),
        })
        .await;

    match outcome {
        Ok(outcome) => {
            let delivery = delivery_to_dto(outcome.delivery, outcome.messages);
            state.events.publish(WsServerEvent::OutboundMailUpdated {
                item_id: delivery.item_id.clone(),
                delivery_id: delivery.id.clone(),
                status: delivery.status,
                updated_at: delivery.updated_at,
            });
            let response = SendOutboundMailResponse {
                delivery,
                approval_audit_id: outcome.approval_audit_id,
                outcome_audit_id: outcome.outcome_audit_id,
            };
            (StatusCode::OK, Json(response)).into_response()
        }
        Err(err) => map_outbound_mail_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct DryRunSnapshotWithPayload {
    payload_sha256: String,
    payload: Option<OutboundPayloadDto>,
}

async fn load_original_payload_from_audit(
    state: &AppState,
    item_id: &str,
    expected_sha256: &str,
) -> Result<Option<OutboundPayloadDto>, HttpError> {
    let rows = sqlx::query(
        r#"
        SELECT payload_json
        FROM audit_log
        WHERE event_type = 'dry_run_snapshot'
          AND item_id = ?1
        ORDER BY id DESC
        "#,
    )
    .bind(item_id)
    .fetch_all(state.db.pool())
    .await
    .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    for row in rows {
        let raw: String = row
            .try_get("payload_json")
            .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
        let Ok(snapshot) = serde_json::from_str::<DryRunSnapshotWithPayload>(&raw) else {
            continue;
        };
        if snapshot.payload_sha256 != expected_sha256 {
            continue;
        }
        let Some(payload) = snapshot.payload else {
            continue;
        };
        if payload.item_id() == item_id && canonical_payload_sha256(&payload) == expected_sha256 {
            return Ok(Some(payload));
        }
    }
    Ok(None)
}

/// `POST /api/v1/outbound/mail/deliveries/:delivery_id/resume/preflight`
///
/// Computes and dry-run validates the exact reduced unsent-subset payload for a
/// `partial_failure` mailing list series delivery so the UI can show the exact
/// remaining messages and SHA-256 before requesting a fresh approval token.
pub async fn resume_outbound_mail_preflight_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(delivery_id): AxumPath<String>,
    Json(req): Json<ResumeOutboundMailPreflightRequest>,
) -> Response {
    if let Err(err) = require_mutation_auth(&state, &headers) {
        return err.into_response();
    }

    let (existing, prev_messages) =
        match get_delivery_with_messages(state.db.pool(), &delivery_id).await {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                return HttpError::not_found(
                    "delivery_not_found",
                    format!("outbound mail delivery `{delivery_id}` not found"),
                )
                .into_response();
            }
            Err(err) => {
                return HttpError::internal("db_error", err.to_string()).into_response();
            }
        };

    if existing.status != OutboundMailDeliveryStatus::PartialFailure {
        return map_outbound_mail_error(OutboundMailError::DeliveryNotResumable {
            delivery_id: existing.id,
            status: existing.status,
        });
    }

    let original_payload = match req.payload {
        Some(payload) => {
            if payload.item_id() != existing.item_id {
                return map_outbound_mail_error(OutboundMailError::ResumeMismatch(format!(
                    "delivery `{}` belongs to item `{}`, got `{}`",
                    existing.id,
                    existing.item_id,
                    payload.item_id()
                )));
            }
            let sha = canonical_payload_sha256(&payload);
            if sha != existing.payload_sha256 {
                return map_outbound_mail_error(OutboundMailError::ResumeMismatch(format!(
                    "original payload SHA-256 `{sha}` does not match delivery `{}` (`{}`)",
                    existing.id, existing.payload_sha256
                )));
            }
            payload
        }
        None => {
            match load_original_payload_from_audit(
                &state,
                &existing.item_id,
                &existing.payload_sha256,
            )
            .await
            {
                Ok(Some(payload)) => payload,
                Ok(None) => {
                    return HttpError::not_found(
                        "original_payload_not_found",
                        format!(
                            "no archived dry_run_snapshot payload found for delivery `{}` (sha256 `{}`)",
                            existing.id, existing.payload_sha256
                        ),
                    )
                    .into_response();
                }
                Err(err) => return err.into_response(),
            }
        }
    };

    let unsent_payload = match resume_unsent_payload(&original_payload, &prev_messages) {
        Ok(payload) => payload,
        Err(err) => return map_outbound_mail_error(err),
    };

    let verified_build_evidence =
        match resolve_verified_build_evidence(&state, &unsent_payload).await {
            Ok(evidence) => evidence,
            Err(err) => return err.into_response(),
        };

    let dry_run = match pre_send_dry_run(
        &state.db,
        &unsent_payload,
        req.options,
        verified_build_evidence.as_ref(),
        Some(&existing.item_id),
        "human",
        now_i64(),
    )
    .await
    {
        Ok(res) => res,
        Err(err) => return HttpError::internal("approval_error", err.to_string()).into_response(),
    };

    let resp = ResumeOutboundMailPreflightResponse {
        delivery_id: existing.id,
        transport: existing.transport,
        original_payload,
        unsent_payload,
        ok: dry_run.report.ok,
        payload_sha256: dry_run.report.payload_sha256,
        dry_run_audit_id: dry_run.dry_run_audit_id,
        errors: dry_run.report.errors,
        warnings: dry_run.report.warnings,
    };
    (StatusCode::OK, Json(resp)).into_response()
}

/// `POST /api/v1/outbound/mail/deliveries/:delivery_id/resume`
///
/// Resumes only the unsent messages of an existing `partial_failure` mailing
/// list series delivery. Requires the original full series payload matching
/// the delivery's recorded SHA-256 and a fresh single-use `approval_token`
/// bound strictly to the reduced unsent-subset payload.
pub async fn resume_outbound_mail_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(delivery_id): AxumPath<String>,
    Json(req): Json<ResumeOutboundMailRequest>,
) -> Response {
    if let Err(err) = require_mutation_auth(&state, &headers) {
        return err.into_response();
    }

    let item_id = req.payload.item_id();
    let item = match state.db.get_item(item_id).await {
        Ok(Some(item)) => item,
        Ok(None) => {
            return HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
                .into_response();
        }
        Err(err) => {
            return HttpError::internal("db_error", err.to_string()).into_response();
        }
    };
    if item.protocol != ProtocolKind::MailingList {
        return HttpError::bad_request(
            "protocol_mismatch",
            format!(
                "item `{item_id}` has protocol `{}` (expected `mailing_list`)",
                item.protocol
            ),
        )
        .into_response();
    }

    let (b4_worktree_dir, _worktree_guard) =
        match acquire_b4_worktree_guard(&state, item_id, req.transport).await {
            Ok(pair) => pair,
            Err(resp) => return resp,
        };

    let verified_build_evidence = match resolve_verified_build_evidence(&state, &req.payload).await
    {
        Ok(evidence) => evidence,
        Err(err) => return err.into_response(),
    };

    let outcome = state
        .outbound_mail
        .resume_delivery_with_approval(ResumeOutboundMailInput {
            delivery_id: &delivery_id,
            raw_token: &req.approval_token,
            transport: req.transport,
            original_payload: &req.payload,
            options: req.options,
            verified_build_evidence: verified_build_evidence.as_ref(),
            b4_worktree_dir: b4_worktree_dir.as_deref(),
            actor: "human",
            now_unix_secs: now_i64(),
            cancel: state.shutdown.child_token(),
        })
        .await;

    match outcome {
        Ok(outcome) => {
            let delivery = delivery_to_dto(outcome.delivery, outcome.messages);
            state.events.publish(WsServerEvent::OutboundMailUpdated {
                item_id: delivery.item_id.clone(),
                delivery_id: delivery.id.clone(),
                status: delivery.status,
                updated_at: delivery.updated_at,
            });
            let response = SendOutboundMailResponse {
                delivery,
                approval_audit_id: outcome.approval_audit_id,
                outcome_audit_id: outcome.outcome_audit_id,
            };
            (StatusCode::OK, Json(response)).into_response()
        }
        Err(err) => map_outbound_mail_error(err),
    }
}

/// `GET /api/v1/items/:item_id/outbound/mail/deliveries`
///
/// Returns persisted outbound mailing list delivery attempts and ordered
/// per-message statuses for `item_id`.
pub async fn list_item_outbound_mail_deliveries_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> Result<Json<Vec<OutboundMailDeliveryDto>>, HttpError> {
    require_session(&state, &headers)?;

    let item_exists = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .is_some();
    if !item_exists {
        return Err(HttpError::not_found(
            "item_not_found",
            format!("item `{item_id}` not found"),
        ));
    }

    let rows = state
        .db
        .list_outbound_mail_deliveries_for_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    let dtos = rows
        .into_iter()
        .map(|(delivery, messages)| delivery_to_dto(delivery, messages))
        .collect();
    Ok(Json(dtos))
}
