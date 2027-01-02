import type {
  GithubHeadFreshnessDto,
  GithubReviewSubmissionDto,
  GithubReviewSubmissionStatus,
  IssueApprovalTokenResponse,
  OutboundMailDeliveryDto,
  OutboundMailDeliveryStatus,
  OutboundMailMessageRecordDto,
  OutboundMailMessageStatus,
  OutboundMailTransport,
  OutboundPayloadDto,
  PreSendCheckResponse,
  ResumeOutboundMailPreflightResponse,
  SendOutboundMailResponse,
  SubmitGithubPrReviewResponse,
} from "../../generated";
import {
  asRecord,
  optNumber,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
  reqStringArray,
} from "./primitives";
import {
  decodeGithubDiffSide,
  decodeGithubReviewDecision,
  decodeMailTrailer,
  decodeOutboundActionKind,
  decodePreSendIssue,
  decodeProtocolKind,
} from "./common";

export function decodeOutboundPayload(
  value: unknown,
  label = "OutboundPayloadDto",
): OutboundPayloadDto {
  const obj = asRecord(value, label);
  const kind = reqString(obj, "kind", label);
  if (kind === "mailing_list_reply") {
    return {
      kind,
      item_id: reqString(obj, "item_id", label),
      subject: reqString(obj, "subject", label),
      in_reply_to: optString(obj, "in_reply_to", label),
      references: reqStringArray(obj.references, `${label}.references`),
      to: reqStringArray(obj.to, `${label}.to`),
      cc: reqStringArray(obj.cc, `${label}.cc`),
      body_72col: reqString(obj, "body_72col", label),
      trailers: reqArray(obj.trailers, `${label}.trailers`, decodeMailTrailer),
      target_revision: optString(obj, "target_revision", label),
    };
  }
  if (kind === "mailing_list_series") {
    return {
      kind,
      item_id: reqString(obj, "item_id", label),
      cover_letter: optString(obj, "cover_letter", label),
      patches: reqArray(obj.patches, `${label}.patches`, (p, pl) => {
        const po = asRecord(p, pl);
        return {
          index: reqNumber(po, "index", pl),
          subject: reqString(po, "subject", pl),
          body: reqString(po, "body", pl),
        };
      }),
      to: reqStringArray(obj.to, `${label}.to`),
      cc: reqStringArray(obj.cc, `${label}.cc`),
      trailers: reqArray(obj.trailers, `${label}.trailers`, decodeMailTrailer),
      target_revision: optString(obj, "target_revision", label),
      total_patches: optNumber(obj, "total_patches", label),
      in_reply_to: optString(obj, "in_reply_to", label),
      references:
        obj.references === undefined || obj.references === null
          ? undefined
          : reqStringArray(obj.references, `${label}.references`),
    };
  }
  if (kind === "github_pr_review") {
    return {
      kind,
      item_id: reqString(obj, "item_id", label),
      repo_slug: reqString(obj, "repo_slug", label),
      pr_number: reqNumber(obj, "pr_number", label),
      head_sha: reqString(obj, "head_sha", label),
      decision: decodeGithubReviewDecision(obj.decision, `${label}.decision`),
      summary: reqString(obj, "summary", label),
      inline_comments: reqArray(
        obj.inline_comments,
        `${label}.inline_comments`,
        (c, cl) => {
          const co = asRecord(c, cl);
          return {
            file_path: reqString(co, "file_path", cl),
            diff_side: decodeGithubDiffSide(co.diff_side, `${cl}.diff_side`),
            start_line: reqNumber(co, "start_line", cl),
            end_line: optNumber(co, "end_line", cl),
            body: reqString(co, "body", cl),
          };
        },
      ),
    };
  }
  throw new Error(`Invalid OutboundPayloadDto.kind: ${kind}`);
}

export function decodeOutboundMailDeliveryStatus(
  value: unknown,
  label: string,
): OutboundMailDeliveryStatus {
  if (
    value === "in_progress" ||
    value === "sent" ||
    value === "partial_failure" ||
    value === "indeterminate" ||
    value === "failed"
  ) {
    return value;
  }
  throw new Error(`Invalid OutboundMailDeliveryStatus at ${label}`);
}

function decodeOutboundMailMessageStatus(
  value: unknown,
  label: string,
): OutboundMailMessageStatus {
  if (
    value === "pending" ||
    value === "sent" ||
    value === "indeterminate" ||
    value === "failed" ||
    value === "skipped_after_failure"
  ) {
    return value;
  }
  throw new Error(`Invalid OutboundMailMessageStatus at ${label}`);
}

function decodeOutboundMailTransport(
  value: unknown,
  label: string,
): OutboundMailTransport {
  if (value === "git_send_email" || value === "b4_send") {
    return value;
  }
  throw new Error(`Invalid OutboundMailTransport at ${label}`);
}

function decodeOutboundMailMessageRecord(
  value: unknown,
  label: string,
): OutboundMailMessageRecordDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    delivery_id: reqString(obj, "delivery_id", label),
    sequence_index: reqNumber(obj, "sequence_index", label),
    label: reqString(obj, "label", label),
    message_id: optString(obj, "message_id", label),
    subject: reqString(obj, "subject", label),
    recipients: reqStringArray(obj.recipients, `${label}.recipients`),
    status: decodeOutboundMailMessageStatus(obj.status, `${label}.status`),
    transport_output: optString(obj, "transport_output", label),
    error_message: optString(obj, "error_message", label),
    sent_at: optNumber(obj, "sent_at", label),
  };
}

export function decodeOutboundMailDelivery(
  value: unknown,
  label = "OutboundMailDeliveryDto",
): OutboundMailDeliveryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      `${label}.action_kind`,
    ),
    transport: decodeOutboundMailTransport(obj.transport, `${label}.transport`),
    payload_sha256: reqString(obj, "payload_sha256", label),
    approval_token_id: reqString(obj, "approval_token_id", label),
    status: decodeOutboundMailDeliveryStatus(obj.status, `${label}.status`),
    total_messages: reqNumber(obj, "total_messages", label),
    sent_count: reqNumber(obj, "sent_count", label),
    failed_count: reqNumber(obj, "failed_count", label),
    error_summary: optString(obj, "error_summary", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
    messages: reqArray(
      obj.messages,
      `${label}.messages`,
      decodeOutboundMailMessageRecord,
    ),
  };
}

export function decodeOutboundMailDeliveryList(
  value: unknown,
): OutboundMailDeliveryDto[] {
  return reqArray(
    value,
    "OutboundMailDeliveryDto[]",
    decodeOutboundMailDelivery,
  );
}

export function decodePreSendCheckResponse(
  value: unknown,
): PreSendCheckResponse {
  const label = "PreSendCheckResponse";
  const obj = asRecord(value, label);
  return {
    ok: reqBoolean(obj, "ok", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      `${label}.action_kind`,
    ),
    payload_sha256: reqString(obj, "payload_sha256", label),
    dry_run_audit_id: reqNumber(obj, "dry_run_audit_id", label),
    errors: reqArray(obj.errors, `${label}.errors`, decodePreSendIssue),
    warnings: reqArray(obj.warnings, `${label}.warnings`, decodePreSendIssue),
  };
}

export function decodeIssueApprovalTokenResponse(
  value: unknown,
): IssueApprovalTokenResponse {
  const label = "IssueApprovalTokenResponse";
  const obj = asRecord(value, label);
  return {
    token_id: reqString(obj, "token_id", label),
    approval_token: reqString(obj, "approval_token", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      `${label}.action_kind`,
    ),
    payload_sha256: reqString(obj, "payload_sha256", label),
    created_at: reqNumber(obj, "created_at", label),
    expires_at: reqNumber(obj, "expires_at", label),
    dry_run_audit_id: optNumber(obj, "dry_run_audit_id", label),
  };
}

export function decodeSendOutboundMailResponse(
  value: unknown,
): SendOutboundMailResponse {
  const label = "SendOutboundMailResponse";
  const obj = asRecord(value, label);
  return {
    delivery: decodeOutboundMailDelivery(obj.delivery, `${label}.delivery`),
    approval_audit_id: reqNumber(obj, "approval_audit_id", label),
    outcome_audit_id: reqNumber(obj, "outcome_audit_id", label),
  };
}

export function decodeResumeOutboundMailPreflightResponse(
  value: unknown,
): ResumeOutboundMailPreflightResponse {
  const label = "ResumeOutboundMailPreflightResponse";
  const obj = asRecord(value, label);
  return {
    delivery_id: reqString(obj, "delivery_id", label),
    transport: decodeOutboundMailTransport(obj.transport, `${label}.transport`),
    original_payload: decodeOutboundPayload(
      obj.original_payload,
      `${label}.original_payload`,
    ),
    unsent_payload: decodeOutboundPayload(
      obj.unsent_payload,
      `${label}.unsent_payload`,
    ),
    ok: reqBoolean(obj, "ok", label),
    payload_sha256: reqString(obj, "payload_sha256", label),
    dry_run_audit_id: reqNumber(obj, "dry_run_audit_id", label),
    errors: reqArray(obj.errors, `${label}.errors`, decodePreSendIssue),
    warnings: reqArray(obj.warnings, `${label}.warnings`, decodePreSendIssue),
  };
}

export function decodeGithubReviewSubmissionStatus(
  value: unknown,
  label: string,
): GithubReviewSubmissionStatus {
  if (
    value === "in_progress" ||
    value === "submitted" ||
    value === "indeterminate" ||
    value === "failed"
  ) {
    return value;
  }
  throw new Error(`Invalid GithubReviewSubmissionStatus at ${label}`);
}

function decodeGithubHeadFreshness(
  value: unknown,
  label: string,
): GithubHeadFreshnessDto {
  const obj = asRecord(value, label);
  return {
    payload_head_sha: reqString(obj, "payload_head_sha", label),
    db_head_sha: optString(obj, "db_head_sha", label),
    live_head_sha: optString(obj, "live_head_sha", label),
    is_fresh: reqBoolean(obj, "is_fresh", label),
    warning: optString(obj, "warning", label),
  };
}

export function decodeGithubReviewSubmission(
  value: unknown,
  label = "GithubReviewSubmissionDto",
): GithubReviewSubmissionDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    repo_slug: reqString(obj, "repo_slug", label),
    pr_number: reqNumber(obj, "pr_number", label),
    head_sha: reqString(obj, "head_sha", label),
    decision: decodeGithubReviewDecision(obj.decision, `${label}.decision`),
    payload_sha256: reqString(obj, "payload_sha256", label),
    approval_token_id: reqString(obj, "approval_token_id", label),
    status: decodeGithubReviewSubmissionStatus(obj.status, `${label}.status`),
    github_review_id: optString(obj, "github_review_id", label),
    github_html_url: optString(obj, "github_html_url", label),
    inline_comment_count: reqNumber(obj, "inline_comment_count", label),
    error_message: optString(obj, "error_message", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeGithubReviewSubmissionList(
  value: unknown,
): GithubReviewSubmissionDto[] {
  return reqArray(
    value,
    "GithubReviewSubmissionDto[]",
    decodeGithubReviewSubmission,
  );
}

export function decodeSubmitGithubPrReviewResponse(
  value: unknown,
): SubmitGithubPrReviewResponse {
  const label = "SubmitGithubPrReviewResponse";
  const obj = asRecord(value, label);
  return {
    submission: decodeGithubReviewSubmission(
      obj.submission,
      `${label}.submission`,
    ),
    head_freshness: decodeGithubHeadFreshness(
      obj.head_freshness,
      `${label}.head_freshness`,
    ),
    approval_audit_id: reqNumber(obj, "approval_audit_id", label),
    result_audit_id: reqNumber(obj, "result_audit_id", label),
  };
}
