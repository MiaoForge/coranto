import {
  BellDot,
  CheckCheck,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  GitCommitHorizontal,
  GitPullRequest,
  Mail,
  MessageSquare,
  X,
} from "lucide-react";
import { useMemo, useState } from "react";
import type { InboxItemSummaryDto } from "../generated";
import { tr } from "../i18n";
import { resolvePrNumber } from "../utils/inboxFilter";

interface UnreadUpdatesToastProps {
  items: ReadonlyArray<InboxItemSummaryDto>;
  total: number;
  selectedItemId: string | null;
  onOpenItem: (item: InboxItemSummaryDto) => void;
  onViewAllUnread: () => void;
  onMarkAllRead: (itemIds: string[]) => void;
}

function formatRelativeTime(unixSecs: number): string {
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - unixSecs);
  if (diff < 60) return tr("刚刚");
  if (diff < 3600) return `${Math.floor(diff / 60)}m`;
  if (diff < 86_400) return `${Math.floor(diff / 3600)}h`;
  return `${Math.floor(diff / 86_400)}d`;
}

function ChangePills({ item }: { item: InboxItemSummaryDto }) {
  const comments = item.unread_comment_count ?? 0;
  const hasNewCommits = item.has_new_commits === true;
  if (comments > 0 && hasNewCommits) {
    return (
      <span className="inline-flex items-center gap-1 shrink-0 rounded-full bg-[#0071E3]/[0.09] ring-1 ring-inset ring-[#0071E3]/15 px-2 py-[1.5px] text-[10.5px] font-medium text-[#0058B3] tabular-nums">
        <MessageSquare className="w-2.5 h-2.5 shrink-0" />+{comments}{" "}
        {tr("新讨论")} · {tr("有新提交")}
      </span>
    );
  }
  if (comments > 0) {
    return (
      <span className="inline-flex items-center gap-1 shrink-0 rounded-full bg-[#0071E3]/[0.09] ring-1 ring-inset ring-[#0071E3]/15 px-2 py-[1.5px] text-[10.5px] font-medium text-[#0058B3] tabular-nums">
        <MessageSquare className="w-2.5 h-2.5 shrink-0" />+{comments}{" "}
        {tr("新讨论")}
      </span>
    );
  }
  if (hasNewCommits) {
    return (
      <span className="inline-flex items-center gap-1 shrink-0 rounded-full bg-[#8250DF]/[0.09] ring-1 ring-inset ring-[#8250DF]/18 px-2 py-[1.5px] text-[10.5px] font-medium text-[#6639BA]">
        <GitCommitHorizontal className="w-2.5 h-2.5 shrink-0" />
        {tr("有新提交")}
      </span>
    );
  }
  return (
    <span className="inline-flex items-center gap-1 shrink-0 rounded-full bg-[#0071E3]/[0.08] ring-1 ring-inset ring-[#0071E3]/15 px-2 py-[1.5px] text-[10.5px] font-medium text-[#0058B3]">
      {item.last_seen_updated_at !== undefined ? tr("有更新") : tr("未读")}
    </span>
  );
}

export function UnreadUpdatesToast({
  items,
  total,
  selectedItemId,
  onOpenItem,
  onViewAllUnread,
  onMarkAllRead,
}: UnreadUpdatesToastProps) {
  const visibleItems = useMemo(
    () =>
      items.filter(
        (item) => item.has_unread_updates && item.id !== selectedItemId,
      ),
    [items, selectedItemId],
  );
  const signature = useMemo(
    () =>
      visibleItems
        .map(
          (i) =>
            `${i.id}:${i.updated_at}:${i.unread_comment_count ?? 0}:${i.latest_revision}`,
        )
        .join("|"),
    [visibleItems],
  );
  const [dismissedSignature, setDismissedSignature] = useState<string | null>(
    null,
  );
  const [collapsed, setCollapsed] = useState(false);

  if (visibleItems.length === 0 || dismissedSignature === signature) {
    return null;
  }

  const displayCount = Math.max(total, visibleItems.length);
  const topItems = visibleItems.slice(0, 3);

  if (collapsed) {
    return (
      <div
        role="status"
        aria-live="polite"
        aria-label={tr("相关动态提醒")}
        className="pointer-events-auto inline-flex items-center gap-2 rounded-full bg-white/92 backdrop-blur-2xl pl-3 pr-2 py-1.5 shadow-[0_14px_32px_-10px_rgba(15,23,42,0.22),0_2px_8px_rgba(15,23,42,0.06),0_0_0_1px_rgba(0,113,227,0.18)] toast-anim"
      >
        <button
          type="button"
          onClick={() => setCollapsed(false)}
          className="inline-flex items-center gap-2 text-[12px] font-medium text-[#1D1D1F] hover:text-[#0058B3] transition-colors cursor-pointer"
        >
          <span className="relative flex size-2">
            <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-[#0071E3] opacity-50" />
            <span className="relative inline-flex size-2 rounded-full bg-[#0071E3]" />
          </span>
          <span>{tr("与我相关有 {0} 条新动态", displayCount)}</span>
          <ChevronUp className="w-3.5 h-3.5 text-[#6E6E73]" />
        </button>
        <button
          type="button"
          aria-label={tr("暂不提醒")}
          onClick={() => setDismissedSignature(signature)}
          className="p-1 rounded-full text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.06] transition-colors cursor-pointer"
        >
          <X className="w-3 h-3" />
        </button>
      </div>
    );
  }

  return (
    <section
      role="status"
      aria-live="polite"
      aria-label={tr("相关动态提醒")}
      className="pointer-events-auto w-full rounded-[14px] bg-white/92 backdrop-blur-2xl shadow-[0_18px_40px_-14px_rgba(15,23,42,0.24),0_4px_12px_rgba(15,23,42,0.06),0_0_0_1px_rgba(15,23,42,0.07)] overflow-hidden toast-anim"
    >
      <div className="flex items-center justify-between gap-2 px-3.5 py-2.5 bg-gradient-to-r from-[#0071E3]/[0.07] via-[#6E9EFF]/[0.04] to-transparent border-b border-black/[0.055]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="flex items-center justify-center size-6 rounded-[8px] bg-[#0071E3]/12 text-[#0071E3] shrink-0">
            <BellDot className="w-3.5 h-3.5" aria-hidden="true" />
          </span>
          <span className="text-[12.5px] font-semibold tracking-[-0.01em] text-[#1D1D1F] truncate">
            {tr("与我相关有 {0} 条新动态", displayCount)}
          </span>
        </div>
        <div className="flex items-center gap-0.5 shrink-0 -mr-1">
          <button
            type="button"
            aria-label={tr("收起")}
            title={tr("收起")}
            onClick={() => setCollapsed(true)}
            className="p-1 rounded-[7px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.06] transition-colors cursor-pointer"
          >
            <ChevronDown className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            aria-label={tr("暂不提醒")}
            title={tr("暂不提醒")}
            onClick={() => setDismissedSignature(signature)}
            className="p-1 rounded-[7px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.06] transition-colors cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      <ul className="p-1.5 space-y-1 max-h-[240px] overflow-y-auto">
        {topItems.map((item) => {
          const prNumber = resolvePrNumber(item);
          return (
            <li key={item.id}>
              <button
                type="button"
                onClick={() => onOpenItem(item)}
                className="group w-full rounded-[9px] px-2.5 py-2 text-left hover:bg-[#0071E3]/[0.06] active:bg-[#0071E3]/[0.10] transition-colors cursor-pointer flex items-start gap-2.5"
              >
                <span className="mt-[2px] shrink-0 text-[#0071E3]/85">
                  {item.protocol === "github_pr" ? (
                    <GitPullRequest className="w-3.5 h-3.5" />
                  ) : (
                    <Mail className="w-3.5 h-3.5" />
                  )}
                </span>
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex items-start justify-between gap-2">
                    <span className="text-[12.5px] font-medium text-[#1D1D1F] leading-[1.35] line-clamp-1 group-hover:text-[#0058B3] transition-colors">
                      {item.title}
                    </span>
                    <ChevronRight className="w-3.5 h-3.5 shrink-0 mt-[2px] text-[#86868B] opacity-0 -translate-x-0.5 group-hover:opacity-100 group-hover:translate-x-0 transition-all" />
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] text-[#6E6E73] truncate">
                      <span className="font-mono-code">
                        {item.repo_slug}
                        {prNumber !== null ? `#${prNumber}` : ""}
                      </span>
                      <span className="mx-1 text-[#C7C7CC]">·</span>
                      <span className="tabular-nums">
                        {formatRelativeTime(item.updated_at)}
                      </span>
                    </span>
                    <ChangePills item={item} />
                  </div>
                </div>
              </button>
            </li>
          );
        })}
      </ul>

      <div className="flex items-center justify-between gap-2 px-3 py-2 border-t border-black/[0.055] bg-[#F7F8FA]/80 text-[11.5px]">
        <button
          type="button"
          onClick={onViewAllUnread}
          className="px-2 py-1 rounded-[7px] font-medium text-[#0058B3] hover:bg-[#0071E3]/[0.09] transition-colors cursor-pointer"
        >
          {tr("查看全部未读")}
        </button>
        <button
          type="button"
          onClick={() => {
            onMarkAllRead(visibleItems.map((i) => i.id));
            setDismissedSignature(signature);
          }}
          className="inline-flex items-center gap-1 px-2 py-1 rounded-[7px] text-[#606067] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors cursor-pointer"
        >
          <CheckCheck className="w-3.5 h-3.5" />
          {tr("全部标为已读")}
        </button>
      </div>
    </section>
  );
}
