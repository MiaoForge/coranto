use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_approval::{
    canonical_payload_sha256, pre_send_dry_run, validate_outbound_payload, ApprovalError,
    IssueTokenInput, DEFAULT_APPROVAL_TTL_SECS,
};
use coranto_core::{
    AuditEventKind, IssueApprovalTokenRequest, IssueApprovalTokenResponse, OutboundPayloadDto,
    PreSendCheckRequest, PreSendCheckResponse,
};
use coranto_db::sha256_hex;
use serde::Deserialize;
use sqlx::Row;

use crate::error::HttpError;
use crate::handlers::require_mutation_auth;
use crate::server::AppState;
use crate::session::{constant_time_eq, unix_secs_now};

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn map_approval_error(err: ApprovalError) -> HttpError {
    match err {
        ApprovalError::InvalidTtl => HttpError::bad_request("invalid_ttl", err.to_string()),
        ApprovalError::ValidationFailed(_) => {
            HttpError::bad_request("pre_send_validation_failed", err.to_string())
        }
        ApprovalError::MissingToken => HttpError::unauthorized("missing_token", err.to_string()),
        ApprovalError::InvalidToken => HttpError::unauthorized("invalid_token", err.to_string()),
        ApprovalError::ExpiredToken => HttpError::unauthorized("expired_token", err.to_string()),
        ApprovalError::AlreadyConsumed => {
            HttpError::conflict("token_already_consumed", err.to_string())
        }
        ApprovalError::PayloadMismatch => {
            HttpError::conflict("payload_sha256_mismatch", err.to_string())
        }
        ApprovalError::ItemMismatch => HttpError::conflict("token_item_mismatch", err.to_string()),
        ApprovalError::ActionMismatch => {
            HttpError::conflict("token_action_mismatch", err.to_string())
        }
        other => HttpError::internal("approval_error", other.to_string()),
    }
}

async fn require_matching_item(
    state: &AppState,
    payload: &OutboundPayloadDto,
) -> Result<String, HttpError> {
    let item_id = payload.item_id();
    let expected_protocol = payload.protocol();
    let item = state
        .db
        .get_item(item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    if item.protocol != expected_protocol {
        return Err(HttpError::bad_request(
            "protocol_mismatch",
            format!(
                "outbound payload protocol `{expected_protocol}` does not match item `{item_id}` protocol `{}`",
                item.protocol
            ),
        ));
    }
    if let OutboundPayloadDto::GithubPrReview {
        repo_slug,
        pr_number,
        ..
    } = payload
    {
        let repo = state
            .db
            .get_repository(&item.repo_id)
            .await
            .map_err(|err| HttpError::internal("db_error", err.to_string()))?
            .ok_or_else(|| {
                HttpError::not_found(
                    "repo_not_found",
                    format!("repository `{}` not found", item.repo_id),
                )
            })?;
        if !repo.slug.eq_ignore_ascii_case(repo_slug) {
            return Err(HttpError::bad_request(
                "repo_slug_mismatch",
                format!(
                    "payload repo_slug `{repo_slug}` does not match item repository `{}`",
                    repo.slug
                ),
            ));
        }
        let expected_pr_number = item
            .external_id
            .strip_prefix("pr:")
            .and_then(|s| s.parse::<u64>().ok());
        if expected_pr_number != Some(*pr_number) {
            return Err(HttpError::bad_request(
                "pr_number_mismatch",
                format!(
                    "payload pr_number `{pr_number}` does not match item external_id `{}`",
                    item.external_id
                ),
            ));
        }
    }
    Ok(item.id)
}

#[derive(Debug, Deserialize)]
struct DryRunSnapshotPartial {
    ok: bool,
    payload_sha256: String,
}

async fn verify_dry_run_audit_ref(
    state: &AppState,
    audit_id: i64,
    item_id: &str,
    expected_payload_sha256: &str,
) -> Result<(), HttpError> {
    let row = sqlx::query(
        r#"
        SELECT event_type, item_id, payload_json
        FROM audit_log
        WHERE id = ?1
        "#,
    )
    .bind(audit_id)
    .fetch_optional(state.db.pool())
    .await
    .map_err(|err| HttpError::internal("db_error", err.to_string()))?
    .ok_or_else(|| {
        HttpError::conflict(
            "dry_run_audit_not_found",
            format!("dry_run_audit_id `{audit_id}` does not exist"),
        )
    })?;

    let event_type: String = row
        .try_get("event_type")
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    if event_type != AuditEventKind::DryRunSnapshot.as_str() {
        return Err(HttpError::conflict(
            "invalid_dry_run_audit",
            format!("audit_log `{audit_id}` is not a dry_run_snapshot"),
        ));
    }

    let row_item_id: Option<String> = row
        .try_get("item_id")
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    if row_item_id.as_deref() != Some(item_id) {
        return Err(HttpError::conflict(
            "dry_run_item_mismatch",
            format!("dry_run_audit_id `{audit_id}` belongs to a different item"),
        ));
    }

    let payload_json: String = row
        .try_get("payload_json")
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    let snapshot: DryRunSnapshotPartial = serde_json::from_str(&payload_json).map_err(|_| {
        HttpError::conflict(
            "invalid_dry_run_audit",
            format!("audit_log `{audit_id}` payload could not be parsed"),
        )
    })?;
    if !snapshot.ok {
        return Err(HttpError::conflict(
            "dry_run_failed",
            format!("dry_run_audit_id `{audit_id}` did not pass validation"),
        ));
    }
    if !constant_time_eq(
        snapshot.payload_sha256.as_bytes(),
        expected_payload_sha256.as_bytes(),
    ) {
        return Err(HttpError::conflict(
            "dry_run_payload_mismatch",
            format!("dry_run_audit_id `{audit_id}` does not match the current payload SHA-256"),
        ));
    }
    Ok(())
}

/// `POST /api/v1/outbound/dry-run`
///
/// Validates an outbound payload against protocol and community guardrail rules
/// and persists an immutable `dry_run_snapshot` row in SQLite `audit_log`.
pub async fn outbound_dry_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PreSendCheckRequest>,
) -> Result<Json<PreSendCheckResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item_id = require_matching_item(&state, &req.payload).await?;

    // M2.5b has no local build/test verification records yet (wired in M2.1b), so
    // daemon-verified evidence is always `None` and `Tested-by:` stays blocked
    // even when a client sends `allow_human_tested_by: true`.
    let dry_run = pre_send_dry_run(
        &state.db,
        &req.payload,
        req.options,
        None,
        Some(&item_id),
        "human",
        now_i64(),
    )
    .await
    .map_err(map_approval_error)?;

    Ok(Json(PreSendCheckResponse {
        ok: dry_run.report.ok,
        protocol: dry_run.report.protocol,
        action_kind: dry_run.report.action_kind,
        payload_sha256: dry_run.report.payload_sha256,
        dry_run_audit_id: dry_run.dry_run_audit_id,
        errors: dry_run.report.errors,
        warnings: dry_run.report.warnings,
    }))
}

/// `POST /api/v1/outbound/approve`
///
/// Issues a single-use SHA-256-bound approval token for an exact outbound payload.
/// Strictly protected by loopback Host, same-Origin, valid session cookie, CSRF
/// header, and explicit `human_confirmed: true`.
pub async fn outbound_approve_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<IssueApprovalTokenRequest>,
) -> Result<(StatusCode, Json<IssueApprovalTokenResponse>), HttpError> {
    let session_id = require_mutation_auth(&state, &headers)?;
    if !req.human_confirmed {
        return Err(HttpError::forbidden(
            "human_confirmation_required",
            "explicit human_confirmed=true is required to issue an approval token",
        ));
    }

    let item_id = require_matching_item(&state, &req.payload).await?;

    let computed_sha = canonical_payload_sha256(&req.payload);
    let expected_sha = req.expected_payload_sha256.trim().to_ascii_lowercase();
    if !constant_time_eq(computed_sha.as_bytes(), expected_sha.as_bytes()) {
        return Err(HttpError::conflict(
            "payload_sha256_mismatch",
            "outbound payload does not match expected_payload_sha256",
        ));
    }

    // M2.5b has no local build/test verification records yet (wired in M2.1b);
    // never let client `allow_human_tested_by: true` bypass evidence verification.
    let report = validate_outbound_payload(&req.payload, req.options, None);
    if !report.ok {
        return Err(HttpError::bad_request(
            "pre_send_validation_failed",
            format!(
                "outbound payload failed pre-send validation with {} error(s)",
                report.errors.len()
            ),
        ));
    }

    if let Some(audit_id) = req.dry_run_audit_id {
        verify_dry_run_audit_ref(&state, audit_id, &item_id, &computed_sha).await?;
    }

    // Store only SHA-256 of the session ID so active cookie secrets never rest in SQLite.
    let session_id_hash = sha256_hex(&session_id);
    let issued = state
        .approval_tokens
        .issue_token(IssueTokenInput {
            payload: &req.payload,
            item_id_fk: Some(&item_id),
            session_id_hash: &session_id_hash,
            dry_run_audit_id: req.dry_run_audit_id,
            now_unix_secs: now_i64(),
            ttl_secs: req.ttl_secs.unwrap_or(DEFAULT_APPROVAL_TTL_SECS),
        })
        .await
        .map_err(map_approval_error)?;

    Ok((
        StatusCode::CREATED,
        Json(IssueApprovalTokenResponse {
            token_id: issued.token_id,
            approval_token: issued.raw_token,
            protocol: issued.protocol,
            action_kind: issued.action_kind,
            payload_sha256: issued.payload_sha256,
            created_at: issued.created_at,
            expires_at: issued.expires_at,
            dry_run_audit_id: issued.dry_run_audit_id,
        }),
    ))
}
