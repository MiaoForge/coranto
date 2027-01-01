import { Menu } from "./WorkbenchControls";
import { RepoIcon } from "./RepoIcon";
import { tr } from "../i18n";
import { PrLabel } from "./PrLabel";
import { useQueries } from "@tanstack/react-query";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { QueueDivider, useQueueHeights } from "./QueueDivider";
import { StorageBar } from "./StorageBar";
import { PrBrowser } from "./PrBrowser";
import { QueueFiltersMenu } from "./QueueFiltersMenu";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowUpDown,
  ArrowDownAZ,
  ArrowDownWideNarrow,
  ArrowUpNarrowWide,
  CalendarArrowDown,
  CalendarArrowUp,
  ChartNoAxesCombined,
  Check,
  ListChecks,
  type LucideIcon,
  Bookmark,
  CheckCircle2,
  ChevronDown,
  Clock,
  SlidersHorizontal,
  ChevronLeft,
  ChevronRight,
  CornerDownLeft,
  GitCommitHorizontal,
  GitPullRequest,
  MessageSquare,
  MessagesSquare,
  UserRoundCheck,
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
  PrLabelDto,
  PinnedRepoTileDto,
  RepositoryDto,
  SyncStatus,
  TriageAction,
} from "../generated";
import { type QueueTriageFilter, useUiStore } from "../store/uiStore";
import {
  BUILT_IN_SAVED_VIEWS,
  type QueueSortField,
  type SavedInboxView,
  buildQueueSections,
  countActiveFilters,
  resolveItemChecksState,
  resolveItemDraft,
  resolveItemReviewStatus,
  resolvePrNumber,
} from "../utils/inboxFilter";

const foldsKey = "coranto.authoredFolds.v1";

function readFolds(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(foldsKey) ?? "[]");
    if (Array.isArray(saved)) return saved.filter(id => id === "ready" || id === "draft");
  } catch {
    // Storage may be unavailable in a private window.
  }
  return [];
}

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
  onSetReadState?: (itemId: string, read: boolean) => void;
  onRefresh: () => void;
}

const DEFAULT_SNOOZE_SECONDS = 4 * 3600;

const TRIAGE_TABS: ReadonlyArray<{ id: QueueTriageFilter; label: string }> = [
  { id: "active", get label() { return tr("活跃"); } },
  { id: "snoozed", get label() { return tr("稍后"); } },
  { id: "muted", get label() { return tr("静音"); } },
  { id: "archived", get label() { return tr("归档"); } },
];

const SORT_OPTIONS: ReadonlyArray<{ id: QueueSortField; label: string; icon: LucideIcon }> = [
  { id: "readiness", get label() { return tr("合并就绪度"); }, icon: ListChecks },
  { id: "attention", get label() { return tr("待我处理"); }, icon: UserRoundCheck },
  { id: "updated", get label() { return tr("最近更新"); }, icon: Clock },
  { id: "created", get label() { return tr("最新创建"); }, icon: CalendarArrowDown },
  { id: "oldest", get label() { return tr("最早创建"); }, icon: CalendarArrowUp },
  { id: "diff_size", get label() { return tr("改动最多"); }, icon: ArrowDownWideNarrow },
  { id: "smallest", get label() { return tr("改动最少"); }, icon: ArrowUpNarrowWide },
  { id: "title", get label() { return tr("标题"); }, icon: ArrowDownAZ },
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
    return tr("刚刚");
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
        {tr("已批准")}{approvals > 0 ? ` (${approvals})` : ""}
      </span>
    );
  }
  if (reviewStatus === "changes_requested") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#FF9500]/14 text-[#9A5200] text-ui-meta font-medium">
        {tr("需要修改")}
      </span>
    );
  }
  if (reviewStatus === "review_required") {
    return (
      <span className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded bg-[#0071E3]/10 text-[#0058B3] text-ui-meta font-medium">
        {tr("待评审")}
      </span>
    );
  }
  return null;
}

function indexLabels(rows: PrLabelDto[]) {
  return { rows, colors: new Map(rows.map(label => [label.name, label.color])) };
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
  onSetReadState,
  onRefresh,
}: QueueDrawerProps) {
  const selectedView = useUiStore((s) => s.selectedView);
  const triageFilter = useUiStore((s) => s.triageFilter);
  const selectedRepoId = useUiStore((s) => s.selectedRepoId);
  const repoScope = selectedRepoId ? repos.find(r=>r.id===selectedRepoId) : repos.length===1 ? repos[0] : undefined;
  const githubId = repoScope?.protocol==="github_pr"?repoScope.id:undefined;
  // Label names are repository-local. Only read SQLite for the current
  // scope or repositories with visible labels, never GitHub on queue render.
  const labelRepos = githubId ? [githubId] : [...new Set(items
    .filter(item => item.protocol === "github_pr" && item.labels?.length)
    .map(item => item.repo_id))];
  const catalogs = useQueries({
    queries: labelRepos.map(id => ({
      queryKey: queryKeys.localLabels(id),
      queryFn: ({ signal }: { signal: AbortSignal }) => apiClient.cachedPrLabels(id, signal),
      select: indexLabels,
      staleTime: 60_000,
      gcTime: 24 * 60 * 60_000,
      retry: false,
    })),
  });
  const labelsByRepo = new Map(labelRepos.map((id, i) => [id, catalogs[i]?.data]));
  const selectedItemId = useUiStore((s) => s.selectedItemId);
  const drawerCollapsed = useUiStore((s) => s.drawerCollapsed);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const queueSort = useUiStore((s) => s.queueSort);
  const queueFilters = useUiStore((s) => s.queueFilters);
  const savedViews = useUiStore((s) => s.savedViews);
  const activeSavedViewId = useUiStore((s) => s.activeSavedViewId);

  const openSettings = useUiStore((s) => s.openSettings);
  const setTriageFilter = useUiStore((s) => s.setTriageFilter);
  const toggleRepoFilter = useUiStore((s) => s.toggleRepoFilter);
  const setSelectedRepoId = useUiStore((s) => s.setSelectedRepoId);
  const clearRepoFilter = useUiStore((s) => s.clearRepoFilter);
  const setSelectedItemId = useUiStore((s) => s.setSelectedItemId);
  const setSearchQuery = useUiStore((s) => s.setSearchQuery);
  const setQueueSort = useUiStore((s) => s.setQueueSort);
  const saveCustomView = useUiStore((s) => s.saveCustomView);
  const deleteCustomView = useUiStore((s) => s.deleteCustomView);
  const applySavedView = useUiStore((s) => s.applySavedView);

  const [menu, setMenu] = useState<"views" | "filters" | "sort" | null>(null);
  const viewsOpen = menu === "views";
  const filtersOpen = menu === "filters";
  const sortOpen = menu === "sort";
  const sortButton = useRef<HTMLButtonElement>(null);
  const selectedSort = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (sortOpen) selectedSort.current?.focus();
  }, [sortOpen]);
  const compact = useUiStore((s) => s.preferences.compactQueueRows);
  const activeTab = useUiStore((s) => s.activeTab);
  useEffect(() => {
    setMenu(null);
  }, [activeTab]);

  const toolbarRef = useRef<HTMLDivElement>(null);
  const overlayOpen = useUiStore((s) =>
    s.commandPaletteOpen || s.shortcutsOpen || s.settingsOpen ||
    s.publishPlaceholderOpen || s.authPromptOpen,
  );
  useEffect(() => {
    if (!menu) return;
    const close = () => {
      setMenu(null);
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
  }, [menu, overlayOpen, drawerCollapsed]);
  const [newViewName, setNewViewName] = useState("");

  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const allSavedViews = useMemo<ReadonlyArray<SavedInboxView>>(
    () => [...BUILT_IN_SAVED_VIEWS, ...savedViews],
    [savedViews],
  );
  const activeFilterCount = countActiveFilters(queueFilters);

  const personal = selectedView === "involved";
  const sections = buildQueueSections(items, triageFilter, selectedView, queueSort);
  const layout = useQueueHeights();
  const [collapsedGroups, setCollapsedGroups] = useState(readFolds);
  useEffect(() => {
    try {
      const folds = collapsedGroups.filter(id => id === "ready" || id === "draft");
      localStorage.setItem(foldsKey, JSON.stringify(folds));
    } catch {
      // Keep folds in memory when persistence is unavailable.
    }
  }, [collapsedGroups]);

  function toggleGroup(id: string) {
    setCollapsedGroups(groups => groups.includes(id)
      ? groups.filter(key => key !== id) : [...groups, id]);
  }

  const authoredGroups = sections.find(section => section.id === "authored")?.groups;
  const selectedChild = authoredGroups?.find(group =>
    group.items.some(item => item.id === selectedItemId))?.id;
  const selectedGroup = personal
    ? sections.find(section => section.items.some(item => item.id === selectedItemId))?.id
    : undefined;

  // A keyboard or palette selection can land in a folded section.
  useEffect(() => {
    if (selectedGroup) {
      setCollapsedGroups(groups => groups.some(id => id === selectedGroup || id === selectedChild)
        ? groups.filter(id => id !== selectedGroup && id !== selectedChild) : groups);
    }
  }, [selectedGroup, selectedChild, selectedItemId]);

  const selectionHidden = (!!selectedGroup && collapsedGroups.includes(selectedGroup)) ||
    (!!selectedChild && collapsedGroups.includes(selectedChild));
  useEffect(() => {
    if (!selectedItemId || drawerCollapsed || selectionHidden) return;
    rowRefs.current.get(selectedItemId)?.scrollIntoView?.({ block: "nearest" });
  }, [selectedItemId, drawerCollapsed, selectedView, selectionHidden]);

  if (drawerCollapsed) {
    return null;
  }

  const nowUnixSecs = Math.floor(Date.now() / 1000);
  const activeTile = tiles.find((t) => t.repo_id === selectedRepoId) ?? null;
  const activeRepo = repos.find((r) => r.id === selectedRepoId) ?? null;
  const heading =
    triageFilter === "archived"
      ? tr("已归档条目")
      : triageFilter === "snoozed"
        ? tr("稍后处理")
        : triageFilter === "muted"
          ? tr("已静音线程")
          : selectedView === "involved" ? tr("与我相关")
          : activeTile
            ? activeTile.display_name
            : activeRepo
              ? activeRepo.display_name
              : selectedView === "to_review"
                ? tr("待我评审")
                : selectedView === "authored"
                  ? tr("我提交的")
                  : tr("全部信箱");

  function relationship(item: InboxItemSummaryDto) {
    if (!personal) return null;
    const authored = item.role === "authored";
    const requested = item.role === "to_review" || item.review_requested_for_me;
    const tone = authored ? "bg-violet-50 text-violet-800" : requested ? "bg-blue-50 text-blue-800" : "bg-slate-100 text-slate-700";
    return <span className={"shrink-0 rounded px-1.5 py-px text-ui-meta font-medium " + tone}>
      {authored ? tr("我提交的") : requested ? tr("待我评审") : tr("我参与的")}
    </span>;
  }

  const handleSaveView = () => {
    const created = saveCustomView(newViewName);
    if (created) {
      setNewViewName("");
      setMenu(null);
    }
  };

  const renderTriageActions = (
    item: InboxItemSummaryDto,
    isSnoozed: boolean,
    isMuted: boolean,
    isArchived: boolean,
  ) => (
    <div className="hidden group-hover:flex items-center gap-1 shrink-0">
      {onSetReadState && (
        <button
          type="button"
          className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-[#0071E3]/15 hover:text-[#0071E3] text-[11px] text-[#424245] cursor-pointer"
          onClick={() => onSetReadState(item.id, item.has_unread_updates === true)}
        >
          {item.has_unread_updates ? tr("已读") : tr("未读")}
        </button>
      )}
      {isArchived || triageFilter === "archived" ? (
        <button
          type="button"
          className="px-1.5 py-0.5 rounded bg-[#0071E3]/10 text-[11px] text-[#0071E3] font-medium cursor-pointer"
          onClick={() => onTriage(item.id, "restore")}
        >
          {tr("恢复到信箱")}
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
            {isSnoozed ? tr("取消稍后") : tr("稍后")}
          </button>
          <button
            type="button"
            className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-black/[0.10] text-[11px] text-[#424245] cursor-pointer"
            onClick={() => onTriage(item.id, isMuted ? "restore" : "mute")}
          >
            {isMuted ? tr("取消静音") : tr("静音")}
          </button>
          <button
            type="button"
            className="px-1.5 py-0.5 rounded bg-black/[0.05] hover:bg-[#0071E3]/15 hover:text-[#0071E3] text-[11px] text-[#424245] cursor-pointer"
            onClick={() => onTriage(item.id, "archive")}
          >
            {tr("归档")}
          </button>
        </>
      )}
    </div>
  );

  const renderUnreadBadges = (item: InboxItemSummaryDto) => {
    if (!item.has_unread_updates) {
      return null;
    }
    const unreadComments = item.unread_comment_count ?? 0;
    const hasNewCommits = item.has_new_commits === true;
    const hasPriorView = item.last_seen_updated_at !== undefined;
    return (
      <>
        {unreadComments > 0 && (
          <span
            className="inline-flex items-center gap-1 px-1.5 py-[1px] rounded-full bg-[#0071E3]/[0.09] ring-1 ring-inset ring-[#0071E3]/15 text-[#0058B3] text-ui-meta font-semibold tabular-nums"
            title={tr("自上次查看后有 {0} 条新讨论", unreadComments)}
          >
            <MessageSquare className="w-2.5 h-2.5 shrink-0" />
            +{unreadComments} {tr("新讨论")}
          </span>
        )}
        {hasNewCommits && (
          <span
            className="inline-flex items-center gap-0.5 px-1.5 py-[1px] rounded-full bg-[#8250DF]/[0.09] ring-1 ring-inset ring-[#8250DF]/18 text-[#6639BA] text-ui-meta font-medium"
            title={tr("自上次查看后有新的提交推送")}
          >
            <GitCommitHorizontal className="w-2.5 h-2.5 shrink-0" />
            {tr("有新提交")}
          </span>
        )}
        {unreadComments === 0 && !hasNewCommits && (
          <span
            className="inline-flex items-center px-1.5 py-[1px] rounded-full bg-[#0071E3]/[0.08] ring-1 ring-inset ring-[#0071E3]/15 text-[#0058B3] text-ui-meta font-medium"
            title={hasPriorView ? tr("自上次查看后有新的更新") : tr("尚未查看")}
          >
            {hasPriorView ? tr("有更新") : tr("未读")}
          </span>
        )}
      </>
    );
  };

  const renderPrRow = (item: InboxItemSummaryDto) => {
    const selected = item.id === selectedItemId;
    const isMuted = item.triage_state === "muted";
    const isSnoozed = isActivelySnoozed(item, nowUnixSecs);
    const isArchived = item.triage_state === "archived";
    const isDraft = resolveItemDraft(item);
    const hasConflicts = item.has_conflicts === true;
    const isUnread = item.has_unread_updates === true;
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
            title={hasConflicts ? tr("存在合并冲突") : isDraft ? tr("草稿 PR") : "Open PR"}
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
            <div title={item.title} className={`row-title text-ui leading-[1.35] line-clamp-2 flex items-start gap-1.5 ${isUnread ? "font-semibold text-[#111827]" : "font-medium text-[#1D1D1F]"}`}>
              {isUnread && (
                <span
                  aria-label={tr("有未读动态")}
                  title={tr("有未读动态")}
                  className="mt-[6px] size-[7px] shrink-0 rounded-full bg-[#0071E3]"
                />
              )}
              <span className="min-w-0">{item.title}</span>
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
              <span className="text-[11px] text-[#B25E00]" title={tr("已稍后处理")}>
                {tr("稍后")}
              </span>
            )}
            {isMuted && (
              <span className="text-ui-meta text-[#606067]" title={tr("已静音线程")}>
                {tr("静音")}
              </span>
            )}
            <span className="tabular-nums">{formatCompactTime(item.updated_at)}</span>
            <span className={`w-[6px] h-[6px] rounded-full ${itemDotClass(item)}`} />
          </div>

          {renderTriageActions(item, isSnoozed, isMuted, isArchived)}
        </div>

        {(prNumber !== null ||
          isUnread ||
          isDraft ||
          hasConflicts ||
          labels.length > 0 ||
          checksBadge !== null ||
          reviewBadge !== null ||
          hasDiffStats) && (
          <div className="mt-1 flex flex-wrap items-center gap-1">
            {relationship(item)}
            {renderUnreadBadges(item)}
            {isDraft && !(authoredGroups && item.role === "authored") && (
              <span className="px-1.5 py-[1px] rounded bg-black/[0.06] text-[#424245] text-ui-meta font-medium">
                Draft
              </span>
            )}
            {hasConflicts && (
              <span className="px-1.5 py-[1px] rounded bg-[#FF3B30]/12 text-[#CF222E] text-ui-meta font-medium">
                {tr("冲突")}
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
                  <PrLabel key={label} name={label} color={labelsByRepo.get(item.repo_id)?.colors.get(label)} />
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
        <div title={item.title} className={`row-title text-ui leading-[1.4] line-clamp-2 pr-1 flex items-start gap-1.5 ${item.has_unread_updates ? "font-semibold text-[#111827]" : "font-medium text-[#1D1D1F]"}`}>
          {item.has_unread_updates && (
            <span
              aria-label={tr("有未读动态")}
              title={tr("有未读动态")}
              className="mt-[6px] size-[7px] shrink-0 rounded-full bg-[#0071E3]"
            />
          )}
          <span className="min-w-0">{item.title}</span>
        </div>
        <div className="mt-1.5 flex items-center justify-between gap-1.5 text-ui-meta text-[#606067]">
          <span className="truncate flex items-center gap-1 min-w-0">
            {relationship(item)}
            {renderUnreadBadges(item)}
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
              <span className="text-[11px] text-[#B25E00]" title={tr("已稍后处理")}>
                {tr("稍后")}
              </span>
            )}
            {isMuted && (
              <span className="text-ui-meta text-[#606067]" title={tr("已静音线程")}>
                {tr("静音")}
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

  const showPagination = pageCount > 1 && !!onPageChange;
  const renderRow = (item: InboxItemSummaryDto) =>
    item.protocol === "github_pr" ? renderPrRow(item) : renderMailRow(item);

  return (
    <aside
      aria-label={tr("队列抽屉")}
      data-compact={compact}
      className="relative w-[272px] lg:w-[288px] xl:w-[clamp(320px,17.5vw,360px)] shrink-0 flex flex-col h-full select-none pr-0.5"
    >
      <div className="h-11 px-2 flex items-center justify-between gap-1.5 shrink-0">
        <div className="flex items-center gap-1.5 min-w-0">
          <span className="text-[14px] font-semibold tracking-[-0.015em] text-[#1D1D1F] truncate">
            {heading}
          </span>
          <span className="text-ui-meta text-[#606067] tabular-nums shrink-0"
            title={githubId && selectedView === "all" ? tr("已缓存的匹配条目，包含个人队列和之前加载的页面") : tr("匹配条目")}>
            {githubId && selectedView === "all" ? tr("本地 ") : ""}{total}
          </span>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {repos.length > 0 && (
            <Menu
              label={tr("仓库范围")}
              position="right-0 top-full mt-1 !w-[225px]"
              className="text-xs font-medium text-[#424245]"
              trigger={<>
                {repoScope && <RepoIcon key={repoScope.id} id={repoScope.id} protocol={repoScope.protocol} size={16} />}
                <span className="truncate max-w-[92px]" title={!githubId && selectedView === "all" && repos.length > 1 && repos.some(r => r.protocol === "github_pr")
                  ? tr("当前为本地队列，选择单个仓库可查询远端") : undefined}>
                  {activeRepo?.display_name ?? tr("全部仓库")}
                </span>
                <ChevronDown size={12} />
              </>}
            >
              {close => [null, ...repos].map(repo => {
                const selected = selectedRepoId === (repo?.id ?? null);
                return (
                  <button key={repo?.id ?? ""} type="button"
                    className="flex items-center gap-2 p-2 w-full rounded-md hover:bg-slate-100 aria-pressed:bg-blue-50 aria-pressed:text-blue-700"
                    title={repo?.slug}
                    aria-pressed={selected}
                    onClick={() => {
                      if (repo) setSelectedRepoId(repo.id);
                      else clearRepoFilter();
                      close();
                    }}>
                    {repo && <RepoIcon id={repo.id} protocol={repo.protocol} />}
                    <span className="truncate">{repo?.display_name ?? tr("全部仓库")}</span>
                    {selected && <Check size={14} className="ml-auto" />}
                  </button>
                );
              })}
            </Menu>
          )}
          <button
            type="button"
            aria-label={tr("刷新队列")}
            title={tr("刷新队列")}
            disabled={isSyncing}
            onClick={onRefresh}
            className="flex size-7 cursor-pointer items-center justify-center rounded-lg text-[#525965] transition-colors hover:bg-white/65 hover:text-[#1D1D1F] disabled:opacity-50"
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
          aria-label={tr("固定仓库")}
          className="grid grid-cols-2 gap-1.5 px-1 pb-2 shrink-0"
        >
          {tiles.slice(0, 4).map((tile) => {
            const active = selectedRepoId === tile.repo_id;
            return (
              <button
                key={tile.repo_id}
                type="button"
                aria-pressed={active}
                className={`arc-tile ${active ? "active" : ""}`}
                onClick={() => toggleRepoFilter(tile.repo_id)}
              >
                <div className="flex items-center justify-between mb-1">
                  <RepoIcon id={tile.repo_id} protocol={tile.protocol} size={18} />
                  <span
                    className={`w-[6px] h-[6px] rounded-full ${syncDotClass(tile.sync_status, tile.failing_checks_count)}`}
                    title={tr("同步状态: {0}", tile.sync_status)}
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

      <div className="px-1 shrink-0 space-y-1">
        <div className="relative flex items-center">
          <Search className="w-3.5 h-3.5 text-[#606067] absolute left-2.5 pointer-events-none" />
          <input
            type="search"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={tr("搜索 PR、补丁或 #编号")}
            title={tr("单个 GitHub 仓库中，关键词、#编号、author:、label:、is:draft、checks:passing 可远端查询；path:、is:conflict 在本地筛选")}
            aria-label={tr("检索收件箱")}
            className="w-full h-9 pl-8 pr-7 rounded-[10px] bg-white/65 hover:bg-white/85 border border-black/[0.06] shadow-[0_1px_2px_rgba(15,23,42,0.03)] text-ui-sm text-[#1D1D1F] placeholder:text-[#606067] outline-none focus:bg-white focus:border-[#0071E3]/45 focus:ring-2 focus:ring-[#0071E3]/12 transition-all"
          />
          {searchQuery.length > 0 && (
            <button
              type="button"
              aria-label={tr("清空检索")}
              className="absolute right-2 text-[#606067] hover:text-[#1D1D1F] cursor-pointer"
              onClick={() => setSearchQuery("")}
            >
              <X className="w-3 h-3" />
            </button>
          )}
        </div>

        <div ref={toolbarRef} className="relative flex items-center gap-0.5 text-[#46546A]">
          <button
            type="button"
            aria-label={tr("视图")}
            aria-expanded={viewsOpen}
            onClick={() => {
              setMenu(viewsOpen ? null : "views");
            }}
            aria-haspopup="dialog"
            className={`inline-flex h-8 shrink-0 cursor-pointer items-center gap-1.5 rounded-lg px-2 text-xs font-medium transition-colors ${
              viewsOpen || (activeSavedViewId && activeSavedViewId !== "builtin-all-active")
                ? "bg-white/80 text-[#0058B3] shadow-sm"
                : "hover:bg-white/60 hover:text-[#1D1D1F]"
            }`}
          >
            <Bookmark size={14} />
            <span>{tr("视图")}</span>
          </button>

          <button
            type="button"
            aria-label={tr("筛选")}
            aria-expanded={filtersOpen}
            onClick={() => {
              setMenu(filtersOpen ? null : "filters");
            }}
            aria-haspopup="dialog"
            className={`inline-flex h-8 shrink-0 cursor-pointer items-center gap-1.5 rounded-lg px-2 text-xs font-medium transition-colors ${
              filtersOpen || activeFilterCount > 0
                ? "bg-white/80 text-[#0058B3] shadow-sm"
                : "hover:bg-white/60 hover:text-[#1D1D1F]"
            }`}
          >
            <SlidersHorizontal size={14} />
            <span>{tr("筛选")}</span>
            {activeFilterCount > 0 && (
              <span
                aria-label={tr("已启用 {0} 个筛选", activeFilterCount)}
                className="min-w-[16px] h-[16px] px-1 rounded-full bg-[#0071E3] text-white text-[11px] font-semibold inline-flex items-center justify-center tabular-nums"
              >
                {activeFilterCount}
              </span>
            )}
          </button>

          <div className="relative ml-auto min-w-0">
            <button
              ref={sortButton}
              type="button"
              aria-label={tr("排序")}
              aria-haspopup="menu"
              aria-expanded={sortOpen}
              onClick={() => setMenu(sortOpen ? null : "sort")}
              onKeyDown={(event) => {
                if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                  event.preventDefault();
                  setMenu("sort");
                }
              }}
              className={`flex h-8 max-w-full items-center gap-1.5 rounded-lg px-2 text-xs font-medium hover:bg-white/65 ${sortOpen || queueSort !== "updated" ? "bg-white/75 text-[#0058B3]" : ""}`}
            >
              <ArrowUpDown size={14} />
              <span className="truncate">{SORT_OPTIONS.find(opt => opt.id === queueSort)?.label}</span>
              <ChevronDown size={12} />
            </button>
            {sortOpen && (
              <div
                role="menu"
                aria-label={tr("排序方式")}
                className="absolute right-0 top-full z-30 mt-1 max-h-[65vh] w-44 overflow-y-auto rounded-xl border border-black/10 bg-white/95 p-1 text-[13px] text-[#26344B] shadow-xl backdrop-blur-xl"
                onKeyDown={(event) => {
                  if (event.key === "Tab") {
                    setMenu(null);
                    sortButton.current?.focus();
                    return;
                  }
                  if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
                  event.preventDefault();
                  event.stopPropagation();
                  const rows = Array.from(event.currentTarget.querySelectorAll("button"));
                  const index = rows.findIndex(row => row === event.target);
                  const step = event.key === "ArrowDown" ? 1 : -1;
                  const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1
                    : (index + step + rows.length) % rows.length;
                  rows[next]?.focus();
                }}
              >
                {SORT_OPTIONS.map(({ id, label, icon: Icon }) => (
                  <button
                    key={id}
                    ref={queueSort === id ? selectedSort : undefined}
                    type="button"
                    role="menuitemradio"
                    aria-checked={queueSort === id}
                    tabIndex={-1}
                    onClick={() => {
                      setQueueSort(id);
                      setMenu(null);
                      sortButton.current?.focus();
                    }}
                    className="flex h-8 w-full items-center gap-2 rounded-lg px-2 hover:bg-slate-100 focus-visible:bg-slate-100 aria-checked:bg-blue-50 aria-checked:text-[#0058B3]"
                  >
                    <Icon size={15} className="opacity-75" />
                    {label}
                    {queueSort === id && <Check size={14} className="ml-auto" />}
                  </button>
                ))}
              </div>
            )}
          </div>

          {viewsOpen && (
            <div
              role="dialog"
              aria-label={tr("保存的视图")}
              className="absolute left-0 top-full z-30 mt-1 w-full max-h-[60vh] overflow-y-auto rounded-2xl border border-black/[0.06] bg-white/95 shadow-[0_8px_32px_#23345425,0_0_0_1px_#2334540d] backdrop-blur-xl p-2.5 space-y-2"
            >
              <div className="text-[11.5px] font-semibold text-[#606067] px-1">
                {tr("内置与自定义视图")}
              </div>
              <div className="max-h-[180px] overflow-y-auto space-y-0.5">
                {allSavedViews.map((view) => {
                  const active = activeSavedViewId === view.id;
                  return (
                    <div
                      key={view.id}
                      className={`flex items-center justify-between gap-1 rounded-lg px-2 py-2 text-xs ${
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
                          setMenu(null);
                        }}
                      >
                        {view.name}
                      </button>
                      {!view.builtIn && (
                        <button
                          type="button"
                          aria-label={tr("删除视图 {0}", view.name)}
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
                  placeholder={tr("新视图名称…")}
                  aria-label={tr("新视图名称")}
                  className="min-w-0 flex-1 h-8 px-2 rounded-[6px] border border-black/[0.08] text-[11px] text-[#1D1D1F] outline-none focus:border-[#0071E3]/45"
                />
                <button
                  type="button"
                  disabled={!newViewName.trim()}
                  onClick={handleSaveView}
                  className="h-8 px-3 rounded-[6px] bg-[#0071E3] text-white text-[11px] font-medium cursor-pointer disabled:opacity-45"
                >
                  {tr("保存")}
                </button>
              </div>
            </div>
          )}

          {filtersOpen && (
            <QueueFiltersMenu
              key={githubId ?? "all"}
              repoId={githubId}
              localLabels={githubId ? labelsByRepo.get(githubId)?.rows : undefined}
              pageSize={pageSize}
              onPageSizeChange={onPageSizeChange}
            />
          )}
        </div>
      </div>

      <div className="px-1 pb-2 shrink-0">
        <div
          role="tablist"
          aria-label={tr("队列状态筛选")}
          className="flex items-center gap-1 border-b border-black/[0.08]"
        >
          {TRIAGE_TABS.map((tab) => {
            const active = triageFilter === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                className={`-mb-px h-8 flex-1 border-b-2 text-xs transition-colors cursor-pointer ${
                  active
                    ? "border-[#0071E3] text-[#0058B3] font-semibold"
                    : "border-transparent text-[#59677C] hover:text-[#1D1D1F] hover:border-black/20"
                }`}
                onClick={() => setTriageFilter(tab.id)}
              >
                {tab.label}
              </button>
            );
          })}
        </div>
      </div>

      {selectedView === "all" && triageFilter === "active" && githubId && (
        <PrBrowser repoId={githubId} busy={isSyncing} />
      )}

      <div
        key={page}
        role={personal ? "region" : "listbox"}
        aria-label={tr("补丁与 PR 队列")}
        className={`flex-1 overflow-y-auto px-1 ${personal ? "flex flex-col gap-3" : "space-y-3.5"} ${!showPagination && repos.length ? "pb-12 scroll-pb-12" : "pb-2"}`}
      >
        {isLoading && (
          <div className="px-3 py-6 text-center text-[12px] text-[#606067]">
            {tr("正在读取队列…")}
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
              ? tr("暂无已归档条目")
              : triageFilter === "snoozed"
                ? tr("暂无稍后处理条目")
                : triageFilter === "muted"
                  ? tr("暂无已静音条目")
                  : searchQuery.trim() || activeFilterCount > 0
                    ? tr("未找到匹配条目")
                    : tr("当前筛选下暂无条目")}
          </div>
        )}

        {!isLoading && personal && items.length > 0 && sections.map((section, index) => {
          const Icon = section.id === "authored" ? GitPullRequest
            : section.id === "to_review" ? UserRoundCheck : MessagesSquare;
          const tone = section.id === "authored" ? "text-violet-700"
            : section.id === "to_review" ? "text-blue-700" : "text-teal-700";
          const count = section.items.length;
          const collapsed = collapsedGroups.includes(section.id);
          const resizable = count > 0 && !collapsed;
          const next = sections.findIndex((group, i) =>
            i > index && group.items.length > 0 && !collapsedGroups.includes(group.id));
          return (
            <section
              key={section.id}
              ref={node => { layout.panels.current[index] = node; }}
              style={resizable ? { flexGrow: layout.weights[index], flexBasis: layout.minimumHeight } : undefined}
              className="relative flex min-h-0 shrink-0 flex-col rounded-xl border border-white/65 bg-white/30"
            >
              <button
                type="button"
                aria-expanded={!collapsed}
                onClick={() => toggleGroup(section.id)}
                className="flex h-8 shrink-0 cursor-pointer items-center gap-2 rounded-lg px-2.5 text-[12px] font-semibold text-[#27364D] transition-colors hover:bg-white/50"
              >
                <Icon size={14} className={tone} />
                {section.label}
                <span title={showPagination ? tr("本页条目数") : tr("条目数")} className="rounded-full bg-white/70 px-1.5 text-[11px] font-medium tabular-nums text-[#525E70]">{count}</span>
                <ChevronRight size={14} className={`ml-auto text-[#64748B] ${collapsed ? "" : "rotate-90"}`} />
              </button>
              <div role={section.groups ? "group" : "listbox"} aria-label={section.label} hidden={collapsed}
                className="min-h-0 space-y-1 overflow-y-auto rounded-b-xl px-1 pb-1">
                {section.groups ? section.groups.map(group => {
                  const folded = collapsedGroups.includes(group.id);
                  if (!group.items.length) return null;
                  return (
                    <div key={group.id}>
                      <button
                        type="button"
                        aria-expanded={!folded}
                        onClick={() => toggleGroup(group.id)}
                        className="flex h-7 w-full cursor-pointer items-center gap-1.5 rounded-md px-2 text-xs font-medium text-slate-600 hover:bg-white/50"
                      >
                        <ChevronRight size={12} className={folded ? "" : "rotate-90"} />
                        {group.label}
                        <span className="tabular-nums text-slate-500">{group.items.length}</span>
                        <span className="ml-1 h-px flex-1 bg-slate-400/20" />
                      </button>
                      <div role="listbox" aria-label={group.label} hidden={folded} className="space-y-1">
                        {group.items.map(renderRow)}
                      </div>
                    </div>
                  );
                }) : count ? section.items.map(renderRow) : (
                  <div className="px-2 pb-1 text-ui-meta text-[#606067]">{showPagination ? tr("本页暂无条目") : tr("暂无条目")}</div>
                )}
              </div>
              {resizable && next !== -1 && (
                <QueueDivider layout={layout} sections={sections} upper={index} lower={next} />
              )}
            </section>
          );
        })}
        {!isLoading &&
          !personal &&
          sections.map((section) => (
            <div key={section.id}>
              {section.label && (sections.length > 1 || section.id !== "watching" || section.items.some(item => item.protocol !== "github_pr")) && (
                <div className="flex items-center gap-1.5 px-2.5 pb-1.5 text-xs font-semibold text-[#46546A]">
                  <span>{section.label}</span>
                  <span className="rounded-full bg-white/65 px-1.5 text-[11px] font-medium tabular-nums">{section.items.length}</span>
                </div>
              )}
              <div className="space-y-1">{section.items.map(renderRow)}</div>
            </div>
          ))}

      </div>
      {(repos.length > 0 || showPagination) && (
        <div className={showPagination
          ? "mx-1 flex shrink-0 flex-wrap items-center gap-1.5 border-t border-black/[0.08] px-1 py-2"
          : "absolute bottom-3 left-2 z-10 flex items-center gap-1.5"}>
          {repos.length > 0 && <StorageBar key={selectedRepoId ?? "all"} repos={repos} scope={repoScope} />}
          <button
            type="button"
            aria-label={tr("AI 用量")}
            title={tr("AI 用量")}
            onClick={() => openSettings("usage")}
            className="grid size-7 shrink-0 cursor-pointer place-items-center rounded-full bg-white/85 text-[#27364D] shadow-[0_1px_5px_#24324b14,0_0_0_1px_#24324b0d] backdrop-blur-xl transition-colors hover:bg-white hover:text-[#0058B3] focus-visible:ring-2 focus-visible:ring-blue-500"
          >
            <ChartNoAxesCombined size={15} aria-hidden="true" />
          </button>
          {showPagination && onPageChange && (
            <nav aria-label={tr("队列分页")} className="ml-auto flex items-center gap-0.5 text-xs tabular-nums text-[#46546A]">
              <button aria-label={tr("上一页")} title={tr("上一页")} disabled={page === 1} className="grid size-7 place-items-center rounded-lg enabled:hover:bg-white/70 disabled:opacity-35" onClick={() => onPageChange(page-1)}>
                <ChevronLeft size={16} />
              </button>
              <form className="flex items-center gap-1" onSubmit={event => {
                event.preventDefault();
                const target = Number(new FormData(event.currentTarget).get("page"));
                if (Number.isInteger(target) && target >= 1 && target <= pageCount) onPageChange(target);
              }}>
                <input key={page} name="page" aria-label={tr("跳转页码")} type="number" min={1} max={pageCount} defaultValue={page}
                  className="h-7 w-10 rounded-lg bg-white/75 text-center [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none" />
                <span>/ {pageCount}</span>
                <button aria-label={tr("跳转")} title={tr("跳转")} className="grid size-6 place-items-center rounded-md hover:bg-white/70 hover:text-[#0058B3]"><CornerDownLeft size={13} /></button>
              </form>
              <button aria-label={tr("下一页")} title={tr("下一页")} disabled={page === pageCount} className="grid size-7 place-items-center rounded-lg enabled:hover:bg-white/70 disabled:opacity-35" onClick={() => onPageChange(page+1)}>
                <ChevronRight size={16} />
              </button>
            </nav>
          )}
        </div>
      )}
    </aside>
  );
}
