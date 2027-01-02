import type {
  CancelEnsembleRunResponse,
  EnsembleClusterDecisionKind,
  EnsembleClusterDecisionResponse,
  EnsembleClusterDto,
  EnsembleClusterKind,
  EnsembleDiffTruncationDto,
  EnsembleFindingCategory,
  EnsembleFindingDto,
  EnsembleFindingSeverity,
  EnsembleProviderAttributionDto,
  EnsembleProviderOutcomeDto,
  EnsembleProviderStatus,
  EnsembleRunListResponse,
  EnsembleRunRecordDto,
  EnsembleRunResultDto,
  EnsembleRunStatus,
  EnsembleStanceGroupDto,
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

export function decodeEnsembleRunStatus(
  value: unknown,
  label: string,
): EnsembleRunStatus {
  if (
    value === "running" ||
    value === "completed" ||
    value === "partial" ||
    value === "failed" ||
    value === "cancelled"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleRunStatus at ${label}`);
}

function decodeEnsembleProviderStatus(
  value: unknown,
  label: string,
): EnsembleProviderStatus {
  if (
    value === "completed" ||
    value === "timed_out" ||
    value === "failed" ||
    value === "cancelled"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleProviderStatus at ${label}`);
}

function decodeEnsembleFindingCategory(
  value: unknown,
  label: string,
): EnsembleFindingCategory {
  if (
    value === "security" ||
    value === "correctness" ||
    value === "concurrency" ||
    value === "performance" ||
    value === "error_handling" ||
    value === "api_contract" ||
    value === "maintainability" ||
    value === "style"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleFindingCategory at ${label}`);
}

function decodeEnsembleFindingSeverity(
  value: unknown,
  label: string,
): EnsembleFindingSeverity {
  if (
    value === "critical" ||
    value === "high" ||
    value === "medium" ||
    value === "low" ||
    value === "info"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleFindingSeverity at ${label}`);
}

const decodeEnsembleStance = makeEnumDecoder("EnsembleStance", [
  "defect",
  "intentional",
  "safe",
  "needs_human_verification",
  "style_suggestion",
] as const);

function decodeEnsembleClusterKind(
  value: unknown,
  label: string,
): EnsembleClusterKind {
  if (
    value === "consensus" ||
    value === "disagreement" ||
    value === "single_provider"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleClusterKind at ${label}`);
}

function decodeEnsembleFinding(
  value: unknown,
  label: string,
): EnsembleFindingDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    provider: reqString(obj, "provider", label),
    file_path: reqString(obj, "file_path", label),
    hunk_index: reqNumber(obj, "hunk_index", label),
    start_line: reqNumber(obj, "start_line", label),
    end_line: reqNumber(obj, "end_line", label),
    category: decodeEnsembleFindingCategory(obj.category, `${label}.category`),
    severity: decodeEnsembleFindingSeverity(obj.severity, `${label}.severity`),
    stance: decodeEnsembleStance(obj.stance, `${label}.stance`),
    title: reqString(obj, "title", label),
    rationale: reqString(obj, "rationale", label),
    evidence_snippet: optString(obj, "evidence_snippet", label),
    evidence_symbol: optString(obj, "evidence_symbol", label),
    suggested_patch: optString(obj, "suggested_patch", label),
    raw_category: optString(obj, "raw_category", label),
    raw_severity: optString(obj, "raw_severity", label),
  };
}

function decodeEnsembleProviderAttribution(
  value: unknown,
  label: string,
): EnsembleProviderAttributionDto {
  const obj = asRecord(value, label);
  return {
    provider: reqString(obj, "provider", label),
    finding_id: reqString(obj, "finding_id", label),
    category: decodeEnsembleFindingCategory(obj.category, `${label}.category`),
    severity: decodeEnsembleFindingSeverity(obj.severity, `${label}.severity`),
    stance: decodeEnsembleStance(obj.stance, `${label}.stance`),
    rationale: reqString(obj, "rationale", label),
    evidence_snippet: optString(obj, "evidence_snippet", label),
    evidence_symbol: optString(obj, "evidence_symbol", label),
    has_evidence: reqBoolean(obj, "has_evidence", label),
  };
}

function decodeEnsembleStanceGroup(
  value: unknown,
  label: string,
): EnsembleStanceGroupDto {
  const obj = asRecord(value, label);
  return {
    stance: decodeEnsembleStance(obj.stance, `${label}.stance`),
    providers: reqArray(obj.providers, `${label}.providers`, decodeStringItem),
    attributions: reqArray(
      obj.attributions,
      `${label}.attributions`,
      decodeEnsembleProviderAttribution,
    ),
  };
}

function decodeEnsembleCluster(
  value: unknown,
  label: string,
): EnsembleClusterDto {
  const obj = asRecord(value, label);
  const dominantRaw = obj.dominant_stance;
  return {
    cluster_id: reqString(obj, "cluster_id", label),
    file_path: reqString(obj, "file_path", label),
    hunk_index: reqNumber(obj, "hunk_index", label),
    start_line: reqNumber(obj, "start_line", label),
    end_line: reqNumber(obj, "end_line", label),
    kind: decodeEnsembleClusterKind(obj.kind, `${label}.kind`),
    category: decodeEnsembleFindingCategory(obj.category, `${label}.category`),
    severity: decodeEnsembleFindingSeverity(obj.severity, `${label}.severity`),
    dominant_stance:
      dominantRaw === undefined || dominantRaw === null
        ? undefined
        : decodeEnsembleStance(dominantRaw, `${label}.dominant_stance`),
    agreeing_providers: reqArray(
      obj.agreeing_providers,
      `${label}.agreeing_providers`,
      decodeStringItem,
    ),
    opposing_stances: reqArray(
      obj.opposing_stances,
      `${label}.opposing_stances`,
      decodeEnsembleStanceGroup,
    ),
    attributions: reqArray(
      obj.attributions,
      `${label}.attributions`,
      decodeEnsembleProviderAttribution,
    ),
    findings: reqArray(obj.findings, `${label}.findings`, decodeEnsembleFinding),
    priority_rank: reqNumber(obj, "priority_rank", label),
    confidence_bps: reqNumber(obj, "confidence_bps", label),
    is_low_signal_noise: reqBoolean(obj, "is_low_signal_noise", label),
    adjudication_summary: reqString(obj, "adjudication_summary", label),
    adjudicator: reqString(obj, "adjudicator", label),
  };
}

function decodeEnsembleProviderOutcome(
  value: unknown,
  label: string,
): EnsembleProviderOutcomeDto {
  const obj = asRecord(value, label);
  return {
    provider: reqString(obj, "provider", label),
    status: decodeEnsembleProviderStatus(obj.status, `${label}.status`),
    duration_ms: reqNumber(obj, "duration_ms", label),
    finding_count: reqNumber(obj, "finding_count", label),
    error: optString(obj, "error", label),
  };
}

function decodeEnsembleDiffTruncation(
  value: unknown,
  label: string,
): EnsembleDiffTruncationDto {
  const obj = asRecord(value, label);
  return {
    truncated: reqBoolean(obj, "truncated", label),
    included_bytes: reqNumber(obj, "included_bytes", label),
    total_bytes: reqNumber(obj, "total_bytes", label),
    omitted_file_count: reqNumber(obj, "omitted_file_count", label),
    omitted_files:
      obj.omitted_files === undefined || obj.omitted_files === null
        ? []
        : reqArray(obj.omitted_files, `${label}.omitted_files`, decodeStringItem),
  };
}

function decodeEnsembleRunResult(
  value: unknown,
  label: string,
): EnsembleRunResultDto {
  const obj = asRecord(value, label);
  const diffTruncationRaw = obj.diff_truncation;
  return {
    run_id: reqString(obj, "run_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    partial_degradation: reqBoolean(obj, "partial_degradation", label),
    provider_outcomes: reqArray(
      obj.provider_outcomes,
      `${label}.provider_outcomes`,
      decodeEnsembleProviderOutcome,
    ),
    clusters: reqArray(obj.clusters, `${label}.clusters`, decodeEnsembleCluster),
    consensus_count: reqNumber(obj, "consensus_count", label),
    disagreement_count: reqNumber(obj, "disagreement_count", label),
    single_provider_count: reqNumber(obj, "single_provider_count", label),
    low_signal_noise_count: reqNumber(obj, "low_signal_noise_count", label),
    raw_finding_count: reqNumber(obj, "raw_finding_count", label),
    diff_truncation:
      diffTruncationRaw === undefined || diffTruncationRaw === null
        ? undefined
        : decodeEnsembleDiffTruncation(
            diffTruncationRaw,
            `${label}.diff_truncation`,
          ),
  };
}

export function decodeEnsembleRunRecord(
  value: unknown,
  label = "EnsembleRunRecordDto",
): EnsembleRunRecordDto {
  const obj = asRecord(value, label);
  const resultRaw = obj.result;
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    status: decodeEnsembleRunStatus(obj.status, `${label}.status`),
    providers: reqArray(obj.providers, `${label}.providers`, decodeStringItem),
    result:
      resultRaw === undefined || resultRaw === null
        ? undefined
        : decodeEnsembleRunResult(resultRaw, `${label}.result`),
    error_message: optString(obj, "error_message", label),
    created_at: reqNumber(obj, "created_at", label),
    completed_at: optNumber(obj, "completed_at", label),
  };
}

export function decodeEnsembleRunListResponse(
  value: unknown,
): EnsembleRunListResponse {
  const obj = asRecord(value, "EnsembleRunListResponse");
  return {
    item_id: reqString(obj, "item_id", "EnsembleRunListResponse"),
    revision: optString(obj, "revision", "EnsembleRunListResponse"),
    runs: reqArray(obj.runs, "EnsembleRunListResponse.runs", decodeEnsembleRunRecord),
  };
}

export function decodeCancelEnsembleRunResponse(
  value: unknown,
): CancelEnsembleRunResponse {
  const obj = asRecord(value, "CancelEnsembleRunResponse");
  return {
    run_id: reqString(obj, "run_id", "CancelEnsembleRunResponse"),
    item_id: reqString(obj, "item_id", "CancelEnsembleRunResponse"),
    status: decodeEnsembleRunStatus(obj.status, "CancelEnsembleRunResponse.status"),
    cancelled: reqBoolean(obj, "cancelled", "CancelEnsembleRunResponse"),
  };
}

function decodeEnsembleClusterDecisionKind(
  value: unknown,
  label: string,
): EnsembleClusterDecisionKind {
  if (value === "adopt" || value === "return") {
    return value;
  }
  throw new Error(`Invalid EnsembleClusterDecisionKind at ${label}`);
}

export function decodeEnsembleClusterDecisionResponse(
  value: unknown,
): EnsembleClusterDecisionResponse {
  const obj = asRecord(value, "EnsembleClusterDecisionResponse");
  const stanceRaw = obj.stance;
  return {
    audit_id: reqNumber(obj, "audit_id", "EnsembleClusterDecisionResponse"),
    run_id: reqString(obj, "run_id", "EnsembleClusterDecisionResponse"),
    cluster_id: reqString(obj, "cluster_id", "EnsembleClusterDecisionResponse"),
    decision: decodeEnsembleClusterDecisionKind(
      obj.decision,
      "EnsembleClusterDecisionResponse.decision",
    ),
    stance:
      stanceRaw === undefined || stanceRaw === null
        ? undefined
        : decodeEnsembleStance(stanceRaw, "EnsembleClusterDecisionResponse.stance"),
    recorded_at: reqNumber(obj, "recorded_at", "EnsembleClusterDecisionResponse"),
  };
}
