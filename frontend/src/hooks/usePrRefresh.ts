import { useCallback, useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { apiClient } from "../api/client";
import { invalidateQueriesForWsEvent } from "../api/ws";
import type { InboxItemSummaryDto, PrRefreshStatus, RepositoryDto, WsServerEvent } from "../generated";
import { useUiStore } from "../store/uiStore";

export const refreshStatusKey = ["pr-refresh-status"] as const;
const idleMs = 6 * 60_000;

type RefreshEvent = Extract<WsServerEvent, { type: "pr_refreshed" }>;

// Defer list reordering and revision switches while a comment is being edited.
// Both WebSocket notifications and the disconnected HTTP fallback use this path.
export function useRefreshDelivery(enabled: boolean) {
  const client = useQueryClient();
  const deferred = useRef(new Map<string, RefreshEvent>());
  useEffect(() => {
    if (!enabled) return;
    const pending = deferred.current;
    const flush = () => {
      for (const event of pending.values()) invalidateQueriesForWsEvent(client, event);
      pending.clear();
    };
    document.addEventListener("focusout", flush);
    return () => {
      document.removeEventListener("focusout", flush);
      pending.clear();
    };
  }, [client, enabled]);

  return useCallback((event: RefreshEvent) => {
    if (!enabled) return;
    if (document.activeElement?.matches("textarea, [contenteditable=true]")) {
      deferred.current.set(event.payload.item_id ?? event.payload.repo_id, event);
    } else {
      invalidateQueriesForWsEvent(client, event);
    }
  }, [client, enabled]);
}

// This heartbeat carries demand only. Deadlines and GitHub requests are shared
// by every window connected to the daemon.
export function usePrRefresh(
  enabled: boolean,
  repos: RepositoryDto[],
  repoId: string | null,
  item: InboxItemSummaryDto | null,
  deliver: (event: RefreshEvent) => void,
) {
  const client = useQueryClient();
  const intervals = useUiStore((s) => s.preferences.refreshIntervals);
  const automatic = useUiStore((s) => s.preferences.autoRefresh);
  const active = useRef(item);
  useEffect(() => { active.current = item; }, [item]);
  useEffect(() => {
    if (!enabled || !automatic) return;
    const scope = repos.filter((r) => r.protocol === "github_pr" && (!repoId || r.id === repoId));
    if (!scope.length) return;
    const tickMs = intervals.active_seconds === 15 ? 5_000 : 10_000;
    let lastActivity = Date.now();
    let lastTick = 0;
    const pending = new Map<string, AbortController>();
    const staggered = new Set<number>();
    const tick = () => {
      const now = Date.now();
      if (document.hidden || now - lastActivity >= idleMs || now - lastTick < tickMs) return;
      lastTick = now;
      const poll = (repo: RepositoryDto) => {
        if (pending.has(repo.id) || document.hidden || Date.now() - lastActivity >= idleMs) return;
        const selected = active.current;
        const item_id = selected?.repo_id === repo.id && !selected.detail_pending ? selected.id : null;
        const controller = new AbortController();
        pending.set(repo.id, controller);
        void apiClient.refreshPrs(repo.id, { ...intervals, item_id }, controller.signal)
          .then((status) => {
            if (controller.signal.aborted) return;
            const previous = client.getQueryData<Record<string, PrRefreshStatus>>(refreshStatusKey);
            const old = previous?.[repo.id];
            if (!useUiStore.getState().wsConnected && status.last_success && old?.last_success !== status.last_success) {
              deliver({ type: "pr_refreshed", payload: { repo_id: repo.id, item_id: item_id ?? undefined } });
            }
            client.setQueryData(refreshStatusKey, {
              ...previous, [repo.id]: { ...status, last_success: status.last_success ?? old?.last_success ?? null },
            });
          })
          .catch(() => {
            // The API client records transport errors. Keep the last good data visible.
            if (!controller.signal.aborted) client.setQueryData<Record<string, PrRefreshStatus>>(refreshStatusKey, (old) => ({
              ...old, [repo.id]: { last_success: null, limit: null, remaining: null, spent: 0, paused_until: null, ...old?.[repo.id], failed: true },
            }));
          })
          .finally(() => pending.delete(repo.id));
      };
      // Prefer the active review and spread requests for other repositories
      // over the heartbeat so two slow repositories cannot monopolize all slots.
      for (const repo of scope) {
        if (scope.length === 1 || repo.id === active.current?.repo_id) {
          poll(repo);
        } else {
          const timer = window.setTimeout(() => {
            staggered.delete(timer);
            poll(repo);
          }, Math.random() * tickMs);
          staggered.add(timer);
        }
      }
    };
    const interact = () => {
      const resume = Date.now() - lastActivity >= idleMs;
      lastActivity = Date.now();
      if (resume) tick();
    };
    const arrive = () => {
      if (document.hidden) {
        for (const id of staggered) clearTimeout(id);
        staggered.clear();
        return;
      }
      lastActivity = Date.now();
      tick();
    };
    const events = ["keydown", "pointerdown", "pointermove", "wheel"];
    events.forEach((name) => window.addEventListener(name, interact, { passive: true }));
    document.addEventListener("visibilitychange", arrive);
    window.addEventListener("focus", arrive);
    const timer = window.setInterval(tick, tickMs);
    return () => {
      clearInterval(timer);
      for (const id of staggered) clearTimeout(id);
      for (const controller of pending.values()) controller.abort();
      events.forEach((name) => window.removeEventListener(name, interact));
      document.removeEventListener("visibilitychange", arrive);
      window.removeEventListener("focus", arrive);
    };
  }, [enabled, automatic, intervals, repos, repoId, client, deliver]);
}
