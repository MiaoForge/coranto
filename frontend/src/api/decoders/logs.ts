import type {
  DiagnosticLogBundleDto,
  FrontendLogEventResponse,
  LogEntryDto,
  LogListResponse,
} from "../../generated";
import {
  asRecord,
  makeEnumDecoder,
  optStringRecord,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";

const decodeLogLevel = makeEnumDecoder("LogLevel", ["trace", "debug", "info", "warn", "error"] as const);

const decodeLogFormat = makeEnumDecoder("LogFormat", ["text", "json"] as const);

function decodeLogEntry(value: unknown, label: string): LogEntryDto {
  const obj = asRecord(value, label);
  const fields = optStringRecord(obj, "fields", label);
  return {
    timestamp_unix_ms: reqNumber(obj, "timestamp_unix_ms", label),
    level: decodeLogLevel(obj.level, `${label}.level`),
    source: reqString(obj, "source", label),
    component: reqString(obj, "component", label),
    message: reqString(obj, "message", label),
    ...(fields !== undefined ? { fields } : {}),
  };
}

export function decodeLogListResponse(value: unknown): LogListResponse {
  const label = "LogListResponse";
  const obj = asRecord(value, label);
  return {
    entries: reqArray(obj.entries, `${label}.entries`, decodeLogEntry),
    log_dir: reqString(obj, "log_dir", label),
    log_level: decodeLogLevel(obj.log_level, `${label}.log_level`),
    log_format: decodeLogFormat(obj.log_format, `${label}.log_format`),
    total_retained: reqNumber(obj, "total_retained", label),
  };
}

export function decodeFrontendLogEventResponse(
  value: unknown,
): FrontendLogEventResponse {
  const label = "FrontendLogEventResponse";
  const obj = asRecord(value, label);
  return {
    accepted: reqBoolean(obj, "accepted", label),
  };
}

export function decodeDiagnosticLogBundle(
  value: unknown,
): DiagnosticLogBundleDto {
  const label = "DiagnosticLogBundleDto";
  const obj = asRecord(value, label);
  return {
    exported_at: reqNumber(obj, "exported_at", label),
    daemon_version: reqString(obj, "daemon_version", label),
    api_version: reqString(obj, "api_version", label),
    log_level: decodeLogLevel(obj.log_level, `${label}.log_level`),
    log_format: decodeLogFormat(obj.log_format, `${label}.log_format`),
    redacted: reqBoolean(obj, "redacted", label),
    entries: reqArray(obj.entries, `${label}.entries`, decodeLogEntry),
  };
}
