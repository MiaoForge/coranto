import type {
  AgentBuildNoteDto,
  AgentContextAttachment,
  AgentProviderChoice,
  AgentProvidersResponse,
  AgentReviewCommentDto,
  AgentReviewSeverity,
  AgentRunDto,
  AgentSuggestionDecision,
  AgentSuggestionStatus,
  AgentSuggestionsResponse,
  ProviderAuthState,
  ProviderPreferences,
  ProviderProbeResult,
  ProviderStatusDto,
  TranslateDraftResponse,
  TranslateTargetKind,
  UpdateAgentSuggestionResponse,
} from "../../generated";
import {
  asRecord,
  makeEnumDecoder,
  optBoolean,
  optNumber,
  optString,
  optStringArray,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
  reqStringArray,
} from "./primitives";
import {
  decodeSample,
} from "./storage";

function decodeAgentContextAttachment(
  value: unknown,
  label: string,
): AgentContextAttachment {
  if (
    value === "current_diff" ||
    value === "worktree_logs" ||
    value === "inter_version_diff" ||
    value === "repo_symbol_index"
  ) {
    return value;
  }
  throw new Error(`Invalid AgentContextAttachment at ${label}`);
}

export function decodeAgentProviderChoice(
  value: unknown,
  label: string,
): AgentProviderChoice {
  if (
    value === "codex" ||
    value === "omp" ||
    value === "agy" ||
    value === "generic_acp" ||
    value === "ensemble"
  ) {
    return value;
  }
  throw new Error(`Invalid AgentProviderChoice at ${label}`);
}

export const decodeProviderKind = makeEnumDecoder("ProviderKind", ["codex", "omp", "agy", "generic_acp"] as const);

function decodeProviderAuthState(
  value: unknown,
  label: string,
): ProviderAuthState {
  if (
    value === "authenticated" ||
    value === "unauthenticated" ||
    value === "unknown"
  ) {
    return value;
  }
  throw new Error(`Invalid ProviderAuthState at ${label}`);
}

function decodeProviderStatus(
  value: unknown,
  label: string,
): ProviderStatusDto {
  const obj = asRecord(value, label);
  return {
    kind: decodeProviderKind(obj.kind, `${label}.kind`),
    display_name: reqString(obj, "display_name", label),
    executable: reqString(obj, "executable", label),
    installed: reqBoolean(obj, "installed", label),
    resolved_path: optString(obj, "resolved_path", label),
    version: optString(obj, "version", label),
    auth_state: decodeProviderAuthState(obj.auth_state, `${label}.auth_state`),
    auth_hint: optString(obj, "auth_hint", label),
    acp_capable: reqBoolean(obj, "acp_capable", label),
    detail: optString(obj, "detail", label),
  };
}

function decodeModel(value: unknown, path: string) {
  const model = asRecord(value, path);
  return {
    id: reqString(model, "id", path),
    name: reqString(model, "name", path),
    efforts: reqStringArray(model.efforts, path + ".efforts"),
    default_effort: reqString(model, "default_effort", path),
  };
}

export function decodeSelection(value: unknown, path: string) {
  const model = asRecord(value, path);
  return { model: reqString(model, "model", path), reasoning_effort: reqString(model, "reasoning_effort", path) };
}

export function decodePreferences(value: unknown): ProviderPreferences {
  const obj = asRecord(value, "preferences");
  const models: ProviderPreferences["models"] = {};
  for (const [key, selection] of Object.entries(asRecord(obj.models, "models"))) {
    models[decodeProviderKind(key, "models")] = decodeSelection(selection, key);
  }
  return {
    primary: decodeProviderKind(obj.primary, "primary"),
    disabled: reqArray(obj.disabled, "disabled", decodeProviderKind),
    models,
  };
}

export function decodeProbe(value: unknown): ProviderProbeResult {
  const obj = asRecord(value, "probe");
  return {
    models: reqArray(obj.models, "models", decodeModel),
    current: obj.current == null ? null : decodeSelection(obj.current, "current"),
    reply: optString(obj,"reply","probe") ?? null,
  };
}

export function decodeAgentProvidersResponse(
  value: unknown,
): AgentProvidersResponse {
  const label = "AgentProvidersResponse";
  const obj = asRecord(value, label);
  return {
    providers: reqArray(obj.providers, `${label}.providers`, decodeProviderStatus),
    preferences: obj.preferences ? decodePreferences(obj.preferences) : undefined,
    codex_models: reqArray(obj.codex_models ?? [], label + ".codex_models", decodeModel),
  };
}

export const decodeAgentRunStatus = makeEnumDecoder("AgentRunStatus", ["pending", "running", "completed", "cancelled", "failed"] as const);

const decodeAgentReviewSide = makeEnumDecoder("AgentReviewSide", ["old", "new"] as const);

function decodeAgentReviewSeverity(
  value: unknown,
  label: string,
): AgentReviewSeverity {
  if (value === "high" || value === "medium" || value === "note") {
    return value;
  }
  throw new Error(`Invalid AgentReviewSeverity at ${label}`);
}

function decodeAgentSuggestionStatus(
  value: unknown,
  label: string,
): AgentSuggestionStatus {
  if (value === "open" || value === "submitted" || value === "adopted" || value === "dismissed") {
    return value;
  }
  throw new Error(`Invalid AgentSuggestionStatus at ${label}`);
}

function decodeAgentSuggestionDecision(
  value: unknown,
  label: string,
): AgentSuggestionDecision {
  if (value === "adopt" || value === "dismiss" || value === "restore") {
    return value;
  }
  throw new Error(`Invalid AgentSuggestionDecision at ${label}`);
}

function decodeTranslateTargetKind(
  value: unknown,
  label: string,
): TranslateTargetKind {
  if (value === "mailing_list72_col" || value === "github_pr_summary") {
    return value;
  }
  throw new Error(`Invalid TranslateTargetKind at ${label}`);
}

export function decodeAgentReviewComment(
  value: unknown,
  label = "AgentReviewCommentDto",
): AgentReviewCommentDto {
  const obj = asRecord(value, label);
  return {
    suggestion_id: reqString(obj, "suggestion_id", label),
    session_id: reqString(obj, "session_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    file_path: reqString(obj, "file_path", label),
    line_start: reqNumber(obj, "line_start", label),
    line_end: reqNumber(obj, "line_end", label),
    side: decodeAgentReviewSide(obj.side, `${label}.side`),
    severity: decodeAgentReviewSeverity(obj.severity, `${label}.severity`),
    category: reqString(obj, "category", label),
    title: reqString(obj, "title", label),
    body: reqString(obj, "body", label),
    suggested_comment: reqString(obj, "suggested_comment", label),
    provider: reqString(obj, "provider", label),
    evidence_snippet: reqString(obj, "evidence_snippet", label),
    status: decodeAgentSuggestionStatus(obj.status, `${label}.status`),
    decision_note: optString(obj, "decision_note", label),
    submitted_url: optString(obj, "submitted_url", label),
    submitted_body: optString(obj, "submitted_body", label),
    submitted_author: optString(obj, "submitted_author", label),
    submitted_at: optNumber(obj, "submitted_at", label),
    created_at: reqNumber(obj, "created_at", label),
  };
}

export function decodeAgentBuildNote(
  value: unknown,
  label = "AgentBuildNoteDto",
): AgentBuildNoteDto {
  const obj = asRecord(value, label);
  return {
    note_id: reqString(obj, "note_id", label),
    session_id: reqString(obj, "session_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    summary: reqString(obj, "summary", label),
    command: reqString(obj, "command", label),
    exit_code: optNumber(obj, "exit_code", label),
    notes: reqString(obj, "notes", label),
    provider: reqString(obj, "provider", label),
    source: reqString(obj, "source", label),
    // Never allow a malformed payload to self-attest Tested-by eligibility.
    tested_by_eligible: (() => {
      const eligible = reqBoolean(obj, "tested_by_eligible", label);
      if (eligible) {
        throw new Error(
          `Expected tested_by_eligible to be false at ${label}.tested_by_eligible`,
        );
      }
      return false;
    })(),
    created_at: reqNumber(obj, "created_at", label),
  };
}

export function decodeAgentRun(
  value: unknown,
  label = "AgentRunDto",
): AgentRunDto {
  const obj = asRecord(value, label);
  const selection = obj.model_selection == null ? undefined : asRecord(obj.model_selection, `${label}.model_selection`);
  return {
    model_selection: selection && {
      model: reqString(selection, "model", label),
      reasoning_effort: reqString(selection, "reasoning_effort", label),
    },
    run_id: reqString(obj, "run_id", label),
    session_id: reqString(obj, "session_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    provider: decodeAgentProviderChoice(obj.provider, `${label}.provider`),
    contexts: reqArray(
      obj.contexts,
      `${label}.contexts`,
      decodeAgentContextAttachment,
    ),
    prompt: reqString(obj, "prompt", label),
    status: decodeAgentRunStatus(obj.status, `${label}.status`),
    stage: reqString(obj, "stage", label),
    progress_message: reqString(obj, "progress_message", label),
    token_usage: obj.token_usage == null ? undefined : reqArray(obj.token_usage, `${label}.token_usage`, decodeSample),
    review_steps: optStringArray(obj, "review_steps", label),
    session_mode: optString(obj, "session_mode", label),
    parent_run_id: optString(obj, "parent_run_id", label),
    activity: optStringArray(obj, "activity", label),
    timeline_truncated: optBoolean(obj, "timeline_truncated", label),
    timeline: obj.timeline == null ? undefined : reqArray(obj.timeline, `${label}.timeline`, (value, path) => {
      const action = asRecord(value, path);
      return {
        kind: reqString(action, "kind", path),
        tool: reqString(action, "tool", path),
        status: reqString(action, "status", path),
        duration_ms: optNumber(action, "duration_ms", path) ?? null,
        exit_code: optNumber(action, "exit_code", path) ?? null,
        diagnostic: optString(action, "diagnostic", path) ?? null,
      };
    }),
    response: optString(obj, "response", label),
    worktree_path: optString(obj, "worktree_path", label),
    error: optString(obj, "error", label),
    started_at: reqNumber(obj, "started_at", label),
    completed_at: optNumber(obj, "completed_at", label),
  };
}

export function decodeAgentSuggestionsResponse(
  value: unknown,
): AgentSuggestionsResponse {
  const obj = asRecord(value, "AgentSuggestionsResponse");
  return {
    item_id: reqString(obj, "item_id", "AgentSuggestionsResponse"),
    revision: reqString(obj, "revision", "AgentSuggestionsResponse"),
    comments: reqArray(
      obj.comments,
      "AgentSuggestionsResponse.comments",
      decodeAgentReviewComment,
    ),
    build_notes: reqArray(
      obj.build_notes,
      "AgentSuggestionsResponse.build_notes",
      decodeAgentBuildNote,
    ),
    active_runs: reqArray(
      obj.active_runs,
      "AgentSuggestionsResponse.active_runs",
      decodeAgentRun,
    ),
  };
}

export function decodeUpdateAgentSuggestionResponse(
  value: unknown,
): UpdateAgentSuggestionResponse {
  const obj = asRecord(value, "UpdateAgentSuggestionResponse");
  return {
    suggestion_id: reqString(obj, "suggestion_id", "UpdateAgentSuggestionResponse"),
    item_id: reqString(obj, "item_id", "UpdateAgentSuggestionResponse"),
    revision: reqString(obj, "revision", "UpdateAgentSuggestionResponse"),
    decision: decodeAgentSuggestionDecision(
      obj.decision,
      "UpdateAgentSuggestionResponse.decision",
    ),
    status: decodeAgentSuggestionStatus(
      obj.status,
      "UpdateAgentSuggestionResponse.status",
    ),
    audit_id: reqNumber(obj, "audit_id", "UpdateAgentSuggestionResponse"),
    updated_at: reqNumber(obj, "updated_at", "UpdateAgentSuggestionResponse"),
  };
}

export function decodeTranslateDraftResponse(
  value: unknown,
): TranslateDraftResponse {
  const obj = asRecord(value, "TranslateDraftResponse");
  const warningsRaw = obj.warnings;
  const warnings =
    warningsRaw === undefined
      ? []
      : reqArray(warningsRaw, "TranslateDraftResponse.warnings", (item, lbl) => {
          if (typeof item !== "string") {
            throw new Error(`Expected string at ${lbl}`);
          }
          return item;
        });
  return {
    item_id: reqString(obj, "item_id", "TranslateDraftResponse"),
    target: decodeTranslateTargetKind(obj.target, "TranslateDraftResponse.target"),
    provider: reqString(obj, "provider", "TranslateDraftResponse"),
    suggested_text: reqString(obj, "suggested_text", "TranslateDraftResponse"),
    used_fallback: reqBoolean(obj, "used_fallback", "TranslateDraftResponse"),
    stripped_forbidden_trailers: reqBoolean(
      obj,
      "stripped_forbidden_trailers",
      "TranslateDraftResponse",
    ),
    warnings,
  };
}

/**
 * Strictly validates an incoming WebSocket JSON frame against `WsServerEvent`.
 * Returns `null` for malformed or unexpected payloads so invalid frames never
 * crash the UI.
 */
