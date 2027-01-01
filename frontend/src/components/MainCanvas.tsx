import { RepoIcon } from "./RepoIcon";
import { tr, currentLocale } from "../i18n";
import { useDiscussionWindow } from "./useDiscussionWindow";
import { useEffect, useRef, useState } from "react";
import { GithubComment, type GithubCommentHandle } from "./GithubComment";
import {
  BellDot,
  CheckCheck,
  FolderGit2,
  GitPullRequest,
  HardDrive,
  Mail,
  PanelLeft,
  MessageSquare,
  Sparkles,
  RefreshCw,
  Terminal,
  Trash2,
} from "lucide-react";
import type {
  BuildRecipeDto,
  CreateBuildRecipeRequest,
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
  ItemRole,
  NavigationTargetDto,
  UpdateBuildRecipeRequest,
  VerificationRunDto,
  WorktreeDto,
  WorktreeListResponse,
  WorktreeStatus,
} from "../generated";
import {
  WORKSPACE_TABS,
  type CodeAnchor,
  type ReplyTarget,
  type WorkspaceTab,
  useUiStore,
} from "../store/uiStore";
import { AgentBar, type AgentBarHandle } from "./AgentBar";
import { BrandLogo, BrandMark } from "./BrandMark";
import { BuildTab } from "./BuildTab";
import { DiffTab } from "./DiffTab";
import { DiscussionTab } from "./DiscussionTab";
import { EmbeddedTerminal } from "./EmbeddedTerminal";
import { ReplyTab } from "./ReplyTab";
import { VerificationStrip } from "./VerificationStrip";

interface MainCanvasProps {
  emptyState?: "setup" | "failed" | "github" | "empty";
  selectedItem: InboxItemSummaryDto | null;
  detail: ItemDetailResponse | null;
  discussion: ItemDiscussionResponse | null;
  diff: ItemDiffResponse | null;
  navigationTargets: ReadonlyArray<NavigationTargetDto>;
  recipes: ReadonlyArray<BuildRecipeDto>;
  buildRuns: ReadonlyArray<VerificationRunDto>;
  worktree: WorktreeDto | null;
  worktreeList: WorktreeListResponse | null;
  availableItems: ReadonlyArray<InboxItemSummaryDto>;
  isDetailLoading: boolean;
  isDiscussionLoading: boolean;
  isDiffLoading: boolean;
  isBuildsLoading: boolean;
  isStartingBuild: boolean;
  isCancellingBuild: boolean;
  isPreparingWorktree: boolean;
  deletingWorktreeId?: string | null;
  isUpdatingItemRole?: boolean;
  discussionError: string | null;
  diffError: string | null;
  buildError: string | null;
  isSyncing: boolean;
  onRefresh: () => void;
  onJumpToCode: (anchor: CodeAnchor) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
  onToggleViewed: (revision: string, filePath: string, viewed: boolean) => void;
  onPrepareWorktree: () => void;
  onDeleteWorktree?: (worktreeId: string) => void;
  onUpdateItemRole?: (itemId: string, role: ItemRole) => void;
  onSetReadState?: (itemId: string, read: boolean) => void;
  lastSeenUpdatedAt?: number | null;
  onStartBuild: (recipeId: string) => void;
  onCancelBuild: (runId: string) => void;
  onCreateRecipe: (payload: CreateBuildRecipeRequest) => Promise<void>;
  onUpdateRecipe?: (
    recipeId: string,
    payload: UpdateBuildRecipeRequest,
  ) => Promise<void>;
  onDeleteRecipe: (recipeId: string) => Promise<void>;
  onAttachBuildToReply: (text: string, label: string) => Promise<void>;
  isAttachingBuildToReply?: boolean;
}

function roleLabel(role: InboxItemSummaryDto["role"]): string {
  switch (role) {
    case "to_review":
      return tr("待我评审");
    case "authored":
      return tr("我提交的");
    case "watching":
      return tr("关注中");
  }
}

function protocolLabel(protocol: InboxItemSummaryDto["protocol"]): string {
  return protocol === "github_pr" ? "GitHub PR" : "Mailing List";
}

function formatDate(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleString(currentLocale(), {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return idx === 0 ? `${Math.round(value)} B` : `${value.toFixed(1)} ${units[idx]}`;
}

function worktreeStatusMeta(status: WorktreeStatus): {
  label: string;
  className: string;
} {
  switch (status) {
    case "ready":
      return {
        label: tr("就绪"),
        className: "bg-[#34C759]/12 text-[#1A7F37]",
      };
    case "preparing":
      return {
        label: tr("准备中"),
        className: "bg-[#0071E3]/10 text-[#0058B3]",
      };
    case "removing":
      return {
        label: tr("移除中"),
        className: "bg-[#FF9500]/12 text-[#8A4B00]",
      };
    case "error":
      return {
        label: tr("异常"),
        className: "bg-[#FF3B30]/12 text-[#CF222E]",
      };
  }
}

export function MainCanvas({
  emptyState,
  selectedItem,
  detail,
  discussion,
  diff,
  navigationTargets,
  recipes,
  buildRuns,
  worktree,
  worktreeList,
  availableItems,
  isDetailLoading,
  isDiscussionLoading,
  isDiffLoading,
  isBuildsLoading,
  isStartingBuild,
  isCancellingBuild,
  isPreparingWorktree,
  deletingWorktreeId = null,
  isUpdatingItemRole = false,
  discussionError,
  diffError,
  buildError,
  isSyncing,
  onRefresh,
  onJumpToCode,
  onReplyToFloor,
  onToggleViewed,
  onPrepareWorktree,
  onDeleteWorktree,
  onUpdateItemRole,
  onSetReadState,
  lastSeenUpdatedAt = null,
  onStartBuild,
  onCancelBuild,
  onCreateRecipe,
  onUpdateRecipe,
  onDeleteRecipe,
  onAttachBuildToReply,
  isAttachingBuildToReply = false,
}: MainCanvasProps) {
  const agentEditor = useRef<AgentBarHandle>(null);
  const commentEditor = useRef<GithubCommentHandle>(null);
  const [inputMode, setInputMode] = useState<{ itemId: string; tab: WorkspaceTab; mode: "agent" | "comment" } | null>(null);
  const activeTab = useUiStore((s) => s.activeTab);
  const pendingCodeJump = useUiStore((s) => s.pendingCodeJump);
  const pendingBuildStepJump = useUiStore((s) => s.pendingBuildStepJump);
  const replyTarget = useUiStore((s) => s.replyTarget);
  const setActiveTab = useUiStore((s) => s.setActiveTab);
  const clearPendingCodeJump = useUiStore((s) => s.clearPendingCodeJump);
  const jumpToBuildStep = useUiStore((s) => s.jumpToBuildStep);
  const clearPendingBuildStepJump = useUiStore((s) => s.clearPendingBuildStepJump);
  const clearReplyTarget = useUiStore((s) => s.clearReplyTarget);
  const toggleDrawer = useUiStore((s) => s.toggleDrawer);
  const openSettings = useUiStore((s) => s.openSettings);
  const setSelectedItemId = useUiStore((s) => s.setSelectedItemId);

  const readyWorktreePath =
    worktree?.status === "ready" ? worktree.path : undefined;
  const activeJump =
    selectedItem && pendingCodeJump?.anchor.itemId === selectedItem.id
      ? pendingCodeJump
      : null;

  const activeRevision = selectedItem
    ? detail?.item.latest_revision ?? selectedItem.latest_revision
    : null;

  // GitHub may keep the PR timestamp unchanged when a review arrives.
  const updatedAt = selectedItem?.updated_at ?? 0;
  const latestActivity = selectedItem?.protocol === "github_pr" && discussion?.item_id === selectedItem.id
    ? discussion.messages.reduce((latest, message) => Math.max(latest, message.sent_at), updatedAt)
    : updatedAt;

  const isDiffRevisionStale = Boolean(
    activeJump && diff && diff.revision !== activeJump.anchor.revision,
  );
  const showDiffLoading = isDiffLoading || isDiffRevisionStale;

  const commentDetail = selectedItem?.protocol === "github_pr" && detail?.item.id === selectedItem.id
    ? detail : null;
  const discussionWindow = activeTab === "thread" && Boolean(commentDetail);
  const showComment = !!commentDetail && (inputMode?.itemId === commentDetail.item.id && (inputMode.mode === "agent" || inputMode.tab === activeTab)
    ? inputMode.mode === "comment" : discussionWindow);
  const { floating, scrollArea, handle, position, avoidReply } = useDiscussionWindow(selectedItem?.id, {
    discussionWindow,
    reserveScrollSpace: activeTab !== "diff",
  });
  const hasDiscussionWindow = Boolean(selectedItem);
  useEffect(() => {
    if (!hasDiscussionWindow) return;
    // Capture the completed click before a reply button opens its new target.
    // Pointer-down would also dismiss on a drag, selection or touch scroll.
    function onOutsideClick(event: MouseEvent) {
      if (!floating.current || event.composedPath().includes(floating.current)) return;
      if (!showComment && event.target instanceof Element && event.target.closest("[data-workspace-tabs]")) return;
      if (showComment) commentEditor.current?.collapse();
      else agentEditor.current?.collapse();
    }
    document.addEventListener("click", onOutsideClick, true);
    return () => document.removeEventListener("click", onOutsideClick, true);
  }, [floating, hasDiscussionWindow, showComment]);

  const modeSwitch = commentDetail ? (
    <div className="flex items-center gap-1 shrink-0">
      {handle}
      <div role="group" aria-label={tr("输入模式")} className="seg-track shrink-0">
        <button type="button" aria-pressed={showComment}
          className={`seg-btn flex items-center gap-1.5 ${showComment ? "active" : ""}`}
          onClick={() => {
            setInputMode({tab: activeTab, itemId: commentDetail.item.id, mode: "comment"});
            commentEditor.current?.compose();
          }}>
          <MessageSquare size={14}/>{tr("发评论")}
        </button>
        <button type="button" aria-pressed={!showComment}
          className={`seg-btn flex items-center gap-1.5 ${!showComment ? "active" : ""}`}
          onClick={() => {
            setInputMode({tab: activeTab, itemId: commentDetail.item.id, mode: "agent"});
            agentEditor.current?.expand();
          }}>
          <Sparkles size={14}/>{tr("问 Agent")}
        </button>
      </div>
    </div>
  ) : handle;

  return (
    <main className="canvas-sheet relative flex-1 flex flex-col h-full min-w-0 overflow-hidden">
      <header className="h-[52px] hairline-b flex items-center shrink-0 bg-white/95 backdrop-blur-md">
        <div className="@container flex min-w-0 flex-[1_0_2.75rem] items-center gap-2.5 pl-5">
          <button
            type="button"
            className="p-1.5 -ml-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] transition-colors cursor-pointer"
            aria-label={tr("收起或展开侧栏")}
            title={tr("收起/展开侧栏 (b)")}
            onClick={toggleDrawer}
          >
            <PanelLeft className="w-4 h-4" />
          </button>

          <div className="hidden @[7rem]:flex items-center gap-1.5 text-ui min-w-0">
            {selectedItem ? (
              <RepoIcon key={selectedItem.repo_id} id={selectedItem.repo_id} protocol={selectedItem.protocol} />
            ) : (
              <BrandMark className="w-4 h-4 shrink-0" />
            )}
            <span className="font-medium text-[#1D1D1F] truncate">
              {selectedItem ? selectedItem.repo_display_name : "Coranto"}
            </span>
            {selectedItem && (
              <>
                <span className="hidden @[16rem]:inline text-[#C7C7CC]">/</span>
                <span className="hidden @[16rem]:inline text-[#6E6E73] truncate font-mono-code text-[12px]">
                  {selectedItem.external_id} ·{" "}
                  {(activeRevision ?? selectedItem.latest_revision).slice(0, 10)}
                </span>
              </>
            )}
          </div>
        </div>

        <nav data-workspace-tabs className="seg-track mx-3 shrink-0" aria-label={tr("主工作区标签")}>
          {WORKSPACE_TABS.map((tab) => (
            <button
              key={tab.id}
              type="button"
              aria-pressed={activeTab === tab.id}
              className={`seg-btn ${activeTab === tab.id ? "active" : ""}`}
              title={
                tab.id === "reply"
                  ? `${tab.label} (${tab.keyHint} / r)`
                  : `${tab.label} (${tab.keyHint})`
              }
              onClick={() => setActiveTab(tab.id)}
            >
              {tab.label}
            </button>
          ))}
        </nav>

        <div aria-hidden="true" className="workspace-rail-spacer" />
        <div className="flex min-w-0 flex-[1_0_2.75rem] items-center justify-end pr-5">
          <button
            type="button"
            className="flex shrink-0 items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12.5px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] active:scale-[0.98] transition-all cursor-pointer disabled:opacity-60"
            disabled={isSyncing}
            title={tr("手动同步当前仓库或队列")}
            onClick={onRefresh}
          >
            <RefreshCw className={`w-3.5 h-3.5 ${isSyncing ? "animate-spin" : ""}`} />
            <span>{isSyncing ? tr("同步中…") : tr("刷新")}</span>
          </button>
        </div>
      </header>

      <div ref={scrollArea} className="min-h-0 flex-1 overflow-y-auto">
        <div
          className={
            selectedItem && activeTab === "diff"
              ? "w-full h-full flex flex-col px-3 lg:px-4 py-3"
              : `w-full mx-auto px-4 lg:px-6 pt-4 pb-5 ${
                  activeTab === "build" ? "max-w-[1600px]" :
                  activeTab === "reply" && selectedItem?.protocol === "github_pr"
                    ? "max-w-[1360px]" : "max-w-[1200px]"
                }`
          }
        >
          {!selectedItem && activeTab === "build" ? (
            <section
              aria-label={tr("本地 Worktree 与构建总览")}
              className="w-full max-w-[1160px] mx-auto space-y-4"
            >
              <div className="pb-4 hairline-b flex items-start justify-between gap-4">
                <div>
                  <h1 className="text-[20px] font-semibold tracking-[-0.02em] text-[#1D1D1F] flex items-center gap-2">
                    <Terminal className="w-5 h-5 text-[#6E6E73]" />
                    {tr("本地 Worktree 与构建总览")}
                  </h1>
                </div>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="p-4 rounded-[11px] bg-[#FAFAFC] border border-black/[0.06] flex items-center gap-3">
                  <div className="w-9 h-9 rounded-[9px] bg-white border border-black/[0.06] flex items-center justify-center shrink-0">
                    <FolderGit2 className="w-4 h-4 text-[#0071E3]" />
                  </div>
                  <div>
                    <div className="text-[11.5px] text-[#6E6E73]">{tr("已准备 Worktree")}</div>
                    <div className="text-[18px] font-semibold text-[#1D1D1F] font-mono-code">
                      {worktreeList?.disk_summary.worktree_count ?? 0}
                    </div>
                  </div>
                </div>
                <div className="p-4 rounded-[11px] bg-[#FAFAFC] border border-black/[0.06] flex items-center gap-3">
                  <div className="w-9 h-9 rounded-[9px] bg-white border border-black/[0.06] flex items-center justify-center shrink-0">
                    <HardDrive className="w-4 h-4 text-[#6E6E73]" />
                  </div>
                  <div>
                    <div className="text-[11.5px] text-[#6E6E73]">{tr("磁盘占用汇总")}</div>
                    <div className="text-[18px] font-semibold text-[#1D1D1F] font-mono-code">
                      {formatBytes(worktreeList?.disk_summary.total_disk_bytes ?? 0)}
                    </div>
                  </div>
                </div>
              </div>

              {(worktreeList?.worktrees.length ?? 0) === 0 ? (
                <div className="p-6 rounded-[12px] bg-[#FAFAFC] border border-dashed border-black/[0.10] text-center space-y-2.5">
                  <p className="text-[14px] font-medium text-[#1D1D1F]">
                    {tr("当前尚无已准备的本地 Worktree")}
                  </p>
                  <p className="text-[12.5px] text-[#6E6E73] max-w-[460px] mx-auto leading-[1.6]">
                    {tr("选择补丁或 PR 后可准备工作树。")}
                  </p>
                  <div className="pt-1">
                    <button
                      type="button"
                      className="px-3.5 py-1.5 rounded-[7px] text-[12.5px] font-medium text-[#1D1D1F] bg-white border border-black/[0.10] hover:bg-[#F5F5F7] transition-colors cursor-pointer"
                      onClick={() => openSettings("repositories")}
                    >
                      {tr("配置仓库与订阅")}
                    </button>
                  </div>
                </div>
              ) : (
                <div className="space-y-2">
                  <h2 className="text-[12px] font-semibold text-[#6E6E73] uppercase tracking-[0.04em]">
                    {tr("本地 Worktree 列表 (")}{worktreeList!.worktrees.length})
                  </h2>
                  {worktreeList!.worktrees.map((wt) => {
                    const matchedItem = availableItems.find((i) => i.id === wt.item_id);
                    const badge = worktreeStatusMeta(wt.status);
                    const isDeleting = deletingWorktreeId === wt.id;
                    const cleanupBtn = onDeleteWorktree ? (
                      <button
                        type="button"
                        disabled={isDeleting || wt.status === "removing"}
                        aria-label={tr("清理 Worktree {0}", matchedItem ? matchedItem.title : wt.item_id)}
                        title={tr("删除并清理此本地 Worktree")}
                        onClick={(e) => {
                          e.stopPropagation();
                          onDeleteWorktree(wt.id);
                        }}
                        className="inline-flex items-center gap-1 px-2 py-1 rounded-[6px] text-[11.5px] font-medium text-[#CF222E] hover:bg-[#FFF3F2] disabled:opacity-50 transition-colors cursor-pointer shrink-0"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                        <span>{isDeleting ? tr("清理中…") : tr("清理")}</span>
                      </button>
                    ) : null;
                    const info = (
                      <div className="min-w-0 space-y-1 text-left">
                        <div className="flex flex-wrap items-center gap-2 min-w-0">
                          <span
                            className={`px-2 py-0.5 rounded-[5px] text-[11px] font-medium shrink-0 ${badge.className}`}
                          >
                            {badge.label}
                          </span>
                          <span className="font-medium text-[13px] text-[#1D1D1F] truncate">
                            {matchedItem ? matchedItem.title : wt.item_id}
                          </span>
                          {matchedItem && (
                            <span className="font-mono-code text-[11px] text-[#606067] shrink-0">
                              {wt.item_id}
                            </span>
                          )}
                        </div>
                        <div className="font-mono-code text-ui-meta text-[#6E6E73] truncate">
                          {wt.path}
                        </div>
                        <div className="text-[11px] text-[#606067] flex flex-wrap items-center gap-x-2">
                          <span>{tr("版本")} {wt.applied_revision.slice(0, 12)}</span>
                          <span>· {formatBytes(wt.disk_bytes)}</span>
                          {wt.active_leases > 0 && (
                            <span>{tr("· 活跃租约")} {wt.active_leases}</span>
                          )}
                        </div>
                      </div>
                    );
                    if (matchedItem) {
                      return (
                        <div
                          key={wt.id}
                          className="w-full px-4 py-3 rounded-[10px] bg-white border border-black/[0.075] hover:border-[#0071E3]/40 shadow-[0_1px_2px_rgba(15,23,42,0.03)] flex items-center justify-between gap-4 transition-colors"
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setSelectedItemId(wt.item_id);
                              setActiveTab("build");
                            }}
                            className="flex-1 min-w-0 flex items-center justify-between gap-4 cursor-pointer"
                          >
                            {info}
                            <span className="text-[11.5px] font-medium text-[#0071E3] shrink-0">
                              {tr("打开构建 →")}
                            </span>
                          </button>
                          {cleanupBtn}
                        </div>
                      );
                    }
                    return (
                      <div
                        key={wt.id}
                        className="w-full px-4 py-3 rounded-[10px] bg-white border border-black/[0.06] flex items-center justify-between gap-4"
                      >
                        {info}
                        {cleanupBtn}
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          ) : !selectedItem ? (
            <div className="min-h-[60vh] flex flex-col items-center justify-center text-center">
              <BrandLogo className="h-9 w-auto mx-auto mb-3 opacity-95" />
              <p className="text-[15px] font-medium text-[#1D1D1F]">
                {!emptyState ? tr("从左侧队列选择一条补丁系列或 PR")
                  : emptyState === "setup" ? tr("接入你的第一个仓库")
                  : isSyncing ? tr("正在同步仓库…")
                  : emptyState === "failed" ? tr("最近一次仓库同步失败")
                  : emptyState === "github" ? tr("当前视图暂无 PR") : tr("当前视图暂无条目")}
              </p>
              {emptyState && emptyState !== "setup" && !isSyncing && (
                <p className="mt-1.5 text-ui-sm text-[#6E6E73]">
                  {emptyState === "failed" ? tr("请检查账号权限和网络连接，然后重试。")
                    : tr("请检查当前筛选条件和仓库订阅规则。")}
                </p>
              )}
              {emptyState && (
                <div className="mt-3 flex items-center gap-2 text-[13px]">
                  {emptyState !== "setup" && (
                    <button type="button" disabled={isSyncing} onClick={onRefresh}
                      className="px-4 py-2 rounded-lg bg-[#0071E3] text-white disabled:opacity-50 cursor-pointer">
                      {isSyncing ? tr("正在同步…") : emptyState === "failed" ? tr("重试同步") : tr("立即同步")}
                    </button>
                  )}
                  <button type="button" className="px-4 py-2 rounded-lg bg-[#F5F5F7] hover:bg-[#ECECEF] cursor-pointer"
                    onClick={() => openSettings(emptyState === "github" || emptyState === "empty" ? "subscriptions" : "repositories")}>
                    {emptyState === "setup" ? tr("配置仓库与订阅") : emptyState === "failed" ? tr("查看仓库") : tr("管理订阅")}
                  </button>
                </div>
              )}
            </div>
          ) : (
            <>
              <div className="shrink-0 mb-3 pb-3 hairline-b">
                <div className="flex items-baseline justify-between gap-4">
                  <h1 className="text-[18px] xl:text-[20px] [overflow-wrap:anywhere] font-semibold tracking-[-0.025em] text-[#1D1D1F] leading-[1.35]">
                    {selectedItem.title}
                  </h1>
                  <span className="text-[12px] text-[#606067] shrink-0 flex items-center gap-1">
                    {selectedItem.protocol === "github_pr" ? (
                      <GitPullRequest className="w-3.5 h-3.5" />
                    ) : (
                      <Mail className="w-3.5 h-3.5" />
                    )}
                    {protocolLabel(selectedItem.protocol)}
                  </span>
                </div>

                <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-ui-sm text-[#6E6E73]">
                  <span>{selectedItem.author_name}</span>
                  {selectedItem.author_email && (
                    <span className="font-mono-code text-ui-meta text-[#606067]">
                      &lt;{selectedItem.author_email}&gt;
                    </span>
                  )}
                  <span className="text-[#C7C7CC]">·</span>
                  {onUpdateItemRole ? (
                    <div
                      role="group"
                      aria-label={tr("切换条目角色")}
                      className="inline-flex items-center rounded-[6px] bg-black/[0.045] p-0.5 text-[11.5px]"
                    >
                      <button
                        type="button"
                        disabled={isUpdatingItemRole}
                        aria-pressed={selectedItem.role === "to_review"}
                        onClick={() => {
                          if (selectedItem.role !== "to_review") {
                            onUpdateItemRole(selectedItem.id, "to_review");
                          }
                        }}
                        className={`px-2 py-0.5 rounded-[5px] transition-colors cursor-pointer disabled:opacity-60 ${
                          selectedItem.role === "to_review"
                            ? "bg-white text-[#1D1D1F] font-medium shadow-[0_1px_2px_rgba(15,23,42,0.08)]"
                            : "text-[#6E6E73] hover:text-[#1D1D1F]"
                        }`}
                      >
                        {tr("待我评审")}
                      </button>
                      <button
                        type="button"
                        disabled={isUpdatingItemRole}
                        aria-pressed={selectedItem.role === "authored"}
                        onClick={() => {
                          if (selectedItem.role !== "authored") {
                            onUpdateItemRole(selectedItem.id, "authored");
                          }
                        }}
                        className={`px-2 py-0.5 rounded-[5px] transition-colors cursor-pointer disabled:opacity-60 ${
                          selectedItem.role === "authored"
                            ? "bg-white text-[#1D1D1F] font-medium shadow-[0_1px_2px_rgba(15,23,42,0.08)]"
                            : "text-[#6E6E73] hover:text-[#1D1D1F]"
                        }`}
                      >
                        {tr("我提交的")}
                      </button>
                    </div>
                  ) : (
                    <span>{roleLabel(selectedItem.role)}</span>
                  )}
                  <span className="text-[#C7C7CC]">·</span>
                  <span className="font-mono-code text-ui-meta">
                    {selectedItem.repo_slug}
                  </span>
                  <span className="text-[#C7C7CC]">·</span>
                  <span>{selectedItem.message_or_comment_count} {tr("条讨论")}</span>
                  <span className="text-[#C7C7CC]">·</span>
                  <span>{tr("更新于")} {formatDate(latestActivity)}</span>
                  {selectedItem.ci_summary && selectedItem.ci_summary !== "none" && (
                    <>
                      <span className="text-[#C7C7CC]">·</span>
                      <span>CI: {selectedItem.ci_summary}</span>
                    </>
                  )}
                  {onSetReadState && (
                    <>
                      <span className="text-[#C7C7CC]">·</span>
                      <button
                        type="button"
                        onClick={() => onSetReadState(selectedItem.id, selectedItem.has_unread_updates === true)}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-black/[0.045] hover:bg-[#0071E3]/[0.10] hover:text-[#0058B3] text-[#424245] font-medium transition-colors cursor-pointer"
                      >
                        {selectedItem.has_unread_updates ? (
                          <CheckCheck className="w-3 h-3" />
                        ) : (
                          <BellDot className="w-3 h-3" />
                        )}
                        {selectedItem.has_unread_updates ? tr("标为已读") : tr("标为未读")}
                      </button>
                    </>
                  )}
                </div>

                {activeTab !== "build" && (
                  <VerificationStrip
                    latestRun={buildRuns.find(run => run.revision === activeRevision) ?? null}
                    onJumpToStep={jumpToBuildStep}
                    onOpenBuildTab={() => setActiveTab("build")}
                  />
                )}
              </div>

              {activeTab === "thread" && (
                <DiscussionTab
                  onCommentReply={(message, source) => {
                    setInputMode({tab: activeTab, itemId: selectedItem.id, mode: "comment"});
                    commentEditor.current?.replyTo(message, source);
                  }}
                  protocol={selectedItem.protocol}
                  itemId={selectedItem.id}
                  latestRevision={activeRevision ?? selectedItem.latest_revision}
                  lastSeenUpdatedAt={lastSeenUpdatedAt}
                  detail={detail}
                  discussion={discussion}
                  isLoading={isDiscussionLoading || isDetailLoading}
                  errorMessage={discussionError}
                  onJumpToCode={onJumpToCode}
                  onReplyToFloor={onReplyToFloor}
                />
              )}

              {activeTab === "diff" && (
                <DiffTab
                  key={`${selectedItem.id}:${activeRevision ?? ""}`}
                  itemId={selectedItem.id}
                  protocol={selectedItem.protocol}
                  latestRevision={activeRevision ?? selectedItem.latest_revision}
                  diff={diff}
                  discussion={discussion}
                  navigationTargets={navigationTargets}
                  isLoading={showDiffLoading}
                  errorMessage={diffError}
                  activeJump={activeJump}
                  onClearJump={clearPendingCodeJump}
                  onToggleViewed={onToggleViewed}
                  onReplyToFloor={onReplyToFloor}
                />
              )}

              {activeTab === "reply" && (
                <ReplyTab
                  prAuthorLogin={detail?.pr_author_login}
                  key={selectedItem.id}
                  item={selectedItem}
                  activeRevision={activeRevision ?? selectedItem.latest_revision}
                  diff={diff}
                  discussion={discussion}
                  buildRuns={buildRuns}
                  replyTarget={replyTarget}
                  onClearReplyTarget={clearReplyTarget}
                />
              )}

              {activeTab === "build" && (
                <div className="space-y-4">
                  <BuildTab
                    currentRevision={activeRevision ?? selectedItem.latest_revision}
                    itemId={selectedItem.id}
                    repoId={selectedItem.repo_id}
                    recipes={recipes}
                    runs={buildRuns}
                    worktree={worktree}
                    pendingJump={pendingBuildStepJump}
                    isLoading={isBuildsLoading}
                    isStarting={isStartingBuild}
                    isCancelling={isCancellingBuild}
                    isPreparingWorktree={isPreparingWorktree}
                    deletingWorktreeId={deletingWorktreeId}
                    isAttachingToReplyDraft={isAttachingBuildToReply}
                    errorMessage={buildError}
                    onClearPendingJump={clearPendingBuildStepJump}
                    onPrepareWorktree={onPrepareWorktree}
                    onDeleteWorktree={onDeleteWorktree}
                    onStartBuild={onStartBuild}
                    onCancelBuild={onCancelBuild}
                    onCreateRecipe={onCreateRecipe}
                    onUpdateRecipe={onUpdateRecipe}
                    onDeleteRecipe={onDeleteRecipe}
                    onAttachToReplyDraft={onAttachBuildToReply}
                  />
                  <EmbeddedTerminal
                    key={`${selectedItem.id}:${readyWorktreePath ?? ""}`}
                    cwd={readyWorktreePath}
                  />
                </div>
              )}
            </>
          )}
        </div>
      </div>

      <div
        ref={floating}
        role={selectedItem ? "region" : undefined}
        aria-label={selectedItem ? (discussionWindow ? tr("讨论悬浮窗") : tr("Agent 悬浮窗")) : undefined}
        style={selectedItem && position ? {
          left: `clamp(12px, ${position.x}px, 100% - min(var(--discussion-width), 100% - 40px) - 12px)`,
          top: `clamp(64px, ${position.y}px, 100% - var(--panel-height, 0px) - 12px)`,
          right: "auto", bottom: "auto",
        } : undefined}
        className={selectedItem
          ? "discussion-window pointer-events-none [&>section]:pointer-events-auto absolute inset-x-5 z-30 mx-auto w-[calc(100%-40px)] flex flex-col-reverse gap-2"
          : "contents"}
      >
        {commentDetail && (
          <GithubComment key={commentDetail.item.id} ref={commentEditor} detail={commentDetail}
            avoidReply={avoidReply} hidden={!showComment} modeSwitch={modeSwitch} />
        )}
        {selectedItem && (
          <AgentBar
            ref={agentEditor}
            buildRuns={buildRuns}
            minimized={showComment}
            modeSwitch={modeSwitch}
            key={`${selectedItem.id}:${activeRevision ?? selectedItem.latest_revision}`}
            itemId={selectedItem.id}
            revision={activeRevision ?? selectedItem.latest_revision}
            protocol={selectedItem.protocol}
          />
        )}
      </div>
    </main>
  );
}
