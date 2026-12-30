import { tr, currentLocale } from "../i18n";
import { useEffect, useState } from "react";
import { Cloud, CloudOff, LoaderCircle, Plus } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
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
  const sync = useRepoSync((s) => s.recent[repoId]);
  const remote: PrPageRequest = {
    labels: [...new Set([...parsed.labels, ...labels])].sort(),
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
  const ready = text === raw && labels === filters.labels;
  const localOnly = sort === "diff_size" || sort === "readiness" || sort === "attention"
    || sort === "smallest" || sort === "title" || parsed.path || filters.conflict !== "any" || parsed.isConflict;
  if (busy && !scoped) return null;
  return (
    <PageStatus
      key={JSON.stringify([repoId, remote, sync?.synced_at])}
      repoId={repoId}
      scope={remote}
      ready={ready}
      enabled={scoped || sync?.status !== "cancelled"}
      localOnly={!!localOnly}
    />
  );
}

// Advancing a cursor imports rows into SQLite. Reopening a view only needs
// the head page, never a replay of all previously visited cursors.
function PageStatus({ repoId, scope, ready, enabled, localOnly }: {
  repoId: string;
  scope: PrPageRequest;
  ready: boolean;
  enabled: boolean;
  localOnly: boolean;
}) {
  const client = useQueryClient();
  const [trail, setTrail] = useState<{ cursors: string[]; count: number; total?: number }>({
    cursors: [], count: 0,
  });
  const remote = { ...scope, cursor: trail.cursors.at(-1) ?? null };
  const key = ["pr-pages", repoId, remote];
  const local = useQuery({
    queryKey: [...queryKeys.localPages(repoId), remote],
    queryFn: ({ signal }) => apiClient.cachedPrPage(repoId, remote, signal),
    enabled: ready,
    retry: false,
    staleTime: 60_000,
  });
  const query = useQuery({
    queryKey: key,
    staleTime: remote.cursor ? 30 * 60_000 : 5 * 60_000,
    retry: false,
    enabled: ready && enabled,
    queryFn: async ({ signal }) => {
      const page = await apiClient.loadPrPage(repoId, remote, signal);
      if (!signal.aborted && !page.cached) {
        await Promise.all([
          client.invalidateQueries({ queryKey: queryKeys.inbox }),
          client.invalidateQueries({ queryKey: queryKeys.localLabels(repoId) }),
          client.invalidateQueries({ queryKey: queryKeys.localPages(repoId) }),
        ]);
      }
      return page;
    },
  });
  const last = local.data && local.dataUpdatedAt > query.dataUpdatedAt ? local.data : query.data;
  const total = last?.total ?? trail.total;
  const count = trail.count + (last?.count ?? 0);
  const next = last?.next;
  const canAdvance = next && !trail.cursors.includes(next);
  const loading = !ready || query.isFetching;
  const actionClass = "inline-flex h-7 shrink-0 cursor-pointer items-center gap-1 rounded-lg bg-white/65 px-2.5 font-medium text-[#0058B3] transition-colors hover:bg-white focus-visible:ring-2 focus-visible:ring-blue-500";
  return (
    <div className="mx-2 mb-1.5 shrink-0 space-y-1 text-ui-meta text-[#545963]">
      <div className="flex min-h-7 items-center justify-between gap-2">
        <span
          role="status"
          className="flex min-w-0 items-center gap-1.5 tabular-nums"
          title={last ? tr("本次查询已加载 {0} 条{1}", count.toLocaleString(currentLocale()), last.cached ? tr("，最近一页来自缓存") : "") : undefined}
        >
          {ready && total !== undefined ? (
            <>{loading ? <LoaderCircle aria-label={tr("后台更新")} size={14} className="animate-spin" />
              : query.isError ? <CloudOff size={14} /> : <Cloud size={15} />}
              GitHub · {total.toLocaleString(currentLocale())} {tr("个 PR")}</>
          ) : loading ? (
            <><LoaderCircle size={14} className="animate-spin" />{tr("正在查询 GitHub…")}</>
          ) : query.isError ? (
            <><CloudOff size={14} />{tr("查询失败，显示本地结果")}</>
          ) : tr("显示本地缓存")}
        </span>
        {query.isFetching ? (
          <button
            type="button"
            className={actionClass}
            onClick={() => void client.cancelQueries({ queryKey: key })}
          >
            {tr("停止加载")}
          </button>
        ) : (
          ready &&
          (canAdvance || !query.data || query.isError) && (
            <button
              type="button"
              className={actionClass}
              onClick={() => {
                if (query.isError || !query.data || !canAdvance) void query.refetch();
                else setTrail({ cursors: [...trail.cursors, next], count, total });
              }}
            >
              {query.isError ? tr("重试") : query.data ? <><Plus size={13} />{tr("加载更多")}</> : tr("查询远端")}
            </button>
          )
        )}
      </div>
      {query.isError && (
        <div className="break-all text-[#9B392B]">{query.error.message}</div>
      )}
      {remote.labels.length > 0 && (
        <div className="truncate" title={remote.labels.join(" · ")}>
          {tr("标签 ·")} {remote.labels.join(" · ")}
        </div>
      )}
      {last?.limited && <div>{tr("搜索最多返回 1,000 条，请缩小范围")}</div>}
      {localOnly && <div>{tr("按已缓存条目筛选和排序")}</div>}
    </div>
  );
}
