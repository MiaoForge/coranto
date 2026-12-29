import { StorageBar } from "./StorageBar";
import {LabelPicker,PrBrowser} from "./PrBrowser";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowUpDown,
  Bookmark,
  CheckCircle2,
  ChevronDown,
  Clock,
  Filter,
  GitPullRequest,
  GitPullRequestDraft,
  Mail,
  RefreshCw,
  Search,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import type {
  InboxItemSummaryDto,
  PinnedRepoTileDto,
  RepositoryDto,
  SyncStatus,
  TriageAction,
} from "../generated";
import { type QueueTriageFilter, useUiStore } from "../store/uiStore";
import {
  BUILT_IN_SAVED_VIEWS,
  type QueueChecksFilter,
  type QueueConflictFilter,
  type QueueDraftFilter,
  type QueueReviewFilter,
  type QueueSortField,
  type SavedInboxView,
  buildQueueSections,
  countActiveFilters,
  resolveItemChecksState,
  resolveItemDraft,
  resolveItemReviewStatus,
  resolvePrNumber,
} from "../utils/inboxFilter";

interface QueueDrawerProps {
  tiles: ReadonlyArray<PinnedRepoTileDto>;
  repos: ReadonlyArray<RepositoryDto>;
  items: ReadonlyArray<InboxItemSummaryDto>;
  total: number;
  isLoading: boolean;
  isSyncing: boolean;
  progress?: string;
  page?: number;
  pageCount?: number;
  onPageChange?: (page: number) => void;
  pageSize?: number;
  onPageSizeChange?: (size: number) => void;
  errorMessage: string | null;
  onTriage: (itemId: string, action: TriageAction, snoozeUntil?: number) => void;
  onRefresh: () => void;
}

const DEFAULT_SNOOZE_SECONDS = 4 * 3600;

const TRIAGE_TABS: ReadonlyArray<{ id: QueueTriageFilter; label: string }> = [
  { id: "active", label: "活跃" },
  { id: "snoozed", label: "稍后" },
  { id: "muted", label: "静音" },
  { id: "archived", label: "归档" },
];

const SORT_OPTIONS: ReadonlyArray<{ id: QueueSortField; label: string }> = [
  { id: "updated", label: "最近更新" },
  { id: "created", label: "最新创建" },
  { id: "oldest", label: "最早创建" },
  { id: "diff_size", label: "改动最多" },
  { id: "smallest", label: "改动最少" },
  { id: "title", label: "标题" },
];

function isActivelySnoozed(
  item: InboxItemSummaryDto,
  nowUnixSecs: number,
): boolean {
  if (item.triage_state !== "snoozed") {
    return false;
  }
  return item.snooze_until === undefined || item.snooze_until > nowUnixSecs;
}

function syncDotClass(status: SyncStatus, failingChecks: number): string {
  if (status === "cancelled") return "bg-[#8E8E93]";
  if (status === "failed" || failingChecks > 0) {
    return "bg-[#FF3B30]";
  }
  if (status === "running") {
    return "bg-[#0071E3]";
  }
  return "bg-[#34C759]";
}

function itemDotClass(item: InboxItemSummaryDto): string {
  const checks = resolveItemChecksState(item);
  if (checks === "failing") {
    return "bg-[#FF3B30]";
  }
  if (checks === "running") {
    return "bg-[#FF9500]";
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

function renderChecksBadge(item: InboxItemSummaryDto) {
  const state = resolveItemChecksState(item);
  const total = item.checks_total ?? 0;
  const passed = item.checks_passed ?? 0;
  const countText = total > 0 ? ` ${passed}/${total}` : "";

  if (state === "passing") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#34C759]/12 text-[#1A7F37] text-ui-meta font-medium tabular-nums">
        <CheckCircle2 className="w-2.5 h-2.5 shrink-0" />
        <span title={`Checks passing${countText}`}><span className="sr-only">Checks passing</span>{countText || "CI"}</span>
      </span>
    );
  }
  if (state === "failing") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#FF3B30]/12 text-[#CF222E] text-ui-meta font-medium tabular-nums">
        <XCircle className="w-2.5 h-2.5 shrink-0" />
        <span title={`Checks failing${countText}`}><span className="sr-only">Checks failing</span>{countText || "CI"}</span>
      </span>
    );
  }
  if (state === "running") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#FF9500]/14 text-[#9A5200] text-ui-meta font-medium tabular-nums">
        <Clock className="w-2.5 h-2.5 shrink-0" />
        <span title={`Checks running${countText}`}><span className="sr-only">Checks running</span>{countText || "CI"}</span>
      </span>
    );
  }
  return null;
}

function renderReviewBadge(item: InboxItemSummaryDto) {
  const reviewStatus = resolveItemReviewStatus(item);
  const approvals = item.approval_count ?? 0;
  if (reviewStatus === "approved") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#34C759]/12 text-[#1A7F37] text-ui-meta font-medium tabular-nums">
        已批准{approvals > 0 ? ` (${approvals})` : ""}
      </span>
    );
  }
  if (reviewStatus === "changes_requested") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#FF9500]/14 text-[#9A5200] text-ui-meta font-medium">
        需要修改
      </span>
    );
  }
  if (reviewStatus === "review_required") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#0071E3]/10 text-[#0058B3] text-ui-meta font-medium">
        待评审
      </span>
    );
  }
  return null;
}

export function QueueDrawer({
  tiles,
  repos,
  items,
  total,
  isLoading,
  isSyncing,
  progress,
  page = 1,
  pageCount = 1,
  onPageChange,
  pageSize,
  onPageSizeChange,
  errorMessage,
  onTriage,
  onRefresh,
}: QueueDrawerProps) {
  const selectedView = useUiStore((s) => s.selectedView);
  const triageFilter = useUiStore((s) => s.triageFilter);
  const selectedRepoId = useUiStore((s) => s.selectedRepoId);
  const repoScope = selectedRepoId ? repos.find(r=>r.id===selectedRepoId) : repos.length===1 ? repos[0] : undefined;
  const githubId = repoScope?.protocol==="github_pr"?repoScope.id:undefined;
  const selectedItemId = useUiStore((s) => s.selectedItemId);
  const drawerCollapsed = useUiStore((s) => s.drawerCollapsed);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const queueSort = useUiStore((s) => s.queueSort);
  const queueFilters = useUiStore((s) => s.queueFilters);
  const savedViews = useUiStore((s) => s.savedViews);
  const activeSavedViewId = useUiStore((s) => s.activeSavedViewId);

  const setTriageFilter = useUiStore((s) => s.setTriageFilter);
  const toggleRepoFilter = useUiStore((s) => s.toggleRepoFilter);
  const setSelectedRepoId = useUiStore((s) => s.setSelectedRepoId);
  const clearRepoFilter = useUiStore((s) => s.clearRepoFilter);
  const setSelectedItemId = useUiStore((s) => s.setSelectedItemId);
  const setSearchQuery = useUiStore((s) => s.setSearchQuery);
  const setQueueSort = useUiStore((s) => s.setQueueSort);
  const setQueueFilters = useUiStore((s) => s.setQueueFilters);
  const clearQueueFilters = useUiStore((s) => s.clearQueueFilters);
  const saveCustomView = useUiStore((s) => s.saveCustomView);
  const deleteCustomView = useUiStore((s) => s.deleteCustomView);
  const applySavedView = useUiStore((s) => s.applySavedView);

  const [filtersOpen, setFiltersOpen] = useState(false);
  const [viewsOpen, setViewsOpen] = useState(false);
  const compact = useUiStore((s) => s.preferences.compactQueueRows);
  const activeTab = useUiStore((s) => s.activeTab);
  useEffect(() => {
    setViewsOpen(false);
    setFiltersOpen(false);
  }, [activeTab]);

  const toolbarRef = useRef<HTMLDivElement>(null);
  const overlayOpen = useUiStore((s) =>
    s.commandPaletteOpen || s.shortcutsOpen || s.settingsOpen ||
    s.publishPlaceholderOpen || s.authPromptOpen,
  );
  useEffect(() => {
    if (!filtersOpen && !viewsOpen) return;
    const close = () => {
      setViewsOpen(false);
      setFiltersOpen(false);
    };
    if (overlayOpen || drawerCollapsed) {
      close();
      return;
    }
    const outside = (event: Event) => {
      if (event.target instanceof Node && !toolbarRef.current?.contains(event.target)) close();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      toolbarRef.current?.querySelector<HTMLButtonElement>('button[aria-expanded="true"]')?.focus();
      close();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    window.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      window.removeEventListener("keydown", escape);
    };
  }, [filtersOpen, viewsOpen, overlayOpen, drawerCollapsed]);
  const [newViewName, setNewViewName] = useState("");

  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const allSavedViews = useMemo<ReadonlyArray<SavedInboxView>>(
    () => [...BUILT_IN_SAVED_VIEWS, ...savedViews],
    [savedViews],
  );
  const activeFilterCount = countActiveFilters(queueFilters);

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
  const activeRepo = repos.find((r) => r.id === selectedRepoId) ?? null;
  const heading =
    triageFilter === "archived"
      ? "已归档条目"
      : triageFilter === "snoozed"
        ? "稍后处理"
        : triageFilter === "muted"
          ? "已静音线程"
          : selectedView === "involved" ? "与我相关"
          : activeTile
            ? activeTile.display_name
            : activeRepo
              ? activeRepo.display_name
              : selectedView === "to_review"
                ? "待我评审"
                : selectedView === "authored"
                  ? "我提交的"
                  : "全部信箱";

  const personal = selectedView === "involved";
  const sections = personal ? [] : buildQueueSections(items, triageFilter);
  function relationship(item: InboxItemSummaryDto) {
    if (!personal) return null;
    const authored = item.role === "authored";
    const requested = item.role === "to_review" || item.review_requested_for_me;
    const tone = authored ? "bg-violet-50 text-violet-800" : requested ? "bg-blue-50 text-blue-800" : "bg-slate-100 text-slate-700";
    return <span className={"shrink-0 rounded px-1.5 py-px text-ui-meta font-medium " + tone}>
      {authored ? "我提交的" : requested ? "待我评审" : "我参与的"}
    </span>;
  }

  const handleSaveView = () => {
    const created = saveCustomView(newViewName);
    if (created) {
      setNewViewName("");
      setViewsOpen(false);
    }
  };

  const renderTriageActions = (
    item: InboxItemSummaryDto,
    isSnoozed: boolean,
    isMuted: boolean,
    isArchived: boolean,
  ) => (
    <div className="hidden group-hover:flex items-center gap-1 shrink-0">
      {isArchived || triageFilter === "archived" ? (
        <button
          type="button"
          className="px-1.5 py-0.5 rounded bg-[#0071E3]/10 text-[11px] text-[#0071E3] font-medium cursor-pointer"
          onClick={() => onTriage(item.id, "restore")}
        >
          恢复到信箱
        </button>
      ) : (
        <>
          <button
            type="button"
            className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-black/[0.10] text-[11px] text-[#424245] cursor-pointer"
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
            className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-black/[0.10] text-[11px] text-[#424245] cursor-pointer"
            onClick={() => onTriage(item.id, isMuted ? "restore" : "mute")}
          >
            {isMuted ? "取消静音" : "静音"}
          </button>
          <button
            type="button"
            className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-[#0071E3]/15 hover:text-[#0071E3] text-[11px] text-[#424245] cursor-pointer"
            onClick={() => onTriage(item.id, "archive")}
          >
            归档
          </button>
        </>
      )}
    </div>
  );

  const renderPrRow = (item: InboxItemSummaryDto) => {
    const selected = item.id === selectedItemId;
    const isMuted = item.triage_state === "muted";
    const isSnoozed = isActivelySnoozed(item, nowUnixSecs);
    const isArchived = item.triage_state === "archived";
    const isDraft = resolveItemDraft(item);
    const hasConflicts = item.has_conflicts === true;
    const prNumber = resolvePrNumber(item);
    const labels = item.labels ?? [];
    const additions = item.additions;
    const deletions = item.deletions;
    const hasDiffStats = additions !== undefined || deletions !== undefined;
    const checksBadge = renderChecksBadge(item);
    const reviewBadge = renderReviewBadge(item);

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
        <div className="flex items-start gap-1.5">
          <span
            className="mt-[2px] shrink-0"
            title={hasConflicts ? "存在合并冲突" : isDraft ? "草稿 PR" : "Open PR"}
          >
            {hasConflicts ? (
              <AlertTriangle className="w-3.5 h-3.5 text-[#CF222E]" />
            ) : isDraft ? (
              <GitPullRequestDraft className="w-3.5 h-3.5 text-[#6E6E73]" />
            ) : (
              <GitPullRequest className="w-3.5 h-3.5 text-[#1A7F37]" />
            )}
          </span>
          <div className="min-w-0 flex-1">
            <div title={item.title} className="row-title text-ui font-medium text-[#1D1D1F] leading-[1.35] line-clamp-2">
              {item.title}
            </div>
          </div>
        </div>

        <div className="mt-1 flex items-center justify-between gap-1.5 text-ui-meta text-[#606067]">
          <span className="truncate min-w-0" title={`${item.author_name} · ${item.repo_slug}`}>
            <span className="text-[#424245]">{item.author_name}</span>
            <span> · </span>
            <span className="font-mono-code text-ui-meta">{item.repo_slug}</span>
          </span>

          <div className="flex items-center gap-1 shrink-0 group-hover:hidden">
            {isSnoozed && (
              <span className="text-[11px] text-[#B25E00]" title="已稍后处理">
                稍后
              </span>
            )}
            {isMuted && (
              <span className="text-ui-meta text-[#606067]" title="已静音线程">
                静音
              </span>
            )}
            <span className="tabular-nums">{formatCompactTime(item.updated_at)}</span>
            <span className={`w-[6px] h-[6px] rounded-full ${itemDotClass(item)}`} />
          </div>

          {renderTriageActions(item, isSnoozed, isMuted, isArchived)}
        </div>

        {(prNumber !== null ||
          isDraft ||
          hasConflicts ||
          labels.length > 0 ||
          checksBadge !== null ||
          reviewBadge !== null ||
          hasDiffStats) && (
          <div className="mt-1 flex flex-wrap items-center gap-1">
            {relationship(item)}
            {isDraft && (
              <span className="px-1.5 py-[1px] rounded bg-black/[0.06] text-[#424245] text-ui-meta font-medium">
                Draft
              </span>
            )}
            {hasConflicts && (
              <span className="px-1.5 py-[1px] rounded bg-[#FF3B30]/12 text-[#CF222E] text-ui-meta font-medium">
                冲突
              </span>
            )}
            {reviewBadge}
            {checksBadge}
            {hasDiffStats && (
              <span className="inline-flex items-center gap-1 font-mono-code text-ui-meta tabular-nums px-1 py-[1px] rounded bg-black/[0.035]">
                <span className="text-[#1A7F37]">+{additions ?? 0}</span>
                <span className="text-[#CF222E]">-{deletions ?? 0}</span>
              </span>
            )}
            {prNumber !== null && (
              <span className="ml-auto font-mono-code text-ui-meta font-medium text-[#606067]">
                #{prNumber}
              </span>
            )}
            {labels.length > 0 && (
              <div className="flex w-full min-w-0 items-center gap-1 leading-[1.25]">
                {labels.slice(0, 3).map((label) => (
                  <span
                    key={label}
                    className="px-1.5 py-[1px] rounded-full bg-[#0071E3]/8 text-[#0058B3] text-ui-meta font-medium max-w-[116px] truncate"
                    title={label}
                  >
                    {label}
                  </span>
                ))}
                {labels.length > 3 && (
                  <span className="shrink-0 text-ui-meta text-[#606067] tabular-nums" title={labels.slice(3).join(", ")}>
                    +{labels.length - 3}
                  </span>
                )}
              </div>
            )}
          </div>
        )}

        {item.search_snippet && (
          <div className="mt-1 text-[11px] text-[#6E6E73] line-clamp-1">
            {item.search_snippet}
          </div>
        )}
      </div>
    );
  };

  const renderMailRow = (item: InboxItemSummaryDto) => {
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
        <div title={item.title} className="row-title text-ui font-medium text-[#1D1D1F] leading-[1.4] line-clamp-2 pr-1">
          {item.title}
        </div>
        <div className="mt-1.5 flex items-center justify-between gap-1.5 text-ui-meta text-[#606067]">
          <span className="truncate flex items-center gap-1 min-w-0">
            {relationship(item)}
            <Mail className="w-3 h-3 shrink-0 text-[#606067]" />
            <span className="truncate">
              {selectedRepoId ? "" : `${item.repo_display_name} · `}
              <span className="font-mono-code text-ui-meta">
                {item.latest_revision}
              </span>
            </span>
          </span>

          <div className="flex items-center gap-1 shrink-0 group-hover:hidden">
            {isSnoozed && (
              <span className="text-[11px] text-[#B25E00]" title="已稍后处理">
                稍后
              </span>
            )}
            {isMuted && (
              <span className="text-ui-meta text-[#606067]" title="已静音线程">
                静音
              </span>
            )}
            <span>{formatCompactTime(item.updated_at)}</span>
            <span
              className={`w-[6px] h-[6px] rounded-full ${itemDotClass(item)}`}
            />
          </div>

          {renderTriageActions(item, isSnoozed, isMuted, isArchived)}
        </div>
        {item.search_snippet && (
          <div className="mt-1 text-[11px] text-[#6E6E73] line-clamp-1">
            {item.search_snippet}
          </div>
        )}
      </div>
    );
  };

  const renderRow = (item: InboxItemSummaryDto) =>
    item.protocol === "github_pr" ? renderPrRow(item) : renderMailRow(item);

  return (
    <aside
      aria-label="队列抽屉"
      data-compact={compact}
      className="w-[272px] lg:w-[288px] xl:w-[clamp(320px,17.5vw,360px)] shrink-0 flex flex-col h-full select-none pr-0.5"
    >
      <div className="h-[42px] px-2 flex items-center justify-between gap-1.5 shrink-0">
        <div className="flex items-center gap-1.5 min-w-0">
          <span className="text-[13px] font-semibold tracking-[-0.015em] text-[#1D1D1F] truncate">
            {heading}
          </span>
          <span className="text-ui-meta text-[#606067] tabular-nums shrink-0"
            title={githubId && selectedView === "all" ? "已缓存的匹配条目，包含个人队列和之前加载的页面" : "匹配条目"}>
            {githubId && selectedView === "all" ? "本地 " : ""}{total}
          </span>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {repos.length > 0 && (
            <div className="relative inline-flex items-center">
              <select
                aria-label="仓库范围"
                value={selectedRepoId ?? ""}
                onChange={(e) => {
                  const value = e.target.value;
                  if (!value) {
                    clearRepoFilter();
                  } else {
                    setSelectedRepoId(value);
                  }
                }}
                className="appearance-none h-[28px] max-w-[128px] pl-2.5 pr-6 rounded-[8px] bg-white/65 hover:bg-white/90 border border-black/[0.06] shadow-[0_1px_2px_rgba(15,23,42,0.04)] text-[11.5px] font-medium text-[#1D1D1F] outline-none transition-all cursor-pointer truncate focus:bg-white focus:border-[#0071E3]/45 focus:ring-2 focus:ring-[#0071E3]/12"
              >
                <option value="">全部仓库</option>
                {repos.map((repo) => (
                  <option key={repo.id} value={repo.id}>
                    {repo.display_name}
                  </option>
                ))}
              </select>
              <ChevronDown className="w-3 h-3 text-[#6E6E73] absolute right-2 pointer-events-none" />
            </div>
          )}
          <button
            type="button"
            aria-label="刷新队列"
            title="刷新队列"
            disabled={isSyncing}
            onClick={onRefresh}
            className="w-[28px] h-[28px] rounded-[8px] bg-white/55 hover:bg-white/90 border border-black/[0.06] shadow-[0_1px_2px_rgba(15,23,42,0.03)] flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] transition-all cursor-pointer disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${isSyncing ? "animate-spin" : ""}`} />
          </button>
        </div>
      </div>

      {progress && (
        <div role="status" className="mx-1 mb-2 px-2 py-1.5 shrink-0 rounded-lg bg-[#0071E3]/[0.07] text-[#0058B3] text-ui-meta tabular-nums">
          {progress}
        </div>
      )}
      {tiles.length > 0 && (
        <div
          aria-label="固定仓库"
          className="grid grid-cols-2 gap-1.5 px-1 pb-2 shrink-0"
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
                <div className="flex items-center justify-between mb-1">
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
                  <span className="text-[11.5px] text-[#606067] tabular-nums">
                    {tile.active_count}
                  </span>
                </div>
              </button>
            );
          })}
        </div>
      )}

      <div className="px-1 pb-1.5 shrink-0 space-y-1.5">
        <div className="relative flex items-center">
          <Search className="w-3.5 h-3.5 text-[#606067] absolute left-2.5 pointer-events-none" />
          <input
            type="search"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="检索补丁 / PR / label: / is:draft…"
            title="单个 GitHub 仓库中，关键词、#编号、author:、label:、is:draft、checks:passing 可远端查询；path:、is:conflict 在本地筛选"
            aria-label="检索收件箱"
            className="w-full h-[30px] pl-8 pr-7 rounded-[8px] bg-white/65 hover:bg-white/85 border border-black/[0.06] shadow-[0_1px_2px_rgba(15,23,42,0.03)] text-ui-sm text-[#1D1D1F] placeholder:text-[#606067] outline-none focus:bg-white focus:border-[#0071E3]/45 focus:ring-2 focus:ring-[#0071E3]/12 transition-all"
          />
          {searchQuery.length > 0 && (
            <button
              type="button"
              aria-label="清空检索"
              className="absolute right-2 text-[#606067] hover:text-[#1D1D1F] cursor-pointer"
              onClick={() => setSearchQuery("")}
            >
              <X className="w-3 h-3" />
            </button>
          )}
        </div>

        <div ref={toolbarRef} className="flex items-center gap-1.5 relative">
          <button
            type="button"
            aria-label="视图"
            aria-expanded={viewsOpen}
            onClick={() => {
              setViewsOpen((prev) => !prev);
              setFiltersOpen(false);
            }}
            className={`h-[28px] px-2.5 rounded-[8px] border text-[11.5px] font-medium flex items-center gap-1.5 transition-all cursor-pointer ${
              viewsOpen
                ? "bg-white border-[#0071E3]/35 text-[#0058B3] shadow-[0_1px_3px_rgba(0,113,227,0.12)]"
                : "bg-white/65 border-black/[0.06] text-[#424245] shadow-[0_1px_2px_rgba(15,23,42,0.03)] hover:bg-white/90 hover:text-[#1D1D1F]"
            }`}
          >
            <Bookmark className="w-3 h-3 shrink-0" />
            <span>视图</span>
          </button>

          <button
            type="button"
            aria-label="筛选"
            aria-expanded={filtersOpen}
            onClick={() => {
              setFiltersOpen((prev) => !prev);
              setViewsOpen(false);
            }}
            className={`h-[28px] px-2.5 rounded-[8px] border text-[11.5px] font-medium flex items-center gap-1.5 transition-all cursor-pointer ${
              filtersOpen || activeFilterCount > 0
                ? "bg-white border-[#0071E3]/35 text-[#0058B3] shadow-[0_1px_3px_rgba(0,113,227,0.12)]"
                : "bg-white/65 border-black/[0.06] text-[#424245] shadow-[0_1px_2px_rgba(15,23,42,0.03)] hover:bg-white/90 hover:text-[#1D1D1F]"
            }`}
          >
            <Filter className="w-3 h-3 shrink-0" />
            <span>筛选</span>
            {activeFilterCount > 0 && (
              <span
                aria-label={`已启用 ${activeFilterCount} 个筛选`}
                className="min-w-[16px] h-[16px] px-1 rounded-full bg-[#0071E3] text-white text-[11px] font-semibold inline-flex items-center justify-center tabular-nums"
              >
                {activeFilterCount}
              </span>
            )}
          </button>

          <div className="relative ml-auto inline-flex items-center">
            <ArrowUpDown className="w-3 h-3 text-[#6E6E73] absolute left-2 pointer-events-none" />
            <select
              aria-label="排序"
              value={queueSort}
              onChange={(e) => setQueueSort(e.target.value as QueueSortField)}
              className="appearance-none h-[28px] pl-6 pr-6 rounded-[8px] bg-white/65 hover:bg-white/90 border border-black/[0.06] shadow-[0_1px_2px_rgba(15,23,42,0.03)] text-[11.5px] font-medium text-[#424245] hover:text-[#1D1D1F] outline-none transition-all cursor-pointer focus:bg-white focus:border-[#0071E3]/45 focus:ring-2 focus:ring-[#0071E3]/12"
            >
              {SORT_OPTIONS.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </select>
            <ChevronDown className="w-3 h-3 text-[#6E6E73] absolute right-2 pointer-events-none" />
          </div>

          {viewsOpen && (
            <div
              role="dialog"
              aria-label="保存的视图"
              className="absolute left-0 top-[30px] z-30 w-[260px] rounded-[10px] bg-white border border-black/[0.08] shadow-[0_12px_32px_rgba(15,23,42,0.14)] p-2 space-y-2"
            >
              <div className="text-[11.5px] font-semibold text-[#606067] px-1">
                内置与自定义视图
              </div>
              <div className="max-h-[180px] overflow-y-auto space-y-0.5">
                {allSavedViews.map((view) => {
                  const active = activeSavedViewId === view.id;
                  return (
                    <div
                      key={view.id}
                      className={`flex items-center justify-between gap-1 rounded-[6px] px-1.5 py-1 text-[11.5px] ${
                        active
                          ? "bg-[#0071E3]/10 text-[#0058B3] font-medium"
                          : "text-[#1D1D1F] hover:bg-black/[0.04]"
                      }`}
                    >
                      <button
                        type="button"
                        className="flex-1 text-left truncate cursor-pointer"
                        onClick={() => {
                          applySavedView(view);
                          setViewsOpen(false);
                        }}
                      >
                        {view.name}
                      </button>
                      {!view.builtIn && (
                        <button
                          type="button"
                          aria-label={`删除视图 ${view.name}`}
                          className="text-[#606067] hover:text-[#CF222E] cursor-pointer p-0.5"
                          onClick={() => deleteCustomView(view.id)}
                        >
                          <Trash2 className="w-3 h-3" />
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
              <div className="pt-1.5 border-t border-black/[0.06] flex items-center gap-1">
                <input
                  type="text"
                  value={newViewName}
                  onChange={(e) => setNewViewName(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      handleSaveView();
                    }
                  }}
                  placeholder="新视图名称…"
                  aria-label="新视图名称"
                  className="flex-1 h-[26px] px-2 rounded-[6px] border border-black/[0.08] text-[11px] text-[#1D1D1F] outline-none focus:border-[#0071E3]/45"
                />
                <button
                  type="button"
                  disabled={!newViewName.trim()}
                  onClick={handleSaveView}
                  className="h-[26px] px-2 rounded-[6px] bg-[#0071E3] text-white text-[11px] font-medium cursor-pointer disabled:opacity-45"
                >
                  保存
                </button>
              </div>
            </div>
          )}

          {filtersOpen && (
            <div
              role="dialog"
              aria-label="筛选条件"
              className="absolute left-0 top-[30px] z-30 w-[268px] max-h-[55vh] overflow-y-auto rounded-[10px] bg-white border border-black/[0.08] shadow-[0_12px_32px_rgba(15,23,42,0.14)] p-2.5 space-y-2 text-[11px]"
            >
              <div className="flex items-center justify-between">
                <span className="font-semibold text-[#1D1D1F]">筛选 PR 条件</span>
                {activeFilterCount > 0 && (
                  <button
                    type="button"
                    className="text-[#0071E3] hover:underline cursor-pointer"
                    onClick={clearQueueFilters}
                  >
                    清空筛选
                  </button>
                )}
              </div>

              <label className="flex items-center justify-between gap-2 text-[#424245]">
                <span>草稿状态</span>
                <div className="relative inline-flex items-center">
                  <select
                    aria-label="草稿状态"
                    value={queueFilters.draft}
                    onChange={(e) =>
                      setQueueFilters({ draft: e.target.value as QueueDraftFilter })
                    }
                    className="appearance-none w-[128px] h-[26px] pl-2.5 pr-6 rounded-[7px] border border-black/[0.08] bg-[#F5F5F7]/70 hover:bg-white text-[11px] font-medium text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]/45 transition-colors cursor-pointer"
                  >
                    <option value="any">全部</option>
                    <option value="draft">草稿</option>
                    <option value="ready">就绪</option>
                  </select>
                  <ChevronDown className="w-3 h-3 text-[#6E6E73] absolute right-1.5 pointer-events-none" />
                </div>
              </label>

              <label className="flex items-center justify-between gap-2 text-[#424245]">
                <span>合并冲突</span>
                <div className="relative inline-flex items-center">
                  <select
                    aria-label="合并冲突"
                    value={queueFilters.conflict}
                    onChange={(e) =>
                      setQueueFilters({
                        conflict: e.target.value as QueueConflictFilter,
                      })
                    }
                    className="appearance-none w-[128px] h-[26px] pl-2.5 pr-6 rounded-[7px] border border-black/[0.08] bg-[#F5F5F7]/70 hover:bg-white text-[11px] font-medium text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]/45 transition-colors cursor-pointer"
                  >
                    <option value="any">全部</option>
                    <option value="conflict">有冲突</option>
                    <option value="clean">无冲突</option>
                  </select>
                  <ChevronDown className="w-3 h-3 text-[#6E6E73] absolute right-1.5 pointer-events-none" />
                </div>
              </label>

              <label className="flex items-center justify-between gap-2 text-[#424245]">
                <span>CI 检查</span>
                <div className="relative inline-flex items-center">
                  <select
                    aria-label="CI 检查"
                    value={queueFilters.checks}
                    onChange={(e) =>
                      setQueueFilters({
                        checks: e.target.value as QueueChecksFilter,
                      })
                    }
                    className="appearance-none w-[128px] h-[26px] pl-2.5 pr-6 rounded-[7px] border border-black/[0.08] bg-[#F5F5F7]/70 hover:bg-white text-[11px] font-medium text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]/45 transition-colors cursor-pointer"
                  >
                    <option value="any">全部</option>
                    <option value="passing">通过</option>
                    <option value="failing">失败</option>
                    <option value="running">运行中</option>
                  </select>
                  <ChevronDown className="w-3 h-3 text-[#6E6E73] absolute right-1.5 pointer-events-none" />
                </div>
              </label>

              <label className="flex items-center justify-between gap-2 text-[#424245]">
                <span>评审状态</span>
                <div className="relative inline-flex items-center">
                  <select
                    aria-label="评审状态"
                    value={queueFilters.review}
                    onChange={(e) =>
                      setQueueFilters({
                        review: e.target.value as QueueReviewFilter,
                      })
                    }
                    className="appearance-none w-[128px] h-[26px] pl-2.5 pr-6 rounded-[7px] border border-black/[0.08] bg-[#F5F5F7]/70 hover:bg-white text-[11px] font-medium text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]/45 transition-colors cursor-pointer"
                  >
                    <option value="any">全部</option>
                    <option value="review_required">待评审</option>
                    <option value="changes_requested">需要修改</option>
                    <option value="approved">已批准</option>
                  </select>
                  <ChevronDown className="w-3 h-3 text-[#6E6E73] absolute right-1.5 pointer-events-none" />
                </div>
              </label>

              <LabelPicker repoId={githubId} />
              <p className="text-[#606067] leading-5">在搜索框输入 #编号、author:作者、path:路径 或 is:open，可组合使用。</p>
              {onPageSizeChange && (
                <label className="flex items-center justify-between border-t border-black/[0.06] pt-2">
                  每页条数
                  <select aria-label="每页条数" className="rounded-md px-2 py-1 bg-[#F5F5F7]" value={pageSize}
                    onChange={(event) => onPageSizeChange(Number(event.target.value))}>
                    {[5, 25, 50, 100].map(size => <option key={size} value={size}>{size} 条</option>)}
                  </select>
                </label>
              )}
            </div>
          )}
        </div>
      </div>

      <div className="px-1 pb-2 shrink-0">
        <div
          role="tablist"
          aria-label="队列状态筛选"
          className="p-[2px] rounded-[8px] bg-black/[0.045] flex items-center gap-0.5"
        >
          {TRIAGE_TABS.map((tab) => {
            const active = triageFilter === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                className={`flex-1 py-1 rounded-[6px] text-[11px] font-medium transition-all cursor-pointer ${
                  active
                    ? "bg-white text-[#1D1D1F] shadow-[0_1px_2px_rgba(15,23,42,0.09)]"
                    : "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-white/40"
                }`}
                onClick={() => setTriageFilter(tab.id)}
              >
                {tab.label}
              </button>
            );
          })}
        </div>
      </div>

      {selectedView === "all" && triageFilter === "active" && (githubId
        ? <PrBrowser repoId={githubId} busy={isSyncing} />
        : repos.length > 1 && repos.some(r => r.protocol === "github_pr") && (
          <p className="mx-2 mb-2 text-ui-meta text-[#545963]">当前为本地队列，选择单个仓库可查询远端</p>
        ))}
      <div className="mx-2 mb-2 h-[1px] bg-black/[0.06] shrink-0" />

      <div
        key={page}
        role="listbox"
        aria-label="补丁与 PR 队列"
        className="flex-1 overflow-y-auto px-1 pb-2 space-y-3.5"
      >
        {isLoading && (
          <div className="px-3 py-6 text-center text-[12px] text-[#606067]">
            正在读取队列…
          </div>
        )}

        {!isLoading && errorMessage && (
          <div className="px-3 py-4 rounded-[9px] bg-[#FFF3F2] border border-[#CF222E]/15 text-[12px] text-[#7C1D24]">
            {errorMessage}
          </div>
        )}

        {!isLoading && !errorMessage && !progress && items.length === 0 && (
          <div className="px-3 py-8 text-center text-[12px] text-[#606067]">
            {triageFilter === "archived"
              ? "暂无已归档条目"
              : triageFilter === "snoozed"
                ? "暂无稍后处理条目"
                : triageFilter === "muted"
                  ? "暂无已静音条目"
                  : searchQuery.trim() || activeFilterCount > 0
                    ? "未找到匹配条目"
                    : "当前筛选下暂无条目"}
          </div>
        )}

        {!isLoading && !errorMessage && personal && <div className="space-y-1">{items.map(renderRow)}</div>}
        {!isLoading &&
          !errorMessage &&
          sections.map((section) => (
            <div key={section.id}>
              <div className="px-2.5 pb-1.5 flex items-center justify-between text-[11.5px] font-semibold uppercase tracking-[0.05em] text-[#53535A]">
                <span>{section.label}</span>
                <span className="tabular-nums font-medium">{section.items.length}</span>
              </div>
              <div className="space-y-1">{section.items.map(renderRow)}</div>
            </div>
          ))}

      </div>
      {pageCount > 1 && onPageChange && (
        <nav aria-label="队列分页" className="shrink-0 flex items-center justify-between px-2 py-2 border-t border-black/10 text-ui-meta tabular-nums">
          <button disabled={page === 1} className="disabled:opacity-40" onClick={() => onPageChange(page-1)}>上一页</button>
          <form className="flex items-center gap-1" onSubmit={event => {
            event.preventDefault();
            const target = Number(new FormData(event.currentTarget).get("page"));
            if (Number.isInteger(target) && target >= 1 && target <= pageCount) onPageChange(target);
          }}>
            <input key={page} name="page" aria-label="跳转页码" type="number" min={1} max={pageCount} defaultValue={page}
              className="w-14 rounded-md border border-black/10 bg-white/70 py-1 text-center" />
            <span>/ {pageCount}</span>
            <button className="px-1 text-[#0058B3]">跳转</button>
          </form>
          <button disabled={page === pageCount} className="disabled:opacity-40" onClick={() => onPageChange(page+1)}>下一页</button>
        </nav>
      )}
      {repos.length > 0 && <StorageBar key={selectedRepoId ?? "all"} repos={repos} scope={repoScope} />}
    </aside>
  );
}
