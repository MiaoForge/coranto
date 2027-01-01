import type { QueryClient } from "@tanstack/react-query";
import type {
  BuildRunListResponse,
  PtyServerFrame,
  WsClientMessage,
  WsServerEvent,
} from "../generated";
import { decodePtyServerFrame, decodeWsServerEvent } from "./decoders";
import { logger } from "../utils/logger";

export const queryKeys = {
  session: ["auth-session"] as const,
  githubAuth: ["auth-github"] as const,
  info: ["daemon-info"] as const,
  logs: (params: { level: string; q: string }) =>
    ["daemon-logs", params.level, params.q] as const,
  inbox: ["inbox"] as const,
  localLabels: (repoId?: string) => repoId ? ["local-labels", repoId] as const : ["local-labels"] as const,
  localPages: (repoId?: string) => repoId ? ["local-pages", repoId] as const : ["local-pages"] as const,
  pinnedRepos: ["repos", "pinned"] as const,
  repos: ["repos", "list"] as const,
  discoveredMailingLists: (repoId: string) =>
    ["repos", repoId, "mailing-lists"] as const,
  subscriptions: ["subscriptions"] as const,
  worktrees: ["worktrees"] as const,
  recipes: (repoId: string) => ["recipes", repoId] as const,
  itemBuilds: (itemId: string) => ["builds", itemId] as const,
  itemPrefix: ["item"] as const,
  itemDetail: (itemId: string) => ["item", itemId] as const,
  itemDiscussion: (itemId: string) => ["discussion", itemId] as const,
  itemDraft: (itemId: string) => ["draft", itemId] as const,
  itemDiff: (itemId: string, revision?: string | null) =>
    revision ? (["diff", itemId, revision] as const) : (["diff", itemId] as const),
  rangeDiff: (
    itemId: string,
    fromRevision: string,
    toRevision: string,
    overridesKey = "",
  ) => ["range-diff", itemId, fromRevision, toRevision, overridesKey] as const,
  agentProviders: ["agent", "providers"] as const,
  translationSettings: ["translation", "settings"] as const,
  agentSuggestions: (itemId: string, revision?: string | null) =>
    revision
      ? (["agent-suggestions", itemId, revision] as const)
      : (["agent-suggestions", itemId] as const),
  seriesPrep: (itemId: string) => ["series-prep", itemId] as const,
  outboundMailDeliveries: (itemId: string) =>
    ["outbound-mail-deliveries", itemId] as const,
  outboundGithubSubmissions: (itemId: string) =>
    ["outbound-github-submissions", itemId] as const,
  ensembleRuns: (itemId: string, revision?: string | null) =>
    revision
      ? (["ensemble-runs", itemId, revision] as const)
      : (["ensemble-runs", itemId] as const),
};

export const MAX_LIVE_LOG_CHARS = 512 * 1024;
const LIVE_LOG_TRUNCATION_PREFIX = "[output truncated]\n";

function appendBoundedLog(current: string, chunk: string): string {
  if (!chunk) {
    return current;
  }
  const combined = current + chunk;
  if (combined.length <= MAX_LIVE_LOG_CHARS) {
    return combined;
  }
  const tailBudget = Math.max(
    1,
    MAX_LIVE_LOG_CHARS - LIVE_LOG_TRUNCATION_PREFIX.length,
  );
  let start = combined.length - tailBudget;
  // Avoid splitting a UTF-16 surrogate pair at the slice boundary.
  const firstUnit = combined.charCodeAt(start);
  if (firstUnit >= 0xdc00 && firstUnit <= 0xdfff && start + 1 < combined.length) {
    start += 1;
  }
  return LIVE_LOG_TRUNCATION_PREFIX + combined.slice(start);
}

/**
 * Applies a streamed `build_step_log` WebSocket event directly to the cached
 * build runs query so live stdout/stderr chunks and step statuses render
 * without reloading the entire run. Per-step buffers are tail-capped to
 * `MAX_LIVE_LOG_CHARS` to prevent unbounded browser memory growth.
 */
export function applyBuildStepLogToCache(
  queryClient: QueryClient,
  event: Extract<WsServerEvent, { type: "build_step_log" }>,
): void {
  const { run_id, item_id, step_index, status, stream, chunk } = event.payload;
  queryClient.setQueryData<BuildRunListResponse>(
    queryKeys.itemBuilds(item_id),
    (prev) => {
      if (!prev) {
        return prev;
      }
      let touched = false;
      const runs = prev.runs.map((run) => {
        if (run.id !== run_id) {
          return run;
        }
        const steps = run.steps.map((step) => {
          if (step.step_index !== step_index) {
            return step;
          }
          touched = true;
          return {
            ...step,
            status,
            stdout:
              stream === "stdout" && chunk
                ? appendBoundedLog(step.stdout, chunk)
                : step.stdout,
            stderr:
              stream === "stderr" && chunk
                ? appendBoundedLog(step.stderr, chunk)
                : step.stderr,
          };
        });
        return touched ? { ...run, steps } : run;
      });
      return touched ? { runs } : prev;
    },
  );
}

/**
 * Derives the same-origin WebSocket URL from `window.location` so it matches
 * direct loopback access, Vite's `/api` dev proxy, HTTPS reverse proxies, and
 * SSH local port forwarding without hardcoded ports.
 */
export function buildWebSocketUrl(
  loc: Pick<Location, "protocol" | "host"> = window.location,
): string {
  const wsProtocol = loc.protocol === "https:" ? "wss:" : "ws:";
  return `${wsProtocol}//${loc.host}/api/v1/ws`;
}

export interface PtyWsUrlOptions {
  cwd?: string;
  cols?: number;
  rows?: number;
}

/**
 * Derives the same-origin human-only PTY WebSocket URL from `window.location`,
 * preserving Host/Origin parity across direct localhost, Vite dev proxy, HTTPS
 * reverse proxies, and SSH local port forwarding.
 */
export function buildPtyWebSocketUrl(
  options?: PtyWsUrlOptions,
  loc: Pick<Location, "protocol" | "host"> = window.location,
): string {
  const wsProtocol = loc.protocol === "https:" ? "wss:" : "ws:";
  const params = new URLSearchParams();
  if (options?.cwd) {
    params.set("cwd", options.cwd);
  }
  if (options?.cols !== undefined && Number.isFinite(options.cols)) {
    params.set("cols", String(Math.round(options.cols)));
  }
  if (options?.rows !== undefined && Number.isFinite(options.rows)) {
    params.set("rows", String(Math.round(options.rows)));
  }
  const query = params.toString();
  return `${wsProtocol}//${loc.host}/api/v1/pty/ws${query ? `?${query}` : ""}`;
}

export function parsePtyServerFrame(raw: string): PtyServerFrame | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  return decodePtyServerFrame(parsed);
}

export function parseWsServerEvent(raw: string): WsServerEvent | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  return decodeWsServerEvent(parsed);
}

function invalidateAllDaemonQueries(
  queryClient: QueryClient,
  activeItemId?: string | null,
): void {
  void queryClient.invalidateQueries({ queryKey: queryKeys.localLabels() });
  void queryClient.invalidateQueries({ queryKey: queryKeys.localPages() });
  void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
  void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
  void queryClient.invalidateQueries({ queryKey: queryKeys.repos });
  void queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
  void queryClient.invalidateQueries({ queryKey: queryKeys.worktrees });
  if (activeItemId) {
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDetail(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDiscussion(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDiff(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemBuilds(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.agentSuggestions(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.ensembleRuns(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDraft(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.seriesPrep(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.outboundMailDeliveries(activeItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.outboundGithubSubmissions(activeItemId),
    });
  }
}

/**
 * Maps typed `corantod` WebSocket events to targeted TanStack Query cache
 * invalidations.
 */
export function invalidateQueriesForWsEvent(
  queryClient: QueryClient,
  event: WsServerEvent,
  options?: {
    isReconnectReady?: boolean;
    activeItemId?: string | null;
    isViewedToggleInFlight?: (itemId: string) => boolean;
    onViewedInvalidationDeferred?: (itemId: string) => void;
  },
): void {
  switch (event.type) {
    case "triage_updated":
    case "role_updated":
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(event.payload.item_id),
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDiscussion(event.payload.item_id),
      });
      break;
    case "file_viewed_updated": {
      const itemId = event.payload.item_id;
      if (options?.isViewedToggleInFlight?.(itemId)) {
        options.onViewedInvalidationDeferred?.(itemId);
        break;
      }
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(itemId),
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDiscussion(itemId),
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDiff(itemId),
      });
      break;
    }
    case "repo_updated":
      void queryClient.invalidateQueries({ queryKey: queryKeys.repos });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
      break;
    case "subscription_updated":
      void queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      break;
    case "sync_progress":
      if (event.payload.stage === "discovering") {
        void queryClient.invalidateQueries({ queryKey: queryKeys.repos });
      }
      if (event.payload.stage === "pr_summary" || event.payload.stage === "pr_page" || event.payload.stage === "pr_detail") {
        // A page becomes available immediately after its transaction commits.
        void queryClient.invalidateQueries({ queryKey: queryKeys.inbox }, { cancelRefetch: false });
      } else {
        void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      }
      break;
    case "pr_refreshed": {
      void queryClient.invalidateQueries({ queryKey: queryKeys.localLabels(event.payload.repo_id) });
      void queryClient.invalidateQueries({ queryKey: queryKeys.localPages(event.payload.repo_id) });
      const id = event.payload.item_id;
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      if (id) {
        void queryClient.invalidateQueries({ queryKey: queryKeys.itemDetail(id) });
        void queryClient.invalidateQueries({ queryKey: queryKeys.itemDiscussion(id) });
        void queryClient.invalidateQueries({ queryKey: queryKeys.itemDiff(id) });
      }
      break;
    }
    case "sync_completed":
      void queryClient.invalidateQueries({ queryKey: queryKeys.localLabels(event.payload.repo_id) });
      void queryClient.invalidateQueries({ queryKey: queryKeys.localPages(event.payload.repo_id) });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
      if (options?.activeItemId) {
        void queryClient.invalidateQueries({
          queryKey: queryKeys.agentSuggestions(options.activeItemId),
        });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemDetail(options.activeItemId),
        });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemDiscussion(options.activeItemId),
        });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemDiff(options.activeItemId),
        });
      }
      break;
    case "build_run_updated":
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemBuilds(event.payload.item_id),
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.worktrees,
      });
      break;
    case "build_step_log":
      applyBuildStepLogToCache(queryClient, event);
      break;
    case "ensemble_run_updated":
      void queryClient.invalidateQueries({
        queryKey: queryKeys.ensembleRuns(event.payload.item_id),
      });
      break;
    case "outbound_mail_updated":
      void queryClient.invalidateQueries({
        queryKey: queryKeys.outboundMailDeliveries(event.payload.item_id),
      });
      break;
    case "github_review_submitted":
      void queryClient.invalidateQueries({ queryKey: queryKeys.itemDraft(event.payload.item_id) });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.outboundGithubSubmissions(event.payload.item_id),
      });
      break;
    case "workbench_changed": {
      const { repo_id, checkout, kinds, paths } = event.payload;
      void queryClient.invalidateQueries({ queryKey: ["local-changes", repo_id] });
      if (kinds.includes("tree") || kinds.includes("git")) {
        void queryClient.invalidateQueries({
          queryKey: ["source-list", repo_id, checkout],
        });
      }
      if (kinds.includes("git")) {
        void queryClient.invalidateQueries({
          queryKey: ["source-content", repo_id, checkout],
        });
      } else if (kinds.includes("content")) {
        if (paths.length === 0) {
          void queryClient.invalidateQueries({
            queryKey: ["source-content", repo_id, checkout],
          });
        } else {
          for (const path of paths) {
            void queryClient.invalidateQueries({
              queryKey: ["source-content", repo_id, checkout, path],
            });
          }
        }
      }
      break;
    }
    case "ready":
      if (options?.isReconnectReady) {
        invalidateAllDaemonQueries(queryClient, options.activeItemId);
      }
      break;
    case "agent_run_progress":
    case "agent_run_completed":
      if (event.type === "agent_run_completed" || event.payload.stage === "review_ready") {
        void queryClient.invalidateQueries({ queryKey: queryKeys.worktrees });
      }
      void queryClient.invalidateQueries({
        queryKey: queryKeys.agentSuggestions(event.payload.item_id),
      });
      break;
    case "agent_review_comment_emitted":
      void queryClient.invalidateQueries({
        queryKey: queryKeys.agentSuggestions(event.payload.comment.item_id),
      });
      break;
    case "agent_build_note_reported":
      void queryClient.invalidateQueries({
        queryKey: queryKeys.agentSuggestions(event.payload.note.item_id),
      });
      break;
    case "error":
      if (event.payload.code === "events_lagged") {
        invalidateAllDaemonQueries(queryClient, options?.activeItemId);
      }
      break;
    case "pong":
      break;
  }
}

export interface WsClientOptions {
  url?: string;
  onEvent: (event: WsServerEvent, meta: { isReconnectReady: boolean }) => void;
  onStatusChange?: (connected: boolean) => void;
  onAuthExpired?: () => void;
  reconnectBaseMs?: number;
  reconnectMaxMs?: number;
  pingIntervalMs?: number;
}

export interface WorkbenchWatchTarget {
  repoId: string;
  checkout: string;
}

let syncActiveWorkbenchWatch: (() => void) | null = null;
let desiredWorkbenchWatch: WorkbenchWatchTarget | null = null;

/**
 * Registers or clears the active Workbench checkout to be watched by `corantod`'s
 * OS filesystem watcher over the shared WebSocket connection.
 */
export function setWorkbenchWatch(target: WorkbenchWatchTarget | null): void {
  const same =
    desiredWorkbenchWatch?.repoId === target?.repoId &&
    desiredWorkbenchWatch?.checkout === target?.checkout;
  desiredWorkbenchWatch = target;
  if (!same) {
    syncActiveWorkbenchWatch?.();
  }
}

export class CorantoWsClient {
  private readonly url: string;
  private readonly onEvent: (
    event: WsServerEvent,
    meta: { isReconnectReady: boolean },
  ) => void;
  private readonly onStatusChange?: (connected: boolean) => void;
  private readonly onAuthExpired?: () => void;
  private readonly reconnectBaseMs: number;
  private readonly reconnectMaxMs: number;
  private readonly pingIntervalMs: number;

  private socket: WebSocket | null = null;
  private reconnectTimer: number | null = null;
  private pingTimer: number | null = null;
  private attempt = 0;
  private hasOpenedOnce = false;
  private disposed = false;
  private readonly boundSyncWatch = () => this.syncWorkbenchWatch();

  constructor(options: WsClientOptions) {
    this.url = options.url ?? buildWebSocketUrl();
    this.onEvent = options.onEvent;
    this.onStatusChange = options.onStatusChange;
    this.onAuthExpired = options.onAuthExpired;
    this.reconnectBaseMs = options.reconnectBaseMs ?? 500;
    this.reconnectMaxMs = options.reconnectMaxMs ?? 15_000;
    this.pingIntervalMs = options.pingIntervalMs ?? 25_000;
  }

  connect(): void {
    if (this.disposed) {
      return;
    }
    this.clearReconnectTimer();
    let ws: WebSocket;
    try {
      ws = new WebSocket(this.url);
    } catch (err) {
      logger.error("ws", err instanceof Error ? err.message : "Failed to construct WebSocket");
      this.scheduleReconnect();
      return;
    }
    this.socket = ws;

    ws.addEventListener("open", () => {
      syncActiveWorkbenchWatch = this.boundSyncWatch;
      this.attempt = 0;
      this.onStatusChange?.(true);
      this.startPing();
      this.syncWorkbenchWatch();
    });

    ws.addEventListener("message", (msg: MessageEvent) => {
      if (typeof msg.data !== "string") {
        return;
      }
      const event = parseWsServerEvent(msg.data);
      if (!event) {
        return;
      }
      const isReconnectReady = event.type === "ready" && this.hasOpenedOnce;
      if (event.type === "ready") {
        this.hasOpenedOnce = true;
      }
      this.onEvent(event, { isReconnectReady });
    });

    ws.addEventListener("close", (closeEvent: CloseEvent) => {
      this.stopPing();
      this.onStatusChange?.(false);
      if (this.socket === ws) {
        this.socket = null;
      }
      // Close code 1008 signals policy violation / expired session cookie.
      // Stop reconnecting immediately and prompt for re-authentication.
      if (closeEvent.code === 1008) {
        logger.warn("ws", "WebSocket closed due to expired session", {
          code: closeEvent.code,
        });
        this.disposed = true;
        this.clearReconnectTimer();
        this.onAuthExpired?.();
        return;
      }
      if (!this.disposed) {
        logger.warn("ws", "WebSocket disconnected unexpectedly; scheduling reconnect", {
          code: closeEvent.code,
          reason: closeEvent.reason || "",
        });
        this.scheduleReconnect();
      }
    });

    ws.addEventListener("error", () => {
      logger.error("ws", "WebSocket connection error");
      // Close event handles reconnect cleanly.
    });
  }

  sendMessage(msg: WsClientMessage): void {
    if (this.socket && this.socket.readyState === WebSocket.OPEN) {
      this.socket.send(JSON.stringify(msg));
    }
  }

  syncWorkbenchWatch(): void {
    if (desiredWorkbenchWatch) {
      this.sendMessage({
        type: "watch_workbench",
        payload: {
          repo_id: desiredWorkbenchWatch.repoId,
          checkout: desiredWorkbenchWatch.checkout,
        },
      });
    } else {
      this.sendMessage({ type: "unwatch_workbench" });
    }
  }

  sendPing(): void {
    this.sendMessage({
      type: "ping",
      payload: { nonce: String(Date.now()) },
    });
  }

  dispose(): void {
    this.disposed = true;
    if (syncActiveWorkbenchWatch === this.boundSyncWatch) {
      syncActiveWorkbenchWatch = null;
    }
    this.clearReconnectTimer();
    this.stopPing();
    if (this.socket) {
      const ws = this.socket;
      this.socket = null;
      ws.close(1000, "client unmounted");
    }
  }

  private scheduleReconnect(): void {
    if (this.disposed || this.reconnectTimer !== null) {
      return;
    }
    const delay = Math.min(
      this.reconnectMaxMs,
      this.reconnectBaseMs * Math.pow(2, this.attempt),
    );
    this.attempt += 1;
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private startPing(): void {
    this.stopPing();
    this.pingTimer = window.setInterval(() => {
      this.sendPing();
    }, this.pingIntervalMs);
  }

  private stopPing(): void {
    if (this.pingTimer !== null) {
      window.clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
  }
}
