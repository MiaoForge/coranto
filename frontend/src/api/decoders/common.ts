import type {
  ApiErrorBody,
  DaemonHealth,
  DaemonInfo,
  FileLineRef,
  GithubReviewDecision,
  MailTrailer,
  OutboundActionKind,
  PrChecksState,
  PreSendIssueDto,
  PreSendIssueSeverity,
  SessionInfo,
  UnavailableReason,
} from "../../generated";
import type { JsonRecord } from "./primitives";
import {
  asRecord,
  isRecord,
  makeEnumDecoder,
  optNumber,
  optString,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";

export function optPrChecksState(
  obj: JsonRecord,
  key: string,
  label: string,
): PrChecksState | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (v === "passing" || v === "failing" || v === "running" || v === "none") {
    return v;
  }
  throw new Error(`Invalid PrChecksState at ${label}.${key}`);
}

export const decodeProtocolKind = makeEnumDecoder("ProtocolKind", ["mailing_list", "github_pr"] as const);

export const decodeItemRole = makeEnumDecoder("ItemRole", ["to_review", "authored", "watching"] as const);

export const decodeTriageState = makeEnumDecoder("TriageState", ["inbox", "snoozed", "muted", "archived"] as const);

export const decodeSyncStatus = makeEnumDecoder("SyncStatus", ["cancelled", "idle", "running", "succeeded", "failed"] as const);

export const decodeSubscriptionKind = makeEnumDecoder("SubscriptionKind", ["lei_query", "b4_mbox", "github_pr_query", "github_pr_number"] as const);

export const decodeAuthorFeedbackKind = makeEnumDecoder("AuthorFeedbackKind", ["failing_check", "reviewer_comment", "reviewer_reply"] as const);

export function isApiErrorBody(value: unknown): value is ApiErrorBody {
  return (
    isRecord(value) &&
    typeof value.code === "string" &&
    typeof value.message === "string"
  );
}

export function decodeDaemonHealth(value: unknown): DaemonHealth {
  const obj = asRecord(value, "DaemonHealth");
  return {
    status: reqString(obj, "status", "DaemonHealth"),
    version: reqString(obj, "version", "DaemonHealth"),
  };
}

export function decodeDaemonInfo(value: unknown): DaemonInfo {
  const obj = asRecord(value, "DaemonInfo");
  return {
    name: reqString(obj, "name", "DaemonInfo"),
    version: reqString(obj, "version", "DaemonInfo"),
    api_version: reqString(obj, "api_version", "DaemonInfo"),
    bind_addr: reqString(obj, "bind_addr", "DaemonInfo"),
    static_assets_available: reqBoolean(obj, "static_assets_available", "DaemonInfo"),
    git_identity: optString(obj, "git_identity", "DaemonInfo"),
  };
}

export function decodeSessionInfo(value: unknown): SessionInfo {
  const obj = asRecord(value, "SessionInfo");
  return {
    csrf_token: reqString(obj, "csrf_token", "SessionInfo"),
    expires_at_unix_secs: reqNumber(obj, "expires_at_unix_secs", "SessionInfo"),
  };
}

export function decodeFileLineRef(value: unknown, label: string): FileLineRef {
  const obj = asRecord(value, label);
  return {
    path: reqString(obj, "path", label),
    start_line: reqNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
  };
}

function decodeUnavailableReason(
  value: unknown,
  label: string,
): UnavailableReason {
  if (
    value === "local_repo_unset" ||
    value === "local_repo_missing" ||
    value === "not_git_repository" ||
    value === "missing_git_objects" ||
    value === "binary_file" ||
    value === "file_too_large" ||
    value === "side_unavailable" ||
    value === "missing_range_metadata" ||
    value === "invalid_revision" ||
    value === "git_command_failed"
  ) {
    return value;
  }
  throw new Error(`Invalid UnavailableReason at ${label}`);
}

export function optUnavailableReason(
  obj: JsonRecord,
  key: string,
  label: string,
): UnavailableReason | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  return decodeUnavailableReason(v, `${label}.${key}`);
}

export const decodeGithubDiffSide = makeEnumDecoder("GithubDiffSide", ["LEFT", "RIGHT"] as const);

export function decodeGithubReviewDecision(
  value: unknown,
  label: string,
): GithubReviewDecision {
  if (value === "comment" || value === "approve" || value === "request_changes") {
    return value;
  }
  throw new Error(`Invalid GithubReviewDecision at ${label}`);
}

export function decodeOutboundActionKind(
  value: unknown,
  label: string,
): OutboundActionKind {
  if (
    value === "mailing_list_reply" ||
    value === "mailing_list_series" ||
    value === "github_pr_review"
  ) {
    return value;
  }
  throw new Error(`Invalid OutboundActionKind at ${label}`);
}

function decodePreSendIssueSeverity(
  value: unknown,
  label: string,
): PreSendIssueSeverity {
  if (value === "error" || value === "warning") {
    return value;
  }
  throw new Error(`Invalid PreSendIssueSeverity at ${label}`);
}

export function decodePreSendIssue(value: unknown, label: string): PreSendIssueDto {
  const obj = asRecord(value, label);
  return {
    code: reqString(obj, "code", label),
    field: reqString(obj, "field", label),
    severity: decodePreSendIssueSeverity(obj.severity, `${label}.severity`),
    message: reqString(obj, "message", label),
  };
}

export function decodeMailTrailer(value: unknown, label: string): MailTrailer {
  const obj = asRecord(value, label);
  return {
    key: reqString(obj, "key", label),
    value: reqString(obj, "value", label),
  };
}
