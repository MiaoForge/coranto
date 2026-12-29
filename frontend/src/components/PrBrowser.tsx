import { useEffect, useState } from "react";
import {
  useInfiniteQuery,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { useUiStore } from "../store/uiStore";
import { useRepoSync } from "../store/repoSync";
import { parseSearchQualifiers } from "../utils/inboxFilter";
import type { PrPageRequest } from "../generated";

function useDebounced(value: string) {
  const [ready, setReady] = useState(value);
  useEffect(() => {
    const id = window.setTimeout(() => setReady(value), 350);
    return () => window.clearTimeout(id);
  }, [value]);
  return ready;
}

export function LabelPicker({ repoId }: { repoId?: string }) {
  const label = useUiStore((s) => s.queueFilters.label);
  const set = useUiStore((s) => s.setQueueFilters);
  const [focused, focus] = useState(false);
  const term = useDebounced(label.trim());
  const labels = useQuery({
    queryKey: ["pr-labels", repoId, term],
    enabled: !!repoId && focused && term === label.trim(),
    queryFn: ({ signal }) => apiClient.prLabels(repoId ?? "", term, signal),
    staleTime: 300000,
    retry: false,
  });
  return (
    <div
      className="relative"
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) focus(false);
      }}
    >
      <label className="flex items-center justify-between gap-2 text-[#424245]">
        标签
        <input
          aria-label="标签筛选"
          value={label}
          autoComplete="off"
          onFocus={() => focus(true)}
          onChange={(e) => {
            set({ label: e.target.value });
            focus(true);
          }}
          placeholder={repoId ? "查找仓库标签" : "例如 bug"}
          className="w-[164px] h-7 px-2 rounded-md border border-black/10 bg-[#F5F5F7] focus:bg-white"
        />
      </label>
      {repoId && focused && (
        <div className="mt-1 max-h-28 overflow-auto rounded-md border border-black/10 text-xs">
          {labels.isError ? (
            <div className="p-2">标签读取失败，可手动输入</div>
          ) : term !== label.trim() || labels.isLoading ? (
            <div className="p-2">查询标签…</div>
          ) : !labels.data?.length ? (
            <div className="p-2">没有匹配标签</div>
          ) : (
            labels.data.map((l) => (
              <button
                type="button"
                key={l.name}
                className="flex items-center gap-2 w-full px-2 py-1.5 hover:bg-blue-50 text-left"
                onClick={() => {
                  set({ label: l.name });
                  focus(false);
                }}
              >
                <span
                  className="h-2.5 w-2.5 rounded-full shrink-0 border border-black/10"
                  style={{ backgroundColor: "#" + l.color }}
                />
                <span className="break-all">{l.name}</span>
              </button>
            ))
          )}
        </div>
      )}
    </div>
  );
}

export function PrBrowser({ repoId, busy }: { repoId: string; busy: boolean }) {
  const filters = useUiStore((s) => s.queueFilters);
  const sort = useUiStore((s) => s.queueSort);
  const raw = useUiStore((s) => s.searchQuery);
  const text = useDebounced(raw);
  const label = useDebounced(filters.label.trim());
  const parsed = parseSearchQualifiers(text);
  const client = useQueryClient();
  const sync = useRepoSync((s) => s.recent[repoId]);
  const remote: PrPageRequest = {
    labels: [...parsed.labels, label].filter(Boolean),
    author: parsed.authors[0]?.replace(/^@/, "") || null,
    draft:
      parsed.isDraft ||
      (filters.draft === "any" ? null : filters.draft === "draft"),
    review: filters.review === "any" ? null : filters.review,
    checks:
      filters.checks === "any"
        ? parsed.checks.length === 1
          ? (parsed.checks[0] ?? null)
          : null
        : filters.checks,
    text: parsed.textQuery.trim() || null,
    number: parsed.prNumber ? Number(parsed.prNumber) : null,
    sort: sort === "created" || sort === "oldest" ? sort : null,
    cursor: null,
    refresh: false,
  };
  const scoped =
    remote.labels.length > 0 ||
    !!(
      remote.author ||
      remote.text ||
      remote.sort ||
      remote.number ||
      remote.review ||
      remote.checks ||
      remote.draft !== null
    );
  const key = ["pr-pages", repoId, remote, sync?.synced_at];
  const ready = text === raw && label === filters.label.trim();
  const query = useInfiniteQuery({
    queryKey: key,
    initialPageParam: "",
    staleTime: 300000,
    retry: false,
    enabled: ready && (scoped || (!busy && sync?.status !== "cancelled")),
    queryFn: async ({ pageParam, signal }) => {
      const page = await apiClient.loadPrPage(
        repoId,
        { ...remote, cursor: pageParam || null },
        signal,
      );
      if (!signal.aborted)
        await client.invalidateQueries({ queryKey: queryKeys.inbox });
      return page;
    },
    getNextPageParam: (last, _pages, _last, used) =>
      last.next && !used.includes(last.next) ? last.next : undefined,
  });
  const pages = query.data?.pages ?? [];
  const last = pages.at(-1);
  const count = pages.reduce((sum, p) => sum + p.count, 0);
  if (busy && !scoped) return null;
  return (
    <div className="mx-1 mb-2 shrink-0 text-ui-meta text-[#545963]">
      <div className="flex items-center justify-between gap-1">
        <span>
          {!ready || query.isFetching
            ? "正在查询 GitHub…"
            : query.isError
              ? "远端查询失败 · 保留本地结果"
              : last
                ? "远端已取 " +
                  count +
                  " / " +
                  last.total +
                  (last.cached ? " · 缓存" : " 条")
                : "显示本地缓存"}
        </span>
        {query.isFetching ? (
          <button
            className="text-[#0058B3]"
            onClick={() => void client.cancelQueries({ queryKey: key })}
          >
            停止加载
          </button>
        ) : (
          ready &&
          (query.hasNextPage || !last || query.isError) && (
            <button
              className="shrink-0 text-[#0058B3] font-medium"
              onClick={() =>
                void (query.hasNextPage
                  ? query.fetchNextPage()
                  : query.refetch())
              }
            >
              {query.isError ? "重试" : last ? "加载更多" : "查询远端"}
            </button>
          )
        )}
      </div>
      {query.isError && (
        <div className="break-all text-[#9B392B]">{query.error.message}</div>
      )}
      {remote.labels.length > 0 && (
        <div className="truncate" title={remote.labels.join(" · ")}>
          标签 · {remote.labels.join(" · ")}
        </div>
      )}
      {last?.limited && <div>搜索最多返回 1,000 条，请缩小范围</div>}
      {(sort === "diff_size" ||
        sort === "smallest" ||
        sort === "title" ||
        parsed.path ||
        filters.conflict !== "any" ||
        parsed.isConflict) && <div>按已缓存条目筛选和排序</div>}
    </div>
  );
}
