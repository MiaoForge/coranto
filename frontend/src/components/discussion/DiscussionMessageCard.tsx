import { FileIcon } from "../FileIcon";
import { tr } from "../../i18n";
import { GithubAvatar } from "../GithubAvatar";
import {
  ImmersiveTranslatedBody,
  TranslateActionButton,
  useInlineTranslation,
} from "../InlineTranslation";
import { ReviewText } from "../ReviewText";
import { Fragment } from "react";
import {
  ChevronDown,
  ChevronRight,
  GitPullRequest,
  Reply,
} from "lucide-react";
import type {
  DiscussionMessageDto,
  ProtocolKind,
} from "../../generated";
import {
  type CodeAnchor,
  type ReplyTarget,
} from "../../store/uiStore";
import {
  buildReplyTargetFromMessage,
  formatFileRefLabel,
  type splitBodyWithFileLinks,
} from "../../utils/discussion";
import { firstSnippetLine, formatDate, formatDiffAnchorLabel } from "./discussionHelpers";

export function DiscussionMessageCard({
  msg,
  protocol,
  itemId,
  latestRevision,
  isNew,
  isCollapsed,
  hiddenReplies,
  visualDepth,
  indentPx,
  displayAuthor,
  reviewAnchor,
  statusTitle,
  defaultSummary,
  bodySegments,
  onToggleCollapse,
  onCommentReply,
  onReplyToFloor,
  onJumpToCode,
}: {
  msg: DiscussionMessageDto;
  protocol: ProtocolKind;
  itemId: string;
  latestRevision: string;
  isNew: boolean;
  isCollapsed: boolean;
  hiddenReplies: number;
  visualDepth: number;
  indentPx: number;
  displayAuthor: string;
  reviewAnchor: CodeAnchor | null;
  statusTitle: string | null;
  defaultSummary?: string;
  bodySegments: ReturnType<typeof splitBodyWithFileLinks>;
  onToggleCollapse: () => void;
  onCommentReply?: (message: DiscussionMessageDto, source: HTMLElement) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
  onJumpToCode: (anchor: CodeAnchor) => void;
}) {
  const isMarkdown = protocol === "github_pr";
  const translation = useInlineTranslation(msg.body, isMarkdown);
  return (
    <li
      data-depth={msg.depth}
      style={{ marginLeft: `${indentPx}px` }}
      className={
        visualDepth > 0
          ? "pl-3 border-l-2 border-black/[0.07]"
          : ""
      }
    >
      <article className={`rounded-[10px] bg-white border shadow-[0_1px_2px_rgba(15,23,42,0.03)] overflow-hidden ${isNew ? "border-[#0071E3]/30 border-l-[3px] border-l-[#0071E3]" : "border-black/[0.07]"}`}>
        <header className={`px-4 py-2.5 hairline-b flex flex-wrap items-center justify-between gap-3 ${isNew ? "bg-[#0071E3]/[0.035]" : "bg-[#FAFAFC]"}`}>
          <div className="flex flex-wrap items-center gap-2 min-w-0">
            <button
              type="button"
              aria-expanded={!isCollapsed}
              aria-label={
                isCollapsed
                  ? tr("展开 {0} 的发言", displayAuthor)
                  : tr("折叠 {0} 的发言", displayAuthor)
              }
              className="p-0.5 rounded text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer shrink-0"
              onClick={onToggleCollapse}
            >
              {isCollapsed ? (
                <ChevronRight className="w-3.5 h-3.5" />
              ) : (
                <ChevronDown className="w-3.5 h-3.5" />
              )}
            </button>

            {protocol === "github_pr" && msg.author_login && <GithubAvatar name={msg.author_login}/>}
            <span className="text-ui-sm font-semibold text-[#1D1D1F] truncate">
              {displayAuthor}
            </span>
            {isNew && (
              <span className="rounded-full px-1.5 py-px text-[10.5px] font-semibold bg-[#0071E3]/[0.10] ring-1 ring-inset ring-[#0071E3]/20 text-[#0058B3] shrink-0">
                {tr("新")}
              </span>
            )}
            {msg.author_address && (
              <span className="hidden sm:inline font-mono-code text-[11px] text-[#86868B] truncate">
                &lt;{msg.author_address}&gt;
              </span>
            )}
            {msg.revision && (
              <span title={msg.revision} className="font-mono-code text-[11px] text-[#606067] bg-black/[0.04] px-1.5 py-0.5 rounded-[4px] truncate">
                {protocol === "github_pr" && /^[a-f0-9]{40}$/i.test(msg.revision)
                  ? msg.revision.slice(0, 10)
                  : msg.revision}
                {msg.patch_index !== undefined
                  ? ` · #${msg.patch_index}`
                  : ""}
              </span>
            )}
            {msg.is_resolved && (
              <span className="text-[10.5px] text-[#1A7F37] shrink-0">
                {tr("已解决")}
              </span>
            )}
            {msg.is_outdated && (
              <span className="text-[10.5px] text-[#86868B] shrink-0">
                {tr("已过时")}
              </span>
            )}
            <span className="text-[11px] text-[#86868B] shrink-0">
              {formatDate(msg.sent_at)}
            </span>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {isCollapsed && hiddenReplies > 0 && (
              <span className="text-[11px] text-[#86868B]">
                {tr("已隐藏")} {hiddenReplies} {tr("条回复")}
              </span>
            )}
            {!isCollapsed && msg.body.trim() && (
              <TranslateActionButton state={translation} />
            )}
            <button
              type="button"
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[6px] text-[11.5px] font-medium text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
              onClick={(event) =>
                protocol === "github_pr" && onCommentReply && !msg.thread_id
                  ? onCommentReply(msg, event.currentTarget)
                  : onReplyToFloor(
                  buildReplyTargetFromMessage(
                    protocol,
                    itemId,
                    latestRevision,
                    msg,
                  ),
                )
              }
            >
              <Reply className="w-3 h-3" />
              {tr("回复")}
            </button>
          </div>
        </header>

        {isCollapsed ? (
          <div className="px-4 py-2 text-[12px] text-[#6E6E73] truncate">
            {statusTitle ?? defaultSummary ?? firstSnippetLine(msg.body)}
          </div>
        ) : (
          <div className="px-4 py-2.5 space-y-2">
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

            <div className={`max-w-[96ch] text-ui text-[#1D1D1F] leading-[1.7] [overflow-wrap:anywhere] ${protocol === "github_pr" ? "" : "whitespace-pre-wrap"}`}>
              <ImmersiveTranslatedBody state={translation} markdown={isMarkdown}>
                {statusTitle ? (
                  <details className="whitespace-normal">
                    <summary className="cursor-pointer font-medium">{statusTitle}</summary>
                    <ReviewText text={msg.body
                      .replace(/<!--[\s\S]*?-->/g, "")
                      .replace(/<summary>.*?<\/summary>/gi, "")
                      .replace(/<\/?details>|<br\s*\/?>/gi, "").trim()} />
                  </details>
                ) : bodySegments.map((seg, idx) =>
                  seg.kind === "text" ? (
                    <Fragment key={idx}>
                      {protocol === "github_pr"
                        ? <ReviewText text={seg.text} />
                        : seg.text}
                    </Fragment>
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
              </ImmersiveTranslatedBody>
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
                      <FileIcon path={ref.path} size={14} />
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
}

