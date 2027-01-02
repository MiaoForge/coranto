import type {
  AuthorIterationResultDto,
  AuthorVerificationOutcomeDto,
  AuthorVersionBumpDto,
  B4TrailersUpdateResponse,
  CollectedTrailerDto,
} from "../../generated";
import {
  asRecord,
  optNumber,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";
import {
  decodeProtocolKind,
} from "./common";

function decodeTrailerProvenance(
  value: unknown,
  label: string,
): CollectedTrailerDto["provenance"] {
  if (
    value === "community_collected_via_b4" ||
    value === "local_daemon_verified" ||
    value === "human_manual"
  ) {
    return value;
  }
  throw new Error(`Invalid TrailerProvenance at ${label}`);
}

function decodeCollectedTrailer(
  value: unknown,
  label: string,
): CollectedTrailerDto {
  const obj = asRecord(value, label);
  return {
    key: reqString(obj, "key", label),
    value: reqString(obj, "value", label),
    provenance: decodeTrailerProvenance(obj.provenance, `${label}.provenance`),
    commit_sha: optString(obj, "commit_sha", label),
    source_detail: optString(obj, "source_detail", label),
  };
}

function decodeAuthorVerificationOutcome(
  value: unknown,
  label: string,
): AuthorVerificationOutcomeDto {
  const obj = asRecord(value, label);
  return {
    passed: reqBoolean(obj, "passed", label),
    exit_code: optNumber(obj, "exit_code", label),
    command_label: reqString(obj, "command_label", label),
    digest_sha256: reqString(obj, "digest_sha256", label),
    summary: reqString(obj, "summary", label),
    provenance: decodeTrailerProvenance(obj.provenance, `${label}.provenance`),
  };
}

function decodeAuthorVersionBump(
  value: unknown,
  label: string,
): AuthorVersionBumpDto {
  const obj = asRecord(value, label);
  return {
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    previous_revision: reqString(obj, "previous_revision", label),
    next_revision: reqString(obj, "next_revision", label),
    previous_commit_index: optNumber(obj, "previous_commit_index", label),
    next_commit_index: optNumber(obj, "next_commit_index", label),
    new_head_sha: optString(obj, "new_head_sha", label),
  };
}

export function decodeAuthorIterationResult(
  value: unknown,
): AuthorIterationResultDto {
  const label = "AuthorIterationResultDto";
  const obj = asRecord(value, label);
  const verification =
    obj.verification === undefined || obj.verification === null
      ? undefined
      : decodeAuthorVerificationOutcome(
          obj.verification,
          `${label}.verification`,
        );
  return {
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    version_bump: decodeAuthorVersionBump(
      obj.version_bump,
      `${label}.version_bump`,
    ),
    changelog_text: reqString(obj, "changelog_text", label),
    draft_id: reqString(obj, "draft_id", label),
    human_edit_audit_id: reqNumber(obj, "human_edit_audit_id", label),
    ai_suggestion_audit_id: reqNumber(obj, "ai_suggestion_audit_id", label),
    worktree_path: reqString(obj, "worktree_path", label),
    modified_files: reqArray(obj.modified_files, `${label}.modified_files`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    verification,
    agent_summary: reqString(obj, "agent_summary", label),
    addressed_feedback_count: reqNumber(obj, "addressed_feedback_count", label),
    rejected_actions: reqArray(obj.rejected_actions, `${label}.rejected_actions`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    trailers: reqArray(obj.trailers, `${label}.trailers`, decodeCollectedTrailer),
    never_pushed_or_sent: reqBoolean(obj, "never_pushed_or_sent", label),
  };
}

export function decodeB4TrailersUpdateResponse(
  value: unknown,
): B4TrailersUpdateResponse {
  const label = "B4TrailersUpdateResponse";
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    worktree_path: reqString(obj, "worktree_path", label),
    trailers: reqArray(obj.trailers, `${label}.trailers`, decodeCollectedTrailer),
    community_count: reqNumber(obj, "community_count", label),
    local_verified_count: reqNumber(obj, "local_verified_count", label),
    human_manual_count: reqNumber(obj, "human_manual_count", label),
    raw_output_summary: reqString(obj, "raw_output_summary", label),
    audit_id: reqNumber(obj, "audit_id", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}
