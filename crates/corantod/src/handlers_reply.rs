use std::str::FromStr;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use coranto_approval::{pre_send_dry_run, ApprovalError};
use coranto_core::{
    DeleteReplyDraftResponse, DraftDryRunRequest, DraftDryRunResponse, DraftInlineCommentDto,
    GetReplyDraftResponse, GithubInlineCommentDto, GithubReviewDecision, MailTrailer,
    OutboundPayloadDto, ProtocolKind, ReplyDraftDto, SaveReplyDraftRequest, SaveReplyDraftResponse,
};
use coranto_db::models::{DraftKind, DraftRecord, ItemRecord, MailMessageRecord};
use serde::{Deserialize, Serialize};

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::handlers_outbound::resolve_verified_build_evidence;
use crate::server::AppState;
use crate::session::unix_secs_now;

const READ_ONLY_DRY_RUN_NOTICE: &str =
    "Dry-run preview only; validation snapshot recorded in SQLite audit_log and no email or GitHub review was sent.";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MlSectionsEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    closing_note: Option<String>,
}

/// Backward-compatible storage envelope persisted in `drafts.inline_comments_json`
/// so PR dismissed IDs and Mailing List 3-section boundaries survive reloads
/// without modifying the `0001` SQLite schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct InlineCommentsEnvelope {
    #[serde(default)]
    comments: Vec<DraftInlineCommentDto>,
    #[serde(default)]
    dismissed_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ml_sections: Option<MlSectionsEnvelope>,
}

#[derive(Debug, Default)]
struct DecodedDraftExtras {
    inline_comments: Vec<DraftInlineCommentDto>,
    dismissed_inline_ids: Vec<String>,
    quote_block: Option<String>,
    manual_body: Option<String>,
    closing_note: Option<String>,
}

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn draft_id_for_item(item_id: &str) -> String {
    format!("reply-draft:{item_id}")
}

fn parse_string_vec(raw: &str, field: &str) -> Result<Vec<String>, HttpError> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(raw).map_err(|err| {
        HttpError::internal(
            "draft_decode_error",
            format!("failed to decode `{field}`: {err}"),
        )
    })
}

fn decode_inline_comments_storage(raw: &str) -> Result<DecodedDraftExtras, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DecodedDraftExtras::default());
    }
    if trimmed.starts_with('[') {
        let inline_comments: Vec<DraftInlineCommentDto> =
            serde_json::from_str(trimmed).map_err(|err| {
                HttpError::internal(
                    "draft_decode_error",
                    format!("failed to decode `inline_comments_json`: {err}"),
                )
            })?;
        return Ok(DecodedDraftExtras {
            inline_comments,
            ..DecodedDraftExtras::default()
        });
    }
    let env: InlineCommentsEnvelope = serde_json::from_str(trimmed).map_err(|err| {
        HttpError::internal(
            "draft_decode_error",
            format!("failed to decode `inline_comments_json` envelope: {err}"),
        )
    })?;
    let (quote_block, manual_body, closing_note) = match env.ml_sections {
        Some(sec) => (sec.quote_block, sec.manual_body, sec.closing_note),
        None => (None, None, None),
    };
    Ok(DecodedDraftExtras {
        inline_comments: env.comments,
        dismissed_inline_ids: env.dismissed_ids,
        quote_block,
        manual_body,
        closing_note,
    })
}

/// Extracts structured reply draft sections and dismissed inline comment IDs
/// from `drafts.inline_comments_json` for state JSON export.
pub(crate) fn extract_reply_draft_export_extras(
    raw: &str,
) -> (String, String, String, Vec<String>) {
    match decode_inline_comments_storage(raw) {
        Ok(extras) => (
            extras.quote_block.unwrap_or_default(),
            extras.manual_body.unwrap_or_default(),
            extras.closing_note.unwrap_or_default(),
            extras.dismissed_inline_ids,
        ),
        Err(_) => (String::new(), String::new(), String::new(), Vec::new()),
    }
}

fn encode_inline_comments_storage(
    comments: &[DraftInlineCommentDto],
    dismissed_ids: &[String],
    quote_block: Option<&str>,
    manual_body: Option<&str>,
    closing_note: Option<&str>,
) -> Result<String, HttpError> {
    let has_ml_sections = quote_block.is_some() || manual_body.is_some() || closing_note.is_some();
    if dismissed_ids.is_empty() && !has_ml_sections {
        return serde_json::to_string(comments)
            .map_err(|err| HttpError::internal("encode_error", err.to_string()));
    }
    let env = InlineCommentsEnvelope {
        comments: comments.to_vec(),
        dismissed_ids: dismissed_ids.to_vec(),
        ml_sections: if has_ml_sections {
            Some(MlSectionsEnvelope {
                quote_block: quote_block.map(str::to_owned),
                manual_body: manual_body.map(str::to_owned),
                closing_note: closing_note.map(str::to_owned),
            })
        } else {
            None
        },
    };
    serde_json::to_string(&env).map_err(|err| HttpError::internal("encode_error", err.to_string()))
}

fn parse_trailers(raw: &str) -> Result<Vec<MailTrailer>, HttpError> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(raw).map_err(|err| {
        HttpError::internal(
            "draft_decode_error",
            format!("failed to decode `trailers_json`: {err}"),
        )
    })
}

fn record_to_dto(record: DraftRecord) -> Result<ReplyDraftDto, HttpError> {
    let review_decision = match record.review_decision.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            Some(GithubReviewDecision::from_str(raw.trim()).map_err(|err| {
                HttpError::internal("draft_decode_error", format!("invalid decision: {err}"))
            })?)
        }
        _ => None,
    };
    let extras = decode_inline_comments_storage(&record.inline_comments_json)?;
    Ok(ReplyDraftDto {
        id: record.id,
        item_id: record.item_id,
        protocol: record.protocol,
        target_revision: record.target_revision,
        target_message_id: record.target_message_id,
        reply_to_addr: record.reply_to_addr,
        subject: record.subject,
        to: parse_string_vec(&record.to_json, "to_json")?,
        cc: parse_string_vec(&record.cc_json, "cc_json")?,
        review_decision,
        body_text: record.body_text,
        quote_block: extras.quote_block,
        manual_body: extras.manual_body,
        closing_note: extras.closing_note,
        inline_comments: extras.inline_comments,
        dismissed_inline_ids: extras.dismissed_inline_ids,
        trim_context: record.trim_context,
        trailers: parse_trailers(&record.trailers_json)?,
        updated_at: record.updated_at,
    })
}

fn map_approval_error(err: ApprovalError) -> HttpError {
    match err {
        ApprovalError::ValidationFailed(_) => {
            HttpError::bad_request("pre_send_validation_failed", err.to_string())
        }
        other => HttpError::internal("approval_error", other.to_string()),
    }
}

fn ensure_re_subject(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("re:") {
        trimmed.to_owned()
    } else {
        format!("Re: {trimmed}")
    }
}

fn normalize_opt_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn validate_draft_request(item: &ItemRecord, req: &SaveReplyDraftRequest) -> Result<(), HttpError> {
    match item.protocol {
        ProtocolKind::MailingList => {
            if req.review_decision.is_some() {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "review_decision is only valid for github_pr items",
                ));
            }
            if !req.inline_comments.is_empty() {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "inline_comments is only valid for github_pr items; mailing_list replies must be a single plain-text body",
                ));
            }
            if !req.dismissed_inline_ids.is_empty() {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "dismissed_inline_ids is only valid for github_pr items",
                ));
            }
        }
        ProtocolKind::GithubPr => {
            if req.trim_context {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "trim_context is only valid for mailing_list items",
                ));
            }
            if req.quote_block.is_some() || req.manual_body.is_some() || req.closing_note.is_some()
            {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "quote_block/manual_body/closing_note are only valid for mailing_list items",
                ));
            }
            if req.subject.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "subject is only valid for mailing_list items",
                ));
            }
            if req
                .target_message_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "target_message_id is only valid for mailing_list items",
                ));
            }
            if req
                .reply_to_addr
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "reply_to_addr is only valid for mailing_list items",
                ));
            }
            if req.to.iter().any(|s| !s.trim().is_empty())
                || req.cc.iter().any(|s| !s.trim().is_empty())
            {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "to/cc recipients are only valid for mailing_list items",
                ));
            }
            if !req.trailers.is_empty() {
                return Err(HttpError::bad_request(
                    "invalid_protocol_field",
                    "trailers are only valid for mailing_list items",
                ));
            }
        }
    }

    for (idx, comment) in req.inline_comments.iter().enumerate() {
        if comment.file_path.trim().is_empty() {
            return Err(HttpError::bad_request(
                "invalid_inline_comment",
                format!("inline_comments[{idx}].file_path must not be empty"),
            ));
        }
        if comment.start_line == 0 {
            return Err(HttpError::bad_request(
                "invalid_inline_comment",
                format!("inline_comments[{idx}].start_line must be >= 1"),
            ));
        }
        if let Some(end_line) = comment.end_line {
            if end_line < comment.start_line {
                return Err(HttpError::bad_request(
                    "invalid_inline_comment",
                    format!("inline_comments[{idx}].end_line must be >= start_line"),
                ));
            }
        }
    }
    Ok(())
}

fn parse_mail_revision_number(revision: &str) -> Option<i64> {
    let trimmed = revision.trim();
    let digits = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    digits.parse::<i64>().ok()
}

fn message_matches_revision(msg: &MailMessageRecord, revision: &str) -> bool {
    let trimmed = revision.trim();
    if trimmed.is_empty() {
        return true;
    }
    match parse_mail_revision_number(trimmed) {
        Some(ver) => msg.series_version == Some(ver),
        None => false,
    }
}

fn is_re_subject(subject: &str) -> bool {
    subject
        .trim_start()
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("re:"))
}

/// Selects the true root/cover/first patch message scoped to `target_revision`
/// when no explicit `target_message_id` is supplied (never picking an older
/// revision's cover or `messages.last()`).
fn select_root_mail_message<'a>(
    messages: &'a [MailMessageRecord],
    target_revision: &str,
) -> Option<&'a MailMessageRecord> {
    let versioned: Vec<&MailMessageRecord> = messages
        .iter()
        .filter(|m| message_matches_revision(m, target_revision))
        .collect();
    let pool: Vec<&MailMessageRecord> = if !versioned.is_empty() {
        versioned
    } else {
        // Fall back only to unversioned legacy rows; never cross-match another version.
        messages
            .iter()
            .filter(|m| m.series_version.is_none())
            .collect()
    };
    if pool.is_empty() {
        return None;
    }
    if let Some(cover) = pool
        .iter()
        .copied()
        .find(|m| m.patch_index == Some(0) && !is_re_subject(&m.subject) && m.in_reply_to.is_none())
    {
        return Some(cover);
    }
    if let Some(reroll_cover) = pool
        .iter()
        .copied()
        .find(|m| m.patch_index == Some(0) && !is_re_subject(&m.subject))
    {
        return Some(reroll_cover);
    }
    let mut roots: Vec<&MailMessageRecord> = pool
        .iter()
        .copied()
        .filter(|m| !is_re_subject(&m.subject))
        .collect();
    if !roots.is_empty() {
        roots.sort_by_key(|m| (m.patch_index.unwrap_or(i64::MAX), m.sent_at, m.id.as_str()));
        return roots.into_iter().next();
    }
    pool.into_iter().min_by_key(|m| (m.sent_at, m.id.as_str()))
}

fn format_mailing_list_preview(
    subject: &str,
    in_reply_to: Option<&str>,
    to: &[String],
    cc: &[String],
    body_72col: &str,
    trailers: &[MailTrailer],
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Subject: {subject}"));
    if let Some(mid) = in_reply_to {
        let trimmed = mid.trim();
        if !trimmed.is_empty() {
            let wrapped = if trimmed.starts_with('<') && trimmed.ends_with('>') {
                trimmed.to_owned()
            } else {
                format!("<{trimmed}>")
            };
            lines.push(format!("In-Reply-To: {wrapped}"));
        }
    }
    if !to.is_empty() {
        lines.push(format!("To: {}", to.join(", ")));
    }
    if !cc.is_empty() {
        lines.push(format!("Cc: {}", cc.join(", ")));
    }
    lines.push(String::new());
    lines.push(body_72col.trim_end().to_owned());
    if !trailers.is_empty() {
        lines.push(String::new());
        for t in trailers {
            lines.push(format!("{}: {}", t.key.trim(), t.value.trim()));
        }
    }
    lines.join("\n")
}

async fn require_item(state: &AppState, item_id: &str) -> Result<ItemRecord, HttpError> {
    state
        .db
        .get_item(item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })
}

/// `GET /api/v1/items/:item_id/draft`
///
/// Reads the persisted SQLite reply draft for `item_id` (read-only).
pub async fn get_reply_draft_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
) -> Result<Json<GetReplyDraftResponse>, HttpError> {
    require_session(&state, &headers)?;
    let item = require_item(&state, &item_id).await?;
    let draft = state
        .db
        .get_latest_draft_for_item(&item_id)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    let mut dto = match draft {
        Some(record) => Some(record_to_dto(record)?),
        None => None,
    };
    let mut submitted_review_id = None;
    // A successful send retires only the exact snapshot. Keep the original row for history.
    if let Some(draft) = dto
        .as_mut()
        .filter(|d| d.protocol == ProtocolKind::GithubPr)
    {
        if let Some(number) = item
            .external_id
            .strip_prefix("pr:")
            .and_then(|n| n.parse().ok())
        {
            if let Some(repo) = state
                .db
                .get_repository(&item.repo_id)
                .await
                .map_err(|e| HttpError::internal("db_error", e.to_string()))?
            {
                let payload = review_payload(
                    draft,
                    repo.slug,
                    number,
                    draft
                        .target_revision
                        .clone()
                        .unwrap_or_else(|| item.latest_revision.clone()),
                );
                let hash = coranto_approval::canonical_payload_sha256(&payload);
                if let Some(row) = state
                    .db
                    .find_blocking_github_review_submission(&hash)
                    .await
                    .map_err(|e| HttpError::internal("db_error", e.to_string()))?
                    .filter(|r| {
                        r.status == coranto_core::GithubReviewSubmissionStatus::Submitted
                            && r.item_id == item_id
                    })
                {
                    submitted_review_id = Some(row.github_review_id.unwrap_or(row.id));
                    draft
                        .dismissed_inline_ids
                        .extend(draft.inline_comments.drain(..).filter_map(|c| c.id));
                    draft.body_text.clear();
                    draft.review_decision = Some(GithubReviewDecision::Comment);
                    draft.target_revision = Some(item.latest_revision);
                }
            }
        }
    }
    Ok(Json(GetReplyDraftResponse {
        draft: dto,
        submitted_review_id,
    }))
}

/// `PUT /api/v1/items/:item_id/draft`
///
/// Persists the reply draft in SQLite `drafts` and atomically records a
/// `human_draft_edit` entry in the append-only `audit_log` table.
pub async fn put_reply_draft_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Json(req): Json<SaveReplyDraftRequest>,
) -> Result<Json<SaveReplyDraftResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item = require_item(&state, &item_id).await?;
    validate_draft_request(&item, &req)?;

    let to_clean: Vec<String> = req
        .to
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let cc_clean: Vec<String> = req
        .cc
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let subject_clean = normalize_opt_non_empty(req.subject.as_deref());
    let target_message_id = normalize_opt_non_empty(req.target_message_id.as_deref());
    let reply_to_addr = normalize_opt_non_empty(req.reply_to_addr.as_deref());
    let target_revision = normalize_opt_non_empty(req.target_revision.as_deref())
        .or_else(|| Some(item.latest_revision.clone()));
    let updated_at = now_i64();

    let to_json = serde_json::to_string(&to_clean)
        .map_err(|err| HttpError::internal("encode_error", err.to_string()))?;
    let cc_json = serde_json::to_string(&cc_clean)
        .map_err(|err| HttpError::internal("encode_error", err.to_string()))?;
    let mut dismissed_clean: Vec<String> = Vec::new();
    for id in &req.dismissed_inline_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !dismissed_clean.iter().any(|existing| existing == trimmed) {
            dismissed_clean.push(trimmed.to_owned());
        }
    }
    let inline_comments_json = encode_inline_comments_storage(
        &req.inline_comments,
        &dismissed_clean,
        if item.protocol == ProtocolKind::MailingList {
            req.quote_block.as_deref()
        } else {
            None
        },
        if item.protocol == ProtocolKind::MailingList {
            req.manual_body.as_deref()
        } else {
            None
        },
        if item.protocol == ProtocolKind::MailingList {
            req.closing_note.as_deref()
        } else {
            None
        },
    )?;
    let trailers_json = serde_json::to_string(&req.trailers)
        .map_err(|err| HttpError::internal("encode_error", err.to_string()))?;

    let record = DraftRecord {
        id: draft_id_for_item(&item.id),
        item_id: item.id.clone(),
        protocol: item.protocol,
        draft_kind: DraftKind::Reply,
        target_revision,
        target_message_id,
        reply_to_addr,
        subject: subject_clean,
        to_json,
        cc_json,
        review_decision: req.review_decision.map(|d| d.as_str().to_owned()),
        body_text: req.body_text.clone(),
        inline_comments_json,
        trim_context: req.trim_context,
        trailers_json,
        updated_at,
    };

    let dto = record_to_dto(record.clone())?;
    let audit_payload_json = serde_json::to_string(&serde_json::json!({
        "action": "save_reply_draft",
        "draft_id": dto.id,
        "item_id": dto.item_id,
        "protocol": dto.protocol,
        "target_revision": dto.target_revision,
        "target_message_id": dto.target_message_id,
        "reply_to_addr": dto.reply_to_addr,
        "trim_context": dto.trim_context,
        "inline_comment_count": dto.inline_comments.len(),
        "trailer_count": dto.trailers.len(),
        "draft": dto,
    }))
    .map_err(|err| HttpError::internal("encode_error", err.to_string()))?;

    let audit_id = state
        .db
        .save_draft_with_audit(&record, "human", &audit_payload_json)
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    Ok(Json(SaveReplyDraftResponse {
        draft: dto,
        audit_id,
    }))
}

/// `DELETE /api/v1/items/:item_id/draft`
///
/// Clears only the currently displayed/latest persisted draft for `item_id`
/// (leaving any older merged drafts intact) and records a `human_draft_edit`
/// entry in `audit_log` when a draft row was deleted.
pub async fn delete_reply_draft_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
) -> Result<Json<DeleteReplyDraftResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item = require_item(&state, &item_id).await?;
    let (deleted_draft_id, audit_id) = state
        .db
        .delete_latest_draft_for_item_with_audit(&item.id, "human", now_i64(), |draft_id| {
            serde_json::json!({
                "action": "delete_reply_draft",
                "draft_id": draft_id,
                "item_id": item.id,
                "protocol": item.protocol,
            })
            .to_string()
        })
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
    Ok(Json(DeleteReplyDraftResponse {
        deleted: deleted_draft_id.is_some(),
        audit_id,
    }))
}

/// `POST /api/v1/items/:item_id/draft/dry-run`
///
/// Runs read-only protocol/format/guardrail validation via
/// `coranto_approval::pre_send_dry_run` and appends a `dry_run_snapshot` row
/// to `audit_log`. Never invokes any outbound sending CLI or endpoint.
pub async fn dry_run_reply_draft_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Json(req): Json<DraftDryRunRequest>,
) -> Result<Json<DraftDryRunResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item = require_item(&state, &item_id).await?;

    let draft_dto = match req.draft {
        Some(inline) => {
            validate_draft_request(&item, &inline)?;
            ReplyDraftDto {
                id: draft_id_for_item(&item.id),
                item_id: item.id.clone(),
                protocol: item.protocol,
                target_revision: normalize_opt_non_empty(inline.target_revision.as_deref())
                    .or_else(|| Some(item.latest_revision.clone())),
                target_message_id: normalize_opt_non_empty(inline.target_message_id.as_deref()),
                reply_to_addr: normalize_opt_non_empty(inline.reply_to_addr.as_deref()),
                subject: normalize_opt_non_empty(inline.subject.as_deref()),
                to: inline
                    .to
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect(),
                cc: inline
                    .cc
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect(),
                review_decision: inline.review_decision,
                body_text: inline.body_text,
                quote_block: inline.quote_block,
                manual_body: inline.manual_body,
                closing_note: inline.closing_note,
                inline_comments: inline.inline_comments,
                dismissed_inline_ids: inline.dismissed_inline_ids,
                trim_context: inline.trim_context,
                trailers: inline.trailers,
                updated_at: now_i64(),
            }
        }
        None => match state
            .db
            .get_latest_draft_for_item(&item.id)
            .await
            .map_err(|err| HttpError::internal("db_error", err.to_string()))?
        {
            Some(record) => record_to_dto(record)?,
            None => {
                return Err(HttpError::not_found(
                    "draft_not_found",
                    format!("no saved reply draft found for item `{}`", item.id),
                ));
            }
        },
    };

    let (payload, preview_text) = match item.protocol {
        ProtocolKind::MailingList => {
            if let Some(rev) = draft_dto.target_revision.as_deref() {
                if !rev.is_empty() && rev != item.latest_revision {
                    return Err(HttpError::conflict(
                        "stale_draft_revision",
                        format!(
                            "draft target_revision `{rev}` does not match latest revision `{}`; migrate draft before dry-run",
                            item.latest_revision
                        ),
                    ));
                }
            }
            let messages = state
                .db
                .list_mail_messages(&item.id)
                .await
                .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
            let effective_rev = draft_dto
                .target_revision
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&item.latest_revision);
            let target_msg = match draft_dto.target_message_id.as_deref() {
                Some(mid) => {
                    let clean = mid.trim_matches(|c| c == '<' || c == '>' || c == ' ');
                    let found = messages.iter().find(|m| m.message_id == clean);
                    let Some(msg) = found else {
                        return Err(HttpError::not_found(
                            "target_message_not_found",
                            format!(
                                "target_message_id `{clean}` does not belong to item `{}`",
                                item.id
                            ),
                        ));
                    };
                    if msg.series_version.is_some() && !message_matches_revision(msg, effective_rev)
                    {
                        return Err(HttpError::conflict(
                            "stale_target_message_revision",
                            format!(
                                "target_message_id `{clean}` belongs to v{} rather than target_revision `{effective_rev}`; migrate draft before dry-run",
                                msg.series_version.unwrap_or_default()
                            ),
                        ));
                    }
                    Some(msg)
                }
                None => select_root_mail_message(&messages, effective_rev),
            };

            let raw_subject = draft_dto
                .subject
                .clone()
                .or_else(|| target_msg.map(|m| m.subject.clone()))
                .unwrap_or_else(|| item.title.clone());
            let subject = ensure_re_subject(&raw_subject);
            let in_reply_to = draft_dto
                .target_message_id
                .clone()
                .or_else(|| target_msg.map(|m| m.message_id.clone()));

            let to = if !draft_dto.to.is_empty() {
                draft_dto.to.clone()
            } else if let Some(addr) = draft_dto.reply_to_addr.as_deref() {
                vec![addr.to_owned()]
            } else if let Some(msg) = target_msg {
                vec![msg.from_addr.clone()]
            } else if let Some(email) = item.author_email.as_deref() {
                vec![email.to_owned()]
            } else {
                Vec::new()
            };

            let references = match target_msg {
                Some(msg) => {
                    let mut refs: Vec<String> =
                        serde_json::from_str(&msg.references_json).unwrap_or_default();
                    if !refs.iter().any(|r| r == &msg.message_id) {
                        refs.push(msg.message_id.clone());
                    }
                    refs
                }
                None => Vec::new(),
            };

            let body_72col = draft_dto.body_text.clone();
            let preview = format_mailing_list_preview(
                &subject,
                in_reply_to.as_deref(),
                &to,
                &draft_dto.cc,
                &body_72col,
                &draft_dto.trailers,
            );
            let payload = OutboundPayloadDto::MailingListReply {
                item_id: item.id.clone(),
                subject,
                in_reply_to,
                references,
                to,
                cc: draft_dto.cc.clone(),
                body_72col,
                trailers: draft_dto.trailers.clone(),
                target_revision: draft_dto.target_revision.clone(),
            };
            (payload, preview)
        }
        ProtocolKind::GithubPr => {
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
            let pr_rec = state
                .db
                .get_pr_record(&item.id)
                .await
                .map_err(|err| HttpError::internal("db_error", err.to_string()))?;
            let pr_number = pr_rec
                .as_ref()
                .map(|r| u64::try_from(r.pr_number).unwrap_or(0))
                .or_else(|| {
                    item.external_id
                        .strip_prefix("pr:")
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .unwrap_or(0);
            let expected_head_sha = pr_rec
                .as_ref()
                .map(|r| r.head_sha.clone())
                .unwrap_or_else(|| item.latest_revision.clone());
            if let Some(rev) = draft_dto.target_revision.as_deref() {
                if !rev.is_empty() && rev != expected_head_sha {
                    return Err(HttpError::conflict(
                        "stale_draft_revision",
                        format!(
                            "draft target_revision `{rev}` does not match current PR head `{expected_head_sha}`; migrate draft and reset approval before dry-run"
                        ),
                    ));
                }
            }
            let payload = review_payload(&draft_dto, repo.slug, pr_number, expected_head_sha);
            let preview = serde_json::to_string_pretty(&payload)
                .map_err(|err| HttpError::internal("encode_error", err.to_string()))?;
            (payload, preview)
        }
    };

    crate::handlers_outbound::check_review_author(&state, &payload).await?;
    let verified_build_evidence = resolve_verified_build_evidence(&state, &payload).await?;
    let dry_run = pre_send_dry_run(
        &state.db,
        &payload,
        req.options,
        verified_build_evidence.as_ref(),
        Some(&item.id),
        "human",
        now_i64(),
    )
    .await
    .map_err(map_approval_error)?;

    Ok(Json(DraftDryRunResponse {
        ok: dry_run.report.ok,
        protocol: dry_run.report.protocol,
        action_kind: dry_run.report.action_kind,
        payload_sha256: dry_run.report.payload_sha256,
        dry_run_audit_id: dry_run.dry_run_audit_id,
        preview_text,
        payload,
        errors: dry_run.report.errors,
        warnings: dry_run.report.warnings,
        read_only_notice: READ_ONLY_DRY_RUN_NOTICE.to_owned(),
    }))
}

pub(crate) fn review_payload(
    draft_dto: &ReplyDraftDto,
    repo_slug: String,
    pr_number: u64,
    head_sha: String,
) -> OutboundPayloadDto {
    let decision = draft_dto
        .review_decision
        .unwrap_or(GithubReviewDecision::Comment);
    let inline_comments: Vec<GithubInlineCommentDto> = draft_dto
        .inline_comments
        .iter()
        .map(|c| GithubInlineCommentDto {
            file_path: c.file_path.clone(),
            diff_side: c.diff_side,
            start_line: c.start_line,
            end_line: c.end_line,
            body: c.body.clone(),
        })
        .collect();
    OutboundPayloadDto::GithubPrReview {
        item_id: draft_dto.item_id.clone(),
        repo_slug,
        pr_number,
        head_sha,
        decision,
        summary: draft_dto.body_text.clone(),
        inline_comments,
    }
}
