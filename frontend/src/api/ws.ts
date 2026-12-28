import type { QueryClient } from "@tanstack/react-query";
import type { PtyServerFrame, WsClientMessage, WsServerEvent } from "../generated";
import { decodePtyServerFrame, decodeWsServerEvent } from "./decoders";

export const queryKeys = {
  session: ["auth-session"] as const,
  info: ["daemon-info"] as const,
  inbox: ["inbox"] as const,
  pinnedRepos: ["repos", "pinned"] as const,
  repos: ["repos", "list"] as const,
  subscriptions: ["subscriptions"] as const,
  itemPrefix: ["item"] as const,
  itemDetail: (itemId: string) => ["item", itemId] as const,
  itemDiscussion: (itemId: string) => ["discussion", itemId] as const,
  itemDiff: (itemId: string, revision?: string | null) =>
    revision ? (["diff", itemId, revision] as const) : (["diff", itemId] as const),
  rangeDiff: (
    itemId: string,
    fromRevision: string,
    toRevision: string,
    overridesKey = "",
  ) => ["range-diff", itemId, fromRevision, toRevision, overridesKey] as const,
};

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

/**
 * Maps typed `corantod` WebSocket events to targeted TanStack Query cache
 * invalidations.
 */
export function invalidateQueriesForWsEvent(
  queryClient: QueryClient,
  event: WsServerEvent,
  options?: { isReconnectReady?: boolean; activeItemId?: string | null },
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
    case "file_viewed_updated":
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(event.payload.item_id),
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDiscussion(event.payload.item_id),
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDiff(event.payload.item_id),
      });
      break;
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
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      break;
    case "sync_completed":
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
      if (options?.activeItemId) {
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
    case "ready":
      if (options?.isReconnectReady) {
        void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
        void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
        if (options.activeItemId) {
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
      }
      break;
    case "error":
      if (event.payload.code === "events_lagged") {
        void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
        void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
        if (options?.activeItemId) {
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
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.socket = ws;

    ws.addEventListener("open", () => {
      this.attempt = 0;
      this.onStatusChange?.(true);
      this.startPing();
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
        this.disposed = true;
        this.clearReconnectTimer();
        this.onAuthExpired?.();
        return;
      }
      if (!this.disposed) {
        this.scheduleReconnect();
      }
    });

    ws.addEventListener("error", () => {
      // Close event handles reconnect cleanly.
    });
  }

  sendPing(): void {
    if (this.socket && this.socket.readyState === WebSocket.OPEN) {
      const msg: WsClientMessage = {
        type: "ping",
        payload: { nonce: String(Date.now()) },
      };
      this.socket.send(JSON.stringify(msg));
    }
  }

  dispose(): void {
    this.disposed = true;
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
