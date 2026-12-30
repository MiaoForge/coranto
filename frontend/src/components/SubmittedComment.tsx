import { tr, currentLocale } from "../i18n";
import { compareReviews } from "../utils/reviewDiff";
import { useMemo, useState, type CSSProperties, type ReactNode } from "react";
import type { AgentReviewCommentDto } from "../generated";
import { ReviewText } from "./ReviewText";

const initialWidth = 40;
const minWidth = 32;
const maxWidth = 68;

function ComparisonColumns({ original, children }: { original: ReactNode; children: ReactNode }) {
  const [width, setWidth] = useState(initialWidth);
  const resize = (percent: number) => setWidth(Math.max(minWidth, Math.min(maxWidth, Math.round(percent))));
  const style: CSSProperties & { "--original-width": string } = { "--original-width": `${width}%` };

  return (
    <div style={style} className={`grid rounded-lg border border-black/[0.08] [&_pre]:whitespace-pre-wrap [&_:not(pre)>code]:inline-block [&_:not(pre)>code]:max-w-full [&_:not(pre)>code]:whitespace-pre-wrap ${original ? "@min-[620px]:grid-cols-[var(--original-width)_0_minmax(0,1fr)]" : ""}`}>
      {original}
      {original && (
        <div role="separator" aria-orientation="vertical" aria-label={tr("原始建议栏宽度")}
          aria-valuenow={width} aria-valuetext={`${width}%`} aria-valuemin={minWidth} aria-valuemax={maxWidth}
          tabIndex={0} title={tr("拖动或按左右方向键调整栏宽，双击或按 Home 复位")}
          className="group relative z-10 -mx-1.5 hidden w-3 touch-none cursor-col-resize select-none items-center justify-center outline-none @min-[620px]:flex"
          onPointerDown={event => {
            if (event.button !== 0 || !event.isPrimary) return;
            event.currentTarget.setPointerCapture(event.pointerId);
          }}
          onPointerMove={event => {
            const handle = event.currentTarget;
            if (!handle.hasPointerCapture(event.pointerId)) return;
            const bounds = handle.parentElement?.getBoundingClientRect();
            if (bounds?.width) resize(100 * (event.clientX - bounds.left) / bounds.width);
          }}
          onDoubleClick={() => setWidth(initialWidth)}
          onKeyDown={event => {
            if (event.key === "Home") setWidth(initialWidth);
            else if (event.key === "ArrowLeft") resize(width - 2);
            else if (event.key === "ArrowRight") resize(width + 2);
            else return;
            event.preventDefault();
            event.stopPropagation();
          }}>
          <span className="absolute inset-y-0 w-px bg-black/10 group-hover:bg-blue-400 group-focus-visible:bg-blue-500 group-active:bg-blue-500" />
          <span className="relative h-7 w-1 rounded-full bg-slate-300 group-hover:bg-blue-500 group-focus-visible:bg-blue-500 group-active:bg-blue-500" />
        </div>
      )}
      {children}
    </div>
  );
}

export function SubmittedComment({ comment, onExpand }: {
  comment: AgentReviewCommentDto;
  onExpand: (details: HTMLDetailsElement) => void;
}) {
  const original = comment.suggested_comment || comment.body;
  const published = comment.submitted_body;
  // Older drafts also included the internal finding title.
  const unchanged = published?.trim() === original.trim() ||
    published?.trim() === `${comment.title}\n${original}`.trim();
  const [showDiff, setShowDiff] = useState(false);
  const changes = useMemo(() => showDiff && published && !unchanged
    ? compareReviews(original, published) : undefined, [original, published, unchanged, showDiff]);
  const date = comment.submitted_at != null ? new Date(comment.submitted_at * 1000) : null;
  return (
    <div className="@container pt-1 text-ui-sm leading-relaxed text-[#303037] [overflow-wrap:anywhere]">
      <div className="mb-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[#53535C]">
        {published && <strong className="text-emerald-800">{unchanged ? tr("原文发布") : tr("已编辑后发布")}</strong>}
        {comment.submitted_author && <span>@{comment.submitted_author}</span>}
        {date && Number.isFinite(date.getTime()) &&
          <time dateTime={date.toISOString()}>{date.toLocaleString(currentLocale())}</time>}
        {published && !unchanged && (
          <div role="group" aria-label={tr("评论对比")} className="ml-auto flex rounded-lg bg-black/5 p-0.5">
            {[false, true].map(diff =>
              <button type="button" key={String(diff)} aria-pressed={showDiff === diff}
                onClick={() => setShowDiff(diff)}
                className="rounded-md px-2 py-0.5 hover:text-black aria-pressed:bg-white aria-pressed:text-black aria-pressed:shadow-sm">
                {diff ? tr("查看差异") : tr("完整正文")}
              </button>)}
          </div>
        )}
      </div>
      {changes && !changes.deleted && !changes.inserted && (
        <p className="mb-1 text-xs text-[#62626B]">{tr("正文文字相同，Markdown 源文有变化。")}</p>
      )}
      {showDiff && !changes && <p role="status">{tr("评论较长，已保留完整正文。")}</p>}
      <ComparisonColumns original={!unchanged && (
          <section aria-label={tr("AI 原始建议")} className="min-w-0 rounded-lg bg-[#F7F7F9] p-3">
            <h4 className="mb-1.5 font-semibold text-[#53535C]">{tr("AI 原始建议")}
              {Boolean(changes?.deleted) && <span className="ml-2 font-normal text-red-800">{tr("− 删除")}</span>}
            </h4>
            <ReviewText text={original} tree={changes?.left} />
          </section>
        )}>
        <section aria-label={tr("最终发布的评论")} className="min-w-0 p-3">
          <h4 className="mb-1.5 font-semibold text-emerald-800">{tr("最终发布的评论")}
            {Boolean(changes?.inserted) && <span className="ml-2 font-normal text-emerald-800">{tr("+ 新增")}</span>}
          </h4>
          {published ? <ReviewText text={published} tree={changes?.right} /> :
            <p className="text-[#62626B]">{tr("未能读取提交时的正文，请在 GitHub 查看。")}</p>}
        </section>
      </ComparisonColumns>
      {comment.body && comment.body !== original && (
        <details className="mt-1.5 text-[#53535C]" onToggle={event => {
          if (event.currentTarget.open) onExpand(event.currentTarget);
        }}>
          <summary className="cursor-pointer">{tr("查看 AI 分析依据")}</summary>
          <ReviewText text={comment.body} />
        </details>
      )}
    </div>
  );
}
