import { tr } from "../i18n";
import type {
  InboxItemSummaryDto,
  InboxView,
  PrChecksState,
} from "../generated";
import type { QueueTriageFilter } from "../store/uiStore";

export type QueueSortField = "readiness" | "attention" | "updated" | "created" | "oldest" | "smallest" | "diff_size" | "title";
export type QueueDraftFilter = "any" | "draft" | "ready";
export type QueueConflictFilter = "any" | "conflict" | "clean";
export type QueueChecksFilter = "any" | "passing" | "failing" | "running";
export type QueueReviewFilter =
  | "any"
  | "review_required"
  | "changes_requested"
  | "approved";
export type QueueUnreadFilter = "any" | "unread";

export interface QueueFilterState {
  draft: QueueDraftFilter;
  conflict: QueueConflictFilter;
  checks: QueueChecksFilter;
  review: QueueReviewFilter;
  unread: QueueUnreadFilter;
  labels: string[];
}

export const DEFAULT_QUEUE_FILTERS: QueueFilterState = {
  draft: "any",
  conflict: "any",
  checks: "any",
  review: "any",
  unread: "any",
  labels: [],
};

export interface SavedInboxView {
  id: string;
  name: string;
  builtIn?: boolean;
  searchQuery: string;
  sortField: QueueSortField;
  filters: QueueFilterState;
  view: InboxView;
  triage: QueueTriageFilter;
  repoId: string | null;
}

export const BUILT_IN_SAVED_VIEWS: ReadonlyArray<SavedInboxView> = [
  {
    id: "builtin-all-active",
    get name() { return tr("全部活跃"); },
    builtIn: true,
    searchQuery: "",
    sortField: "updated",
    filters: { ...DEFAULT_QUEUE_FILTERS },
    view: "all",
    triage: "active",
    repoId: null,
  },
  {
    id: "builtin-open-pr",
    get name() { return tr("全部开放 PR"); },
    builtIn: true,
    searchQuery: "is:open",
    sortField: "updated",
    filters: { ...DEFAULT_QUEUE_FILTERS },
    view: "all",
    triage: "active",
    repoId: null,
  },
  {
    id: "builtin-involved",
    get name() { return tr("与我相关"); },
    builtIn: true,
    searchQuery: "",
    sortField: "updated",
    filters: { ...DEFAULT_QUEUE_FILTERS },
    view: "involved",
    triage: "active",
    repoId: null,
  },
  {
    id: "builtin-failing-ci",
    get name() { return tr("CI 失败"); },
    builtIn: true,
    searchQuery: "checks:failing",
    sortField: "updated",
    filters: { ...DEFAULT_QUEUE_FILTERS, checks: "failing" },
    view: "all",
    triage: "active",
    repoId: null,
  },
  {
    id: "builtin-conflicts",
    get name() { return tr("存在冲突"); },
    builtIn: true,
    searchQuery: "is:conflict",
    sortField: "updated",
    filters: { ...DEFAULT_QUEUE_FILTERS, conflict: "conflict" },
    view: "all",
    triage: "active",
    repoId: null,
  },
  {
    id: "builtin-drafts",
    get name() { return tr("草稿 PR"); },
    builtIn: true,
    searchQuery: "is:draft",
    sortField: "updated",
    filters: { ...DEFAULT_QUEUE_FILTERS, draft: "draft" },
    view: "all",
    triage: "active",
    repoId: null,
  },
];

export interface ParsedSearchQualifiers {
  textQuery: string;
  path?: string;
  openOnly: boolean;
  prNumber?: string;
  labels: string[];
  authors: string[];
  repos: string[];
  isDraft: boolean;
  isConflict: boolean;
  checks: Array<"passing" | "failing" | "running">;
}

function tokenizeSearch(raw: string): string[] {
  const tokens: string[] = [];
  let current = "";
  let inQuote = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (ch === '"') {
      inQuote = !inQuote;
      continue;
    }
    if (!inQuote && /\s/.test(ch)) {
      if (current.length > 0) {
        tokens.push(current);
        current = "";
      }
      continue;
    }
    current += ch;
  }
  if (current.length > 0) {
    tokens.push(current);
  }
  return tokens;
}

export function parseSearchQualifiers(raw: string): ParsedSearchQualifiers {
  const tokens = tokenizeSearch(raw.trim());
  const freeText: string[] = [];
  const labels: string[] = [];
  const authors: string[] = [];
  const repos: string[] = [];
  const checks: Array<"passing" | "failing" | "running"> = [];
  let path: string | undefined;
  let prNumber: string | undefined;
  let openOnly = false;
  let isDraft = false;
  let isConflict = false;

  for (const token of tokens) {
    const lower = token.toLowerCase();
    if (lower.startsWith("path:") && token.length > 5) {
      path = token.slice(5);
      continue;
    }
    if (/^#[1-9]\d*$/.test(token)) {
      prNumber = token.slice(1);
      continue;
    }
    if (lower === "is:open") {
      openOnly = true;
      continue;
    }
    if (lower.startsWith("label:") && token.length > 6) {
      labels.push(token.slice(6).toLowerCase());
      continue;
    }
    if (lower.startsWith("author:") && token.length > 7) {
      authors.push(token.slice(7).toLowerCase());
      continue;
    }
    if (lower.startsWith("repo:") && token.length > 5) {
      repos.push(token.slice(5).toLowerCase());
      continue;
    }
    if (lower === "is:draft") {
      isDraft = true;
      continue;
    }
    if (lower === "is:conflict") {
      isConflict = true;
      continue;
    }
    if (
      lower === "checks:passing" ||
      lower === "checks:failing" ||
      lower === "checks:running"
    ) {
      const value = lower.slice(7);
      if (value === "passing" || value === "failing" || value === "running") {
        checks.push(value);
      }
      continue;
    }
    freeText.push(token);
  }

  return {
    textQuery: freeText.join(" "),
    path,
    prNumber,
    openOnly,
    labels,
    authors,
    repos,
    isDraft,
    isConflict,
    checks,
  };
}

export function hasActiveQualifiers(parsed: ParsedSearchQualifiers): boolean {
  return (
    parsed.labels.length > 0 ||
    parsed.authors.length > 0 ||
    parsed.repos.length > 0 ||
    parsed.isDraft ||
    parsed.isConflict ||
    parsed.checks.length > 0
  );
}

export function countActiveFilters(filters: QueueFilterState): number {
  let count = 0;
  if (filters.draft !== "any") {
    count += 1;
  }
  if (filters.conflict !== "any") {
    count += 1;
  }
  if (filters.checks !== "any") {
    count += 1;
  }
  if (filters.review !== "any") {
    count += 1;
  }
  if (filters.unread !== "any") {
    count += 1;
  }
  if (filters.labels.length > 0) {
    count += 1;
  }
  return count;
}

export function resolveItemDraft(item: InboxItemSummaryDto): boolean {
  return item.is_draft === true || item.status.toLowerCase() === "draft";
}

export function resolveItemChecksState(
  item: InboxItemSummaryDto,
): PrChecksState {
  if (item.checks_state !== undefined) {
    return item.checks_state;
  }
  const ci = item.ci_summary?.toLowerCase() ?? "";
  if (ci.includes("fail") || ci.includes("error")) {
    return "failing";
  }
  if (
    ci.includes("pending") ||
    ci.includes("running") ||
    ci.includes("in_progress")
  ) {
    return "running";
  }
  if (ci.includes("pass") || ci.includes("success")) {
    return "passing";
  }
  return "none";
}

export type ResolvedReviewStatus =
  | "approved"
  | "changes_requested"
  | "review_required";

export function resolveItemReviewStatus(
  item: InboxItemSummaryDto,
): ResolvedReviewStatus | null {
  if (item.protocol !== "github_pr") {
    return null;
  }
  const decision = item.review_decision?.toUpperCase() ?? "";
  if (decision === "CHANGES_REQUESTED") {
    return "changes_requested";
  }
  if (decision === "APPROVED") {
    return "approved";
  }
  if (decision === "REVIEW_REQUIRED") {
    return "review_required";
  }
  if ((item.approval_count ?? 0) > 0) {
    return "approved";
  }
  if (item.review_requested_for_me === true || item.role === "to_review") {
    return "review_required";
  }
  return null;
}

export function resolvePrNumber(item: InboxItemSummaryDto): number | null {
  if (item.pr_number !== undefined) {
    return item.pr_number;
  }
  if (item.protocol === "github_pr" && item.external_id.startsWith("pr:")) {
    const parsed = Number.parseInt(item.external_id.slice(3), 10);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  }
  return null;
}

function itemDiffSize(item: InboxItemSummaryDto): number {
  return (item.additions ?? 0) + (item.deletions ?? 0);
}

export function filterAndSortInboxItems(
  items: ReadonlyArray<InboxItemSummaryDto>,
  searchQuery: string | ParsedSearchQualifiers,
  filters: QueueFilterState,
  sortField: QueueSortField,
): InboxItemSummaryDto[] {
  const parsed = typeof searchQuery === "string" ? parseSearchQualifiers(searchQuery) : searchQuery;


  const filtered = items.filter((item) => {
    const isPr = item.protocol === "github_pr";
    const labelsLower = (item.labels ?? []).map((l) => l.toLowerCase());
    const draft = resolveItemDraft(item);
    const conflict = item.has_conflicts === true;
    const checksState = resolveItemChecksState(item);
    const reviewStatus = resolveItemReviewStatus(item);

    // Search qualifiers
    if (parsed.openOnly && (!isPr || !["open", "draft"].includes(item.status.toLowerCase()))) {
      return false;
    }
    if (parsed.prNumber && resolvePrNumber(item) !== Number(parsed.prNumber)) {
      return false;
    }
    if (parsed.isDraft && (!isPr || !draft)) {
      return false;
    }
    if (parsed.isConflict && (!isPr || !conflict)) {
      return false;
    }
    if (parsed.checks.length > 0) {
      if (!isPr || !parsed.checks.includes(checksState as "passing" | "failing" | "running")) {
        return false;
      }
    }
    for (const reqLabel of parsed.labels) {
      if (!isPr || !labelsLower.some((l) => l === reqLabel || l.includes(reqLabel))) {
        return false;
      }
    }
    for (const reqAuthor of parsed.authors) {
      const authorText = `${item.author_name} ${item.author_email ?? ""}`.toLowerCase();
      if (!authorText.includes(reqAuthor)) {
        return false;
      }
    }
    for (const reqRepo of parsed.repos) {
      const repoText = `${item.repo_slug} ${item.repo_display_name}`.toLowerCase();
      if (!repoText.includes(reqRepo)) {
        return false;
      }
    }

    // Filter popover controls
    if (filters.draft === "draft" && (!isPr || !draft)) {
      return false;
    }
    if (filters.draft === "ready" && (!isPr || draft)) {
      return false;
    }
    if (filters.conflict === "conflict" && (!isPr || !conflict)) {
      return false;
    }
    if (filters.conflict === "clean" && (!isPr || conflict)) {
      return false;
    }
    if (filters.checks !== "any" && (!isPr || checksState !== filters.checks)) {
      return false;
    }
    if (filters.review !== "any" && (!isPr || reviewStatus !== filters.review)) {
      return false;
    }
    if (filters.unread === "unread" && item.has_unread_updates !== true) {
      return false;
    }
    if (!filters.labels.every(name => isPr && labelsLower.includes(name.toLowerCase()))) {
      return false;
    }

    return true;
  });

  // Priority sorts arrive ranked by the daemon before pagination.
  if (sortField === "attention" || sortField === "readiness") return filtered;
  if (sortField === "updated") {
    return [...filtered].sort(
      (a, b) => b.updated_at - a.updated_at || a.id.localeCompare(b.id),
    );
  }
  if (sortField === "oldest") return [...filtered].sort((a,b)=>a.created_at-b.created_at);
  if (sortField === "smallest") return [...filtered].sort((a,b)=>itemDiffSize(a)-itemDiffSize(b));
  if (sortField === "created") {
    return [...filtered].sort(
      (a, b) => b.created_at - a.created_at || b.updated_at - a.updated_at,
    );
  }
  if (sortField === "diff_size") {
    return [...filtered].sort(
      (a, b) =>
        itemDiffSize(b) - itemDiffSize(a) || b.updated_at - a.updated_at,
    );
  }
  return [...filtered].sort(
    (a, b) => a.title.localeCompare(b.title) || b.updated_at - a.updated_at,
  );
}

export interface AuthoredGroup {
  id: "ready" | "draft";
  label: string;
  items: InboxItemSummaryDto[];
}

export interface QueueSection {
  groups?: AuthoredGroup[];
  id: string;
  label: string;
  items: InboxItemSummaryDto[];
}

export function buildQueueSections(
  items: ReadonlyArray<InboxItemSummaryDto>,
  triageFilter: QueueTriageFilter,
  view: InboxView = "all",
  sort: QueueSortField = "updated",
): QueueSection[] {
  const personal = view === "involved";
  if (!personal && triageFilter !== "active") {
    const label =
      triageFilter === "archived"
        ? tr("已归档")
        : triageFilter === "snoozed"
          ? tr("稍后处理")
          : tr("已静音");
    return items.length > 0 ? [{ id: triageFilter, label, items: [...items] }] : [];
  }

  // The daemon sorts before pagination. Keep the all-inbox page intact
  // so relationship groups cannot move older items ahead of newer ones.
  if (view === "all" || (!personal && (sort === "attention" || sort === "readiness"))) {
    return items.length ? [{ id: "ranked", label: "", items: [...items] }] : [];
  }

  const toReview: InboxItemSummaryDto[] = [];
  const authored: InboxItemSummaryDto[] = [];
  const drafts: InboxItemSummaryDto[] = [];
  const watching: InboxItemSummaryDto[] = [];

  for (const item of items) {
    if (item.role === "authored") {
      if (personal && item.protocol === "github_pr" && resolveItemDraft(item)) drafts.push(item);
      else authored.push(item);
    } else if (item.role === "watching" && !(personal && item.review_requested_for_me)) {
      watching.push(item);
    } else {
      toReview.push(item);
    }
  }

  if (personal) {
    // Keep the flat keyboard sequence in sync with the two visible groups.
    const groups: AuthoredGroup[] | undefined = drafts.length ? [
      { id: "ready", label: tr("已就绪"), items: authored },
      { id: "draft", label: tr("草稿"), items: drafts },
    ] : undefined;
    return [
      { id: "authored", label: tr("我创建的"), items: groups?.flatMap(g => g.items) ?? authored, groups },
      { id: "to_review", label: tr("请求我评审"), items: toReview },
      { id: "watching", label: tr("我参与的"), items: watching },
    ];
  }

  const sections: QueueSection[] = [];
  if (toReview.length > 0) {
    sections.push({ id: "to_review", label: tr("待我评审"), items: toReview });
  }
  if (authored.length > 0) {
    sections.push({ id: "authored", label: tr("我提交的"), items: authored });
  }
  if (watching.length > 0) {
    const label = watching.every((item) => item.protocol === "github_pr") ? tr("仓库 PR") : tr("关注");
    sections.push({ id: "watching", label, items: watching });
  }
  return sections;
}
