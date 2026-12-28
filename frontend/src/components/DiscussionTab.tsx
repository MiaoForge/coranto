import { useMemo, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  FileCode2,
  GitPullRequest,
  ListTree,
  MessageSquare,
  Reply,
  RotateCw,
} from "lucide-react";
import type {
  AuthorChecklistEntryDto,
  DiscussionMessageDto,
  ItemDetailResponse,
  ItemDiscussionResponse,
  ProtocolKind,
} from "../generated";
import {
  type CodeAnchor,
  type ReplyTarget,
  useUiStore,
} from "../store/uiStore";
import {
  computeHiddenDescendantCounts,
  formatFileRefLabel,
  normalizeDiffSide,
  splitBodyWithFileLinks,
} from "../utils/discussion";

interface DiscussionTabProps {
  protocol: ProtocolKind;
  itemId: string;
  latestRevision: string;
  detail: ItemDetailResponse | null;
  discussion: ItemDiscussionResponse | null;
  isLoading: boolean;
  errorMessage: string | null;
  onJumpToCode: (anchor: CodeAnchor) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
}

function formatDate(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatDiffAnchorLabel(
  filePath: string,
  startLine: number,
  endLine?: number,
): string {
  return endLine !== undefined && endLine !== startLine
    ? `${filePath}:${startLine}-${endLine}`
    : `${filePath}:${startLine}`;
}

function firstSnippetLine(body: string): string {
  const line = body
    .split("\n")
    .map((l) => l.trim())
    .find((l) => l.length > 0 && !l.startsWith(">"));
  return line ?? body.trim().slice(0, 80);
}

function computeVisibleTreeMessages(
  messages: ReadonlyArray<DiscussionMessageDto>,
  collapsedIds: ReadonlySet<string>,
): DiscussionMessageDto[] {
  const byId = new Map<string, DiscussionMessageDto>();
  for (const m of messages) {
    byId.set(m.id, m);
  }
  return messages.filter((msg) => {
    let cursor = msg.parent_id;
    const seen = new Set<string>();
    while (cursor && !seen.has(cursor)) {
      seen.add(cursor);
      if (collapsedIds.has(cursor)) {
        return false;
      }
      cursor = byId.get(cursor)?.parent_id;
    }
    return true;
  });
}

function buildReplyTarget(
  protocol: ProtocolKind,
  itemId: string,
  latestRevision: string,
  msg: DiscussionMessageDto,
): ReplyTarget {
  const authorLabel = msg.author_login
    ? `@${msg.author_login}`
    : msg.author_address
      ? `${msg.author_name} <${msg.author_address}>`
      : msg.author_name;

  return {
    protocol,
    itemId,
    revision: msg.revision ?? latestRevision,
    floorId: msg.id,
    authorLabel,
    targetMessageId: msg.message_id,
    replyToAddress: msg.author_address,
    subject: msg.subject,
    threadId: msg.thread_id,
    authorLogin: msg.author_login,
    filePath: msg.file_path,
    side: normalizeDiffSide(msg.diff_side),
    startLine: msg.start_line,
    endLine: msg.end_line,
  };
}

function checklistKindLabel(kind: AuthorChecklistEntryDto["kind"]): string {
  switch (kind) {
    case "failing_check":
      return "CI 失败";
    case "reviewer_comment":
      return "审稿意见";
    case "reviewer_reply":
      return "审稿回复";
  }
}

export function DiscussionTab({
  protocol,
  itemId,
  latestRevision,
  detail,
  discussion,
  isLoading,
  errorMessage,
  onJumpToCode,
  onReplyToFloor,
}: DiscussionTabProps) {
  const viewMode = useUiStore((s) => s.discussionViewMode);
  const setViewMode = useUiStore((s) => s.setDiscussionViewMode);
  const [collapsedIds, setCollapsedIds] = useState<Set<string>>(new Set());

  const messages = useMemo(
    () => discussion?.messages ?? [],
    [discussion?.messages],
  );

  const chronologicalMessages = useMemo(
    () =>
      [...messages].sort(
        (a, b) => a.sent_at - b.sent_at || a.id.localeCompare(b.id),
      ),
    [messages],
  );

  const descendantCounts = useMemo(
    () =>
      viewMode === "tree"
        ? computeHiddenDescendantCounts(messages)
        : new Map<string, number>(),
    [messages, viewMode],
  );

  const visibleMessages = useMemo(
    () =>
      viewMode === "tree"
        ? computeVisibleTreeMessages(messages, collapsedIds)
        : chronologicalMessages,
    [viewMode, messages, collapsedIds, chronologicalMessages],
  );

  const toggleCollapse = (id: string) => {
    setCollapsedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };

  const expandAll = () => setCollapsedIds(new Set());
  const collapseAll = () => {
    setCollapsedIds(new Set(messages.map((m) => m.id)));
  };

  const checklist =
    detail?.item.role === "authored" ? detail.author_checklist : undefined;

  return (
    <div className="space-y-5">
      {checklist && (
        <section
          aria-label="作者迭代清单"
          className="rounded-[10px] bg-[#F7F7F9] border border-black/[0.06] overflow-hidden"
        >
          <div className="px-4 py-3 hairline-b flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <CheckCircle2 className="w-4 h-4 text-[#1D1D1F]" />
              <h2 className="text-[13.5px] font-semibold text-[#1D1D1F]">
                作者迭代清单
              </h2>
              <span className="text-[11.5px] text-[#6E6E73]">
                {checklist.failing_check_count} 项 CI 失败 ·{" "}
                {checklist.feedback_comment_count} 条审稿意见
              </span>
            </div>
            <span className="text-[11px] text-[#86868B]">
              只读汇总 · Agent 自动改代码升版将在 M3.2 接入
            </span>
          </div>

          {checklist.entries.length === 0 ? (
            <div className="px-4 py-4 text-[12.5px] text-[#6E6E73]">
              当前暂无未处理的审稿意见或失败 CI 检查。
            </div>
          ) : (
            <ul className="divide-y divide-black/[0.05]">
              {checklist.entries.map((entry) => {
                const entryAnchor: CodeAnchor | null =
                  entry.file_path && entry.start_line !== undefined
                    ? {
                        itemId,
                        revision: latestRevision,
                        filePath: entry.file_path,
                        startLine: entry.start_line,
                        endLine: entry.end_line,
                      }
                    : null;
                return (
                  <li
                    key={entry.id}
                    className="px-4 py-3 flex items-start justify-between gap-3 bg-white/60"
                  >
                    <div className="flex items-start gap-2.5 min-w-0">
                      <AlertCircle
                        className={`w-3.5 h-3.5 mt-[3px] shrink-0 ${
                          entry.kind === "failing_check"
                            ? "text-[#CF222E]"
                            : "text-[#0071E3]"
                        }`}
                      />
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5 text-[12.5px]">
                          <span className="font-medium text-[#1D1D1F]">
                            {entry.title}
                          </span>
                          <span className="text-[11px] text-[#86868B]">
                            {checklistKindLabel(entry.kind)}
                          </span>
                          {entry.author && (
                            <span className="text-[11px] text-[#6E6E73]">
                              · {entry.author}
                            </span>
                          )}
                        </div>
                        {entry.body && (
                          <p className="mt-1 text-[12px] text-[#6E6E73] line-clamp-2 leading-[1.5]">
                            {entry.body}
                          </p>
                        )}
                        <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                          {entryAnchor && (
                            <button
                              type="button"
                              className="inline-flex items-center gap-1 font-mono-code text-[11px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-1.5 py-0.5 rounded-[5px] cursor-pointer"
                              onClick={() => onJumpToCode(entryAnchor)}
                            >
                              <FileCode2 className="w-3 h-3" />
                              {formatDiffAnchorLabel(
                                entryAnchor.filePath,
                                entryAnchor.startLine,
                                entryAnchor.endLine,
                              )}
                            </button>
                          )}
                          {entry.file_refs.map((ref) => (
                            <button
                              key={`${entry.id}-${formatFileRefLabel(ref)}`}
                              type="button"
                              className="inline-flex items-center gap-1 font-mono-code text-[11px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-1.5 py-0.5 rounded-[5px] cursor-pointer"
                              onClick={() =>
                                onJumpToCode({
                                  itemId,
                                  revision: latestRevision,
                                  filePath: ref.path,
                                  startLine: ref.start_line,
                                  endLine: ref.end_line,
                                })
                              }
                            >
                              {formatFileRefLabel(ref)}
                            </button>
                          ))}
                        </div>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <div
          role="group"
          aria-label="讨论排序模式"
          className="seg-track shrink-0"
        >
          <button
            type="button"
            aria-pressed={viewMode === "tree"}
            className={`seg-btn flex items-center gap-1.5 ${viewMode === "tree" ? "active" : ""}`}
            onClick={() => setViewMode("tree")}
          >
            <ListTree className="w-3.5 h-3.5" />
            对话树
          </button>
          <button
            type="button"
            aria-pressed={viewMode === "chronological"}
            className={`seg-btn flex items-center gap-1.5 ${viewMode === "chronological" ? "active" : ""}`}
            onClick={() => setViewMode("chronological")}
          >
            <Clock className="w-3.5 h-3.5" />
            时间顺序
          </button>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            type="button"
            className="px-2.5 py-1 rounded-[6px] text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
            onClick={expandAll}
          >
            展开全部
          </button>
          <button
            type="button"
            className="px-2.5 py-1 rounded-[6px] text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
            onClick={collapseAll}
          >
            折叠全部
          </button>
        </div>
      </div>

      {isLoading && (
        <div className="py-10 text-center text-[12.5px] text-[#86868B] flex items-center justify-center gap-2">
          <RotateCw className="w-3.5 h-3.5 animate-spin" />
          正在加载讨论线程…
        </div>
      )}

      {!isLoading && errorMessage && (
        <div
          role="alert"
          className="px-4 py-3 rounded-[9px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12.5px] text-[#7C1D24]"
        >
          {errorMessage}
        </div>
      )}

      {!isLoading && !errorMessage && messages.length === 0 && (
        <div className="rounded-[10px] bg-[#F7F7F9] border border-black/[0.06] px-5 py-8 text-center text-[13px] text-[#6E6E73]">
          <MessageSquare className="w-4 h-4 mx-auto mb-2 text-[#86868B]" />
          当前条目暂无讨论记录。
        </div>
      )}

      {!isLoading && !errorMessage && visibleMessages.length > 0 && (
        <ol aria-label="讨论楼层列表" className="space-y-2.5">
          {visibleMessages.map((msg) => {
            const isCollapsed = collapsedIds.has(msg.id);
            const hiddenReplies =
              viewMode === "tree" ? descendantCounts.get(msg.id) ?? 0 : 0;
            const visualDepth =
              viewMode === "tree" ? Math.min(msg.depth, 5) : 0;
            const indentPx = visualDepth * 20;
            const displayAuthor = msg.author_login
              ? `@${msg.author_login}`
              : msg.author_name;
            const reviewAnchor: CodeAnchor | null =
              msg.file_path && msg.start_line !== undefined
                ? {
                    itemId,
                    revision: latestRevision,
                    sourceRevision: msg.revision,
                    filePath: msg.file_path,
                    side: normalizeDiffSide(msg.diff_side),
                    startLine: msg.start_line,
                    endLine: msg.end_line,
                    threadId: msg.thread_id,
                    messageId: msg.message_id,
                    patchIndex: msg.patch_index,
                  }
                : null;
            const bodySegments = splitBodyWithFileLinks(msg.body, msg.file_refs);

            return (
              <li
                key={msg.id}
                data-depth={msg.depth}
                style={{ marginLeft: `${indentPx}px` }}
                className={
                  visualDepth > 0
                    ? "pl-3 border-l-2 border-black/[0.07]"
                    : ""
                }
              >
                <article className="rounded-[10px] bg-white border border-black/[0.07] shadow-[0_1px_2px_rgba(15,23,42,0.03)] overflow-hidden">
                  <header className="px-4 py-2.5 bg-[#FAFAFC] hairline-b flex items-center justify-between gap-3">
                    <div className="flex items-center gap-2 min-w-0">
                      <button
                        type="button"
                        aria-expanded={!isCollapsed}
                        aria-label={
                          isCollapsed
                            ? `展开 ${displayAuthor} 的发言`
                            : `折叠 ${displayAuthor} 的发言`
                        }
                        className="p-0.5 rounded text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer shrink-0"
                        onClick={() => toggleCollapse(msg.id)}
                      >
                        {isCollapsed ? (
                          <ChevronRight className="w-3.5 h-3.5" />
                        ) : (
                          <ChevronDown className="w-3.5 h-3.5" />
                        )}
                      </button>

                      <span className="text-[12.5px] font-semibold text-[#1D1D1F] truncate">
                        {displayAuthor}
                      </span>
                      {msg.author_address && (
                        <span className="hidden sm:inline font-mono-code text-[11px] text-[#86868B] truncate">
                          &lt;{msg.author_address}&gt;
                        </span>
                      )}
                      {msg.revision && (
                        <span className="font-mono-code text-[10.5px] text-[#6E6E73] bg-black/[0.04] px-1.5 py-0.5 rounded-[4px] shrink-0">
                          {msg.revision}
                          {msg.patch_index !== undefined
                            ? ` · #${msg.patch_index}`
                            : ""}
                        </span>
                      )}
                      {msg.is_resolved && (
                        <span className="text-[10.5px] text-[#1A7F37] shrink-0">
                          已解决
                        </span>
                      )}
                      {msg.is_outdated && (
                        <span className="text-[10.5px] text-[#86868B] shrink-0">
                          已过时
                        </span>
                      )}
                      <span className="text-[11px] text-[#86868B] shrink-0">
                        {formatDate(msg.sent_at)}
                      </span>
                    </div>

                    <div className="flex items-center gap-2 shrink-0">
                      {isCollapsed && hiddenReplies > 0 && (
                        <span className="text-[11px] text-[#86868B]">
                          已隐藏 {hiddenReplies} 条回复
                        </span>
                      )}
                      <button
                        type="button"
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[6px] text-[11.5px] font-medium text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
                        onClick={() =>
                          onReplyToFloor(
                            buildReplyTarget(
                              protocol,
                              itemId,
                              latestRevision,
                              msg,
                            ),
                          )
                        }
                      >
                        <Reply className="w-3 h-3" />
                        回复
                      </button>
                    </div>
                  </header>

                  {isCollapsed ? (
                    <div className="px-4 py-2 text-[12px] text-[#6E6E73] truncate">
                      {firstSnippetLine(msg.body)}
                    </div>
                  ) : (
                    <div className="px-4 py-3 space-y-2.5">
                      {msg.subject && msg.depth === 0 && (
                        <div className="text-[12px] font-medium text-[#6E6E73]">
                          {msg.subject}
                        </div>
                      )}

                      {reviewAnchor && (
                        <button
                          type="button"
                          className="inline-flex items-center gap-1.5 font-mono-code text-[11.5px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-2 py-0.5 rounded-[5px] cursor-pointer"
                          onClick={() => onJumpToCode(reviewAnchor)}
                        >
                          <GitPullRequest className="w-3 h-3" />
                          {formatDiffAnchorLabel(
                            reviewAnchor.filePath,
                            reviewAnchor.startLine,
                            reviewAnchor.endLine,
                          )}
                        </button>
                      )}

                      <div className="text-[13px] text-[#1D1D1F] leading-[1.6] whitespace-pre-wrap break-words">
                        {bodySegments.map((seg, idx) =>
                          seg.kind === "text" ? (
                            <span key={idx}>{seg.text}</span>
                          ) : (
                            <button
                              key={idx}
                              type="button"
                              className="font-mono-code text-[12px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-1 rounded-[4px] cursor-pointer"
                              onClick={() =>
                                onJumpToCode({
                                  itemId,
                                  revision: latestRevision,
                                  sourceRevision: msg.revision,
                                  filePath: seg.ref.path,
                                  startLine: seg.ref.start_line,
                                  endLine: seg.ref.end_line,
                                  messageId: msg.message_id,
                                  threadId: msg.thread_id,
                                  patchIndex: msg.patch_index,
                                })
                              }
                            >
                              {seg.text}
                            </button>
                          ),
                        )}
                      </div>

                      {msg.file_refs.length > 0 && (
                        <div className="pt-1 flex flex-wrap items-center gap-1.5">
                          {msg.file_refs.map((ref) => {
                            const label = formatFileRefLabel(ref);
                            return (
                              <button
                                key={`${msg.id}-chip-${label}`}
                                type="button"
                                className="inline-flex items-center gap-1 font-mono-code text-[11px] text-[#6E6E73] hover:text-[#0071E3] bg-black/[0.035] hover:bg-[#0071E3]/[0.08] px-1.5 py-0.5 rounded-[5px] transition-colors cursor-pointer"
                                onClick={() =>
                                  onJumpToCode({
                                    itemId,
                                    revision: latestRevision,
                                    sourceRevision: msg.revision,
                                    filePath: ref.path,
                                    startLine: ref.start_line,
                                    endLine: ref.end_line,
                                    messageId: msg.message_id,
                                    threadId: msg.thread_id,
                                    patchIndex: msg.patch_index,
                                  })
                                }
                              >
                                <FileCode2 className="w-3 h-3" />
                                {label}
                              </button>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  )}
                </article>
              </li>
            );
          })}
        </ol>
      )}
    </div>
  );
}
