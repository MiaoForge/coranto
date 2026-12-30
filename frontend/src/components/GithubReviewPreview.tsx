import { tr } from "../i18n";
import { useState } from "react";
import { ReviewText } from "./ReviewText";
import type { OutboundPayloadDto } from "../generated";

function decisionLabel(decision: "comment" | "approve" | "request_changes"): string {
  switch (decision) {
    case "approve":
      return "Approve";
    case "request_changes":
      return "Request changes";
    case "comment":
      return "Comment";
  }
}

export function GithubReviewPreview({ payload }: {
  payload: Extract<OutboundPayloadDto, { kind: "github_pr_review" }>;
}) {
  const [showSource, setShowSource] = useState(false);
  return (
    <div className="space-y-3 text-[13px] [overflow-wrap:anywhere]">
      <dl className="grid grid-cols-1 sm:grid-cols-[110px_1fr] gap-y-1.5 gap-x-3">
        <dt className="text-[#86868B]">{tr("目标 PR")}</dt>
        <dd className="font-mono-code text-[#1D1D1F]">
          {payload.repo_slug} #{payload.pr_number}
        </dd>
        <dt className="text-[#86868B]">Head SHA</dt>
        <dd className="font-mono-code text-[#1D1D1F] break-all">
          {payload.head_sha}
        </dd>
        <dt className="text-[#86868B]">{tr("Review 决定")}</dt>
        <dd>
          <span
            className={`inline-flex items-center px-2 py-0.5 rounded-[5px] text-[12px] font-medium ${
              payload.decision === "approve"
                ? "bg-[#F2FBF4] text-[#1A7F37]"
                : payload.decision === "request_changes"
                  ? "bg-[#FFF1F0] text-[#CF222E]"
                  : "bg-[#F0F7FF] text-[#0058B3]"
            }`}
          >
            {decisionLabel(payload.decision)}
          </span>
        </dd>
        <dt className="text-[#86868B]">{tr("行内评论")}</dt>
        <dd className="text-[#1D1D1F]">
          {payload.inline_comments.length} {tr("条")}
        </dd>
      </dl>

      <div className="space-y-1">
        <div className="text-[12px] font-medium text-[#6E6E73]">
          {tr("Review 总结")}
        </div>
        <div className="rounded-lg border border-black/[0.08] bg-white px-3 py-2 text-ui leading-[1.65]">
          {payload.summary ? <ReviewText text={payload.summary} /> : tr("（无顶层总结）")}
        </div>
      </div>

      {payload.inline_comments.length > 0 && (
        <div className="space-y-1.5">
          <div className="text-[12px] font-medium text-[#6E6E73]">
            {tr("行内评论预览（")}{payload.inline_comments.length}）
          </div>
          <ul className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] divide-y divide-black/[0.05] overflow-hidden">
            {payload.inline_comments.map((c, idx) => (
              <li
                key={`${c.file_path}:${c.start_line}:${idx}`}
                className="px-3 py-2 space-y-1"
              >
                <div className="font-mono-code text-[12px] text-[#0058B3]">
                  {c.file_path}:
                  {c.end_line !== undefined && c.end_line > c.start_line
                    ? `${c.start_line}-${c.end_line}`
                    : c.start_line}{" "}
                  ({c.diff_side === "RIGHT" ? tr("新侧") : tr("旧侧")})
                </div>
                <div className="text-ui leading-[1.65] text-[#1D1D1F]">
                  <ReviewText text={c.body} />
                </div>
              </li>
            ))}
          </ul>
        </div>
      )}
      <details onToggle={(event) => setShowSource(event.currentTarget.open)}>
        <summary className="cursor-pointer text-ui-sm text-[#62626B]">{tr("查看 Markdown 原文")}</summary>
        {showSource && <div>
        <pre className="mt-2 font-mono-code text-code whitespace-pre-wrap">{payload.summary}</pre>
        {payload.inline_comments.map((c, i) => (
          <div className="mt-2 border-t pt-2" key={i}>
            <div className="text-ui-meta">{c.file_path}:{c.start_line} ({c.diff_side === "RIGHT" ? tr("新侧") : tr("旧侧")})</div>
            <pre className="font-mono-code text-code whitespace-pre-wrap">{c.body}</pre>
          </div>
        ))}
        </div>}
      </details>
    </div>
  );
}
