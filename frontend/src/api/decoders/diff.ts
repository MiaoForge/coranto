import type {
  DiffContextLineDto,
  DiffContextResponse,
  DiffFileDto,
  DiffHunkDto,
  DiffLineDto,
  ItemDiffResponse,
  RangeDiffEntryDto,
  RangeDiffEntryStatus,
  RangeDiffResponse,
  SetFileViewedResponse,
} from "../../generated";
import {
  asRecord,
  decodeStringItem,
  makeEnumDecoder,
  optNumber,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";
import {
  decodeProtocolKind,
  optUnavailableReason,
} from "./common";

const decodeDiffFileStatus = makeEnumDecoder("DiffFileStatus", ["added", "modified", "deleted", "renamed", "binary"] as const);

const decodeDiffLineKind = makeEnumDecoder("DiffLineKind", ["context", "deletion", "addition"] as const);

function decodeDiffLine(value: unknown, label: string): DiffLineDto {
  const obj = asRecord(value, label);
  return {
    kind: decodeDiffLineKind(obj.kind, `${label}.kind`),
    old_line: optNumber(obj, "old_line", label),
    new_line: optNumber(obj, "new_line", label),
    content: reqString(obj, "content", label),
    no_newline_at_eof: reqBoolean(obj, "no_newline_at_eof", label),
  };
}

function decodeDiffHunk(value: unknown, label: string): DiffHunkDto {
  const obj = asRecord(value, label);
  return {
    header: reqString(obj, "header", label),
    old_start: reqNumber(obj, "old_start", label),
    old_lines: reqNumber(obj, "old_lines", label),
    new_start: reqNumber(obj, "new_start", label),
    new_lines: reqNumber(obj, "new_lines", label),
    lines: reqArray(obj.lines, `${label}.lines`, decodeDiffLine),
  };
}

export function decodeDiffFile(value: unknown, label: string): DiffFileDto {
  const obj = asRecord(value, label);
  return {
    old_path: optString(obj, "old_path", label),
    new_path: optString(obj, "new_path", label),
    display_path: reqString(obj, "display_path", label),
    status: decodeDiffFileStatus(obj.status, `${label}.status`),
    additions: reqNumber(obj, "additions", label),
    deletions: reqNumber(obj, "deletions", label),
    viewed: reqBoolean(obj, "viewed", label),
    old_oid: optString(obj, "old_oid", label),
    new_oid: optString(obj, "new_oid", label),
    patch_index: optNumber(obj, "patch_index", label),
    message_id: optString(obj, "message_id", label),
    hunks: reqArray(obj.hunks, `${label}.hunks`, decodeDiffHunk),
  };
}

export function decodeItemDiffResponse(value: unknown): ItemDiffResponse {
  const obj = asRecord(value, "ItemDiffResponse");
  return {
    item_id: reqString(obj, "item_id", "ItemDiffResponse"),
    protocol: decodeProtocolKind(obj.protocol, "ItemDiffResponse.protocol"),
    revision: reqString(obj, "revision", "ItemDiffResponse"),
    available_revisions: reqArray(
      obj.available_revisions,
      "ItemDiffResponse.available_revisions",
      decodeStringItem,
    ),
    files: reqArray(obj.files, "ItemDiffResponse.files", decodeDiffFile),
    total_additions: reqNumber(obj, "total_additions", "ItemDiffResponse"),
    total_deletions: reqNumber(obj, "total_deletions", "ItemDiffResponse"),
    viewed_count: reqNumber(obj, "viewed_count", "ItemDiffResponse"),
  };
}

const decodeDiffContextSide = makeEnumDecoder("DiffContextSide", ["old", "new"] as const);

function decodeDiffContextLine(
  value: unknown,
  label: string,
): DiffContextLineDto {
  const obj = asRecord(value, label);
  return {
    line_number: reqNumber(obj, "line_number", label),
    content: reqString(obj, "content", label),
  };
}

export function decodeDiffContextResponse(value: unknown): DiffContextResponse {
  const obj = asRecord(value, "DiffContextResponse");
  return {
    available: reqBoolean(obj, "available", "DiffContextResponse"),
    item_id: reqString(obj, "item_id", "DiffContextResponse"),
    revision: reqString(obj, "revision", "DiffContextResponse"),
    file_path: reqString(obj, "file_path", "DiffContextResponse"),
    side: decodeDiffContextSide(obj.side, "DiffContextResponse.side"),
    start_line: reqNumber(obj, "start_line", "DiffContextResponse"),
    end_line: reqNumber(obj, "end_line", "DiffContextResponse"),
    has_more: reqBoolean(obj, "has_more", "DiffContextResponse"),
    lines: reqArray(
      obj.lines,
      "DiffContextResponse.lines",
      decodeDiffContextLine,
    ),
    unavailable_reason: optUnavailableReason(
      obj,
      "unavailable_reason",
      "DiffContextResponse",
    ),
    unavailable_message: optString(
      obj,
      "unavailable_message",
      "DiffContextResponse",
    ),
  };
}

function decodeRangeDiffEntryStatus(
  value: unknown,
  label: string,
): RangeDiffEntryStatus {
  if (
    value === "equal" ||
    value === "modified" ||
    value === "removed" ||
    value === "added"
  ) {
    return value;
  }
  throw new Error(`Invalid RangeDiffEntryStatus at ${label}`);
}

function decodeRangeDiffEntry(
  value: unknown,
  label: string,
): RangeDiffEntryDto {
  const obj = asRecord(value, label);
  return {
    old_index: optNumber(obj, "old_index", label),
    old_sha: optString(obj, "old_sha", label),
    new_index: optNumber(obj, "new_index", label),
    new_sha: optString(obj, "new_sha", label),
    status: decodeRangeDiffEntryStatus(obj.status, `${label}.status`),
    title: reqString(obj, "title", label),
    raw_diff: reqString(obj, "raw_diff", label),
  };
}

export function decodeRangeDiffResponse(value: unknown): RangeDiffResponse {
  const obj = asRecord(value, "RangeDiffResponse");
  return {
    available: reqBoolean(obj, "available", "RangeDiffResponse"),
    item_id: reqString(obj, "item_id", "RangeDiffResponse"),
    from_revision: reqString(obj, "from_revision", "RangeDiffResponse"),
    to_revision: reqString(obj, "to_revision", "RangeDiffResponse"),
    from_range: optString(obj, "from_range", "RangeDiffResponse"),
    to_range: optString(obj, "to_range", "RangeDiffResponse"),
    entries: reqArray(
      obj.entries,
      "RangeDiffResponse.entries",
      decodeRangeDiffEntry,
    ),
    raw_output: reqString(obj, "raw_output", "RangeDiffResponse"),
    unavailable_reason: optUnavailableReason(
      obj,
      "unavailable_reason",
      "RangeDiffResponse",
    ),
    unavailable_message: optString(
      obj,
      "unavailable_message",
      "RangeDiffResponse",
    ),
  };
}

export function decodeSetFileViewedResponse(
  value: unknown,
): SetFileViewedResponse {
  const obj = asRecord(value, "SetFileViewedResponse");
  return {
    item_id: reqString(obj, "item_id", "SetFileViewedResponse"),
    revision: reqString(obj, "revision", "SetFileViewedResponse"),
    file_path: reqString(obj, "file_path", "SetFileViewedResponse"),
    viewed: reqBoolean(obj, "viewed", "SetFileViewedResponse"),
    updated_at: reqNumber(obj, "updated_at", "SetFileViewedResponse"),
  };
}
