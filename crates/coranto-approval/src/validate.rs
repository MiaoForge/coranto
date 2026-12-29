use coranto_core::{
    has_header_control_chars, is_valid_commit_sha_40, split_optional_cover_subject, AuditEventKind,
    MailTrailer, OutboundActionKind, OutboundPayloadDto, PreSendIssueDto, PreSendIssueSeverity,
    PreSendValidationOptionsDto, ProtocolKind,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{Database, DbError, NewAuditLogEntry};

use crate::canonical::canonical_payload_sha256;
use crate::error::ApprovalError;

const MAILING_LIST_SOFT_WRAP_COLS: usize = 72;
const RFC5322_HARD_LINE_LIMIT_BYTES: usize = 998;

/// Structured report returned by [`validate_outbound_payload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreSendValidationReport {
    pub ok: bool,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    pub errors: Vec<PreSendIssueDto>,
    pub warnings: Vec<PreSendIssueDto>,
}

/// Output of [`pre_send_dry_run`], pairing the validation report with the
/// immutable `audit_log.id` snapshot written to SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRunResult {
    pub report: PreSendValidationReport,
    pub dry_run_audit_id: i64,
}

/// Daemon-verified local build or test record authorizing a human-approved
/// `Tested-by:` trailer for a specific item and revision.
///
/// Intentionally non-deserializable and excluded from HTTP DTOs so clients
/// cannot self-attest verification evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBuildEvidence {
    pub item_id: String,
    pub revision: String,
    pub record_id: String,
}

impl VerifiedBuildEvidence {
    /// Returns `true` only when this record has non-empty identifiers and
    /// matches both `item_id` and `target_revision` exactly.
    pub fn matches(&self, item_id: &str, target_revision: Option<&str>) -> bool {
        if self.item_id != item_id
            || self.record_id.trim().is_empty()
            || self.revision.trim().is_empty()
        {
            return false;
        }
        target_revision.is_some_and(|rev| rev == self.revision)
    }
}

/// Validates an outbound payload against protocol, security, and community
/// guardrail rules without touching SQLite or external tools.
///
/// `Tested-by:` requires BOTH explicit human consent
/// (`options.allow_human_tested_by == true`) AND matching daemon-verified
/// `verified_build_evidence`.
pub fn validate_outbound_payload(
    payload: &OutboundPayloadDto,
    options: PreSendValidationOptionsDto,
    verified_build_evidence: Option<&VerifiedBuildEvidence>,
) -> PreSendValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let item_id = payload.item_id();
    let target_revision = match payload {
        OutboundPayloadDto::MailingListReply {
            target_revision, ..
        }
        | OutboundPayloadDto::MailingListSeries {
            target_revision, ..
        } => target_revision.as_deref(),
        OutboundPayloadDto::GithubPrComment { head_sha, .. }
        | OutboundPayloadDto::GithubReviewThread { head_sha, .. }
        | OutboundPayloadDto::GithubPrReview { head_sha, .. } => Some(head_sha.as_str()),
    };
    let has_verified_build_evidence =
        verified_build_evidence.is_some_and(|ev| ev.matches(item_id, target_revision));
    if item_id.trim().is_empty() {
        push_error(
            &mut errors,
            "missing_item_id",
            "item_id",
            "item_id must not be empty",
        );
    } else if has_header_control_chars(item_id) {
        push_error(
            &mut errors,
            "invalid_item_id",
            "item_id",
            "item_id must not contain control characters or CRLF",
        );
    }

    match payload {
        OutboundPayloadDto::MailingListReply {
            subject,
            in_reply_to,
            references,
            to,
            cc,
            body_72col,
            trailers,
            target_revision,
            ..
        } => {
            validate_header_non_empty(&mut errors, "subject", subject, "subject");
            validate_opt_message_id(&mut errors, "in_reply_to", in_reply_to.as_deref());
            for (idx, r) in references.iter().enumerate() {
                validate_message_id(&mut errors, &format!("references[{idx}]"), r);
            }
            validate_recipients(&mut errors, to, cc);
            validate_opt_header(&mut errors, "target_revision", target_revision.as_deref());
            validate_mailing_list_body(
                &mut errors,
                &mut warnings,
                "body_72col",
                body_72col,
                options,
                has_verified_build_evidence,
            );
            validate_trailers(&mut errors, trailers, options, has_verified_build_evidence);
        }
        OutboundPayloadDto::MailingListSeries {
            cover_letter,
            patches,
            to,
            cc,
            trailers,
            target_revision,
            total_patches,
            in_reply_to,
            references,
            ..
        } => {
            validate_opt_message_id(&mut errors, "in_reply_to", in_reply_to.as_deref());
            for (idx, r) in references.iter().enumerate() {
                validate_message_id(&mut errors, &format!("references[{idx}]"), r);
            }
            validate_recipients(&mut errors, to, cc);
            validate_opt_header(&mut errors, "target_revision", target_revision.as_deref());
            if let Some(cover) = cover_letter {
                let body_to_validate = match split_optional_cover_subject(cover) {
                    Some((subject, body)) => {
                        validate_header_non_empty(
                            &mut errors,
                            "cover_letter.subject",
                            subject,
                            "cover letter subject",
                        );
                        body
                    }
                    None => cover.as_str(),
                };
                validate_mailing_list_body(
                    &mut errors,
                    &mut warnings,
                    "cover_letter",
                    body_to_validate,
                    options,
                    has_verified_build_evidence,
                );
            }
            if let Some(total) = *total_patches {
                if total == 0
                    || usize::try_from(total)
                        .ok()
                        .is_some_and(|t| t < patches.len())
                {
                    push_error(
                        &mut errors,
                        "invalid_total_patches",
                        "total_patches",
                        "total_patches must be >= 1 and >= patches.len()",
                    );
                }
            }
            let allow_cover_only_resume =
                cover_letter.is_some() && total_patches.is_some_and(|total| total >= 1);
            if patches.is_empty() && !allow_cover_only_resume {
                push_error(
                    &mut errors,
                    "empty_patches",
                    "patches",
                    "mailing list series must contain at least one patch",
                );
            }
            for (idx, patch) in patches.iter().enumerate() {
                let prefix = format!("patches[{idx}]");
                if patch.index == 0 {
                    push_error(
                        &mut errors,
                        "invalid_patch_index",
                        &format!("{prefix}.index"),
                        "patch index must be >= 1",
                    );
                } else if let Some(total) = *total_patches {
                    if patch.index > total {
                        push_error(
                            &mut errors,
                            "invalid_patch_index",
                            &format!("{prefix}.index"),
                            "patch index must be <= total_patches",
                        );
                    }
                }
                validate_header_non_empty(
                    &mut errors,
                    &format!("{prefix}.subject"),
                    &patch.subject,
                    "patch subject",
                );
                let body_field = format!("{prefix}.body");
                validate_plain_text_body(&mut errors, &body_field, &patch.body);
                scan_body_for_forbidden_trailers(
                    &mut errors,
                    &body_field,
                    &patch.body,
                    options,
                    has_verified_build_evidence,
                    true,
                );
            }
            validate_trailers(&mut errors, trailers, options, has_verified_build_evidence);
        }
        OutboundPayloadDto::GithubPrComment {
            repo_slug,
            pr_number,
            head_sha,
            body,
            ..
        } => {
            validate_repo_slug(&mut errors, repo_slug);
            validate_head_sha(&mut errors, head_sha);
            if *pr_number == 0 {
                push_error(
                    &mut errors,
                    "invalid_pr_number",
                    "pr_number",
                    "PR number must be positive",
                );
            }
            if body.trim().is_empty() {
                push_error(
                    &mut errors,
                    "empty_comment",
                    "body",
                    "Comment cannot be empty",
                );
            }
            validate_markdown_body(&mut errors, "body", body);
        }
        OutboundPayloadDto::GithubReviewThread {
            repo_slug,
            pr_number,
            head_sha,
            thread_id,
            operation,
            body,
            ..
        } => {
            validate_repo_slug(&mut errors, repo_slug);
            validate_head_sha(&mut errors, head_sha);
            validate_header_non_empty(&mut errors, "thread_id", thread_id, "thread_id");
            if *pr_number == 0 {
                push_error(
                    &mut errors,
                    "invalid_pr_number",
                    "pr_number",
                    "PR number must be positive",
                );
            }
            if *operation == coranto_core::GithubThreadOperation::Reply {
                if body.trim().is_empty() {
                    push_error(&mut errors, "empty_reply", "body", "Reply cannot be empty");
                }
                validate_markdown_body(&mut errors, "body", body);
            } else if !body.is_empty() {
                push_error(
                    &mut errors,
                    "unexpected_body",
                    "body",
                    "State changes cannot include a reply",
                );
            }
        }
        OutboundPayloadDto::GithubPrReview {
            repo_slug,
            pr_number,
            head_sha,
            summary,
            inline_comments,
            ..
        } => {
            validate_repo_slug(&mut errors, repo_slug);
            if *pr_number == 0 {
                push_error(
                    &mut errors,
                    "invalid_pr_number",
                    "pr_number",
                    "pr_number must be > 0",
                );
            }
            validate_head_sha(&mut errors, head_sha);
            if summary.trim().is_empty() && inline_comments.is_empty() {
                push_error(
                    &mut errors,
                    "empty_review",
                    "summary",
                    "GitHub PR review must include a summary or at least one inline comment",
                );
            } else if !summary.trim().is_empty() {
                validate_markdown_body(&mut errors, "summary", summary);
            }
            for (idx, comment) in inline_comments.iter().enumerate() {
                let prefix = format!("inline_comments[{idx}]");
                validate_safe_rel_path(
                    &mut errors,
                    &format!("{prefix}.file_path"),
                    &comment.file_path,
                );
                if comment.start_line == 0 {
                    push_error(
                        &mut errors,
                        "invalid_line_anchor",
                        &format!("{prefix}.start_line"),
                        "start_line must be >= 1",
                    );
                }
                if let Some(end_line) = comment.end_line {
                    if end_line < comment.start_line {
                        push_error(
                            &mut errors,
                            "invalid_line_range",
                            &format!("{prefix}.end_line"),
                            "end_line must be >= start_line",
                        );
                    }
                }
                let body_field = format!("{prefix}.body");
                if comment.body.trim().is_empty() {
                    push_error(
                        &mut errors,
                        "empty_comment_body",
                        &body_field,
                        "inline comment body must not be empty",
                    );
                } else {
                    validate_markdown_body(&mut errors, &body_field, &comment.body);
                }
            }
        }
    }

    PreSendValidationReport {
        ok: errors.is_empty(),
        protocol: payload.protocol(),
        action_kind: payload.action_kind(),
        payload_sha256: canonical_payload_sha256(payload),
        errors,
        warnings,
    }
}

/// Runs pre-send validation and persists an immutable `dry_run_snapshot` row in
/// SQLite `audit_log` containing the canonical `payload_sha256` and diagnostics.
pub async fn pre_send_dry_run(
    db: &Database,
    payload: &OutboundPayloadDto,
    options: PreSendValidationOptionsDto,
    verified_build_evidence: Option<&VerifiedBuildEvidence>,
    item_id_fk: Option<&str>,
    actor: &str,
    now_unix_secs: i64,
) -> Result<DryRunResult, ApprovalError> {
    let report = validate_outbound_payload(payload, options, verified_build_evidence);
    let target_revision = match payload {
        OutboundPayloadDto::MailingListReply {
            target_revision, ..
        }
        | OutboundPayloadDto::MailingListSeries {
            target_revision, ..
        } => target_revision.as_deref(),
        OutboundPayloadDto::GithubPrComment { head_sha, .. }
        | OutboundPayloadDto::GithubReviewThread { head_sha, .. }
        | OutboundPayloadDto::GithubPrReview { head_sha, .. } => Some(head_sha.as_str()),
    };
    let matching_evidence_id = verified_build_evidence
        .filter(|ev| ev.matches(payload.item_id(), target_revision))
        .map(|ev| ev.record_id.as_str());
    let snapshot_json = serde_json::to_string(&serde_json::json!({
        "ok": report.ok,
        "protocol": report.protocol,
        "action_kind": report.action_kind,
        "payload_sha256": report.payload_sha256,
        "options": options,
        "has_verified_build_evidence": matching_evidence_id.is_some(),
        "verified_build_record_id": matching_evidence_id,
        "errors": report.errors,
        "warnings": report.warnings,
        "payload": payload,
    }))?;

    let mut tx = db.begin_immediate().await?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now_unix_secs,
            actor: actor.to_owned(),
            event_type: AuditEventKind::DryRunSnapshot,
            item_id: item_id_fk.map(str::to_owned),
            payload_json: snapshot_json,
        },
    )
    .await?;
    tx.commit().await.map_err(DbError::from)?;

    Ok(DryRunResult {
        report,
        dry_run_audit_id: audit_id,
    })
}

fn push_error(errors: &mut Vec<PreSendIssueDto>, code: &str, field: &str, message: &str) {
    errors.push(PreSendIssueDto {
        code: code.to_owned(),
        field: field.to_owned(),
        severity: PreSendIssueSeverity::Error,
        message: message.to_owned(),
    });
}

fn push_warning(warnings: &mut Vec<PreSendIssueDto>, code: &str, field: &str, message: &str) {
    warnings.push(PreSendIssueDto {
        code: code.to_owned(),
        field: field.to_owned(),
        severity: PreSendIssueSeverity::Warning,
        message: message.to_owned(),
    });
}

fn has_forbidden_body_control_chars(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes
        .iter()
        .enumerate()
        .any(|(idx, &b)| b == b'\r' && bytes.get(idx + 1) != Some(&b'\n'))
    {
        return true;
    }
    value.chars().any(|c| {
        matches!(
            c,
            '\0' | '\x1b' | '\x0b' | '\x0c' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
    })
}

fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{FEFF}' | '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{00AD}'
    )
}

fn validate_header_line_length(errors: &mut Vec<PreSendIssueDto>, field: &str, value: &str) {
    if value.len() > RFC5322_HARD_LINE_LIMIT_BYTES {
        push_error(
            errors,
            "line_exceeds_rfc5322_limit",
            field,
            "header exceeds RFC 5322 998-byte limit",
        );
    }
}

fn validate_header_non_empty(
    errors: &mut Vec<PreSendIssueDto>,
    field: &str,
    value: &str,
    label: &str,
) {
    if value.trim().is_empty() {
        push_error(
            errors,
            "missing_header",
            field,
            &format!("{label} must not be empty"),
        );
    } else if has_header_control_chars(value) {
        push_error(
            errors,
            "header_injection",
            field,
            &format!("{label} must not contain CRLF or control characters"),
        );
    } else {
        validate_header_line_length(errors, field, value);
    }
}

fn validate_opt_header(errors: &mut Vec<PreSendIssueDto>, field: &str, value: Option<&str>) {
    if let Some(raw) = value {
        if raw.trim().is_empty() {
            push_error(
                errors,
                "empty_header",
                field,
                "header value must not be empty",
            );
        } else if has_header_control_chars(raw) {
            push_error(
                errors,
                "header_injection",
                field,
                "header value must not contain CRLF or control characters",
            );
        } else {
            validate_header_line_length(errors, field, raw);
        }
    }
}

fn validate_opt_message_id(errors: &mut Vec<PreSendIssueDto>, field: &str, value: Option<&str>) {
    if let Some(raw) = value {
        validate_message_id(errors, field, raw);
    }
}

fn validate_message_id(errors: &mut Vec<PreSendIssueDto>, field: &str, raw: &str) {
    if has_header_control_chars(raw) {
        push_error(
            errors,
            "header_injection",
            field,
            "Message-ID must not contain CRLF or control characters",
        );
        return;
    }
    validate_header_line_length(errors, field, raw);
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        push_error(
            errors,
            "invalid_message_id",
            field,
            "Message-ID must be a single non-empty token",
        );
        return;
    }

    let inner = if let Some(rest) = trimmed.strip_prefix('<') {
        let Some(id_inner) = rest.strip_suffix('>') else {
            push_error(
                errors,
                "invalid_message_id",
                field,
                "Message-ID angle brackets must be balanced",
            );
            return;
        };
        id_inner
    } else if trimmed.contains('<') || trimmed.contains('>') {
        push_error(
            errors,
            "invalid_message_id",
            field,
            "Message-ID contains stray angle brackets",
        );
        return;
    } else {
        trimmed
    };

    if !is_valid_addr_spec(inner) {
        push_error(
            errors,
            "invalid_message_id",
            field,
            "Message-ID must be in `<local@domain>` or `local@domain` form",
        );
    }
}

fn validate_recipients(errors: &mut Vec<PreSendIssueDto>, to: &[String], cc: &[String]) {
    if to.is_empty() {
        push_error(
            errors,
            "missing_recipients",
            "to",
            "at least one To recipient is required",
        );
    }
    for (idx, addr) in to.iter().enumerate() {
        validate_email_recipient(errors, &format!("to[{idx}]"), addr);
    }
    for (idx, addr) in cc.iter().enumerate() {
        validate_email_recipient(errors, &format!("cc[{idx}]"), addr);
    }
}

fn validate_email_recipient(errors: &mut Vec<PreSendIssueDto>, field: &str, raw: &str) {
    if has_header_control_chars(raw) {
        push_error(
            errors,
            "header_injection",
            field,
            "recipient header must not contain CRLF or control characters",
        );
        return;
    }
    validate_header_line_length(errors, field, raw);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        push_error(
            errors,
            "invalid_recipient",
            field,
            "recipient address must not be empty",
        );
        return;
    }

    let has_lt = trimmed.contains('<');
    let has_gt = trimmed.contains('>');
    let addr = if has_lt || has_gt {
        let lt_count = trimmed.bytes().filter(|&b| b == b'<').count();
        let gt_count = trimmed.bytes().filter(|&b| b == b'>').count();
        if lt_count != 1 || gt_count != 1 {
            push_error(
                errors,
                "invalid_recipient",
                field,
                "recipient must contain a single balanced `<address>` pair",
            );
            return;
        }
        let Some(start) = trimmed.find('<') else {
            return;
        };
        let Some(end) = trimmed.rfind('>') else {
            return;
        };
        if start >= end || end + 1 != trimmed.len() {
            push_error(
                errors,
                "invalid_recipient",
                field,
                "recipient angle-bracket format is invalid",
            );
            return;
        }
        let display = trimmed[..start].trim_end();
        if !display.is_empty() && !is_valid_display_name(display) {
            push_error(
                errors,
                "invalid_recipient",
                field,
                "recipient display name is malformed or contains separator characters",
            );
            return;
        }
        &trimmed[start + 1..end]
    } else {
        trimmed
    };

    if !is_valid_addr_spec(addr) {
        push_error(
            errors,
            "invalid_recipient",
            field,
            "recipient email address is malformed",
        );
    }
}

/// Validates either a balanced quoted display name (`"Doe, Alice"`) or an
/// unquoted phrase free of `,`, `;`, `@`, `<`, `>`, `"`, and control chars.
fn is_valid_display_name(display: &str) -> bool {
    if display.starts_with('"') {
        let Some(inner) = display
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        else {
            return false;
        };
        let mut escaped = false;
        for b in inner.bytes() {
            if b < 0x20 || b == 0x7f {
                return false;
            }
            if escaped {
                escaped = false;
                continue;
            }
            match b {
                b'\\' => escaped = true,
                b'"' => return false,
                _ => {}
            }
        }
        !escaped
    } else {
        !display
            .bytes()
            .any(|b| matches!(b, b',' | b';' | b'@' | b'<' | b'>' | b'"') || b < 0x20 || b == 0x7f)
    }
}

/// Strictly validates a single `local@domain` addr-spec (no whitespace,
/// separators, quotes, angle brackets, control chars, or malformed dots).
fn is_valid_addr_spec(addr: &str) -> bool {
    if addr.is_empty()
        || addr.bytes().any(|b| {
            b.is_ascii_whitespace()
                || matches!(b, b',' | b';' | b'<' | b'>' | b'"')
                || b < 0x20
                || b == 0x7f
        })
    {
        return false;
    }
    let Some((local, domain)) = addr.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return false;
    }
    true
}

fn validate_mailing_list_body(
    errors: &mut Vec<PreSendIssueDto>,
    warnings: &mut Vec<PreSendIssueDto>,
    field: &str,
    body: &str,
    options: PreSendValidationOptionsDto,
    has_verified_build_evidence: bool,
) {
    validate_plain_text_body(errors, field, body);
    scan_body_for_forbidden_trailers(
        errors,
        field,
        body,
        options,
        has_verified_build_evidence,
        false,
    );

    for (line_idx, line) in body.lines().enumerate() {
        let trimmed = line.trim_end_matches('\r');
        // Quoted upstream lines preserve original wrapping.
        if trimmed.trim_start().starts_with('>') {
            continue;
        }
        if is_url_only_line(trimmed) || is_trailer_like_line(trimmed) {
            continue;
        }
        let cols = trimmed.chars().count();
        if cols > MAILING_LIST_SOFT_WRAP_COLS {
            push_warning(
                warnings,
                "line_exceeds_72_cols",
                &format!("{field}:line_{}", line_idx + 1),
                &format!(
                    "unquoted line is {cols} columns (recommended <= {MAILING_LIST_SOFT_WRAP_COLS})"
                ),
            );
        }
    }
}

/// Scans unquoted message body lines for `Signed-off-by:` and `Tested-by:`
/// trailers so the trailer guardrail cannot be bypassed by embedding trailers
/// inside `body_72col`, `cover_letter`, or patch commit messages.
///
/// When `stop_at_diff` is `true` (patch bodies), scanning stops at the `---`
/// patch separator or `diff --git ` header so diff hunks are never misread.
fn scan_body_for_forbidden_trailers(
    errors: &mut Vec<PreSendIssueDto>,
    field: &str,
    body: &str,
    options: PreSendValidationOptionsDto,
    has_verified_build_evidence: bool,
    stop_at_diff: bool,
) {
    // Normalize CRLF first, then split on bare CR and Python/Unicode line breaks
    // so neither bare `\r` nor `\x0b`/`\x0c`/`U+0085`/`U+2028`/`U+2029` can hide a trailer.
    let normalized = body.replace("\r\n", "\n");
    for (line_idx, raw_line) in normalized
        .split([
            '\n', '\r', '\x0b', '\x0c', '\u{0085}', '\u{2028}', '\u{2029}',
        ])
        .enumerate()
    {
        let stripped: String = raw_line
            .chars()
            .filter(|&c| !is_invisible_format_char(c))
            .collect();
        let trimmed = stripped.as_str();
        if stop_at_diff && (trimmed == "---" || trimmed.starts_with("diff --git ")) {
            break;
        }
        let leading_trimmed = trimmed.trim_start();
        if leading_trimmed.starts_with('>') {
            continue;
        }
        let Some((key, _val)) = leading_trimmed.split_once(':') else {
            continue;
        };
        let normalized_key = key.trim().to_ascii_lowercase();
        let line_field = format!("{field}:line_{}", line_idx + 1);
        check_restricted_trailer_key(
            errors,
            &line_field,
            &normalized_key,
            options,
            has_verified_build_evidence,
        );
    }
}

fn check_restricted_trailer_key(
    errors: &mut Vec<PreSendIssueDto>,
    field: &str,
    normalized_key: &str,
    options: PreSendValidationOptionsDto,
    has_verified_build_evidence: bool,
) {
    if normalized_key == "signed-off-by" && !options.allow_human_signed_off_by {
        push_error(
            errors,
            "forbidden_trailer_signed_off_by",
            field,
            "Signed-off-by trailer requires explicit human approval",
        );
    } else if normalized_key == "tested-by" {
        if !options.allow_human_tested_by {
            push_error(
                errors,
                "forbidden_trailer_tested_by",
                field,
                "Tested-by trailer requires verified build/test evidence and explicit human approval",
            );
        } else if !has_verified_build_evidence {
            push_error(
                errors,
                "unverified_tested_by",
                field,
                "Tested-by trailer requires a daemon-verified local build or test record matching this item and revision",
            );
        }
    }
}

fn validate_markdown_body(errors: &mut Vec<PreSendIssueDto>, field: &str, body: &str) {
    if body.trim().is_empty() {
        push_error(errors, "empty_body", field, "body must not be empty");
        return;
    }
    if has_forbidden_body_control_chars(body) {
        push_error(
            errors,
            "non_plain_text_body",
            field,
            "body must not contain NUL, ESC, bare CR, or line-break control characters",
        );
    }
}

fn validate_plain_text_body(errors: &mut Vec<PreSendIssueDto>, field: &str, body: &str) {
    if body.trim().is_empty() {
        push_error(errors, "empty_body", field, "body must not be empty");
        return;
    }
    validate_markdown_body(errors, field, body);
    for (line_idx, line) in body.lines().enumerate() {
        if line.trim_end_matches('\r').len() > RFC5322_HARD_LINE_LIMIT_BYTES {
            push_error(
                errors,
                "line_exceeds_rfc5322_limit",
                &format!("{field}:line_{}", line_idx + 1),
                "line exceeds RFC 5322 998-byte limit",
            );
        }
    }
}

fn is_url_only_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.contains(char::is_whitespace)
        && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
}

fn is_trailer_like_line(line: &str) -> bool {
    let Some((key, value)) = line.split_once(':') else {
        return false;
    };
    !key.is_empty()
        && !value.trim().is_empty()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && key.contains('-')
}

fn validate_trailers(
    errors: &mut Vec<PreSendIssueDto>,
    trailers: &[MailTrailer],
    options: PreSendValidationOptionsDto,
    has_verified_build_evidence: bool,
) {
    for (idx, trailer) in trailers.iter().enumerate() {
        let key_field = format!("trailers[{idx}].key");
        let val_field = format!("trailers[{idx}].value");
        let key = trailer.key.trim();
        let val = trailer.value.trim();

        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            push_error(
                errors,
                "invalid_trailer_key",
                &key_field,
                "trailer key must be an ASCII token containing only [A-Za-z0-9-]",
            );
            continue;
        }
        if val.is_empty() || has_header_control_chars(val) {
            push_error(
                errors,
                "invalid_trailer_value",
                &val_field,
                "trailer value must be non-empty without CRLF or control characters",
            );
        } else if key.len() + 2 + val.len() > RFC5322_HARD_LINE_LIMIT_BYTES {
            push_error(
                errors,
                "line_exceeds_rfc5322_limit",
                &val_field,
                "trailer line exceeds RFC 5322 998-byte limit",
            );
        }

        let normalized = key.to_ascii_lowercase();
        check_restricted_trailer_key(
            errors,
            &key_field,
            &normalized,
            options,
            has_verified_build_evidence,
        );
    }
}

/// Mirrors `coranto_github::GithubRepoSlug::parse` so outbound validation
/// enforces identical GitHub `owner/repo` syntax rules.
fn validate_repo_slug(errors: &mut Vec<PreSendIssueDto>, slug: &str) {
    if has_header_control_chars(slug) || slug.bytes().any(|b| b.is_ascii_whitespace()) {
        push_error(
            errors,
            "invalid_repo_slug",
            "repo_slug",
            "repo_slug must not contain whitespace or control characters",
        );
        return;
    }
    let Some((owner, repo)) = slug.split_once('/') else {
        push_error(
            errors,
            "invalid_repo_slug",
            "repo_slug",
            "repo_slug must be in `owner/repo` format",
        );
        return;
    };
    if repo.contains('/')
        || !is_valid_github_slug_segment(owner)
        || !is_valid_github_slug_segment(repo)
    {
        push_error(
            errors,
            "invalid_repo_slug",
            "repo_slug",
            "repo_slug must be a valid GitHub `owner/repo` slug",
        );
    }
}

fn is_valid_github_slug_segment(seg: &str) -> bool {
    if seg.is_empty() || seg == "." || seg == ".." || seg.contains("..") || seg.starts_with('-') {
        return false;
    }
    seg.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn validate_head_sha(errors: &mut Vec<PreSendIssueDto>, head_sha: &str) {
    if !is_valid_commit_sha_40(head_sha) {
        push_error(
            errors,
            "invalid_head_sha",
            "head_sha",
            "head_sha must be a 40-character hexadecimal commit SHA",
        );
    }
}

fn validate_safe_rel_path(errors: &mut Vec<PreSendIssueDto>, field: &str, path: &str) {
    if path.trim().is_empty() || has_header_control_chars(path) {
        push_error(
            errors,
            "invalid_file_path",
            field,
            "file_path must be non-empty without control characters",
        );
        return;
    }
    if path.contains('\\')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        push_error(
            errors,
            "invalid_file_path",
            field,
            "file_path must be a normalized repository-relative path",
        );
    }
}
