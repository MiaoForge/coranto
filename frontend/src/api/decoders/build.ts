import type {
  BuildRecipeDto,
  BuildRecipeStepDto,
  BuildRunListResponse,
  VerificationRunDto,
  VerificationRunStatus,
  VerificationRunStepDto,
  VerificationSource,
  VerificationStepStatus,
  WorktreeDiskSummaryDto,
  WorktreeDto,
  WorktreeListResponse,
} from "../../generated";
import {
  asRecord,
  decodeStringRecord,
  makeEnumDecoder,
  optNumber,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";

export const decodeBuildRecipeKind = makeEnumDecoder("BuildRecipeKind", ["build", "test", "qemu", "lit", "twister", "custom"] as const);

export function decodeVerificationRunStatus(
  value: unknown,
  label: string,
): VerificationRunStatus {
  if (
    value === "running" ||
    value === "passed" ||
    value === "failed" ||
    value === "cancelled" ||
    value === "error"
  ) {
    return value;
  }
  throw new Error(`Invalid VerificationRunStatus at ${label}`);
}

export function decodeVerificationStepStatus(
  value: unknown,
  label: string,
): VerificationStepStatus {
  if (
    value === "pending" ||
    value === "running" ||
    value === "passed" ||
    value === "failed" ||
    value === "cancelled" ||
    value === "skipped" ||
    value === "error"
  ) {
    return value;
  }
  throw new Error(`Invalid VerificationStepStatus at ${label}`);
}

function decodeVerificationSource(
  value: unknown,
  label: string,
): VerificationSource {
  if (value === "daemon_recipe_runner" || value === "agent_mcp_note") {
    return value;
  }
  throw new Error(`Invalid VerificationSource at ${label}`);
}

export const decodeBuildLogStream = makeEnumDecoder("BuildLogStream", ["stdout", "stderr"] as const);

const decodeWorktreeStatus = makeEnumDecoder("WorktreeStatus", ["preparing", "ready", "error", "removing"] as const);

export function decodeBuildRecipeStep(
  value: unknown,
  label: string,
): BuildRecipeStepDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    name: reqString(obj, "name", label),
    program: reqString(obj, "program", label),
    args: reqArray(obj.args, `${label}.args`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    env: decodeStringRecord(obj.env ?? {}, `${label}.env`),
    timeout_secs: reqNumber(obj, "timeout_secs", label),
    continue_on_error: reqBoolean(obj, "continue_on_error", label),
  };
}

export function decodeBuildRecipe(
  value: unknown,
  label = "BuildRecipeDto",
): BuildRecipeDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    name: reqString(obj, "name", label),
    kind: decodeBuildRecipeKind(obj.kind, `${label}.kind`),
    steps: reqArray(obj.steps, `${label}.steps`, decodeBuildRecipeStep),
    enabled: reqBoolean(obj, "enabled", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeBuildRecipeList(value: unknown): BuildRecipeDto[] {
  return reqArray(value, "BuildRecipeDto[]", decodeBuildRecipe);
}

function decodeVerificationRunStep(
  value: unknown,
  label: string,
): VerificationRunStepDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    run_id: reqString(obj, "run_id", label),
    step_index: reqNumber(obj, "step_index", label),
    step_id: reqString(obj, "step_id", label),
    name: reqString(obj, "name", label),
    program: reqString(obj, "program", label),
    args: reqArray(obj.args, `${label}.args`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    status: decodeVerificationStepStatus(obj.status, `${label}.status`),
    exit_code: optNumber(obj, "exit_code", label),
    duration_ms: reqNumber(obj, "duration_ms", label),
    stdout: reqString(obj, "stdout", label),
    stderr: reqString(obj, "stderr", label),
    started_at: optNumber(obj, "started_at", label),
    completed_at: optNumber(obj, "completed_at", label),
  };
}

export function decodeVerificationRun(
  value: unknown,
  label = "VerificationRunDto",
): VerificationRunDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    recipe_id: optString(obj, "recipe_id", label),
    recipe_name: reqString(obj, "recipe_name", label),
    worktree_id: optString(obj, "worktree_id", label),
    worktree_path: reqString(obj, "worktree_path", label),
    revision: reqString(obj, "revision", label),
    git_head_sha: reqString(obj, "git_head_sha", label),
    worktree_tree_digest: reqString(obj, "worktree_tree_digest", label),
    post_tree_digest: optString(obj, "post_tree_digest", label),
    worktree_mutated_during_run:
      obj.worktree_mutated_during_run === undefined
        ? false
        : reqBoolean(obj, "worktree_mutated_during_run", label),
    current_tree_digest: optString(obj, "current_tree_digest", label),
    status: decodeVerificationRunStatus(obj.status, `${label}.status`),
    source: decodeVerificationSource(obj.source, `${label}.source`),
    started_at: reqNumber(obj, "started_at", label),
    completed_at: optNumber(obj, "completed_at", label),
    summary_text: reqString(obj, "summary_text", label),
    failure_attribution: optString(obj, "failure_attribution", label),
    tested_by_eligible: reqBoolean(obj, "tested_by_eligible", label),
    invalidation_reason: optString(obj, "invalidation_reason", label),
    steps: reqArray(obj.steps, `${label}.steps`, decodeVerificationRunStep),
  };
}

export function decodeBuildRunListResponse(value: unknown): BuildRunListResponse {
  const obj = asRecord(value, "BuildRunListResponse");
  return {
    runs: reqArray(obj.runs, "BuildRunListResponse.runs", decodeVerificationRun),
  };
}

export function decodeWorktree(
  value: unknown,
  label = "WorktreeDto",
): WorktreeDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    path: reqString(obj, "path", label),
    base_commit: reqString(obj, "base_commit", label),
    applied_revision: reqString(obj, "applied_revision", label),
    status: decodeWorktreeStatus(obj.status, `${label}.status`),
    disk_bytes: reqNumber(obj, "disk_bytes", label),
    active_leases: reqNumber(obj, "active_leases", label),
    last_used_at: reqNumber(obj, "last_used_at", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeWorktreeDiskSummary(
  value: unknown,
  label: string,
): WorktreeDiskSummaryDto {
  const obj = asRecord(value, label);
  return {
    worktree_count: reqNumber(obj, "worktree_count", label),
    total_disk_bytes: reqNumber(obj, "total_disk_bytes", label),
  };
}

export function decodeWorktreeListResponse(value: unknown): WorktreeListResponse {
  const obj = asRecord(value, "WorktreeListResponse");
  return {
    worktrees: reqArray(obj.worktrees, "WorktreeListResponse.worktrees", decodeWorktree),
    disk_summary: decodeWorktreeDiskSummary(
      obj.disk_summary,
      "WorktreeListResponse.disk_summary",
    ),
  };
}
