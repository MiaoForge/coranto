import { useEffect, useRef } from "react";
import { GitPullRequest, Mail, Search, X } from "lucide-react";
import type {
  InboxItemSummaryDto,
  PinnedRepoTileDto,
  SyncStatus,
  TriageAction,
} from "../generated";
import { type QueueTriageFilter, useUiStore } from "../store/uiStore";

interface QueueDrawerProps {
  tiles: ReadonlyArray<PinnedRepoTileDto>;
  items: ReadonlyArray<InboxItemSummaryDto>;
  total: number;
  hasMore: boolean;
  isLoading: boolean;
  isLoadingMore: boolean;
  errorMessage: string | null;
  onLoadMore: () => void;
  onTriage: (itemId: string, action: TriageAction, snoozeUntil?: number) => void;
}

const DEFAULT_SNOOZE_SECONDS = 4 * 3600;

const TRIAGE_TABS: ReadonlyArray<{ id: QueueTriageFilter; label: string }> = [
  { id: "active", label: "活跃" },
  { id: "snoozed", label: "稍后" },
  { id: "muted", label: "静音" },
  { id: "archived", label: "归档" },
];

function isActivelySnoozed(item: InboxItemSummaryDto, nowUnixSecs: number): boolean {
  if (item.triage_state !== "snoozed") {
    return false;
  }
  return item.snooze_until === undefined || item.snooze_until > nowUnixSecs;
}

function syncDotClass(status: SyncStatus, failingChecks: number): string {
  if (status === "failed" || failingChecks > 0) {
    return "bg-[#FF3B30]";
  }
  if (status === "running") {
    return "bg-[#0071E3]";
  }
  return "bg-[#34C759]";
}

function itemDotClass(item: InboxItemSummaryDto): string {
  const ci = item.ci_summary?.toLowerCase() ?? "";
  if (ci.includes("fail") || ci.includes("error")) {
    return "bg-[#FF3B30]";
  }
  if (item.role === "to_review") {
    return "bg-[#0071E3]";
  }
  return "bg-[#34C759]";
}

function formatCompactTime(unixSecs: number): string {
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - unixSecs);
  if (diff < 60) {
    return "刚刚";
  }
  if (diff < 3600) {
    return `${Math.floor(diff / 60)}m`;
  }
  if (diff < 86_400) {
    return `${Math.floor(diff / 3600)}h`;
  }
  return `${Math.floor(diff / 86_400)}d`;
}

function compactRevision(item: InboxItemSummaryDto): string {
  if (item.protocol === "github_pr") {
    const rev = item.latest_revision;
    const pr = item.external_id.startsWith("pr:")
      ? `#${item.external_id.slice(3)}`
      : item.external_id;
    return `${pr} · ${rev.slice(0, 7)}`;
  }
  return item.latest_revision;
}

export function QueueDrawer({
  tiles,
  items,
  total,
  hasMore,
  isLoading,
  isLoadingMore,
  errorMessage,
  onLoadMore,
  onTriage,
}: QueueDrawerProps) {
  const selectedView = useUiStore((s) => s.selectedView);
  const triageFilter = useUiStore((s) => s.triageFilter);
  const selectedRepoId = useUiStore((s) => s.selectedRepoId);
  const selectedItemId = useUiStore((s) => s.selectedItemId);
  const drawerCollapsed = useUiStore((s) => s.drawerCollapsed);
  const searchQuery = useUiStore((s) => s.searchQuery);

  const setTriageFilter = useUiStore((s) => s.setTriageFilter);
  const toggleRepoFilter = useUiStore((s) => s.toggleRepoFilter);
  const clearRepoFilter = useUiStore((s) => s.clearRepoFilter);
  const setSelectedItemId = useUiStore((s) => s.setSelectedItemId);
  const setSearchQuery = useUiStore((s) => s.setSearchQuery);

  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());

  useEffect(() => {
    if (!selectedItemId || drawerCollapsed) {
      return;
    }
    const el = rowRefs.current.get(selectedItemId);
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "nearest" });
    }
  }, [selectedItemId, drawerCollapsed]);

  if (drawerCollapsed) {
    return null;
  }

  const nowUnixSecs = Math.floor(Date.now() / 1000);
  const activeTile = tiles.find((t) => t.repo_id === selectedRepoId) ?? null;
  const heading =
    triageFilter === "archived"
      ? "已归档条目"
      : triageFilter === "snoozed"
        ? "稍后处理"
        : triageFilter === "muted"
          ? "已静音线程"
          : activeTile
            ? activeTile.display_name
            : selectedView === "to_review"
              ? "待我评审"
              : selectedView === "authored"
                ? "我提交的"
                : "全部信箱";

  const actionItems =
    triageFilter === "active"
      ? items.filter((item) => item.role !== "watching")
      : [];
  const watchingItems =
    triageFilter === "active"
      ? items.filter((item) => item.role === "watching")
      : [];

  const renderRow = (item: InboxItemSummaryDto) => {
    const selected = item.id === selectedItemId;
    const isMuted = item.triage_state === "muted";
    const isSnoozed = isActivelySnoozed(item, nowUnixSecs);
    const isArchived = item.triage_state === "archived";

    return (
      <div
        key={item.id}
        ref={(node) => {
          if (node) {
            rowRefs.current.set(item.id, node);
          } else {
            rowRefs.current.delete(item.id);
          }
        }}
        role="option"
        aria-selected={selected}
        className={`queue-row group ${selected ? "selected" : ""} ${isMuted ? "opacity-65" : ""}`}
        onClick={(e) => {
          if (e.target instanceof Element && e.target.closest("button")) {
            return;
          }
          setSelectedItemId(item.id);
        }}
      >
        <div className="row-title text-[12.5px] font-medium text-[#1D1D1F] leading-[1.4] line-clamp-2 pr-1">
          {item.title}
        </div>
        <div className="mt-1.5 flex items-center justify-between gap-1.5 text-[11px] text-[#86868B]">
          <span className="truncate flex items-center gap-1 min-w-0">
            {item.protocol === "github_pr" ? (
              <GitPullRequest className="w-3 h-3 shrink-0 text-[#86868B]" />
            ) : (
              <Mail className="w-3 h-3 shrink-0 text-[#86868B]" />
            )}
            <span className="truncate">
              {selectedRepoId ? "" : `${item.repo_display_name} · `}
              <span className="font-mono-code text-[10.5px]">
                {compactRevision(item)}
              </span>
            </span>
          </span>

          <div className="flex items-center gap-1 shrink-0 group-hover:hidden">
            {isSnoozed && (
              <span className="text-[10px] text-[#B25E00]" title="已稍后处理">
                稍后
              </span>
            )}
            {isMuted && (
              <span className="text-[10px] text-[#86868B]" title="已静音线程">
                静音
              </span>
            )}
            <span>{formatCompactTime(item.updated_at)}</span>
            <span
              className={`w-[6px] h-[6px] rounded-full ${itemDotClass(item)}`}
            />
          </div>

          <div className="hidden group-hover:flex items-center gap-1 shrink-0">
            {isArchived || triageFilter === "archived" ? (
              <button
                type="button"
                className="px-1.5 py-0.5 rounded bg-[#0071E3]/10 text-[10px] text-[#0071E3] font-medium cursor-pointer"
                onClick={() => onTriage(item.id, "restore")}
              >
                恢复到信箱
              </button>
            ) : (
              <>
                <button
                  type="button"
                  className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-black/[0.10] text-[10px] text-[#424245] cursor-pointer"
                  onClick={() =>
                    onTriage(
                      item.id,
                      isSnoozed ? "restore" : "snooze",
                      isSnoozed
                        ? undefined
                        : Math.floor(Date.now() / 1000) + DEFAULT_SNOOZE_SECONDS,
                    )
                  }
                >
                  {isSnoozed ? "取消稍后" : "稍后"}
                </button>
                <button
                  type="button"
                  className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-black/[0.10] text-[10px] text-[#424245] cursor-pointer"
                  onClick={() =>
                    onTriage(item.id, isMuted ? "restore" : "mute")
                  }
                >
                  {isMuted ? "取消静音" : "静音"}
                </button>
                <button
                  type="button"
                  className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-[#0071E3]/15 hover:text-[#0071E3] text-[10px] text-[#424245] cursor-pointer"
                  onClick={() => onTriage(item.id, "archive")}
                >
                  归档
                </button>
              </>
            )}
          </div>
        </div>
        {item.search_snippet && (
          <div className="mt-1 text-[11px] text-[#6E6E73] line-clamp-1">
            {item.search_snippet}
          </div>
        )}
      </div>
    );
  };

  return (
    <aside
      aria-label="队列抽屉"
      className="w-[248px] shrink-0 flex flex-col h-full select-none pr-0.5"
    >
      <div className="h-[42px] px-2 flex items-center justify-between shrink-0">
        <span className="text-[13px] font-semibold tracking-[-0.015em] text-[#1D1D1F] truncate">
          {heading}
        </span>
        {selectedRepoId ? (
          <button
            type="button"
            className="text-[11px] font-medium text-[#0071E3] hover:underline shrink-0 cursor-pointer"
            onClick={clearRepoFilter}
          >
            全部仓库
          </button>
        ) : (
          <span className="text-[11px] text-[#86868B] tabular-nums">{total}</span>
        )}
      </div>

      {tiles.length > 0 && (
        <div
          aria-label="固定仓库"
          className="grid grid-cols-2 gap-1.5 px-1 pb-2.5 shrink-0"
        >
          {tiles.slice(0, 4).map((tile) => {
            const active = selectedRepoId === tile.repo_id;
            const TileIcon =
              tile.protocol === "github_pr" ? GitPullRequest : Mail;
            return (
              <button
                key={tile.repo_id}
                type="button"
                aria-pressed={active}
                className={`arc-tile ${active ? "active" : ""}`}
                onClick={() => toggleRepoFilter(tile.repo_id)}
              >
                <div className="flex items-center justify-between mb-1.5">
                  <TileIcon
                    className={`w-3.5 h-3.5 ${active ? "text-[#0071E3]" : "text-[#6E6E73]"}`}
                  />
                  <span
                    className={`w-[6px] h-[6px] rounded-full ${syncDotClass(tile.sync_status, tile.failing_checks_count)}`}
                    title={`同步状态: ${tile.sync_status}`}
                  />
                </div>
                <div className="flex items-baseline justify-between gap-1">
                  <span
                    className={`text-[12px] font-semibold truncate ${active ? "text-[#0058B3]" : "text-[#1D1D1F]"}`}
                  >
                    {tile.display_name}
                  </span>
                  <span className="text-[10.5px] text-[#86868B] tabular-nums">
                    {tile.active_count}
                  </span>
                </div>
              </button>
            );
          })}
        </div>
      )}

      <div className="px-1 pb-2 shrink-0">
        <div className="relative flex items-center">
          <Search className="w-3.5 h-3.5 text-[#86868B] absolute left-2.5 pointer-events-none" />
          <input
            type="search"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="检索补丁 / PR / 正文…"
            aria-label="检索收件箱"
            className="w-full h-[30px] pl-8 pr-7 rounded-[8px] bg-white/60 border border-black/[0.06] text-[12px] text-[#1D1D1F] placeholder:text-[#86868B] outline-none focus:bg-white focus:border-[#0071E3]/45 transition-colors"
          />
          {searchQuery.length > 0 && (
            <button
              type="button"
              aria-label="清空检索"
              className="absolute right-2 text-[#86868B] hover:text-[#1D1D1F] cursor-pointer"
              onClick={() => setSearchQuery("")}
            >
              <X className="w-3 h-3" />
            </button>
          )}
        </div>
      </div>

      <div
        role="tablist"
        aria-label="队列状态筛选"
        className="px-1 pb-2 flex items-center gap-1 shrink-0"
      >
        {TRIAGE_TABS.map((tab) => {
          const active = triageFilter === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`flex-1 py-1 rounded-[6px] text-[11px] font-medium transition-colors cursor-pointer ${
                active
                  ? "bg-white text-[#1D1D1F] shadow-[0_1px_2px_rgba(15,23,42,0.08)]"
                  : "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-white/40"
              }`}
              onClick={() => setTriageFilter(tab.id)}
            >
              {tab.label}
            </button>
          );
        })}
      </div>

      <div className="mx-2 mb-2 h-[1px] bg-black/[0.06] shrink-0" />

      <div
        role="listbox"
        aria-label="补丁与 PR 队列"
        className="flex-1 overflow-y-auto px-1 pb-2 space-y-3.5"
      >
        {isLoading && (
          <div className="px-3 py-6 text-center text-[12px] text-[#86868B]">
            正在读取队列…
          </div>
        )}

        {!isLoading && errorMessage && (
          <div className="px-3 py-4 rounded-[9px] bg-[#FFF3F2] border border-[#CF222E]/15 text-[12px] text-[#7C1D24]">
            {errorMessage}
          </div>
        )}

        {!isLoading && !errorMessage && items.length === 0 && (
          <div className="px-3 py-8 text-center text-[12px] text-[#86868B]">
            {triageFilter === "archived"
              ? "暂无已归档条目"
              : triageFilter === "snoozed"
                ? "暂无稍后处理条目"
                : triageFilter === "muted"
                  ? "暂无已静音条目"
                  : searchQuery.trim()
                    ? "未找到匹配条目"
                    : "当前筛选下暂无条目"}
          </div>
        )}

        {!isLoading &&
          !errorMessage &&
          triageFilter !== "active" &&
          items.length > 0 && (
            <div>
              <div className="px-2.5 pb-1.5 text-[10.5px] font-semibold uppercase tracking-[0.05em] text-[#8E8E93]">
                {triageFilter === "archived"
                  ? "已归档"
                  : triageFilter === "snoozed"
                    ? "稍后处理"
                    : "已静音"}
              </div>
              <div className="space-y-1">{items.map(renderRow)}</div>
            </div>
          )}

        {!isLoading &&
          !errorMessage &&
          triageFilter === "active" &&
          actionItems.length > 0 && (
            <div>
              <div className="px-2.5 pb-1.5 text-[10.5px] font-semibold uppercase tracking-[0.05em] text-[#8E8E93]">
                需要处理
              </div>
              <div className="space-y-1">{actionItems.map(renderRow)}</div>
            </div>
          )}

        {!isLoading &&
          !errorMessage &&
          triageFilter === "active" &&
          watchingItems.length > 0 && (
            <div>
              <div className="px-2.5 pb-1.5 text-[10.5px] font-semibold uppercase tracking-[0.05em] text-[#8E8E93]">
                关注中
              </div>
              <div className="space-y-1">{watchingItems.map(renderRow)}</div>
            </div>
          )}

        {!isLoading && hasMore && (
          <div className="pt-1 px-1">
            <button
              type="button"
              disabled={isLoadingMore}
              className="w-full py-1.5 rounded-[8px] bg-white/60 hover:bg-white border border-black/[0.06] text-[11.5px] font-medium text-[#1D1D1F] transition-colors cursor-pointer disabled:opacity-60"
              onClick={onLoadMore}
            >
              {isLoadingMore ? "正在加载…" : "加载更多"}
            </button>
          </div>
        )}
      </div>
    </aside>
  );
}
