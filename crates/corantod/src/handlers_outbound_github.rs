use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_approval::ApprovalError;
use coranto_core::{
    GithubReviewSubmissionDto, SubmitGithubPrReviewRequest, SubmitGithubPrReviewResponse,
    WsServerEvent,
};
use coranto_outbound_github::{record_to_dto, GithubOutboundError, SubmitGithubReviewParams};

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::server::AppState;
use crate::session::unix_secs_now;

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn map_github_outbound_error(err: GithubOutboundError) -> HttpError {
    match err {
        GithubOutboundError::WrongActionKind => {
            HttpError::bad_request("wrong_action_kind", err.to_string())
        }
        GithubOutboundError::InvalidInput(_) => {
            HttpError::bad_request("invalid_github_review", err.to_string())
        }
        GithubOutboundError::ValidationFailed(_) => {
            HttpError::bad_request("pre_send_validation_failed", err.to_string())
        }
        GithubOutboundError::ItemNotFound(_) => {
            HttpError::not_found("item_not_found", err.to_string())
        }
        GithubOutboundError::RepoNotFound(_) => {
            HttpError::not_found("repo_not_found", err.to_string())
        }
        GithubOutboundError::ProtocolMismatch { .. } => {
            HttpError::bad_request("protocol_mismatch", err.to_string())
        }
        GithubOutboundError::RepoSlugMismatch { .. } => {
            HttpError::bad_request("repo_slug_mismatch", err.to_string())
        }
        GithubOutboundError::PrNumberMismatch { .. } => {
            HttpError::bad_request("pr_number_mismatch", err.to_string())
        }
        GithubOutboundError::DuplicateSubmission { .. } => {
            HttpError::conflict("duplicate_review_submission_blocked", err.to_string())
        }
        GithubOutboundError::StaleHeadSha(details) => {
            HttpError::conflict("stale_head_sha", details.message)
        }
        GithubOutboundError::Approval(approval_err) => match approval_err {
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
            ApprovalError::ValidationFailed(_) => {
                HttpError::bad_request("pre_send_validation_failed", approval_err.to_string())
            }
            other => HttpError::internal("approval_error", other.to_string()),
        },
        GithubOutboundError::GithubAuthRequired(_) => {
            HttpError::unauthorized("github_auth_required", err.to_string())
        }
        GithubOutboundError::GithubRateLimited(_) => HttpError::with_status(
            StatusCode::TOO_MANY_REQUESTS,
            "github_rate_limited",
            err.to_string(),
        ),
        GithubOutboundError::GithubNotFound(_) => {
            HttpError::not_found("github_not_found", err.to_string())
        }
        GithubOutboundError::GithubUnprocessable { ref message, .. } => HttpError::with_status(
            StatusCode::UNPROCESSABLE_ENTITY,
            "github_review_unprocessable",
            message.clone(),
        ),
        GithubOutboundError::GithubTimeout { ref message, .. } => HttpError::with_status(
            StatusCode::GATEWAY_TIMEOUT,
            "github_timeout",
            message.clone(),
        ),
        GithubOutboundError::GithubCancelled { .. } => HttpError::with_status(
            StatusCode::SERVICE_UNAVAILABLE,
            "github_cancelled",
            err.to_string(),
        ),
        GithubOutboundError::GithubApiFailed { ref message, .. } => HttpError::with_status(
            StatusCode::BAD_GATEWAY,
            "github_api_failed",
            message.clone(),
        ),
        GithubOutboundError::Db(db_err) => HttpError::internal("db_error", db_err.to_string()),
        GithubOutboundError::Json(json_err) => {
            HttpError::internal("serialization_error", json_err.to_string())
        }
    }
}

/// `POST /api/v1/outbound/github/review`
///
/// Submits an atomic batched GitHub PR review via system `gh` gated by a
/// single-use SHA-256-bound `approval_token`, head SHA freshness check, and
/// non-duplication invariant.
pub async fn submit_github_pr_review_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SubmitGithubPrReviewRequest>,
) -> Result<(StatusCode, Json<SubmitGithubPrReviewResponse>), HttpError> {
    require_mutation_auth(&state, &headers)?;

    let response = state
        .github_review_submitter
        .submit_review_with_clock(
            &state.db,
            SubmitGithubReviewParams {
                raw_token: &req.approval_token,
                payload: &req.payload,
                options: req.options,
                now_unix_secs: now_i64(),
                actor: "human",
                cancel: state.shutdown.child_token(),
            },
            now_i64,
        )
        .await
        .map_err(map_github_outbound_error)?;

    state.events.publish(WsServerEvent::GithubReviewSubmitted {
        item_id: response.submission.item_id.clone(),
        submission_id: response.submission.id.clone(),
        status: response.submission.status,
        updated_at: response.submission.updated_at,
    });

    Ok((StatusCode::CREATED, Json(response)))
}

/// `GET /api/v1/items/:item_id/outbound/github/submissions`
///
/// Returns persisted GitHub PR review submission history for `item_id` ordered
/// newest-first.
pub async fn list_github_review_submissions_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
) -> Result<Json<Vec<GithubReviewSubmissionDto>>, HttpError> {
    require_session(&state, &headers)?;

    let exists = state
        .db
        .get_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .is_some();
    if !exists {
        return Err(HttpError::not_found(
            "item_not_found",
            format!("item `{item_id}` not found"),
        ));
    }

    let records = state
        .db
        .list_github_review_submissions(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    Ok(Json(records.into_iter().map(record_to_dto).collect()))
}
