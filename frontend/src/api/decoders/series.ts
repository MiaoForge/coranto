import type {
  CheckpatchDiagnosticDto,
  CheckpatchSeverity,
  CoverLetterDraftDto,
  SaveCoverLetterResponse,
  SeriesChangelogEntryDto,
  SeriesCheckpatchResponse,
  SeriesCommitDto,
  SeriesMaintainersResponse,
  SeriesPreflightResponse,
  SeriesPrepResponse,
  SeriesRecipientDto,
  SeriesReorderResponse,
  SeriesToolAvailabilityDto,
  SeriesToolStatusDto,
} from "../../generated";
import {
  asRecord,
  optNumber,
  optString,
  reqBoolean,
  reqNumber,
  reqString,
  reqStringArray,
} from "./primitives";
import {
  decodeMailTrailer,
  decodePreSendIssue,
} from "./common";
import {
  decodeOutboundPayload,
} from "./outbound";

function decodeSeriesToolStatus(
  value: unknown,
  label: string,
): SeriesToolStatusDto {
  const obj = asRecord(value, label);
  return {
    available: reqBoolean(obj, "available", label),
    source: optString(obj, "source", label),
    reason: optString(obj, "reason", label),
  };
}

function decodeSeriesToolAvailability(
  value: unknown,
  label: string,
): SeriesToolAvailabilityDto {
  const obj = asRecord(value, label);
  return {
    b4: decodeSeriesToolStatus(obj.b4, `${label}.b4`),
    get_maintainer: decodeSeriesToolStatus(
      obj.get_maintainer,
      `${label}.get_maintainer`,
    ),
    checkpatch: decodeSeriesToolStatus(obj.checkpatch, `${label}.checkpatch`),
  };
}

function decodeSeriesCommit(value: unknown, label: string): SeriesCommitDto {
  const obj = asRecord(value, label);
  const rawTrailers = obj.trailers;
  if (!Array.isArray(rawTrailers)) {
    throw new Error(`Expected array at ${label}.trailers`);
  }
  return {
    oid: reqString(obj, "oid", label),
    index: reqNumber(obj, "index", label),
    total: reqNumber(obj, "total", label),
    subject: reqString(obj, "subject", label),
    author: reqString(obj, "author", label),
    trailers: rawTrailers.map((t, idx) =>
      decodeMailTrailer(t, `${label}.trailers[${idx}]`),
    ),
  };
}

function decodeSeriesChangelogEntry(
  value: unknown,
  label: string,
): SeriesChangelogEntryDto {
  const obj = asRecord(value, label);
  return {
    version: reqString(obj, "version", label),
    notes: reqString(obj, "notes", label),
  };
}

function decodeCoverLetterDraft(
  value: unknown,
  label: string,
): CoverLetterDraftDto {
  const obj = asRecord(value, label);
  const rawChangelog = obj.changelog;
  if (!Array.isArray(rawChangelog)) {
    throw new Error(`Expected array at ${label}.changelog`);
  }
  const rawTrailers = obj.trailers;
  if (!Array.isArray(rawTrailers)) {
    throw new Error(`Expected array at ${label}.trailers`);
  }
  return {
    subject: reqString(obj, "subject", label),
    version: reqNumber(obj, "version", label),
    body_72col: reqString(obj, "body_72col", label),
    changelog: rawChangelog.map((c, idx) =>
      decodeSeriesChangelogEntry(c, `${label}.changelog[${idx}]`),
    ),
    to: reqStringArray(obj.to, `${label}.to`),
    cc: reqStringArray(obj.cc, `${label}.cc`),
    trailers: rawTrailers.map((t, idx) =>
      decodeMailTrailer(t, `${label}.trailers[${idx}]`),
    ),
    base_ref: optString(obj, "base_ref", label),
    updated_at: optNumber(obj, "updated_at", label),
  };
}

export function decodeSeriesPrepResponse(value: unknown): SeriesPrepResponse {
  const obj = asRecord(value, "SeriesPrepResponse");
  const rawCommits = obj.commits;
  if (!Array.isArray(rawCommits)) {
    throw new Error("Expected array at SeriesPrepResponse.commits");
  }
  return {
    item_id: reqString(obj, "item_id", "SeriesPrepResponse"),
    worktree_available: reqBoolean(
      obj,
      "worktree_available",
      "SeriesPrepResponse",
    ),
    worktree_path: optString(obj, "worktree_path", "SeriesPrepResponse"),
    worktree_reason: optString(obj, "worktree_reason", "SeriesPrepResponse"),
    base_commit: optString(obj, "base_commit", "SeriesPrepResponse"),
    commits: rawCommits.map((c, idx) =>
      decodeSeriesCommit(c, `SeriesPrepResponse.commits[${idx}]`),
    ),
    cover_letter: decodeCoverLetterDraft(
      obj.cover_letter,
      "SeriesPrepResponse.cover_letter",
    ),
    tools: decodeSeriesToolAvailability(obj.tools, "SeriesPrepResponse.tools"),
  };
}

export function decodeSaveCoverLetterResponse(
  value: unknown,
): SaveCoverLetterResponse {
  const obj = asRecord(value, "SaveCoverLetterResponse");
  const rawWarnings = obj.line_warnings;
  if (!Array.isArray(rawWarnings)) {
    throw new Error("Expected array at SaveCoverLetterResponse.line_warnings");
  }
  return {
    draft_id: reqString(obj, "draft_id", "SaveCoverLetterResponse"),
    audit_id: reqNumber(obj, "audit_id", "SaveCoverLetterResponse"),
    cover_letter: decodeCoverLetterDraft(
      obj.cover_letter,
      "SaveCoverLetterResponse.cover_letter",
    ),
    line_warnings: rawWarnings.map((w, idx) =>
      decodePreSendIssue(w, `SaveCoverLetterResponse.line_warnings[${idx}]`),
    ),
  };
}

export function decodeSeriesReorderResponse(
  value: unknown,
): SeriesReorderResponse {
  const obj = asRecord(value, "SeriesReorderResponse");
  const rawCommits = obj.commits;
  if (!Array.isArray(rawCommits)) {
    throw new Error("Expected array at SeriesReorderResponse.commits");
  }
  return {
    commits: rawCommits.map((c, idx) =>
      decodeSeriesCommit(c, `SeriesReorderResponse.commits[${idx}]`),
    ),
    method: reqString(obj, "method", "SeriesReorderResponse"),
    b4_prep_detected: reqBoolean(
      obj,
      "b4_prep_detected",
      "SeriesReorderResponse",
    ),
    audit_id: reqNumber(obj, "audit_id", "SeriesReorderResponse"),
  };
}

function decodeSeriesRecipient(
  value: unknown,
  label: string,
): SeriesRecipientDto {
  const obj = asRecord(value, label);
  return {
    name: optString(obj, "name", label),
    email: reqString(obj, "email", label),
    formatted: reqString(obj, "formatted", label),
    roles: reqStringArray(obj.roles, `${label}.roles`),
  };
}

export function decodeSeriesMaintainersResponse(
  value: unknown,
): SeriesMaintainersResponse {
  const obj = asRecord(value, "SeriesMaintainersResponse");
  const rawTo = obj.to;
  const rawCc = obj.cc;
  if (!Array.isArray(rawTo) || !Array.isArray(rawCc)) {
    throw new Error("Expected arrays at SeriesMaintainersResponse.to/cc");
  }
  return {
    available: reqBoolean(obj, "available", "SeriesMaintainersResponse"),
    reason: optString(obj, "reason", "SeriesMaintainersResponse"),
    to: rawTo.map((r, idx) =>
      decodeSeriesRecipient(r, `SeriesMaintainersResponse.to[${idx}]`),
    ),
    cc: rawCc.map((r, idx) =>
      decodeSeriesRecipient(r, `SeriesMaintainersResponse.cc[${idx}]`),
    ),
    raw_count: reqNumber(obj, "raw_count", "SeriesMaintainersResponse"),
  };
}

function decodeCheckpatchSeverity(
  value: unknown,
  label: string,
): CheckpatchSeverity {
  if (value === "error" || value === "warning" || value === "check") {
    return value;
  }
  throw new Error(`Expected CheckpatchSeverity at ${label}`);
}

function decodeCheckpatchDiagnostic(
  value: unknown,
  label: string,
): CheckpatchDiagnosticDto {
  const obj = asRecord(value, label);
  return {
    patch_index: reqNumber(obj, "patch_index", label),
    file: optString(obj, "file", label),
    line: optNumber(obj, "line", label),
    severity: decodeCheckpatchSeverity(obj.severity, `${label}.severity`),
    rule: optString(obj, "rule", label),
    message: reqString(obj, "message", label),
  };
}

export function decodeSeriesCheckpatchResponse(
  value: unknown,
): SeriesCheckpatchResponse {
  const obj = asRecord(value, "SeriesCheckpatchResponse");
  const rawDiags = obj.diagnostics;
  if (!Array.isArray(rawDiags)) {
    throw new Error("Expected array at SeriesCheckpatchResponse.diagnostics");
  }
  return {
    available: reqBoolean(obj, "available", "SeriesCheckpatchResponse"),
    reason: optString(obj, "reason", "SeriesCheckpatchResponse"),
    patches_checked: reqNumber(
      obj,
      "patches_checked",
      "SeriesCheckpatchResponse",
    ),
    error_count: reqNumber(obj, "error_count", "SeriesCheckpatchResponse"),
    warning_count: reqNumber(obj, "warning_count", "SeriesCheckpatchResponse"),
    check_count: reqNumber(obj, "check_count", "SeriesCheckpatchResponse"),
    diagnostics: rawDiags.map((d, idx) =>
      decodeCheckpatchDiagnostic(
        d,
        `SeriesCheckpatchResponse.diagnostics[${idx}]`,
      ),
    ),
  };
}

export function decodeSeriesPreflightResponse(
  value: unknown,
): SeriesPreflightResponse {
  const obj = asRecord(value, "SeriesPreflightResponse");
  const rawErrors = obj.errors;
  const rawWarnings = obj.warnings;
  if (!Array.isArray(rawErrors) || !Array.isArray(rawWarnings)) {
    throw new Error("Expected arrays at SeriesPreflightResponse.errors/warnings");
  }
  return {
    ok: reqBoolean(obj, "ok", "SeriesPreflightResponse"),
    payload_sha256: reqString(obj, "payload_sha256", "SeriesPreflightResponse"),
    dry_run_audit_id: reqNumber(
      obj,
      "dry_run_audit_id",
      "SeriesPreflightResponse",
    ),
    errors: rawErrors.map((e, idx) =>
      decodePreSendIssue(e, `SeriesPreflightResponse.errors[${idx}]`),
    ),
    warnings: rawWarnings.map((w, idx) =>
      decodePreSendIssue(w, `SeriesPreflightResponse.warnings[${idx}]`),
    ),
    payload: decodeOutboundPayload(
      obj.payload,
      "SeriesPreflightResponse.payload",
    ),
    maintainers:
      obj.maintainers === undefined || obj.maintainers === null
        ? undefined
        : decodeSeriesMaintainersResponse(obj.maintainers),
    checkpatch:
      obj.checkpatch === undefined || obj.checkpatch === null
        ? undefined
        : decodeSeriesCheckpatchResponse(obj.checkpatch),
  };
}
