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

    crate::handlers_outbound::check_review_author(&state, &req.payload).await?;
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

async fn thread_graphql(
    state: &AppState,
    query: &str,
    variables: serde_json::Value,
) -> Result<serde_json::Value, HttpError> {
    let input = serde_json::json!({"query":query,"variables":variables});
    let spec = coranto_cli::CliSpec::new(&state.gh_bin)
        .args(["api", "graphql", "--input", "-"])
        .stdin_bytes(input.to_string().into_bytes())
        .timeout(state.cli_timeout)
        .max_output_bytes(1024 * 1024);
    let failure = || {
        HttpError::internal(
            "github_thread_failed",
            "无法确认 GitHub 讨论状态，请刷新核对后再操作",
        )
    };
    let out = state
        .cli_runner
        .run_checked_with_cancel(&spec, state.shutdown.child_token())
        .await
        .map_err(|_| failure())?;
    let mut result: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|_| failure())?;
    if !result["errors"].is_null() || !result["data"].is_object() {
        return Err(failure());
    }
    Ok(result["data"].take())
}

pub async fn submit_github_thread_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SubmitGithubPrReviewRequest>,
) -> Result<Json<bool>, HttpError> {
    use coranto_core::{GithubThreadOperation as Op, OutboundPayloadDto};
    use serde_json::json;
    require_mutation_auth(&state, &headers)?;
    let OutboundPayloadDto::GithubReviewThread {
        thread_id,
        operation,
        repo_slug,
        pr_number,
        head_sha,
        body,
        ..
    } = &req.payload
    else {
        return Err(HttpError::bad_request(
            "invalid_thread",
            "Expected GitHub thread action",
        ));
    };
    crate::handlers_outbound::require_matching_item(&state, &req.payload).await?;
    if !coranto_approval::validate_outbound_payload(&req.payload, req.options, None).ok {
        return Err(HttpError::bad_request(
            "invalid_thread",
            "Invalid GitHub thread action",
        ));
    }
    state
        .approval_tokens
        .consume_token_and_audit(
            &req.approval_token,
            &req.payload,
            now_i64(),
            "human",
            json!({"thread_id":thread_id,"operation":operation}),
        )
        .await
        .map_err(crate::handlers_outbound::map_approval_error)?;
    let id = json!({"id":thread_id});
    let live=thread_graphql(&state,"query($id:ID!){node(id:$id){... on PullRequestReviewThread{isResolved viewerCanResolve viewerCanUnresolve pullRequest{headRefOid number repository{nameWithOwner}}}}}",id.clone()).await?;
    let node = &live["node"];
    let pr = &node["pullRequest"];
    if pr["number"] != *pr_number
        || pr["headRefOid"] != *head_sha
        || !pr["repository"]["nameWithOwner"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(repo_slug))
        || match operation {
            Op::Reply => false,
            Op::Resolve => node["isResolved"] != false || node["viewerCanResolve"] != true,
            Op::Reopen => node["isResolved"] != true || node["viewerCanUnresolve"] != true,
        }
    {
        return Err(HttpError::conflict(
            "thread_changed",
            "讨论状态、权限或 PR 版本已变化，请刷新后重试",
        ));
    }
    let (query,vars)=match operation {
        Op::Reply=>("mutation($id:ID!,$body:String!){result:addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$id,body:$body}){comment{id}}}",json!({"id":thread_id,"body":body})),
        Op::Resolve=>("mutation($id:ID!){result:resolveReviewThread(input:{threadId:$id}){thread{id isResolved}}}",id),
        Op::Reopen=>("mutation($id:ID!){result:unresolveReviewThread(input:{threadId:$id}){thread{id isResolved}}}",id)
    };
    let response = thread_graphql(&state, query, vars).await;
    let ok = response.as_ref().is_ok_and(|data| {
        let result = &data["result"];
        match operation {
            Op::Reply => result["comment"]["id"].is_string(),
            _ => {
                result["thread"]["id"] == *thread_id
                    && result["thread"]["isResolved"] == (*operation == Op::Resolve)
            }
        }
    });
    audit_discussion_action(&state, &req.payload, json!(operation), Some(thread_id), ok).await?;
    response?;
    if !ok {
        return Err(HttpError::internal(
            "unknown_thread_result",
            "请刷新核对 GitHub 结果，避免重复发送",
        ));
    }
    Ok(Json(true))
}

async fn audit_discussion_action(
    state: &AppState,
    payload: &coranto_core::OutboundPayloadDto,
    operation: serde_json::Value,
    thread_id: Option<&str>,
    ok: bool,
) -> Result<(), HttpError> {
    let audit_error = |_| {
        HttpError::internal(
            "audit_error",
            "GitHub 操作后记录失败，请刷新核对，避免重复操作",
        )
    };
    let mut tx = state.db.begin_immediate().await.map_err(audit_error)?;
    // Commit the state confirmed by GitHub together with its audit record,
    // even if a repository refresh is delayed or fails.
    if let coranto_core::OutboundPayloadDto::GithubReviewThread {
        item_id,
        thread_id,
        operation: action,
        ..
    } = payload
    {
        use coranto_core::GithubThreadOperation::{Reopen, Resolve};
        if ok && matches!(action, Resolve | Reopen) {
            sqlx::query(
                "UPDATE pr_comments SET is_resolved = ? WHERE item_id = ? AND thread_id = ?",
            )
            .bind(*action == Resolve)
            .bind(item_id)
            .bind(thread_id)
            .execute(&mut *tx)
            .await
            .map_err(coranto_db::DbError::from)
            .map_err(audit_error)?;
        }
    }
    let entry = coranto_db::NewAuditLogEntry {
        created_at: now_i64(),
        actor: "human".into(),
        event_type: if ok {
            coranto_core::AuditEventKind::GithubReviewSubmitted
        } else {
            coranto_core::AuditEventKind::GithubReviewFailed
        },
        item_id: Some(payload.item_id().to_owned()),
        payload_json: serde_json::json!({
            "operation":operation,
            "thread_id":thread_id,
            "payload_sha256":coranto_approval::canonical_payload_sha256(payload),
            "confirmed":ok
        })
        .to_string(),
    };
    coranto_db::store::append_audit_log_tx(&mut tx, &entry)
        .await
        .map_err(audit_error)?;
    tx.commit()
        .await
        .map_err(coranto_db::DbError::from)
        .map_err(audit_error)?;
    Ok(())
}

pub async fn submit_github_comment_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SubmitGithubPrReviewRequest>,
) -> Result<Json<bool>, HttpError> {
    use serde_json::json;
    require_mutation_auth(&state, &headers)?;
    let coranto_core::OutboundPayloadDto::GithubPrComment {
        repo_slug,
        pr_number,
        head_sha,
        body,
        ..
    } = &req.payload
    else {
        return Err(HttpError::bad_request(
            "invalid_comment",
            "Expected GitHub PR comment",
        ));
    };
    crate::handlers_outbound::require_matching_item(&state, &req.payload).await?;
    if !coranto_approval::validate_outbound_payload(&req.payload, req.options, None).ok {
        return Err(HttpError::bad_request(
            "invalid_comment",
            "Invalid GitHub PR comment",
        ));
    }
    let (owner, name) = repo_slug
        .split_once('/')
        .ok_or_else(|| HttpError::bad_request("invalid_repo", "Invalid repository"))?;
    state
        .approval_tokens
        .consume_token_and_audit(
            &req.approval_token,
            &req.payload,
            now_i64(),
            "human",
            json!({"operation":"comment"}),
        )
        .await
        .map_err(crate::handlers_outbound::map_approval_error)?;
    let live=thread_graphql(&state,
        "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){id headRefOid}}}",
        json!({"owner":owner,"name":name,"number":pr_number})).await?;
    let pr = &live["repository"]["pullRequest"];
    if pr["headRefOid"] != *head_sha || !pr["id"].is_string() {
        return Err(HttpError::conflict(
            "pr_changed",
            "PR 已变化，请刷新后重新确认",
        ));
    }
    let response=thread_graphql(&state,
        "mutation($id:ID!,$body:String!){addComment(input:{subjectId:$id,body:$body}){commentEdge{node{id}}}}",
        json!({"id":pr["id"],"body":body})).await;
    let ok = response
        .as_ref()
        .is_ok_and(|data| data["addComment"]["commentEdge"]["node"]["id"].is_string());
    audit_discussion_action(&state, &req.payload, json!("comment"), None, ok).await?;
    response?;
    if !ok {
        return Err(HttpError::internal(
            "unknown_comment_result",
            "请刷新核对 GitHub 评论，避免重复发送",
        ));
    }
    Ok(Json(true))
}
