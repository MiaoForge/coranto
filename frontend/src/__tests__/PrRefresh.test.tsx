import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { invalidateQueriesForWsEvent, parseWsServerEvent, queryKeys } from "../api/ws";
import type { RepositoryDto } from "../generated";
import { usePrRefresh, useRefreshDelivery } from "../hooks/usePrRefresh";
import { useUiStore } from "../store/uiStore";
import { defaultIntervals, readIntervals } from "../utils/prRefresh";

const repos: RepositoryDto[] = [
  { id: "one", display_name: "One", slug: "org/one", protocol: "github_pr", created_at: 1, updated_at: 1 },
  { id: "two", display_name: "Two", slug: "list", protocol: "mailing_list", created_at: 1, updated_at: 1 },
];

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  useUiStore.getState().resetPreferences();
});

it("pauses demand while hidden or idle, resumes once and honors disabled refresh", async () => {
  vi.useFakeTimers();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const refresh = vi.spyOn(apiClient, "refreshPrs").mockResolvedValue({
    last_success: 100, limit: 5000, remaining: 4800, paused_until: null, spent: 1, failed: false,
  });
  const client = new QueryClient();
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const view = renderHook(() => usePrRefresh(true, repos, null, null, useRefreshDelivery(true)), { wrapper });
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  expect(refresh).toHaveBeenCalledExactlyOnceWith("one", { ...defaultIntervals, item_id: null }, expect.any(AbortSignal));
  hidden.mockReturnValue(true);
  await act(() => vi.advanceTimersByTimeAsync(30_000));
  expect(refresh).toHaveBeenCalledTimes(1);
  hidden.mockReturnValue(false);
  document.dispatchEvent(new Event("visibilitychange"));
  window.dispatchEvent(new Event("focus"));
  expect(refresh).toHaveBeenCalledTimes(2);
  await act(() => vi.advanceTimersByTimeAsync(360_000));
  refresh.mockClear();
  await act(() => vi.advanceTimersByTimeAsync(30_000));
  expect(refresh).not.toHaveBeenCalled();
  window.dispatchEvent(new Event("keydown"));
  expect(refresh).toHaveBeenCalledTimes(1);
  act(() => useUiStore.getState().updatePreferences({ autoRefresh: false }));
  await act(() => vi.advanceTimersByTimeAsync(30_000));
  expect(refresh).toHaveBeenCalledTimes(1);
  view.unmount();
});

it("rejects corrupted stored periods without losing valid choices", () => {
  expect(readIntervals({ personal_seconds: 60, active_seconds: 0, inbox_seconds: "1" }))
    .toEqual({ ...defaultIntervals, personal_seconds: 60 });
});

it("refreshes only local counts and page metadata for the changed repository", () => {
  const client = new QueryClient();
  const keys = [
    queryKeys.localLabels("one"), [...queryKeys.localPages("one"), {cursor: null}],
    queryKeys.localLabels("two"), ["pr-labels", "one"], ["pr-pages", "one"],
  ];
  for (const key of keys) client.setQueryData(key, {});
  invalidateQueriesForWsEvent(client, { type: "pr_refreshed", payload: { repo_id: "one" } });
  expect(keys.map(key => client.getQueryState(key)?.isInvalidated)).toEqual([true, true, false, false, false]);
});

it("refreshes the current discussion without invalidating drafts or unrelated items", () => {
  const client = new QueryClient();
  const event = parseWsServerEvent(JSON.stringify({ type: "pr_refreshed", payload: { repo_id: "one", item_id: "pr1" } }));
  if (!event) throw new Error("missing event");
  const keys = [queryKeys.inbox, queryKeys.itemDiscussion("pr1"), queryKeys.itemDiscussion("pr2"), ["draft", "pr1"]];
  for (const key of keys) client.setQueryData(key, {});
  invalidateQueriesForWsEvent(client, event);
  expect(keys.map((key) => client.getQueryState(key)?.isInvalidated)).toEqual([true, true, false, false]);
});

it("waits for comment editing to end before applying a background update", () => {
  const client = new QueryClient();
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const view = renderHook(() => useRefreshDelivery(true), { wrapper });
  const editor = document.createElement("textarea");
  document.body.appendChild(editor);
  editor.focus();
  client.setQueryData(queryKeys.inbox, {});
  view.result.current({ type: "pr_refreshed", payload: { repo_id: "one" } });
  expect(client.getQueryState(queryKeys.inbox)?.isInvalidated).toBe(false);
  editor.blur();
  expect(client.getQueryState(queryKeys.inbox)?.isInvalidated).toBe(true);
  editor.remove();
  view.unmount();
});
