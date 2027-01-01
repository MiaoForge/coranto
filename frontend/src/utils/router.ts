import type { InboxView } from "../generated";
import { tr } from "../i18n";
import type {
  QueueTriageFilter,
  SettingsSection,
  WorkspaceTab,
} from "../store/uiStore";

export interface RouteState {
  settingsOpen: boolean;
  settingsSection: SettingsSection;
  workbenchOpen: boolean;
  selectedView: InboxView;
  triageFilter: QueueTriageFilter;
  selectedRepoId: string | null;
  selectedItemId: string | null;
  activeTab: WorkspaceTab;
  searchQuery: string;
}

const VALID_SETTINGS_SECTIONS: ReadonlySet<SettingsSection> = new Set([
  "general",
  "accounts",
  "repositories",
  "subscriptions",
  "data",
  "providers",
  "translation",
  "usage",
  "storage",
  "system",
  "logs",
  "updates",
  "shortcuts",
]);

const VALID_WORKSPACE_TABS: ReadonlySet<WorkspaceTab> = new Set([
  "thread",
  "diff",
  "reply",
  "build",
]);

const VALID_INBOX_VIEWS: ReadonlySet<InboxView> = new Set([
  "all",
  "involved",
  "to_review",
  "authored",
]);

const VALID_TRIAGE_FILTERS: ReadonlySet<QueueTriageFilter> = new Set([
  "active",
  "snoozed",
  "muted",
  "archived",
]);

function isSettingsSection(value: string | undefined): value is SettingsSection {
  return value !== undefined && VALID_SETTINGS_SECTIONS.has(value as SettingsSection);
}

function isWorkspaceTab(value: string | undefined): value is WorkspaceTab {
  return value !== undefined && VALID_WORKSPACE_TABS.has(value as WorkspaceTab);
}

function isInboxView(value: string | null): value is InboxView {
  return value !== null && VALID_INBOX_VIEWS.has(value as InboxView);
}

function isTriageFilter(value: string | null): value is QueueTriageFilter {
  return value !== null && VALID_TRIAGE_FILTERS.has(value as QueueTriageFilter);
}

function safeDecodeSegment(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

export function isNonDefaultLocation(pathname: string, search: string): boolean {
  const normalizedPath = pathname.replace(/\/+$/, "") || "/";
  return normalizedPath !== "/" || search.length > 0;
}

/**
 * Parses a browser pathname + search string into canonical Coranto route state.
 * Unrecognized paths or invalid query values fall back gracefully to defaults.
 */
export function parseRoute(pathname: string, search: string): RouteState {
  const params = new URLSearchParams(search);
  const rawView = params.get("view");
  const rawTriage = params.get("triage");
  const rawRepo = params.get("repo")?.trim() ?? "";
  const rawQuery = params.get("q") ?? "";

  const selectedView: InboxView = isInboxView(rawView) ? rawView : "all";
  const triageFilter: QueueTriageFilter = isTriageFilter(rawTriage)
    ? rawTriage
    : "active";
  const selectedRepoId = rawRepo.length > 0 ? rawRepo : null;
  const searchQuery = rawQuery;

  const segments = pathname
    .split("/")
    .filter((s) => s.length > 0)
    .map(safeDecodeSegment);

  if (segments[0] === "settings") {
    const section = isSettingsSection(segments[1]) ? segments[1] : "general";
    return {
      settingsOpen: true,
      settingsSection: section,
      workbenchOpen: false,
      selectedView,
      triageFilter,
      selectedRepoId,
      selectedItemId: null,
      activeTab: "thread",
      searchQuery,
    };
  }

  if (segments[0] === "workbench") {
    return {
      settingsOpen: false,
      settingsSection: "general",
      workbenchOpen: true,
      selectedView,
      triageFilter,
      selectedRepoId,
      selectedItemId: null,
      activeTab: "thread",
      searchQuery,
    };
  }

  if (segments[0] === "items" && segments[1] && segments[1].trim().length > 0) {
    const activeTab: WorkspaceTab = isWorkspaceTab(segments[2])
      ? segments[2]
      : "thread";
    return {
      settingsOpen: false,
      settingsSection: "general",
      workbenchOpen: false,
      selectedView,
      triageFilter,
      selectedRepoId,
      selectedItemId: segments[1],
      activeTab,
      searchQuery,
    };
  }

  return {
    settingsOpen: false,
    settingsSection: "general",
    workbenchOpen: false,
    selectedView,
    triageFilter,
    selectedRepoId,
    selectedItemId: null,
    activeTab: "thread",
    searchQuery,
  };
}

/**
 * Serializes Coranto UI route state into a canonical relative URL (`pathname` + optional `?query`).
 */
export function buildRouteUrl(state: RouteState): string {
  if (state.settingsOpen) {
    return `/settings/${state.settingsSection}`;
  }
  if (state.workbenchOpen) {
    return "/workbench";
  }

  let pathname = "/";
  if (state.selectedItemId) {
    const encodedId = encodeURIComponent(state.selectedItemId);
    pathname =
      state.activeTab === "thread"
        ? `/items/${encodedId}`
        : `/items/${encodedId}/${state.activeTab}`;
  }

  const params = new URLSearchParams();
  if (state.selectedView !== "all") {
    params.set("view", state.selectedView);
  }
  if (state.triageFilter !== "active") {
    params.set("triage", state.triageFilter);
  }
  if (state.selectedRepoId) {
    params.set("repo", state.selectedRepoId);
  }
  if (state.searchQuery.trim().length > 0) {
    params.set("q", state.searchQuery);
  }

  const query = params.toString();
  return query.length > 0 ? `${pathname}?${query}` : pathname;
}

function settingsSectionLabel(section: SettingsSection): string {
  switch (section) {
    case "general":
      return tr("常规");
    case "accounts":
      return tr("账号与认证");
    case "repositories":
      return tr("仓库");
    case "subscriptions":
      return tr("订阅");
    case "data":
      return tr("数据");
    case "providers":
      return tr("AI 提供商");
    case "translation":
      return tr("翻译");
    case "usage":
      return tr("AI 用量");
    case "storage":
      return tr("存储管理");
    case "system":
      return tr("系统");
    case "logs":
      return tr("日志");
    case "updates":
      return tr("软件更新");
    case "shortcuts":
      return tr("快捷键");
  }
}

function workspaceTabLabel(tab: WorkspaceTab): string {
  switch (tab) {
    case "thread":
      return tr("讨论");
    case "diff":
      return tr("改动");
    case "reply":
      return tr("回信");
    case "build":
      return tr("构建");
  }
}

function inboxScopeLabel(
  view: InboxView,
  triage: QueueTriageFilter,
): string | null {
  if (triage === "archived") return tr("已归档");
  if (triage === "snoozed") return tr("稍后处理");
  if (triage === "muted") return tr("已静音");
  if (view === "involved") return tr("与我相关");
  if (view === "to_review") return tr("待我评审");
  if (view === "authored") return tr("我提交的");
  return null;
}

export function buildDocumentTitle(
  state: RouteState,
  itemTitle?: string | null,
): string {
  if (state.settingsOpen) {
    return `${tr("设置")} · ${settingsSectionLabel(state.settingsSection)} — Coranto`;
  }
  if (state.workbenchOpen) {
    return `${tr("工作台")} — Coranto`;
  }
  if (state.selectedItemId && itemTitle) {
    return state.activeTab === "thread"
      ? `${itemTitle} — Coranto`
      : `${itemTitle} · ${workspaceTabLabel(state.activeTab)} — Coranto`;
  }
  const scope = inboxScopeLabel(state.selectedView, state.triageFilter);
  return scope ? `${scope} — Coranto` : "Coranto";
}
