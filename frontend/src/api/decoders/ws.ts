import type {
  PtyServerFrame,
  WorkbenchChangeKind,
  WsServerEvent,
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
  decodeAgentBuildNote,
  decodeAgentProviderChoice,
  decodeAgentReviewComment,
  decodeAgentRunStatus,
} from "./agent";
import {
  decodeBuildLogStream,
  decodeVerificationRunStatus,
  decodeVerificationStepStatus,
} from "./build";
import {
  decodeItemRole,
  decodeSyncStatus,
  decodeTriageState,
} from "./common";
import {
  decodeEnsembleRunStatus,
} from "./ensemble";
import {
  decodeGithubReviewSubmissionStatus,
  decodeOutboundMailDeliveryStatus,
} from "./outbound";

export function decodeWsServerEvent(value: unknown): WsServerEvent | null {
  try {
    const obj = asRecord(value, "WsServerEvent");
    const type = obj.type;
    const payload = asRecord(obj.payload, "WsServerEvent.payload");

    switch (type) {
      case "ready":
        return {
          type,
          payload: {
            version: reqString(payload, "version", "ready.payload"),
            api_version: reqString(payload, "api_version", "ready.payload"),
          },
        };
      case "pong":
        return {
          type,
          payload: {
            nonce: optString(payload, "nonce", "pong.payload"),
          },
        };
      case "triage_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "triage_updated.payload"),
            repo_id: reqString(payload, "repo_id", "triage_updated.payload"),
            triage_state: decodeTriageState(
              payload.triage_state,
              "triage_updated.payload.triage_state",
            ),
            snooze_until: optNumber(payload, "snooze_until", "triage_updated.payload"),
            updated_at: reqNumber(payload, "updated_at", "triage_updated.payload"),
          },
        };
      case "role_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "role_updated.payload"),
            repo_id: reqString(payload, "repo_id", "role_updated.payload"),
            role: decodeItemRole(payload.role, "role_updated.payload.role"),
            updated_at: reqNumber(payload, "updated_at", "role_updated.payload"),
          },
        };
      case "file_viewed_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "file_viewed_updated.payload"),
            repo_id: reqString(payload, "repo_id", "file_viewed_updated.payload"),
            revision: reqString(payload, "revision", "file_viewed_updated.payload"),
            file_path: reqString(payload, "file_path", "file_viewed_updated.payload"),
            viewed: reqBoolean(payload, "viewed", "file_viewed_updated.payload"),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "file_viewed_updated.payload",
            ),
          },
        };
      case "pr_refreshed":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "pr_refreshed.payload"),
            item_id: optString(payload, "item_id", "pr_refreshed.payload"),
          },
        };
      case "repo_updated":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "repo_updated.payload"),
            action: reqString(payload, "action", "repo_updated.payload"),
          },
        };
      case "subscription_updated":
        return {
          type,
          payload: {
            subscription_id: reqString(
              payload,
              "subscription_id",
              "subscription_updated.payload",
            ),
            repo_id: reqString(payload, "repo_id", "subscription_updated.payload"),
            action: reqString(payload, "action", "subscription_updated.payload"),
          },
        };
      case "sync_progress":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "sync_progress.payload"),
            subscription_id: optString(
              payload,
              "subscription_id",
              "sync_progress.payload",
            ),
            completed: optNumber(payload, "completed", "sync_progress.payload"),
            total: optNumber(payload, "total", "sync_progress.payload"),
            stage: reqString(payload, "stage", "sync_progress.payload"),
            message: reqString(payload, "message", "sync_progress.payload"),
          },
        };
      case "sync_completed":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "sync_completed.payload"),
            subscription_id: optString(
              payload,
              "subscription_id",
              "sync_completed.payload",
            ),
            status: decodeSyncStatus(payload.status, "sync_completed.payload.status"),
            items_touched: reqNumber(
              payload,
              "items_touched",
              "sync_completed.payload",
            ),
            error: optString(payload, "error", "sync_completed.payload"),
            synced_at: reqNumber(payload, "synced_at", "sync_completed.payload"),
          },
        };
      case "build_run_updated":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "build_run_updated.payload"),
            item_id: reqString(payload, "item_id", "build_run_updated.payload"),
            repo_id: reqString(payload, "repo_id", "build_run_updated.payload"),
            recipe_name: reqString(
              payload,
              "recipe_name",
              "build_run_updated.payload",
            ),
            status: decodeVerificationRunStatus(
              payload.status,
              "build_run_updated.payload.status",
            ),
            summary_text: reqString(
              payload,
              "summary_text",
              "build_run_updated.payload",
            ),
            tested_by_eligible: reqBoolean(
              payload,
              "tested_by_eligible",
              "build_run_updated.payload",
            ),
            invalidation_reason: optString(
              payload,
              "invalidation_reason",
              "build_run_updated.payload",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "build_run_updated.payload",
            ),
          },
        };
      case "build_step_log":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "build_step_log.payload"),
            item_id: reqString(payload, "item_id", "build_step_log.payload"),
            step_index: reqNumber(payload, "step_index", "build_step_log.payload"),
            step_id: reqString(payload, "step_id", "build_step_log.payload"),
            status: decodeVerificationStepStatus(
              payload.status,
              "build_step_log.payload.status",
            ),
            stream: decodeBuildLogStream(
              payload.stream,
              "build_step_log.payload.stream",
            ),
            chunk: reqString(payload, "chunk", "build_step_log.payload"),
            timestamp: reqNumber(payload, "timestamp", "build_step_log.payload"),
          },
        };
      case "agent_run_progress":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "agent_run_progress.payload"),
            session_id: reqString(
              payload,
              "session_id",
              "agent_run_progress.payload",
            ),
            item_id: reqString(payload, "item_id", "agent_run_progress.payload"),
            revision: reqString(
              payload,
              "revision",
              "agent_run_progress.payload",
            ),
            provider: decodeAgentProviderChoice(
              payload.provider,
              "agent_run_progress.payload.provider",
            ),
            stage: reqString(payload, "stage", "agent_run_progress.payload"),
            message: reqString(payload, "message", "agent_run_progress.payload"),
          },
        };
      case "agent_review_comment_emitted":
        return {
          type,
          payload: {
            comment: decodeAgentReviewComment(
              payload.comment,
              "agent_review_comment_emitted.payload.comment",
            ),
          },
        };
      case "agent_build_note_reported":
        return {
          type,
          payload: {
            note: decodeAgentBuildNote(
              payload.note,
              "agent_build_note_reported.payload.note",
            ),
          },
        };
      case "agent_run_completed":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "agent_run_completed.payload"),
            session_id: reqString(
              payload,
              "session_id",
              "agent_run_completed.payload",
            ),
            item_id: reqString(
              payload,
              "item_id",
              "agent_run_completed.payload",
            ),
            revision: reqString(
              payload,
              "revision",
              "agent_run_completed.payload",
            ),
            provider: decodeAgentProviderChoice(
              payload.provider,
              "agent_run_completed.payload.provider",
            ),
            status: decodeAgentRunStatus(
              payload.status,
              "agent_run_completed.payload.status",
            ),
            error: optString(payload, "error", "agent_run_completed.payload"),
            completed_at: reqNumber(
              payload,
              "completed_at",
              "agent_run_completed.payload",
            ),
          },
        };
      case "ensemble_run_updated":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "ensemble_run_updated.payload"),
            item_id: reqString(payload, "item_id", "ensemble_run_updated.payload"),
            revision: reqString(payload, "revision", "ensemble_run_updated.payload"),
            status: decodeEnsembleRunStatus(
              payload.status,
              "ensemble_run_updated.payload.status",
            ),
            error_message: optString(
              payload,
              "error_message",
              "ensemble_run_updated.payload",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "ensemble_run_updated.payload",
            ),
          },
        };
      case "outbound_mail_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "outbound_mail_updated.payload"),
            delivery_id: reqString(
              payload,
              "delivery_id",
              "outbound_mail_updated.payload",
            ),
            status: decodeOutboundMailDeliveryStatus(
              payload.status,
              "outbound_mail_updated.payload.status",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "outbound_mail_updated.payload",
            ),
          },
        };
      case "github_review_submitted":
        return {
          type,
          payload: {
            item_id: reqString(
              payload,
              "item_id",
              "github_review_submitted.payload",
            ),
            submission_id: reqString(
              payload,
              "submission_id",
              "github_review_submitted.payload",
            ),
            status: decodeGithubReviewSubmissionStatus(
              payload.status,
              "github_review_submitted.payload.status",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "github_review_submitted.payload",
            ),
          },
        };
      case "workbench_changed": {
        const kinds = reqArray<WorkbenchChangeKind>(
          payload.kinds,
          "workbench_changed.payload.kinds",
          (item, itemLabel): WorkbenchChangeKind => {
            if (item === "tree" || item === "content" || item === "git") {
              return item;
            }
            throw new Error(`Invalid ${itemLabel}`);
          },
        );
        const paths = reqArray<string>(
          payload.paths,
          "workbench_changed.payload.paths",
          (item, itemLabel): string => {
            if (typeof item === "string") {
              return item;
            }
            throw new Error(`Invalid ${itemLabel}`);
          },
        );
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "workbench_changed.payload"),
            checkout: reqString(payload, "checkout", "workbench_changed.payload"),
            kinds,
            paths,
          },
        };
      }
      case "error":
        return {
          type,
          payload: {
            code: reqString(payload, "code", "error.payload"),
            message: reqString(payload, "message", "error.payload"),
          },
        };
      default:
        return null;
    }
  } catch {
    return null;
  }
}

/**
 * Strictly validates an incoming PTY WebSocket JSON frame against `PtyServerFrame`.
 * Returns `null` for malformed or unexpected payloads so invalid frames never
 * crash the embedded terminal.
 */

export function decodePtyServerFrame(value: unknown): PtyServerFrame | null {
  try {
    const obj = asRecord(value, "PtyServerFrame");
    const type = obj.type;
    const payload = asRecord(obj.payload, "PtyServerFrame.payload");

    switch (type) {
      case "ready":
        return {
          type,
          payload: {
            session_id: reqString(payload, "session_id", "ready.payload"),
            cwd: reqString(payload, "cwd", "ready.payload"),
            cols: reqNumber(payload, "cols", "ready.payload"),
            rows: reqNumber(payload, "rows", "ready.payload"),
          },
        };
      case "output":
        return {
          type,
          payload: {
            data: reqString(payload, "data", "output.payload"),
          },
        };
      case "exited":
        return {
          type,
          payload: {
            exit_code: optNumber(payload, "exit_code", "exited.payload"),
            signal: optString(payload, "signal", "exited.payload"),
          },
        };
      case "error":
        return {
          type,
          payload: {
            code: reqString(payload, "code", "error.payload"),
            message: reqString(payload, "message", "error.payload"),
          },
        };
      default:
        return null;
    }
  } catch {
    return null;
  }
}
