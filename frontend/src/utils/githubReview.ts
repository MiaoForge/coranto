import { tr } from "../i18n";
import type {
  DiscussionMessageDto as Message,
  GithubReviewSubmissionStatus,
} from "../generated";
export interface Group {
  summary?: Message;
  threads: Map<string, Message[]>;
}

// Replies can belong to later reviews. The root comment owns the whole thread.
export function groupReviews(messages: Message[]) {
  const groups = new Map<string, Group>();
  const owners = new Map<string, string>();
  const rows = new Map<string, Group | null>();
  for (const m of messages) {
    if (m.thread_id && (m.review_id || m.diff_hunk) && !owners.has(m.thread_id))
      owners.set(m.thread_id, m.review_id ?? m.thread_id);
  }
  for (const m of messages) {
    const key = m.thread_id ? owners.get(m.thread_id) : m.review_id;
    if (!key) continue;
    const existing = groups.get(key);
    const group: Group = existing ?? { threads: new Map() };
    groups.set(key, group);
    rows.set(m.id, existing ? null : group);
    if (!m.thread_id) group.summary = m;
    else {
      const thread = group.threads.get(m.thread_id) ?? [];
      thread.push(m);
      group.threads.set(m.thread_id, thread);
    }
  }
  return rows;
}

export function githubSubmissionStatusBadge(
  status: GithubReviewSubmissionStatus,
): {
  label: string;
  className: string;
} {
  switch (status) {
    case "submitted":
      return {
        label: tr("已发送"),
        className: "bg-[#F2FBF4] text-[#1A7F37] border-[#34C759]/25",
      };
    case "indeterminate":
      return {
        label: tr("结果待核对"),
        className: "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/30",
      };
    case "failed":
      return {
        label: tr("发送失败"),
        className: "bg-[#FFF1F0] text-[#CF222E] border-[#CF222E]/25",
      };
    case "in_progress":
      return {
        label: tr("发送中"),
        className: "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/25",
      };
  }
}

export const decisionLabels = {
  get comment() { return tr("评论"); },
  get approve() { return tr("批准"); },
  get request_changes() { return tr("请求修改"); },
};
