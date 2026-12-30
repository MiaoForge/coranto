import { useEffect, useState } from "react";
import { Cloud, CloudOff, LoaderCircle, Plus } from "lucide-react";
import {
  useInfiniteQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { useUiStore } from "../store/uiStore";
import { useRepoSync } from "../store/repoSync";
import { parseSearchQualifiers } from "../utils/inboxFilter";
import type { PrPageRequest } from "../generated";

function useDebounced<T>(value: T) {
  const [ready, setReady] = useState(value);
  useEffect(() => {
    const id = window.setTimeout(() => setReady(value), 350);
    return () => window.clearTimeout(id);
  }, [value]);
  return ready;
}

export function PrBrowser({ repoId, busy }: { repoId: string; busy: boolean }) {
  const filters = useUiStore((s) => s.queueFilters);
  const sort = useUiStore((s) => s.queueSort);
  const raw = useUiStore((s) => s.searchQuery);
  const text = useDebounced(raw);
  const labels = useDebounced(filters.labels);
  const parsed = parseSearchQualifiers(text);
  const client = useQueryClient();
  const sync = useRepoSync((s) => s.recent[repoId]);
  const remote: PrPageRequest = {
    labels: [...new Set([...parsed.labels, ...labels])],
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
  const ready = text === raw && labels === filters.labels;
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
  const loading = !ready || query.isFetching;
  const actionClass = "inline-flex h-7 shrink-0 cursor-pointer items-center gap-1 rounded-lg bg-white/65 px-2.5 font-medium text-[#0058B3] transition-colors hover:bg-white focus-visible:ring-2 focus-visible:ring-blue-500";
  return (
    <div className="mx-2 mb-1.5 shrink-0 space-y-1 text-ui-meta text-[#545963]">
      <div className="flex min-h-7 items-center justify-between gap-2">
        <span
          role="status"
          className="flex min-w-0 items-center gap-1.5 tabular-nums"
          title={last ? `本次查询已加载 ${count.toLocaleString("zh-CN")} 条${last.cached ? "，最近一页来自缓存" : ""}` : undefined}
        >
          {loading ? (
            <><LoaderCircle size={14} className="animate-spin" />正在查询 GitHub…</>
          ) : query.isError ? (
            <><CloudOff size={14} />查询失败，显示本地结果</>
          ) : last ? (
            <><Cloud size={15} />GitHub · {last.total.toLocaleString("zh-CN")} 个 PR</>
          ) : "显示本地缓存"}
        </span>
        {query.isFetching ? (
          <button
            type="button"
            className={actionClass}
            onClick={() => void client.cancelQueries({ queryKey: key })}
          >
            停止加载
          </button>
        ) : (
          ready &&
          (query.hasNextPage || !last || query.isError) && (
            <button
              type="button"
              className={actionClass}
              onClick={() =>
                void (query.hasNextPage
                  ? query.fetchNextPage()
                  : query.refetch())
              }
            >
              {query.isError ? "重试" : last ? <><Plus size={13} />加载更多</> : "查询远端"}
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
        sort === "readiness" ||
        sort === "attention" ||
        sort === "smallest" ||
        sort === "title" ||
        parsed.path ||
        filters.conflict !== "any" ||
        parsed.isConflict) && <div>按已缓存条目筛选和排序</div>}
    </div>
  );
}
