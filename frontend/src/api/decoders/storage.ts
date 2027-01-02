import type {
  CompilationStatsDto,
  ExportBuildRecipeDto,
  ExportDraftDto,
  ExportRepositoryDto,
  ExportRoleOverrideDto,
  ExportSubscriptionDto,
  ExportTriageOverrideDto,
  ExportViewedFileDto,
  ProjectStorageDto,
  StateExportDto,
  StorageDetailsDto,
  TokenSample,
  UpdateStatus,
  UsageReport,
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
  decodeBuildRecipeKind,
  decodeBuildRecipeStep,
} from "./build";
import {
  decodeItemRole,
  decodeProtocolKind,
  decodeSubscriptionKind,
  decodeTriageState,
} from "./common";

export function decodeStorage(value: unknown): ProjectStorageDto[] {
  if (!Array.isArray(value)) throw new Error("Expected project storage list");
  return value.map((row: unknown) => {
    const obj = asRecord(row, "ProjectStorage");
    const count = (key: string) => {
      const n = reqNumber(obj, key, "ProjectStorage");
      if (!Number.isSafeInteger(n) || n < 0) throw new Error("Invalid storage count");
      return n;
    };
    return {
      repo_id: reqString(obj, "repo_id", "ProjectStorage"),
      git_bytes: count("git_bytes"),
      cache_bytes: count("cache_bytes"),
      index_bytes: count("index_bytes"),
      artifact_bytes: count("artifact_bytes"),
      worktree_bytes: count("worktree_bytes"),
      metadata_bytes: count("metadata_bytes"),
      worktree_count: count("worktree_count"),
      measured_at: count("measured_at"),
      partial: reqBoolean(obj, "partial", "ProjectStorage"),
    };
  });
}

function decodeExportRepository(value: unknown, label: string): ExportRepositoryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    slug: reqString(obj, "slug", label),
    display_name: reqString(obj, "display_name", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    local_git_path: optString(obj, "local_git_path", label),
    pinned_slot: optNumber(obj, "pinned_slot", label),
  };
}

function decodeExportSubscription(value: unknown, label: string): ExportSubscriptionDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    kind: decodeSubscriptionKind(obj.kind, `${label}.kind`),
    query: reqString(obj, "query", label),
    enabled: reqBoolean(obj, "enabled", label),
    last_synced_at: optNumber(obj, "last_synced_at", label),
  };
}

function decodeExportDraft(value: unknown, label: string): ExportDraftDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    target_revision: optString(obj, "target_revision", label),
    target_message_id: optString(obj, "target_message_id", label),
    reply_to_addr: optString(obj, "reply_to_addr", label),
    subject: optString(obj, "subject", label),
    to_json: reqString(obj, "to_json", label),
    cc_json: reqString(obj, "cc_json", label),
    review_decision: optString(obj, "review_decision", label),
    body_text: reqString(obj, "body_text", label),
    quote_block:
      obj.quote_block === undefined || obj.quote_block === null
        ? ""
        : reqString(obj, "quote_block", label),
    manual_body:
      obj.manual_body === undefined || obj.manual_body === null
        ? ""
        : reqString(obj, "manual_body", label),
    closing_note:
      obj.closing_note === undefined || obj.closing_note === null
        ? ""
        : reqString(obj, "closing_note", label),
    inline_comments_json: reqString(obj, "inline_comments_json", label),
    dismissed_inline_ids:
      obj.dismissed_inline_ids === undefined || obj.dismissed_inline_ids === null
        ? []
        : reqStringArray(obj.dismissed_inline_ids, `${label}.dismissed_inline_ids`),
    trim_context: reqBoolean(obj, "trim_context", label),
    trailers_json: reqString(obj, "trailers_json", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportViewedFile(value: unknown, label: string): ExportViewedFileDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    file_path: reqString(obj, "file_path", label),
    viewed: reqBoolean(obj, "viewed", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportTriageOverride(
  value: unknown,
  label: string,
): ExportTriageOverrideDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    external_id: reqString(obj, "external_id", label),
    triage_state: decodeTriageState(obj.triage_state, `${label}.triage_state`),
    snooze_until: optNumber(obj, "snooze_until", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportRoleOverride(value: unknown, label: string): ExportRoleOverrideDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    external_id: reqString(obj, "external_id", label),
    role: decodeItemRole(obj.role, `${label}.role`),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportBuildRecipe(value: unknown, label: string): ExportBuildRecipeDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    name: reqString(obj, "name", label),
    kind: decodeBuildRecipeKind(obj.kind, `${label}.kind`),
    command: reqString(obj, "command", label),
    steps: reqArray(obj.steps, `${label}.steps`, decodeBuildRecipeStep),
    enabled: reqBoolean(obj, "enabled", label),
  };
}

export function decodeStateExport(value: unknown): StateExportDto {
  const obj = asRecord(value, "StateExportDto");
  return {
    schema_version: reqNumber(obj, "schema_version", "StateExportDto"),
    repositories: reqArray(
      obj.repositories,
      "StateExportDto.repositories",
      decodeExportRepository,
    ),
    subscriptions: reqArray(
      obj.subscriptions,
      "StateExportDto.subscriptions",
      decodeExportSubscription,
    ),
    drafts: reqArray(obj.drafts, "StateExportDto.drafts", decodeExportDraft),
    viewed_files: reqArray(
      obj.viewed_files,
      "StateExportDto.viewed_files",
      decodeExportViewedFile,
    ),
    triage_overrides: reqArray(
      obj.triage_overrides,
      "StateExportDto.triage_overrides",
      decodeExportTriageOverride,
    ),
    role_overrides: reqArray(
      obj.role_overrides,
      "StateExportDto.role_overrides",
      decodeExportRoleOverride,
    ),
    build_recipes: reqArray(
      obj.build_recipes,
      "StateExportDto.build_recipes",
      decodeExportBuildRecipe,
    ),
  };
}

export function decodeStorageDetails(value: unknown): StorageDetailsDto {
  const label = "StorageDetails";
  const data = asRecord(value, label);
  if (!Array.isArray(data.trees) || !Array.isArray(data.caches)) throw new Error("Invalid storage details");
  return {
    artifact_limit_mb:reqNumber(data,"artifact_limit_mb",label), compilations:decodeCompilations(data.compilations),
    limit_mb: reqNumber(data, "limit_mb", label),
    managed: reqBoolean(data, "managed", label),
    busy: reqBoolean(data, "busy", label),
    trees: data.trees.map((tree: unknown) => {
      const t = asRecord(tree, label);
      return {
        id: reqString(t, "id", label), title: reqString(t, "title", label),
        artifact_bytes:reqNumber(t,"artifact_bytes",label), artifact_snapshot:reqString(t,"artifact_snapshot",label),
        approved:reqBoolean(t,"approved",label), active:reqBoolean(t,"active",label),
        revision: reqString(t, "revision", label), pinned: reqBoolean(t, "pinned", label),
        protection: reqString(t, "protection", label), bytes: reqNumber(t, "bytes", label),
        last_used_at: reqNumber(t, "last_used_at", label),
      };
    }),
    caches: data.caches.map((entry: unknown) => {
      const e = asRecord(entry, label);
      return {
        key: reqString(e, "key", label), bytes: reqNumber(e, "bytes", label),
        modified_at: reqNumber(e, "modified_at", label),
      };
    }),
  };
}

export function decodeCompilations(value:unknown):CompilationStatsDto[] {
  if (!Array.isArray(value)) throw new Error("Invalid compilation statistics");
  return value.map((entry:unknown) => {
    const label="CompilationStats", o=asRecord(entry,label);
    return {label:reqString(o,"label",label),hits:reqNumber(o,"hits",label),misses:reqNumber(o,"misses",label),
      reads:reqNumber(o,"reads",label),measured_at:reqNumber(o,"measured_at",label)};
  });
}

export function decodeSample(value: unknown, label: string): TokenSample {
  const sample = asRecord(value, label);
  const counts = asRecord(sample.counts, label);
  return {
    model: optString(sample, "model", label) ?? null,
    at: reqNumber(sample, "at", label),
    counts: {
      totalTokens: reqNumber(counts, "totalTokens", label),
      inputTokens: optNumber(counts, "inputTokens", label) ?? null,
      outputTokens: optNumber(counts, "outputTokens", label) ?? null,
      cachedReadTokens: optNumber(counts, "cachedReadTokens", label) ?? null,
      cachedWriteTokens: optNumber(counts, "cachedWriteTokens", label) ?? null,
      thoughtTokens: optNumber(counts, "thoughtTokens", label) ?? null,
    },
  };
}

export function decodeUsageReport(value: unknown): UsageReport {
  const obj = asRecord(value, "usage");
  return {
    partial: reqBoolean(obj, "partial", "usage"),
    checked_at: optNumber(obj, "checked_at", "usage") ?? null,
    account: optString(obj, "account", "usage") ?? null,
    windows: reqArray(obj.windows, "windows", (value, label) => {
      const w = asRecord(value, label);
      return {
        label: reqString(w, "label", label),
        remaining: reqNumber(w, "remaining", label),
        resets_at: optNumber(w, "resets_at", label) ?? null,
      };
    }),
    records: reqArray(obj.records, "records", (value, label) => {
      const r = asRecord(value, label);
      return {
        session: reqString(r, "session", label),
        provider: reqString(r, "provider", label),
        reported_usd: optNumber(r, "reported_usd", label) ?? null,
        sample: decodeSample(r.sample, label),
      };
    }),
  };
}

export function decodeUpdateStatus(value: unknown): UpdateStatus {
  const label = "UpdateStatus";
  const obj = asRecord(value, label);
  const version = (key: string) => {
    const text = reqString(obj, key, label);
    if (!/^\d+\.\d+\.\d+$/.test(text)) throw new Error("Invalid release version");
    return text;
  };
  return {
    current: version("current"),
    latest: version("latest"),
    notes: reqString(obj, "notes", label),
    signed: reqBoolean(obj, "signed", label),
    stale: reqBoolean(obj, "stale", label),
    checked_at: reqNumber(obj, "checked_at", label),
  };
}
