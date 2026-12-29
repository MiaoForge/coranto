import { useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  History,
  Play,
  RefreshCw,
} from "lucide-react";
import type {
  GithubReviewSubmissionDto,
  GithubReviewSubmissionStatus,
  OutboundMailDeliveryDto,
  OutboundMailDeliveryStatus,
  OutboundMailMessageStatus,
} from "../generated";

function formatTimestamp(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function isSafeHttpUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw);
    return parsed.protocol === "https:" || parsed.protocol === "http:";
  } catch {
    return false;
  }
}

function mailDeliveryStatusBadge(status: OutboundMailDeliveryStatus): {
  label: string;
  className: string;
} {
  switch (status) {
    case "sent":
      return {
        label: "sent",
        className: "bg-[#F2FBF4] text-[#1A7F37] border-[#34C759]/25",
      };
    case "partial_failure":
      return {
        label: "partial_failure",
        className: "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/30",
      };
    case "indeterminate":
      return {
        label: "indeterminate",
        className: "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/30",
      };
    case "failed":
      return {
        label: "failed",
        className: "bg-[#FFF1F0] text-[#CF222E] border-[#CF222E]/25",
      };
    case "in_progress":
      return {
        label: "in_progress",
        className: "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/25",
      };
  }
}

function mailMessageStatusBadge(status: OutboundMailMessageStatus): {
  label: string;
  className: string;
} {
  switch (status) {
    case "sent":
      return {
        label: "sent",
        className: "bg-[#F2FBF4] text-[#1A7F37] border-[#34C759]/25",
      };
    case "failed":
      return {
        label: "failed",
        className: "bg-[#FFF1F0] text-[#CF222E] border-[#CF222E]/25",
      };
    case "indeterminate":
      return {
        label: "indeterminate",
        className: "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/30",
      };
    case "skipped_after_failure":
      return {
        label: "skipped",
        className: "bg-[#F5F5F7] text-[#6E6E73] border-black/[0.08]",
      };
    case "pending":
      return {
        label: "pending",
        className: "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/25",
      };
  }
}

function githubSubmissionStatusBadge(status: GithubReviewSubmissionStatus): {
  label: string;
  className: string;
} {
  switch (status) {
    case "submitted":
      return {
        label: "submitted",
        className: "bg-[#F2FBF4] text-[#1A7F37] border-[#34C759]/25",
      };
    case "indeterminate":
      return {
        label: "indeterminate",
        className: "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/30",
      };
    case "failed":
      return {
        label: "failed",
        className: "bg-[#FFF1F0] text-[#CF222E] border-[#CF222E]/25",
      };
    case "in_progress":
      return {
        label: "in_progress",
        className: "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/25",
      };
  }
}

export interface MailDeliveryHistoryProps {
  deliveries: ReadonlyArray<OutboundMailDeliveryDto>;
  isLoading: boolean;
  isError: boolean;
  errorMessage?: string | null;
  resumingDeliveryId?: string | null;
  onRefresh?: () => void;
  onResumeDelivery?: (delivery: OutboundMailDeliveryDto) => void;
  defaultExpandedId?: string | null;
  title?: string;
}

export function MailDeliveryHistory({
  deliveries,
  isLoading,
  isError,
  errorMessage = null,
  resumingDeliveryId = null,
  onRefresh,
  onResumeDelivery,
  defaultExpandedId = null,
  title = "历史发信记录",
}: MailDeliveryHistoryProps) {
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() =>
    defaultExpandedId ? new Set([defaultExpandedId]) : new Set(),
  );

  const toggleExpanded = (id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };

  return (
    <section
      aria-label={title}
      className="w-full max-w-[1040px] rounded-[12px] border border-black/[0.08] bg-white p-4 space-y-3 shadow-[0_1px_3px_rgba(0,0,0,0.03)]"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-[12.5px] font-semibold text-[#1D1D1F]">
          <History className="w-4 h-4 text-[#6E6E73]" />
          <span>{title}</span>
          <span className="text-[11px] font-normal text-[#86868B]">
            ({deliveries.length})
          </span>
        </div>
        {onRefresh && (
          <button
            type="button"
            className="inline-flex items-center gap-1 px-2 py-1 rounded-[6px] text-[11px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
            onClick={onRefresh}
          >
            <RefreshCw className="w-3 h-3" />
            <span>刷新记录</span>
          </button>
        )}
      </div>

      {isLoading ? (
        <p className="text-[12px] text-[#86868B]">正在加载历史发信记录…</p>
      ) : isError ? (
        <div
          aria-live="polite"
          className="rounded-[8px] border border-[#CF222E]/20 bg-[#FFF3F2] px-3 py-2 text-[12px] text-[#7C1D24] flex items-center gap-2"
        >
          <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
          <span>{errorMessage ?? "加载历史发信记录失败"}</span>
        </div>
      ) : deliveries.length === 0 ? (
        <p className="text-[12px] text-[#86868B]">暂无已记录的发信尝试。</p>
      ) : (
        <ul className="space-y-2">
          {deliveries.map((delivery) => {
            const badge = mailDeliveryStatusBadge(delivery.status);
            const isExpanded =
              expandedIds.has(delivery.id) ||
              delivery.status === "partial_failure" ||
              delivery.id === defaultExpandedId;
            const uniqueRecipients = Array.from(
              new Set(delivery.messages.flatMap((m) => m.recipients)),
            );
            const isResuming = resumingDeliveryId === delivery.id;

            return (
              <li
                key={delivery.id}
                data-delivery-id={delivery.id}
                className="rounded-[9px] border border-black/[0.07] bg-[#FAFAFB] overflow-hidden"
              >
                <div className="px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-2 text-[12px]">
                      <button
                        type="button"
                        aria-expanded={isExpanded}
                        aria-label={`展开或收起投递详情 ${delivery.id}`}
                        className="inline-flex items-center gap-1 font-mono-code text-[#1D1D1F] hover:text-[#0071E3] cursor-pointer"
                        onClick={() => toggleExpanded(delivery.id)}
                      >
                        {isExpanded ? (
                          <ChevronDown className="w-3.5 h-3.5 shrink-0" />
                        ) : (
                          <ChevronRight className="w-3.5 h-3.5 shrink-0" />
                        )}
                        <span>{delivery.id}</span>
                      </button>
                      <span
                        className={`px-1.5 py-0.5 rounded border font-mono-code text-[10.5px] ${badge.className}`}
                      >
                        {badge.label}
                      </span>
                      <span className="font-mono-code text-[11px] text-[#6E6E73]">
                        {delivery.transport === "b4_send"
                          ? "b4 send"
                          : "git send-email"}
                      </span>
                      <span className="text-[11px] text-[#6E6E73]">
                        {delivery.sent_count}/{delivery.total_messages} 已发送
                        {delivery.failed_count > 0
                          ? ` · ${delivery.failed_count} 失败`
                          : ""}
                      </span>
                    </div>

                    <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px] text-[#86868B]">
                      <span>{formatTimestamp(delivery.created_at)}</span>
                      {uniqueRecipients.length > 0 && (
                        <span className="font-mono-code truncate max-w-[360px]">
                          收件人: {uniqueRecipients.join(", ")}
                        </span>
                      )}
                      <span
                        className="font-mono-code"
                        title={delivery.payload_sha256}
                      >
                        sha256: {delivery.payload_sha256.slice(0, 12)}…
                      </span>
                    </div>

                    {delivery.error_summary && (
                      <p className="text-[11.5px] text-[#7C1D24]">
                        {delivery.error_summary}
                      </p>
                    )}
                  </div>

                  {delivery.status === "partial_failure" && onResumeDelivery && (
                    <button
                      type="button"
                      disabled={isResuming}
                      className="inline-flex items-center gap-1.5 px-3 py-1 rounded-[7px] bg-[#1D1D1F] hover:bg-[#0071E3] text-white text-[11.5px] font-medium cursor-pointer disabled:opacity-50 shrink-0 transition-colors"
                      onClick={() => onResumeDelivery(delivery)}
                    >
                      <Play className="w-3 h-3" />
                      <span>
                        {isResuming
                          ? "正在准备续发…"
                          : "继续发送未成功补丁 (Resume)"}
                      </span>
                    </button>
                  )}
                </div>

                {isExpanded && delivery.messages.length > 0 && (
                  <ul className="border-t border-black/[0.06] bg-white divide-y divide-black/[0.04]">
                    {delivery.messages.map((msg) => {
                      const msgBadge = mailMessageStatusBadge(msg.status);
                      return (
                        <li
                          key={msg.id}
                          className="px-3.5 py-2 space-y-1 text-[11.5px]"
                        >
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="font-mono-code text-[#86868B] shrink-0">
                              {msg.label}
                            </span>
                            <span
                              className={`px-1.5 py-0.5 rounded border font-mono-code text-[10px] ${msgBadge.className}`}
                            >
                              {msgBadge.label}
                            </span>
                            <span className="font-medium text-[#1D1D1F] break-all">
                              {msg.subject}
                            </span>
                          </div>
                          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px] text-[#6E6E73]">
                            {msg.message_id && (
                              <span className="font-mono-code">
                                Message-ID: {msg.message_id}
                              </span>
                            )}
                            {msg.recipients.length > 0 && (
                              <span className="font-mono-code">
                                To/Cc: {msg.recipients.join(", ")}
                              </span>
                            )}
                          </div>
                          {msg.error_message && (
                            <p className="text-[11px] text-[#CF222E] whitespace-pre-wrap">
                              {msg.error_message}
                            </p>
                          )}
                          {msg.transport_output && (
                            <pre className="rounded-[6px] bg-[#F7F7F9] px-2.5 py-1.5 font-mono-code text-[10.5px] text-[#4E5969] overflow-x-auto whitespace-pre-wrap">
                              {msg.transport_output}
                            </pre>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

export interface GithubReviewHistoryProps {
  submissions: ReadonlyArray<GithubReviewSubmissionDto>;
  isLoading: boolean;
  isError: boolean;
  errorMessage?: string | null;
  onRefresh?: () => void;
  title?: string;
}

export function GithubReviewHistory({
  submissions,
  isLoading,
  isError,
  errorMessage = null,
  onRefresh,
  title = "历史 GitHub Review 提交记录",
}: GithubReviewHistoryProps) {
  return (
    <section
      aria-label={title}
      className="w-full max-w-[1040px] rounded-[12px] border border-black/[0.08] bg-white p-4 space-y-3 shadow-[0_1px_3px_rgba(0,0,0,0.03)]"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-[12.5px] font-semibold text-[#1D1D1F]">
          <History className="w-4 h-4 text-[#6E6E73]" />
          <span>{title}</span>
          <span className="text-[11px] font-normal text-[#86868B]">
            ({submissions.length})
          </span>
        </div>
        {onRefresh && (
          <button
            type="button"
            className="inline-flex items-center gap-1 px-2 py-1 rounded-[6px] text-[11px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
            onClick={onRefresh}
          >
            <RefreshCw className="w-3 h-3" />
            <span>刷新记录</span>
          </button>
        )}
      </div>

      {isLoading ? (
        <p className="text-[12px] text-[#86868B]">正在加载历史提交记录…</p>
      ) : isError ? (
        <div
          aria-live="polite"
          className="rounded-[8px] border border-[#CF222E]/20 bg-[#FFF3F2] px-3 py-2 text-[12px] text-[#7C1D24] flex items-center gap-2"
        >
          <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
          <span>{errorMessage ?? "加载历史提交记录失败"}</span>
        </div>
      ) : submissions.length === 0 ? (
        <p className="text-[12px] text-[#86868B]">暂无已记录的 Review 提交尝试。</p>
      ) : (
        <ul className="space-y-2">
          {submissions.map((sub) => {
            const badge = githubSubmissionStatusBadge(sub.status);
            const safeUrl =
              sub.github_html_url && isSafeHttpUrl(sub.github_html_url)
                ? sub.github_html_url
                : null;
            return (
              <li
                key={sub.id}
                data-submission-id={sub.id}
                className="rounded-[9px] border border-black/[0.07] bg-[#FAFAFB] px-3.5 py-2.5 space-y-1"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 text-[12px]">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono-code font-medium text-[#1D1D1F]">
                      {sub.repo_slug} #{sub.pr_number}
                    </span>
                    <span
                      className={`px-1.5 py-0.5 rounded border font-mono-code text-[10.5px] ${badge.className}`}
                    >
                      {badge.label}
                    </span>
                    <span className="px-1.5 py-0.5 rounded bg-black/[0.04] font-mono-code text-[10.5px] text-[#4E5969]">
                      {sub.decision}
                    </span>
                    <span className="text-[11px] text-[#6E6E73]">
                      {sub.inline_comment_count} 条行内评论
                    </span>
                  </div>
                  {safeUrl && (
                    <a
                      href={safeUrl}
                      target="_blank"
                      rel="noreferrer noopener"
                      className="inline-flex items-center gap-1 text-[11.5px] text-[#0071E3] hover:underline shrink-0"
                    >
                      <span>在 GitHub 查看</span>
                      <ExternalLink className="w-3 h-3" />
                    </a>
                  )}
                </div>

                <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px] text-[#86868B]">
                  <span>{formatTimestamp(sub.created_at)}</span>
                  <span className="font-mono-code" title={sub.head_sha}>
                    head: {sub.head_sha.slice(0, 12)}
                  </span>
                  <span className="font-mono-code" title={sub.payload_sha256}>
                    sha256: {sub.payload_sha256.slice(0, 12)}…
                  </span>
                  {sub.github_review_id && (
                    <span className="font-mono-code">
                      review #{sub.github_review_id}
                    </span>
                  )}
                </div>

                {sub.error_message && (
                  <p className="text-[11.5px] text-[#7C1D24] whitespace-pre-wrap">
                    {sub.error_message}
                  </p>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
