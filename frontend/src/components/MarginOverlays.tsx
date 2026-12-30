import { tr, currentLocale } from "../i18n";
import { AdoptSuggestionButton } from "./AdoptSuggestionButton";
import { ReviewEditor } from "./ReviewEditor";
import { SuggestionText } from "./SuggestionText";
import { ReviewText } from "./ReviewText";
import { useState } from "react";
import { Edit3, Plus, Reply, RotateCcw, Sparkles, Trash2 } from "lucide-react";
import type { ProtocolKind } from "../generated";
import type { ReplyTarget } from "../store/uiStore";
import { buildReplyTargetFromMessage } from "../utils/discussion";
import {
  formatMarginRangeLabel,
  type AiSuggestionFixture,
  type MarginCardModel,
  type MarginCommentDraft,
} from "../utils/marginLayout";

function formatShortTime(unixSecs: number): string {
  if (!unixSecs) {
    return "";
  }
  return new Date(unixSecs * 1000).toLocaleString(currentLocale(), {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export interface InlineCommentComposerProps {
  protocol: ProtocolKind;
  filePath: string;
  side: "old" | "new";
  startLine: number;
  endLine: number;
  canExtend: boolean;
  initialBody: string;
  onBodyChange: (body: string) => void;
  onExtendOneLine: () => void;
  onSave: () => void;
  onCancel: () => void;
}

export function InlineCommentComposer({
  protocol,
  filePath,
  side,
  startLine,
  endLine,
  canExtend,
  initialBody,
  onBodyChange,
  onExtendOneLine,
  onSave,
  onCancel,
}: InlineCommentComposerProps) {
  const rangeLabel = formatMarginRangeLabel(filePath, startLine, endLine);
  const canSave = initialBody.trim().length > 0;

  return (
    <div
      data-inline-composer="true"
      className="mx-3 my-1.5 rounded-[10px] bg-[#F8FAFF] border border-[#0071E3]/30 shadow-[0_2px_10px_rgba(0,113,227,0.08)] p-3 space-y-2"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="font-mono-code font-medium text-[#0058B3] truncate">
            {rangeLabel}
          </span>
          <span className="px-1.5 py-0.5 rounded-[4px] bg-[#0071E3]/10 text-[#0058B3] text-[10.5px] font-medium shrink-0">
            {side === "old" ? tr("旧侧 (-)") : tr("新侧 (+)")}
          </span>
          {endLine > startLine && (
            <span className="text-[10.5px] text-[#6E6E73] shrink-0">
              {tr("共")} {endLine - startLine + 1} {tr("行")}
            </span>
          )}
        </div>
        <div className="flex items-center gap-2 shrink-0">
          <span className="hidden sm:inline text-[10.5px] text-[#86868B]">
            {tr("Shift+Click 同侧行可扩展范围")}
          </span>
          <button
            type="button"
            disabled={!canExtend}
            className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[5px] text-[11px] font-medium text-[#0071E3] bg-white border border-[#0071E3]/25 hover:bg-[#EDF4FD] disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed"
            onClick={onExtendOneLine}
          >
            <Plus className="w-3 h-3" />
            {tr("扩展 1 行")}
          </button>
        </div>
      </div>

      {protocol === "github_pr" ? (
        <ReviewEditor autoFocus label={tr("人工行间评论输入")} value={initialBody}
          onChange={onBodyChange} placeholder={tr("针对这段代码发表评论，支持 Markdown…")} />
      ) : (
        <textarea
          autoFocus
          aria-label={tr("人工行间评论输入")}
          value={initialBody}
          onChange={(e) => onBodyChange(e.target.value)}
          placeholder={tr("输入针对该代码行的评论草稿（将持久化保存在本地）…")}
          rows={3}
          className="w-full rounded-[7px] bg-white border border-black/[0.12] focus:border-[#0071E3] px-2.5 py-1.5 text-[12px] text-[#1D1D1F] leading-[1.5] outline-none resize-y"
        />
      )}

      <div className="flex items-center justify-end gap-2">
        <button
          type="button"
          className="px-2.5 py-1 rounded-[6px] text-[11.5px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
          onClick={onCancel}
        >
          {tr("取消")}
        </button>
        <button
          type="button"
          disabled={!canSave}
          className="px-3 py-1 rounded-[6px] text-[11.5px] font-medium bg-[#1D1D1F] text-white hover:bg-[#0071E3] disabled:opacity-45 cursor-pointer disabled:cursor-not-allowed"
          onClick={onSave}
        >
          {tr("保存草稿")}
        </button>
      </div>
    </div>
  );
}

export interface InlineDraftCardProps {
  protocol: ProtocolKind;
  draft: MarginCommentDraft;
  editingBody: string | undefined;
  onStartEdit: (draft: MarginCommentDraft) => void;
  onEditBodyChange: (draftId: string, nextBody: string) => void;
  onCancelEdit: (draftId: string) => void;
  onUpdateBody: (draft: MarginCommentDraft, nextBody: string) => void;
  onDelete: (draftId: string) => void;
  onReturnToMargin: (draftId: string) => void;
}

export function InlineDraftCard({
  protocol,
  draft,
  editingBody,
  onStartEdit,
  onEditBodyChange,
  onCancelEdit,
  onUpdateBody,
  onDelete,
  onReturnToMargin,
}: InlineDraftCardProps) {
  const editing = editingBody !== undefined;
  const editBody = editingBody ?? draft.body;
  const isAi = draft.origin === "ai";
  const rangeLabel = formatMarginRangeLabel(
    draft.filePath,
    draft.startLine,
    draft.endLine,
  );

  const handleSaveEdit = () => {
    const trimmed = editBody.trim();
    if (!trimmed) {
      return;
    }
    onUpdateBody(draft, protocol === "github_pr" ? editBody : trimmed);
  };

  return (
    <div
      data-inline-draft-id={draft.id}
      data-draft-origin={draft.origin}
      className={`mx-3 my-1.5 rounded-[10px] border p-3 space-y-1.5 ${
        isAi
          ? "bg-[#FFFDF7] border-[#FF9500]/35"
          : "bg-[#F7F9FC] border-[#0071E3]/25"
      }`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <div className="flex items-center gap-1.5 min-w-0">
          {isAi ? (
            <Sparkles className="w-3 h-3 text-[#C26A00] shrink-0" />
          ) : (
            <Edit3 className="w-3 h-3 text-[#0071E3] shrink-0" />
          )}
          <span
            className={`font-medium shrink-0 ${
              isAi ? "text-[#C26A00]" : "text-[#0058B3]"
            }`}
          >
            {isAi
              ? tr("{0}（已采纳草稿）", draft.sourceLabel ?? tr("AI 建议"))
              : tr("人工评论草稿")}
          </span>
          <span className="font-mono-code text-[#86868B] truncate">
            {rangeLabel}
          </span>
          <span className="text-[#A1A1AA] shrink-0">
            {draft.side === "old" ? tr("旧侧") : tr("新侧")}
          </span>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {!editing && (
            <button
              type="button"
              className="px-1.5 py-0.5 rounded-[4px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
              onClick={() => onStartEdit(draft)}
            >
              {tr("编辑")}
            </button>
          )}
          {isAi && (
            <button
              type="button"
              className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-[4px] text-[#C26A00] hover:bg-[#FF9500]/12 cursor-pointer"
              onClick={() => onReturnToMargin(draft.id)}
            >
              <RotateCcw className="w-3 h-3" />
              {tr("退回右栏")}
            </button>
          )}
          <button
            type="button"
            className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-[4px] text-[#CF222E] hover:bg-[#CF222E]/10 cursor-pointer"
            onClick={() => onDelete(draft.id)}
          >
            <Trash2 className="w-3 h-3" />
            {tr("删除")}
          </button>
        </div>
      </div>

      {isAi && draft.sourceEvidence && (
        <div className="font-mono-code text-[10.5px] text-[#86868B] truncate">
          {draft.sourceEvidence}
        </div>
      )}

      {editing ? (
        <div className="space-y-2 pt-1">
          {protocol === "github_pr" ? (
            <ReviewEditor autoFocus label={tr("编辑行间草稿")} value={editBody}
              onChange={(body) => onEditBodyChange(draft.id, body)} placeholder={tr("针对这段代码发表评论，支持 Markdown…")} />
          ) : (
            <textarea
              aria-label={tr("编辑行间草稿")}
              value={editBody}
              onChange={(e) => onEditBodyChange(draft.id, e.target.value)}
              rows={3}
              className="w-full rounded-[6px] bg-white border border-black/[0.12] focus:border-[#0071E3] px-2.5 py-1.5 text-[12px] text-[#1D1D1F] outline-none resize-y"
            />
          )}
          <div className="flex items-center justify-end gap-2">
            <button
              type="button"
              className="px-2 py-0.5 rounded-[5px] text-[11px] text-[#6E6E73] hover:bg-black/[0.05] cursor-pointer"
              onClick={() => onCancelEdit(draft.id)}
            >
              {tr("取消")}
            </button>
            <button
              type="button"
              disabled={editBody.trim().length === 0}
              className="px-2.5 py-0.5 rounded-[5px] text-[11px] font-medium bg-[#1D1D1F] text-white hover:bg-[#0071E3] disabled:opacity-45 cursor-pointer"
              onClick={handleSaveEdit}
            >
              {tr("保存")}
            </button>
          </div>
        </div>
      ) : protocol === "github_pr" ? (
        <div className="text-ui leading-[1.65] [overflow-wrap:anywhere]">
          <ReviewText text={draft.body} />
        </div>
      ) : (
        <p className="text-ui-sm text-[#1D1D1F] whitespace-pre-wrap leading-[1.55]">
          {draft.body}
        </p>
      )}
    </div>
  );
}

export interface MarginCardProps {
  targetSuggestionId?: string;
  card: MarginCardModel;
  protocol: ProtocolKind;
  itemId: string;
  latestRevision: string;
  top: number;
  isActive: boolean;
  onActivate: (cardId: string) => void;
  onDeactivate: () => void;
  onMeasure: (cardId: string, el: HTMLElement | null) => void;
  onAdoptSuggestion: (suggestion: AiSuggestionFixture) => void;
  onDismissSuggestion: (suggestionId: string) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
}

export function MarginCard({
  targetSuggestionId,
  card,
  protocol,
  itemId,
  latestRevision,
  top,
  isActive,
  onActivate,
  onDeactivate,
  onMeasure,
  onAdoptSuggestion,
  onDismissSuggestion,
  onReplyToFloor,
}: MarginCardProps) {
  const [hoveredParentId, setHoveredParentId] = useState<string | null>(null);
  const [pinnedParentId, setPinnedParentId] = useState<string | null>(null);
  const activeParentId = hoveredParentId ?? pinnedParentId;
  const isHigh = card.highestSeverity === "high";
  const rangeLabel = formatMarginRangeLabel(
    card.anchor.filePath,
    card.anchor.startLine,
    card.anchor.endLine,
  );

  return (
    <article
      ref={(el) => onMeasure(card.id, el)}
      data-margin-card={card.id}
      data-margin-line-key={card.lineKey}
      style={{ top: `${top}px` }}
      className={`margin-card absolute left-2 right-2 overflow-hidden ${
        isHigh ? "sev-high" : "sev-note"
      } ${isActive ? "is-active" : ""}`}
      onMouseEnter={() => onActivate(card.id)}
      onMouseLeave={() => {
        onDeactivate();
        setHoveredParentId(null);
      }}
    >
      <div className="px-3 py-1.5 border-b border-black/[0.05] flex items-center justify-between gap-2 bg-[#FAFAFC]/90">
        <span title={rangeLabel} className="font-mono-code text-ui-meta text-[#606067] truncate">
          {rangeLabel}
        </span>
        <span className="text-[11px] text-[#606067] shrink-0">
          {card.threadNodes.length > 0 && card.suggestions.length > 0
            ? tr("讨论 + AI")
            : card.suggestions.length > 0
              ? tr("AI 建议")
              : tr("{0} 条讨论", card.threadNodes.length)}
        </span>
      </div>

      {card.threadNodes.length > 0 && (
        <div className="px-2.5 py-2 space-y-1.5">
          {card.threadNodes.map((node) => {
            const msg = node.message;
            const isParentHighlighted = activeParentId === node.id;
            const clampedDepth = Math.min(node.depth, 3);
            const indentStyle =
              clampedDepth > 0 ? { marginLeft: `${clampedDepth * 12}px` } : undefined;
            const authorText =
              protocol === "github_pr" && msg.author_login
                ? `@${msg.author_login}`
                : msg.author_name;

            return (
              <div
                key={node.id}
                data-margin-msg-id={node.id}
                data-parent-highlighted={isParentHighlighted ? "true" : undefined}
                style={indentStyle}
                className={`lt-msg px-2 py-1.5 ${
                  clampedDepth > 0
                    ? "border-l-[1.5px] border-[#0071E3]/35 bg-[#FAFAFC]/70"
                    : ""
                } ${isParentHighlighted ? "is-parent-highlight" : ""}`}
              >
                <div className="flex items-center justify-between gap-1.5 text-ui-meta">
                  <span className="font-semibold text-[#1D1D1F] truncate">
                    {authorText}
                  </span>
                  <div className="flex items-center gap-2 shrink-0">
                    {msg.sent_at > 0 && (
                      <span className="text-[11px] text-[#606067]">
                        {formatShortTime(msg.sent_at)}
                      </span>
                    )}
                    <button
                      type="button"
                      aria-label={tr("回复 {0}", msg.author_name)}
                      className="inline-flex items-center gap-0.5 text-[10.5px] text-[#0071E3] hover:underline cursor-pointer"
                      onClick={() =>
                        onReplyToFloor(
                          buildReplyTargetFromMessage(
                            protocol,
                            itemId,
                            latestRevision,
                            msg,
                            node.anchorOverride ?? {
                              filePath: card.anchor.filePath,
                              side: card.anchor.side,
                              startLine: card.anchor.startLine,
                              endLine: card.anchor.endLine,
                            },
                          ),
                        )
                      }
                    >
                      <Reply className="w-2.5 h-2.5" />
                      {tr("回复")}
                    </button>
                  </div>
                </div>

                {node.parentId && node.parentAuthor && (
                  <button
                    type="button"
                    aria-label={tr("高亮父楼层 {0}", node.parentAuthor)}
                    className="mt-0.5 inline-flex items-center gap-1 text-[10.5px] text-[#0071E3]/90 hover:text-[#0071E3] cursor-pointer"
                    onMouseEnter={() => setHoveredParentId(node.parentId ?? null)}
                    onMouseLeave={() => setHoveredParentId(null)}
                    onFocus={() => setHoveredParentId(node.parentId ?? null)}
                    onBlur={() => setHoveredParentId(null)}
                    onClick={() =>
                      setPinnedParentId((prev) =>
                        prev === node.parentId ? null : (node.parentId ?? null),
                      )
                    }
                  >
                    <span>{tr("↩ 回复")} {node.parentAuthor}</span>
                  </button>
                )}

                <div className="mt-0.5 text-ui-sm text-[#424245] leading-[1.48] whitespace-pre-wrap [overflow-wrap:anywhere]">
                  {protocol === "github_pr" ? <ReviewText text={msg.body} /> : msg.body}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {card.suggestions.map((sug) => {
        const sugHigh = sug.severity === "high";
        return (
          <div
            key={sug.id}
            data-ai-suggestion-id={sug.id}
            aria-current={sug.id === targetSuggestionId ? "true" : undefined}
            className={`px-3 py-2.5 aria-current:ring-2 aria-current:ring-inset aria-current:ring-blue-400 aria-current:bg-blue-50 ${
              card.threadNodes.length > 0
                ? "border-t border-black/[0.06] bg-[#F8FAFF]/75"
                : ""
            }`}
          >
            <div className="flex items-center gap-1.5 text-ui-meta font-medium mb-1.5 text-[#55555F]">
              {sugHigh && <span className="rounded bg-red-50 px-1.5 text-red-800">{tr("高优先级")}</span>}
              <Sparkles className="w-3 h-3 shrink-0" />
              <span className="truncate">{sug.sourceLabel}</span>
            </div>
            <div className="text-ui font-semibold text-[#1D1D1F] leading-[1.45] mb-2 [overflow-wrap:anywhere]">
              <ReviewText text={sug.title} />
            </div>
            <SuggestionText impact={sug.impact} evidence={sug.evidence} draft={sug.draftText ?? sug.detail} />
            <div className="mt-2 flex items-center justify-between gap-2">
              <AdoptSuggestionButton
                suggestion={sug}
                className="px-2.5 py-1 rounded-[6px] text-[11px] font-medium bg-[#1D1D1F] text-white hover:bg-[#0071E3] transition-colors cursor-pointer"
                onAdopt={() => onAdoptSuggestion(sug)}
              />
              <button
                type="button"
                className="px-2 py-1 rounded-[6px] text-[11px] text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
                onClick={() => onDismissSuggestion(sug.id)}
              >
                {tr("忽略")}
              </button>
            </div>
          </div>
        );
      })}
    </article>
  );
}
