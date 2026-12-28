import {
  GitPullRequest,
  Mail,
  PanelLeft,
  RefreshCw,
  Reply,
  X,
} from "lucide-react";
import type {
  BuildRecipeDto,
  CreateBuildRecipeRequest,
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
  NavigationTargetDto,
  VerificationRunDto,
  WorktreeDto,
} from "../generated";
import {
  WORKSPACE_TABS,
  type CodeAnchor,
  type ReplyTarget,
  useUiStore,
} from "../store/uiStore";
import { AgentBar } from "./AgentBar";
import { BuildTab } from "./BuildTab";
import { DiffTab } from "./DiffTab";
import { DiscussionTab } from "./DiscussionTab";
import { EmbeddedTerminal } from "./EmbeddedTerminal";
import { VerificationStrip } from "./VerificationStrip";

interface MainCanvasProps {
  selectedItem: InboxItemSummaryDto | null;
  detail: ItemDetailResponse | null;
  discussion: ItemDiscussionResponse | null;
  diff: ItemDiffResponse | null;
  navigationTargets: ReadonlyArray<NavigationTargetDto>;
  recipes: ReadonlyArray<BuildRecipeDto>;
  buildRuns: ReadonlyArray<VerificationRunDto>;
  worktree: WorktreeDto | null;
  isDetailLoading: boolean;
  isDiscussionLoading: boolean;
  isDiffLoading: boolean;
  isBuildsLoading: boolean;
  isStartingBuild: boolean;
  isCancellingBuild: boolean;
  isPreparingWorktree: boolean;
  discussionError: string | null;
  diffError: string | null;
  buildError: string | null;
  isSyncing: boolean;
  syncIsError: boolean;
  onRefresh: () => void;
  onJumpToCode: (anchor: CodeAnchor) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
  onToggleViewed: (revision: string, filePath: string, viewed: boolean) => void;
  onPrepareWorktree: () => void;
  onStartBuild: (recipeId: string) => void;
  onCancelBuild: (runId: string) => void;
  onCreateRecipe: (payload: CreateBuildRecipeRequest) => Promise<void>;
  onDeleteRecipe: (recipeId: string) => Promise<void>;
  onAttachBuildToReply: (text: string, label: string) => void;
}

function roleLabel(role: InboxItemSummaryDto["role"]): string {
  switch (role) {
    case "to_review":
      return "待我评审";
    case "authored":
      return "我提交的";
    case "watching":
      return "关注中";
  }
}

function protocolLabel(protocol: InboxItemSummaryDto["protocol"]): string {
  return protocol === "github_pr" ? "GitHub PR" : "Mailing List";
}

function formatDate(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatDiffAnchorShort(
  filePath: string,
  startLine: number,
  endLine?: number,
): string {
  return endLine !== undefined && endLine !== startLine
    ? `${filePath}:${startLine}-${endLine}`
    : `${filePath}:${startLine}`;
}

export function MainCanvas({
  selectedItem,
  detail,
  discussion,
  diff,
  navigationTargets,
  recipes,
  buildRuns,
  worktree,
  isDetailLoading,
  isDiscussionLoading,
  isDiffLoading,
  isBuildsLoading,
  isStartingBuild,
  isCancellingBuild,
  isPreparingWorktree,
  discussionError,
  diffError,
  buildError,
  isSyncing,
  syncIsError,
  onRefresh,
  onJumpToCode,
  onReplyToFloor,
  onToggleViewed,
  onPrepareWorktree,
  onStartBuild,
  onCancelBuild,
  onCreateRecipe,
  onDeleteRecipe,
  onAttachBuildToReply,
}: MainCanvasProps) {
  const activeTab = useUiStore((s) => s.activeTab);
  const pendingCodeJump = useUiStore((s) => s.pendingCodeJump);
  const codeJumpNotice = useUiStore((s) => s.codeJumpNotice);
  const pendingBuildStepJump = useUiStore((s) => s.pendingBuildStepJump);
  const replyDraftAttachments = useUiStore((s) => s.replyDraftAttachments);
  const replyTarget = useUiStore((s) => s.replyTarget);
  const setActiveTab = useUiStore((s) => s.setActiveTab);
  const clearPendingCodeJump = useUiStore((s) => s.clearPendingCodeJump);
  const setCodeJumpNotice = useUiStore((s) => s.setCodeJumpNotice);
  const jumpToBuildStep = useUiStore((s) => s.jumpToBuildStep);
  const clearPendingBuildStepJump = useUiStore((s) => s.clearPendingBuildStepJump);
  const clearReplyDraftAttachments = useUiStore((s) => s.clearReplyDraftAttachments);
  const clearReplyTarget = useUiStore((s) => s.clearReplyTarget);
  const toggleDrawer = useUiStore((s) => s.toggleDrawer);
  const setSettingsOpen = useUiStore((s) => s.setSettingsOpen);
  const syncMessage = useUiStore((s) => s.syncMessage);

  const latestBuildRun = buildRuns[0] ?? null;
  const currentReplyAttachments = selectedItem
    ? replyDraftAttachments[selectedItem.id] ?? []
    : [];
  const activeJump =
    selectedItem && pendingCodeJump?.anchor.itemId === selectedItem.id
      ? pendingCodeJump
      : null;

  const activeRevision = selectedItem
    ? detail?.item.latest_revision ?? selectedItem.latest_revision
    : null;

  const isDiffRevisionStale = Boolean(
    activeJump && diff && diff.revision !== activeJump.anchor.revision,
  );
  const showDiffLoading = isDiffLoading || isDiffRevisionStale;

  return (
    <main className="canvas-sheet relative flex-1 flex flex-col h-full min-w-0 overflow-hidden">
      <header className="h-[52px] px-5 hairline-b flex items-center justify-between gap-3 shrink-0 bg-white/95 backdrop-blur-md">
        <div className="flex items-center gap-2.5 min-w-0">
          <button
            type="button"
            className="p-1.5 -ml-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] transition-colors cursor-pointer"
            aria-label="收起或展开侧栏"
            title="收起/展开侧栏 (b)"
            onClick={toggleDrawer}
          >
            <PanelLeft className="w-4 h-4" />
          </button>

          <div className="flex items-center gap-1.5 text-[13px] min-w-0">
            <span className="font-medium text-[#1D1D1F] truncate">
              {selectedItem ? selectedItem.repo_display_name : "Coranto"}
            </span>
            {selectedItem && (
              <>
                <span className="text-[#C7C7CC]">/</span>
                <span className="text-[#6E6E73] truncate font-mono-code text-[12px]">
                  {selectedItem.external_id} ·{" "}
                  {(activeRevision ?? selectedItem.latest_revision).slice(0, 10)}
                </span>
              </>
            )}
          </div>
        </div>

        <nav className="seg-track shrink-0" aria-label="主工作区标签">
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

        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12.5px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] active:scale-[0.98] transition-all cursor-pointer disabled:opacity-60"
            disabled={isSyncing}
            title="手动同步当前仓库或队列"
            onClick={onRefresh}
          >
            <RefreshCw className={`w-3.5 h-3.5 ${isSyncing ? "animate-spin" : ""}`} />
            <span>{isSyncing ? "同步中…" : "刷新"}</span>
          </button>
        </div>
      </header>

      <div className="flex-1 overflow-y-auto">
        <div className="w-full max-w-[1440px] mx-auto px-6 lg:px-8 pt-6 pb-28">
          {syncMessage && (
            <div
              role={syncIsError ? "alert" : "status"}
              className={`mb-5 px-3.5 py-2 rounded-[8px] border text-[12px] ${
                syncIsError
                  ? "bg-[#FFF3F2] border-[#CF222E]/20 text-[#7C1D24]"
                  : "bg-[#F7F7F9] border-black/[0.06] text-[#6E6E73]"
              }`}
            >
              {syncMessage}
            </div>
          )}

          {codeJumpNotice && (
            <div
              role="status"
              className="mb-5 px-3.5 py-2 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/30 text-[12px] text-[#8A4B00] flex items-center justify-between gap-2"
            >
              <span>{codeJumpNotice}</span>
              <button
                type="button"
                aria-label="关闭定位提示"
                className="text-[#8A4B00]/70 hover:text-[#8A4B00] cursor-pointer"
                onClick={() => setCodeJumpNotice(null)}
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          )}

          {!selectedItem ? (
            <div className="pt-20 text-center">
              <p className="text-[15px] font-medium text-[#1D1D1F]">
                从左侧队列选择一条补丁系列或 PR
              </p>
              <p className="mt-2 text-[12.5px] text-[#6E6E73]">
                可使用 <kbd className="kbd-hint">j</kbd> / <kbd className="kbd-hint">k</kbd>{" "}
                切换条目，<kbd className="kbd-hint">⌘K</kbd> 打开命令面板，或在设置中接入仓库订阅。
              </p>
              <button
                type="button"
                className="mt-5 px-3.5 py-1.5 rounded-[7px] text-[12.5px] font-medium text-[#1D1D1F] bg-[#F5F5F7] hover:bg-[#ECECEF] transition-colors cursor-pointer"
                onClick={() => setSettingsOpen(true)}
              >
                配置仓库与订阅
              </button>
            </div>
          ) : (
            <>
              <div className="mb-5 pb-4 hairline-b">
                <div className="flex items-baseline justify-between gap-4">
                  <h1 className="text-[21px] font-semibold tracking-[-0.025em] text-[#1D1D1F] leading-[1.35]">
                    {selectedItem.title}
                  </h1>
                  <span className="text-[12px] text-[#86868B] shrink-0 flex items-center gap-1">
                    {selectedItem.protocol === "github_pr" ? (
                      <GitPullRequest className="w-3.5 h-3.5" />
                    ) : (
                      <Mail className="w-3.5 h-3.5" />
                    )}
                    {protocolLabel(selectedItem.protocol)}
                  </span>
                </div>

                <div className="mt-2 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[12.5px] text-[#6E6E73]">
                  <span>{selectedItem.author_name}</span>
                  {selectedItem.author_email && (
                    <span className="font-mono-code text-[11.5px] text-[#86868B]">
                      &lt;{selectedItem.author_email}&gt;
                    </span>
                  )}
                  <span className="text-[#C7C7CC]">·</span>
                  <span>{roleLabel(selectedItem.role)}</span>
                  <span className="text-[#C7C7CC]">·</span>
                  <span className="font-mono-code text-[11.5px]">
                    {selectedItem.repo_slug}
                  </span>
                  <span className="text-[#C7C7CC]">·</span>
                  <span>{selectedItem.message_or_comment_count} 条讨论</span>
                  <span className="text-[#C7C7CC]">·</span>
                  <span>更新于 {formatDate(selectedItem.updated_at)}</span>
                  {selectedItem.ci_summary && (
                    <>
                      <span className="text-[#C7C7CC]">·</span>
                      <span>CI: {selectedItem.ci_summary}</span>
                    </>
                  )}
                </div>

                {activeTab !== "build" && (
                  <VerificationStrip
                    latestRun={latestBuildRun}
                    onJumpToStep={jumpToBuildStep}
                    onOpenBuildTab={() => setActiveTab("build")}
                  />
                )}
              </div>

              {activeTab === "thread" && (
                <DiscussionTab
                  protocol={selectedItem.protocol}
                  itemId={selectedItem.id}
                  latestRevision={activeRevision ?? selectedItem.latest_revision}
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
                <section className="rounded-[10px] bg-[#F7F7F9] border border-black/[0.06] p-6 space-y-4">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 text-[14px] font-semibold text-[#1D1D1F]">
                      <Reply className="w-4 h-4 text-[#6E6E73]" />
                      <span>回信草稿（M1.5a 壳层）</span>
                    </div>
                    {replyTarget && (
                      <button
                        type="button"
                        className="text-[12px] text-[#0071E3] hover:underline cursor-pointer"
                        onClick={clearReplyTarget}
                      >
                        重置为顶层回复
                      </button>
                    )}
                  </div>

                  {replyTarget && replyTarget.itemId === selectedItem.id && (
                    <dl
                      aria-label="当前回复目标"
                      className="rounded-[8px] bg-white border border-black/[0.07] px-4 py-3 grid grid-cols-1 sm:grid-cols-2 gap-x-6 gap-y-2 text-[12px]"
                    >
                      {replyTarget.protocol === "mailing_list" ? (
                        <>
                          <div>
                            <dt className="text-[#86868B]">To</dt>
                            <dd className="font-mono-code text-[#1D1D1F] break-all">
                              {replyTarget.replyToAddress ?? replyTarget.authorLabel}
                            </dd>
                          </div>
                          <div>
                            <dt className="text-[#86868B]">In-Reply-To</dt>
                            <dd className="font-mono-code text-[#1D1D1F] break-all">
                              {replyTarget.targetMessageId ?? "-"}
                            </dd>
                          </div>
                          {replyTarget.subject && (
                            <div className="sm:col-span-2">
                              <dt className="text-[#86868B]">Subject</dt>
                              <dd className="font-mono-code text-[#1D1D1F]">
                                {replyTarget.subject.startsWith("Re:")
                                  ? replyTarget.subject
                                  : `Re: ${replyTarget.subject}`}
                              </dd>
                            </div>
                          )}
                        </>
                      ) : (
                        <>
                          <div>
                            <dt className="text-[#86868B]">回复对象</dt>
                            <dd className="font-mono-code text-[#1D1D1F]">
                              {replyTarget.authorLogin
                                ? `@${replyTarget.authorLogin}`
                                : replyTarget.authorLabel}
                            </dd>
                          </div>
                          {replyTarget.threadId && (
                            <div>
                              <dt className="text-[#86868B]">Thread</dt>
                              <dd className="font-mono-code text-[#1D1D1F] break-all">
                                {replyTarget.threadId}
                              </dd>
                            </div>
                          )}
                          {replyTarget.filePath &&
                            replyTarget.startLine !== undefined && (
                              <div className="sm:col-span-2">
                                <dt className="text-[#86868B]">代码定位</dt>
                                <dd className="font-mono-code text-[#1D1D1F]">
                                  {formatDiffAnchorShort(
                                    replyTarget.filePath,
                                    replyTarget.startLine,
                                    replyTarget.endLine,
                                  )}
                                  {replyTarget.side ? ` (${replyTarget.side})` : ""}
                                </dd>
                              </div>
                            )}
                        </>
                      )}
                    </dl>
                  )}

                  {currentReplyAttachments.length > 0 && (
                    <div
                      data-testid="reply-draft-attachments"
                      className="rounded-[8px] bg-white border border-black/[0.08] p-4 space-y-2.5"
                    >
                      <div className="flex items-center justify-between gap-2 text-[12px]">
                        <span className="font-semibold text-[#1D1D1F]">
                          已附加的验证记录草稿（未自动发送）
                        </span>
                        <button
                          type="button"
                          className="text-[#6E6E73] hover:text-[#1D1D1F] cursor-pointer"
                          onClick={() =>
                            clearReplyDraftAttachments(selectedItem.id)
                          }
                        >
                          清除附件
                        </button>
                      </div>
                      {currentReplyAttachments.map((block, idx) => (
                        <pre
                          key={idx}
                          className="rounded-[6px] bg-[#F7F7F9] border border-black/[0.05] px-3 py-2 font-mono-code text-[11.5px] text-[#1D1D1F] whitespace-pre-wrap break-words"
                        >
                          {block}
                        </pre>
                      ))}
                    </div>
                  )}

                  <p className="text-[13px] text-[#6E6E73] leading-[1.6]">
                    {selectedItem.protocol === "mailing_list"
                      ? "Mailing List 72 列纯文本原位引述邮件编辑器与 Dry-run 校验将在 M1.7 接入。"
                      : "GitHub PR 批量 Review 预览（Comment / Approve / Request changes）将在 M1.7 接入。"}
                  </p>
                </section>
              )}

              {activeTab === "build" && (
                <div className="space-y-4">
                  <BuildTab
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
                    errorMessage={buildError}
                    onClearPendingJump={clearPendingBuildStepJump}
                    onPrepareWorktree={onPrepareWorktree}
                    onStartBuild={onStartBuild}
                    onCancelBuild={onCancelBuild}
                    onCreateRecipe={onCreateRecipe}
                    onDeleteRecipe={onDeleteRecipe}
                    onAttachToReplyDraft={onAttachBuildToReply}
                  />
                  <EmbeddedTerminal />
                </div>
              )}
            </>
          )}
        </div>
      </div>

      {selectedItem && (
        <AgentBar
          key={`${selectedItem.id}:${activeRevision ?? selectedItem.latest_revision}`}
          itemId={selectedItem.id}
          revision={activeRevision ?? selectedItem.latest_revision}
          protocol={selectedItem.protocol}
        />
      )}
    </main>
  );
}
