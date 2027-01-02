import type {
  DeleteReplyDraftResponse,
  DraftDryRunResponse,
  DraftInlineCommentDto,
  GetReplyDraftResponse,
  ReplyDraftDto,
  SaveReplyDraftResponse,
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
import {
  decodeOutboundPayload,
} from "./outbound";

function decodeDraftInlineComment(
  value: unknown,
  label: string,
): DraftInlineCommentDto {
  const obj = asRecord(value, label);
  return {
    id: optString(obj, "id", label),
    file_path: reqString(obj, "file_path", label),
    diff_side: decodeGithubDiffSide(obj.diff_side, `${label}.diff_side`),
    start_line: reqNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
    body: reqString(obj, "body", label),
    origin: optString(obj, "origin", label),
    source_label: optString(obj, "source_label", label),
    source_suggestion_id: optString(obj, "source_suggestion_id", label),
    thread_id: optString(obj, "thread_id", label),
    patch_index: optNumber(obj, "patch_index", label),
    message_id: optString(obj, "message_id", label),
    user_edited:
      obj.user_edited === undefined || obj.user_edited === null
        ? undefined
        : reqBoolean(obj, "user_edited", label),
    code_context: optString(obj, "code_context", label),
  };
}

export function decodeReplyDraftDto(
  value: unknown,
  label = "ReplyDraftDto",
): ReplyDraftDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    target_revision: optString(obj, "target_revision", label),
    target_message_id: optString(obj, "target_message_id", label),
    reply_to_addr: optString(obj, "reply_to_addr", label),
    subject: optString(obj, "subject", label),
    to: reqStringArray(obj.to, `${label}.to`),
    cc: reqStringArray(obj.cc, `${label}.cc`),
    review_decision:
      obj.review_decision === undefined || obj.review_decision === null
        ? undefined
        : decodeGithubReviewDecision(
            obj.review_decision,
            `${label}.review_decision`,
          ),
    body_text: reqString(obj, "body_text", label),
    quote_block: optString(obj, "quote_block", label),
    manual_body: optString(obj, "manual_body", label),
    closing_note: optString(obj, "closing_note", label),
    inline_comments: reqArray(
      obj.inline_comments,
      `${label}.inline_comments`,
      decodeDraftInlineComment,
    ),
    dismissed_inline_ids:
      obj.dismissed_inline_ids === undefined || obj.dismissed_inline_ids === null
        ? []
        : reqStringArray(obj.dismissed_inline_ids, `${label}.dismissed_inline_ids`),
    trim_context: reqBoolean(obj, "trim_context", label),
    trailers: reqArray(obj.trailers, `${label}.trailers`, decodeMailTrailer),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeGetReplyDraftResponse(
  value: unknown,
): GetReplyDraftResponse {
  const obj = asRecord(value, "GetReplyDraftResponse");
  return {
    submitted_review_id: optString(obj,"submitted_review_id","GetReplyDraftResponse"),
    draft:
      obj.draft === undefined || obj.draft === null
        ? undefined
        : decodeReplyDraftDto(obj.draft, "GetReplyDraftResponse.draft"),
  };
}

export function decodeSaveReplyDraftResponse(
  value: unknown,
): SaveReplyDraftResponse {
  const obj = asRecord(value, "SaveReplyDraftResponse");
  return {
    draft: decodeReplyDraftDto(obj.draft, "SaveReplyDraftResponse.draft"),
    audit_id: reqNumber(obj, "audit_id", "SaveReplyDraftResponse"),
  };
}

export function decodeDeleteReplyDraftResponse(
  value: unknown,
): DeleteReplyDraftResponse {
  const obj = asRecord(value, "DeleteReplyDraftResponse");
  return {
    deleted: reqBoolean(obj, "deleted", "DeleteReplyDraftResponse"),
    audit_id: optNumber(obj, "audit_id", "DeleteReplyDraftResponse"),
  };
}

export function decodeDraftDryRunResponse(value: unknown): DraftDryRunResponse {
  const obj = asRecord(value, "DraftDryRunResponse");
  return {
    ok: reqBoolean(obj, "ok", "DraftDryRunResponse"),
    protocol: decodeProtocolKind(obj.protocol, "DraftDryRunResponse.protocol"),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      "DraftDryRunResponse.action_kind",
    ),
    payload_sha256: reqString(obj, "payload_sha256", "DraftDryRunResponse"),
    dry_run_audit_id: reqNumber(obj, "dry_run_audit_id", "DraftDryRunResponse"),
    preview_text: reqString(obj, "preview_text", "DraftDryRunResponse"),
    payload: decodeOutboundPayload(obj.payload, "DraftDryRunResponse.payload"),
    errors: reqArray(obj.errors, "DraftDryRunResponse.errors", decodePreSendIssue),
    warnings: reqArray(
      obj.warnings,
      "DraftDryRunResponse.warnings",
      decodePreSendIssue,
    ),
    read_only_notice: reqString(obj, "read_only_notice", "DraftDryRunResponse"),
  };
}
