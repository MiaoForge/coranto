import { invoke, isTauri } from "@tauri-apps/api/core";
import { codeFontMap, uiFontMap, readFamily, validFontSize, type LocalFont } from "../utils/typography";
import { tr } from "../i18n";
import { defaultIntervals, readIntervals, type RefreshIntervals } from "../utils/prRefresh";
import { create } from "zustand";
import type {
  AuthorIterationResultDto,
  InboxItemSummaryDto,
  InboxView,
  ProtocolKind,
} from "../generated";
import {
  DEFAULT_QUEUE_FILTERS,
  type QueueFilterState,
  type QueueSortField,
  type SavedInboxView,
  buildQueueSections,
} from "../utils/inboxFilter";

export type WorkspaceTab = "thread" | "diff" | "reply" | "build";
export type QueueTriageFilter = "active" | "snoozed" | "muted" | "archived";
export type DiscussionViewMode = "tree" | "chronological";
export type DiffViewMode = "unified" | "split" | "range-diff";
export type ToastSeverity = "info" | "success" | "warning" | "error";
export type SettingsSection =
  | "general"
  | "accounts"
  | "repositories"
  | "subscriptions"
  | "data"
  | "providers"
  | "translation"
  | "usage"
  | "storage"
  | "system"
  | "logs"
  | "updates"
  | "shortcuts";

export type UiFontFamilyPreset = "system" | "inter" | "noto-sans";
export type CodeFontFamilyPreset =
  | "sf-mono"
  | "jetbrains-mono"
  | "fira-code"
  | "system-mono";

export function readFileIconTheme(value: unknown) {
  return value === "classic" || value === "none" ? value : "material";
}

export interface UserPreferences {
  fileIconTheme: ReturnType<typeof readFileIconTheme>;
  uiFontFamily: UiFontFamilyPreset | LocalFont;
  uiFontSize: number;
  codeFontFamily: CodeFontFamilyPreset | LocalFont;
  codeFontSize: number;
  defaultDiffView: "unified" | "split";
  prCommentOrder: "newest" | "oldest";
  autoRefresh: boolean;
  refreshIntervals: RefreshIntervals;
  compactQueueRows: boolean;
}

export const DEFAULT_USER_PREFERENCES: UserPreferences = {
  fileIconTheme: "material",
  uiFontFamily: "inter",
  uiFontSize: 14,
  codeFontFamily: "jetbrains-mono",
  codeFontSize: 13,
  defaultDiffView: "unified",
  prCommentOrder: "newest",
  autoRefresh: true,
  refreshIntervals: defaultIntervals,
  compactQueueRows: false,
};

const PREFERENCES_STORAGE_KEY = "coranto.preferences.v1";

function loadUserPreferences(): UserPreferences {
  try {
    if (typeof window === "undefined") {
      return { ...DEFAULT_USER_PREFERENCES };
    }
    const raw = window.localStorage.getItem(PREFERENCES_STORAGE_KEY);
    if (!raw) {
      return { ...DEFAULT_USER_PREFERENCES };
    }
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) {
      return { ...DEFAULT_USER_PREFERENCES };
    }
    const rec = parsed as Record<string, unknown>;
    return {
      fileIconTheme: readFileIconTheme(rec.fileIconTheme),
      uiFontFamily: readFamily(rec.uiFontFamily, uiFontMap, "inter"),
      uiFontSize: validFontSize("ui", rec.uiFontSize) ? rec.uiFontSize : DEFAULT_USER_PREFERENCES.uiFontSize,
      codeFontFamily: readFamily(rec.codeFontFamily, codeFontMap, "jetbrains-mono"),
      codeFontSize: validFontSize("code", rec.codeFontSize) ? rec.codeFontSize : DEFAULT_USER_PREFERENCES.codeFontSize,
      defaultDiffView: rec.defaultDiffView === "split" ? "split" : "unified",
      prCommentOrder: rec.prCommentOrder === "oldest" ? "oldest" : "newest",
      autoRefresh: rec.autoRefresh !== false,
      refreshIntervals: readIntervals(rec.refreshIntervals),
      compactQueueRows: rec.compactQueueRows === true,
    };
  } catch {
    return { ...DEFAULT_USER_PREFERENCES };
  }
}

function persistUserPreferences(prefs: UserPreferences): void {
  try {
    if (typeof window === "undefined") {
      return;
    }
    window.localStorage.setItem(PREFERENCES_STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // Ignore storage errors cleanly.
  }
}

export interface ToastItem {
  id: string;
  severity: ToastSeverity;
  message: string;
  title?: string;
  dedupeKey?: string;
  createdAt: number;
}

export interface PushToastInput {
  severity: ToastSeverity;
  message: string;
  title?: string;
  dedupeKey?: string;
}

export const MAX_VISIBLE_TOASTS = 5;
const CODE_JUMP_TOAST_KEY = "code-jump";

export function isPersistentToastSeverity(severity: ToastSeverity): boolean {
  return severity === "warning" || severity === "error";
}

function enqueueToast(
  existing: ReadonlyArray<ToastItem>,
  incoming: ToastItem,
): ToastItem[] {
  let next: ToastItem[];
  if (incoming.dedupeKey) {
    const matchIdx = existing.findIndex(
      (item) => item.dedupeKey === incoming.dedupeKey,
    );
    if (matchIdx >= 0) {
      next = [...existing];
      next[matchIdx] = incoming;
    } else {
      next = [...existing, incoming];
    }
  } else {
    next = [...existing, incoming];
  }

  while (next.length > MAX_VISIBLE_TOASTS) {
    // Evict the oldest routine (info/success) toast first so unread warnings
    // and errors stay visible until explicitly dismissed by the user.
    const oldestRoutineIdx = next.findIndex(
      (item) => !isPersistentToastSeverity(item.severity),
    );
    if (oldestRoutineIdx >= 0) {
      next.splice(oldestRoutineIdx, 1);
      continue;
    }
    break;
  }
  return next;
}

function removeToastByDedupeKey(
  existing: ReadonlyArray<ToastItem>,
  dedupeKey: string,
): ToastItem[] {
  return existing.some((item) => item.dedupeKey === dedupeKey)
    ? existing.filter((item) => item.dedupeKey !== dedupeKey)
    : (existing as ToastItem[]);
}

/**
 * Canonical code location anchor shared across Discussion, Diff, and Reply.
 */
export interface CodeAnchor {
  suggestionId?: string;
  itemId: string;
  revision: string;
  sourceRevision?: string;
  filePath: string;
  side?: "old" | "new";
  startLine: number;
  endLine?: number;
  messageId?: string;
  threadId?: string;
  patchIndex?: number;
}

/**
 * Canonical targeted reply state preserving exact participant identity per protocol.
 */
export interface ReplyTarget {
  protocol: ProtocolKind;
  itemId: string;
  revision: string;
  floorId: string;
  authorLabel: string;
  /** Monotonic token assigned by `setReplyTarget` so ReplyTab consumes each
   * explicit reply action strictly once across tab switches and remounts. */
  nonce?: number;
  targetMessageId?: string;
  replyToAddress?: string;
  subject?: string;
  threadId?: string;
  authorLogin?: string;
  filePath?: string;
  side?: "old" | "new";
  startLine?: number;
  endLine?: number;
}

export interface PendingCodeJump {
  anchor: CodeAnchor;
  nonce: number;
}

export interface PendingExplicitNav {
  itemId: string | null;
  patchIndex: number;
  nonce: number;
}

export interface PendingBuildStepJump {
  runId: string;
  stepIndex: number;
  nonce: number;
}

/**
 * Returns items in the exact visual order rendered by `QueueDrawer` so `j`/`k`
 * keyboard navigation always matches what the user sees on screen.
 */
export function orderQueueItems(
  items: ReadonlyArray<InboxItemSummaryDto>,
  triageFilter: QueueTriageFilter,
  view: InboxView = "all",
  sort: QueueSortField = "updated",
): InboxItemSummaryDto[] {
  return buildQueueSections(items, triageFilter, view, sort).flatMap((section) => section.items);
}

const SAVED_VIEWS_STORAGE_KEY = "coranto.savedInboxViews.v1";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function loadCustomSavedViews(): SavedInboxView[] {
  try {
    if (typeof window === "undefined") {
      return [];
    }
    const raw = window.localStorage.getItem(SAVED_VIEWS_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    const valid: SavedInboxView[] = [];
    for (const entry of parsed) {
      if (!isRecord(entry)) {
        continue;
      }
      if (
        typeof entry.id !== "string" ||
        typeof entry.name !== "string" ||
        typeof entry.searchQuery !== "string"
      ) {
        continue;
      }
      const sortField: QueueSortField =
        entry.sortField === "readiness" || entry.sortField === "attention" ||
        entry.sortField === "created" || entry.sortField === "oldest" || entry.sortField === "smallest" ||
        entry.sortField === "diff_size" ||
        entry.sortField === "title"
          ? entry.sortField
          : "updated";
      const view: InboxView =
        entry.view === "involved" || entry.view === "to_review" || entry.view === "authored" ? entry.view : "all";
      const triage: QueueTriageFilter =
        entry.triage === "snoozed" ||
        entry.triage === "muted" ||
        entry.triage === "archived"
          ? entry.triage
          : "active";
      const rawFilters = isRecord(entry.filters) ? entry.filters : {};
      const filters: QueueFilterState = {
        draft:
          rawFilters.draft === "draft" || rawFilters.draft === "ready"
            ? rawFilters.draft
            : "any",
        conflict:
          rawFilters.conflict === "conflict" || rawFilters.conflict === "clean"
            ? rawFilters.conflict
            : "any",
        checks:
          rawFilters.checks === "passing" ||
          rawFilters.checks === "failing" ||
          rawFilters.checks === "running"
            ? rawFilters.checks
            : "any",
        review:
          rawFilters.review === "review_required" ||
          rawFilters.review === "changes_requested" ||
          rawFilters.review === "approved"
            ? rawFilters.review
            : "any",
        unread: rawFilters.unread === "unread" ? "unread" : "any",
        labels: Array.isArray(rawFilters.labels)
          ? rawFilters.labels.filter((v): v is string => typeof v === "string" && !!v.trim()).slice(0, 10)
          : typeof rawFilters.label === "string" && rawFilters.label.trim() ? [rawFilters.label.trim()] : [],
      };
      valid.push({
        id: entry.id,
        name: entry.name,
        builtIn: false,
        searchQuery: entry.searchQuery,
        sortField,
        filters,
        view,
        triage,
        repoId: typeof entry.repoId === "string" ? entry.repoId : null,
      });
    }
    return valid;
  } catch {
    return [];
  }
}

function persistCustomSavedViews(views: ReadonlyArray<SavedInboxView>): void {
  try {
    if (typeof window === "undefined") {
      return;
    }
    window.localStorage.setItem(
      SAVED_VIEWS_STORAGE_KEY,
      JSON.stringify(views.filter((v) => !v.builtIn)),
    );
  } catch {
    // Ignore storage quota or private-mode errors cleanly.
  }
}

export const WORKSPACE_TABS: ReadonlyArray<{ id: WorkspaceTab; label: string; keyHint: string }> = [
  { id: "thread", get label() { return tr("讨论"); }, keyHint: "1" },
  { id: "diff", get label() { return tr("改动"); }, keyHint: "2" },
  { id: "reply", get label() { return tr("回信"); }, keyHint: "3" },
  { id: "build", get label() { return tr("构建"); }, keyHint: "4" },
];

let nextJumpNonce = 1;
let nextNavNonce = 1;
let nextReplyTargetNonce = 1;
let nextToastSeq = 1;

function createToastItem(input: PushToastInput): ToastItem {
  return {
    id: `toast-${nextToastSeq++}`,
    severity: input.severity,
    message: input.message,
    title: input.title,
    dedupeKey: input.dedupeKey,
    createdAt: Date.now(),
  };
}

export interface UiState {
  selectedView: InboxView;
  triageFilter: QueueTriageFilter;
  showArchived: boolean;
  selectedRepoId: string | null;
  selectedItemId: string | null;
  activePatchIndex: number;
  pendingExplicitNav: PendingExplicitNav | null;
  activeTab: WorkspaceTab;
  discussionViewMode: DiscussionViewMode;
  diffViewMode: DiffViewMode;
  lastCodeViewMode: Exclude<DiffViewMode, "range-diff">;
  fileTreeCollapsed: boolean;
  pendingCodeJump: PendingCodeJump | null;
  codeJumpNotice: string | null;
  pendingBuildStepJump: PendingBuildStepJump | null;
  authorIterationsByItem: Record<string, AuthorIterationResultDto>;
  threadReplies: Record<string, string>;
  threadToFocus: string | null;
  setThreadReply: (id: string, body: string) => void;
  authorChangelogsByItem: Record<string, string>;
  replyTarget: ReplyTarget | null;
  drawerCollapsed: boolean;
  commandPaletteOpen: boolean;
  shortcutsOpen: boolean;
  workbenchOpen: boolean;
  settingsOpen: boolean;
  settingsSection: SettingsSection;
  preferences: UserPreferences;
  publishPlaceholderOpen: boolean;
  searchQuery: string;
  queueSort: QueueSortField;
  queueFilters: QueueFilterState;
  savedViews: SavedInboxView[];
  activeSavedViewId: string | null;
  toasts: ToastItem[];
  wsConnected: boolean;
  authenticated: boolean;
  authPromptOpen: boolean;
  agentSelections: Record<string, string | null | undefined>;
  agentLiveProgress: Record<
    string,
    { runId: string; revision: string; stage: string; message: string }
  >;
  visibleAgentItemCounts: Record<string, number>;

  setSelectedView: (view: InboxView) => void;
  setTriageFilter: (filter: QueueTriageFilter) => void;
  setShowArchived: (show: boolean) => void;
  toggleShowArchived: () => void;
  toggleRepoFilter: (repoId: string) => void;
  setSelectedRepoId: (repoId: string | null) => void;
  clearRepoFilter: () => void;
  setSelectedItemId: (itemId: string | null) => void;
  setActivePatchIndex: (index: number) => void;
  requestExplicitPatchNav: (index: number) => void;
  clearPendingExplicitNav: () => void;
  syncActivePatchIndex: (index: number) => void;
  clearStaleItemState: () => void;
  setActiveTab: (tab: WorkspaceTab) => void;
  setDiscussionViewMode: (mode: DiscussionViewMode) => void;
  setDiffViewMode: (mode: DiffViewMode) => void;
  toggleFileTree: () => void;
  jumpToCodeAnchor: (anchor: CodeAnchor) => void;
  clearPendingCodeJump: () => void;
  setCodeJumpNotice: (notice: string | null) => void;
  jumpToBuildStep: (runId: string, stepIndex: number) => void;
  clearPendingBuildStepJump: () => void;
  setAuthorIterationResult: (
    itemId: string,
    result: AuthorIterationResultDto,
  ) => void;
  setAuthorChangelogDraft: (itemId: string, changelog: string) => void;
  setReplyTarget: (target: ReplyTarget | null) => void;
  clearReplyTarget: () => void;
  setDrawerCollapsed: (collapsed: boolean) => void;
  toggleDrawer: () => void;
  setCommandPaletteOpen: (open: boolean) => void;
  setShortcutsOpen: (open: boolean) => void;
  setSettingsOpen: (open: boolean) => void;
  setSettingsSection: (section: SettingsSection) => void;
  openSettings: (section?: SettingsSection) => void;
  updatePreferences: (patch: Partial<UserPreferences>) => void;
  resetPreferences: () => void;
  setPublishPlaceholderOpen: (open: boolean) => void;
  setSearchQuery: (query: string) => void;
  setQueueSort: (sort: QueueSortField) => void;
  setQueueFilters: (patch: Partial<QueueFilterState>) => void;
  clearQueueFilters: () => void;
  saveCustomView: (name: string) => SavedInboxView | null;
  deleteCustomView: (viewId: string) => void;
  applySavedView: (view: SavedInboxView) => void;
  pushToast: (input: PushToastInput) => string;
  notifyInfo: (message: string, title?: string) => string;
  notifySuccess: (message: string, title?: string) => string;
  notifyWarning: (message: string, title?: string) => string;
  notifyError: (message: string, title?: string) => string;
  dismissToast: (id: string) => void;
  clearToasts: () => void;
  setWsConnected: (connected: boolean) => void;
  setAuthenticated: (authenticated: boolean) => void;
  setAuthPromptOpen: (open: boolean) => void;
  setAgentLiveProgress: (
    itemId: string,
    progress: {
      runId: string;
      revision: string;
      stage: string;
      message: string;
    } | null,
  ) => void;
  clearAgentLiveProgress: (itemId: string, runId?: string) => void;
  registerVisibleAgent: (itemId: string) => void;
  unregisterVisibleAgent: (itemId: string) => void;
  closeAllOverlays: () => void;
}

const discussionPrefix = "coranto.discussion.v1:";
export function loadDiscussionDrafts(): Record<string,string> {
  const drafts: Record<string,string> = {};
  try {
    for (let i=0;i<window.localStorage.length;i++) {
      const key = window.localStorage.key(i);
      if (!key?.startsWith(discussionPrefix)) continue;
      const body = window.localStorage.getItem(key);
      if (body) drafts[key.slice(discussionPrefix.length)] = body;
    }
  } catch { /* Storage can be disabled in private windows. */ }
  return drafts;
}

export const useUiStore = create<UiState>((set, get) => ({
  selectedView: "involved",
  triageFilter: "active",
  showArchived: false,
  selectedRepoId: null,
  selectedItemId: null,
  activePatchIndex: 0,
  pendingExplicitNav: null,
  activeTab: "thread",
  discussionViewMode: "tree",
  diffViewMode: "unified",
  lastCodeViewMode: "unified",
  fileTreeCollapsed: false,
  pendingCodeJump: null,
  codeJumpNotice: null,
  pendingBuildStepJump: null,
  authorIterationsByItem: {},
  threadReplies: loadDiscussionDrafts(),
  threadToFocus: null,
  setThreadReply: (id, body) => set((state) => {
    try {
      if (body) window.localStorage.setItem(discussionPrefix+id,body);
      else window.localStorage.removeItem(discussionPrefix+id);
    } catch { /* Preserve the in-memory draft even if storage is full. */ }
    const threadReplies = { ...state.threadReplies };
    if (body) threadReplies[id] = body;
    else delete threadReplies[id];
    return { threadReplies };
  }),
  authorChangelogsByItem: {},
  replyTarget: null,
  drawerCollapsed: false,
  commandPaletteOpen: false,
  shortcutsOpen: false,
  workbenchOpen: false, settingsOpen: false,
  settingsSection: "general",
  preferences: loadUserPreferences(),
  publishPlaceholderOpen: false,
  searchQuery: "",
  queueSort: "updated",
  queueFilters: { ...DEFAULT_QUEUE_FILTERS },
  savedViews: loadCustomSavedViews(),
  activeSavedViewId: "builtin-all-active",
  toasts: [],
  wsConnected: false,
  authenticated: false,
  authPromptOpen: false,
  agentSelections: {},
  agentLiveProgress: {},
  visibleAgentItemCounts: {},

  setSelectedView: (view) =>
    set({
      selectedView: view,
      triageFilter: "active",
      showArchived: false,
      workbenchOpen: false, settingsOpen: false,
    }),
  setTriageFilter: (filter) =>
    set({
      triageFilter: filter,
      showArchived: filter === "archived",
      workbenchOpen: false, settingsOpen: false,
    }),
  setShowArchived: (show) =>
    set({
      showArchived: show,
      triageFilter: show ? "archived" : "active",
      workbenchOpen: false, settingsOpen: false,
    }),
  toggleShowArchived: () =>
    set((state) => {
      const next = !state.showArchived;
      return {
        showArchived: next,
        triageFilter: next ? "archived" : "active",
        workbenchOpen: false, settingsOpen: false,
      };
    }),
  toggleRepoFilter: (repoId) =>
    set((state) => ({
      selectedRepoId: state.selectedRepoId === repoId ? null : repoId,
      activeSavedViewId: null,
    })),
  setSelectedRepoId: (repoId) =>
    set({ selectedRepoId: repoId, activeSavedViewId: null }),
  clearRepoFilter: () =>
    set({ selectedRepoId: null, activeSavedViewId: null }),
  setSelectedItemId: (itemId) =>
    set((state) =>
      state.selectedItemId === itemId
        ? state
        : {
            selectedItemId: itemId,
            activeTab: itemId === null ? state.activeTab : "thread",
            activePatchIndex: 0,
            pendingExplicitNav: null,
            pendingCodeJump: null,
            codeJumpNotice: null,
            toasts: removeToastByDedupeKey(state.toasts, CODE_JUMP_TOAST_KEY),
            pendingBuildStepJump: null,
            replyTarget: null,
          },
    ),
  setActivePatchIndex: (index) =>
    set({
      activePatchIndex: Math.max(0, index),
    }),
  requestExplicitPatchNav: (index) => {
    const nonce = nextNavNonce++;
    const targetIndex = Math.max(0, index);
    set((state) => ({
      activePatchIndex: targetIndex,
      pendingExplicitNav: {
        itemId: state.selectedItemId,
        patchIndex: targetIndex,
        nonce,
      },
      pendingCodeJump: null,
      codeJumpNotice: null,
      toasts: removeToastByDedupeKey(state.toasts, CODE_JUMP_TOAST_KEY),
      activeTab: "diff",
      diffViewMode:
        state.diffViewMode === "range-diff"
          ? state.lastCodeViewMode
          : state.diffViewMode,
    }));
  },
  clearPendingExplicitNav: () => set({ pendingExplicitNav: null }),
  syncActivePatchIndex: (index) =>
    set({
      activePatchIndex: Math.max(0, index),
    }),
  clearStaleItemState: () =>
    set((state) => ({
      pendingExplicitNav: null,
      pendingCodeJump: null,
      codeJumpNotice: null,
      toasts: removeToastByDedupeKey(state.toasts, CODE_JUMP_TOAST_KEY),
      pendingBuildStepJump: null,
      replyTarget: null,
    })),
  setActiveTab: (tab) => set({ activeTab: tab }),
  setDiscussionViewMode: (mode) => set({ discussionViewMode: mode }),
  setDiffViewMode: (mode) =>
    set((state) => ({
      diffViewMode: mode,
      lastCodeViewMode:
        mode === "unified" || mode === "split" ? mode : state.lastCodeViewMode,
    })),
  toggleFileTree: () =>
    set((state) => ({ fileTreeCollapsed: !state.fileTreeCollapsed })),
  jumpToCodeAnchor: (anchor) => {
    const nonce = nextJumpNonce++;
    set((state) => ({
      pendingExplicitNav: null,
      pendingCodeJump: { anchor, nonce },
      codeJumpNotice: null,
      toasts: removeToastByDedupeKey(state.toasts, CODE_JUMP_TOAST_KEY),
      activeTab: "diff",
      diffViewMode:
        state.diffViewMode === "range-diff"
          ? state.lastCodeViewMode
          : state.diffViewMode,
    }));
  },
  clearPendingCodeJump: () => set({ pendingCodeJump: null }),
  setCodeJumpNotice: (notice) =>
    set((state) => {
      if (!notice) {
        return {
          codeJumpNotice: null,
          toasts: removeToastByDedupeKey(state.toasts, CODE_JUMP_TOAST_KEY),
        };
      }
      const item = createToastItem({
        severity: "warning",
        message: notice,
        dedupeKey: CODE_JUMP_TOAST_KEY,
      });
      return {
        codeJumpNotice: notice,
        toasts: enqueueToast(state.toasts, item),
      };
    }),
  jumpToBuildStep: (runId, stepIndex) => {
    const nonce = nextJumpNonce++;
    set({
      pendingBuildStepJump: { runId, stepIndex, nonce },
      activeTab: "build",
    });
  },
  clearPendingBuildStepJump: () => set({ pendingBuildStepJump: null }),
  setAuthorIterationResult: (itemId, result) =>
    set((state) => ({
      authorIterationsByItem: {
        ...state.authorIterationsByItem,
        [itemId]: result,
      },
      authorChangelogsByItem: {
        ...state.authorChangelogsByItem,
        [itemId]: result.changelog_text,
      },
    })),
  setAuthorChangelogDraft: (itemId, changelog) =>
    set((state) => ({
      authorChangelogsByItem: {
        ...state.authorChangelogsByItem,
        [itemId]: changelog,
      },
    })),
  setReplyTarget: (target) =>
    set({
      replyTarget: target
        ? { ...target, nonce: nextReplyTargetNonce++ }
        : null,
    }),
  clearReplyTarget: () => set({ replyTarget: null }),
  setDrawerCollapsed: (collapsed) => set({ drawerCollapsed: collapsed }),
  toggleDrawer: () =>
    set((state) => ({ drawerCollapsed: !state.drawerCollapsed })),
  setCommandPaletteOpen: (open) => set({ commandPaletteOpen: open }),
  setShortcutsOpen: (open) => set({ shortcutsOpen: open }),
  setSettingsOpen: (open) => open ? get().openSettings() : set({ settingsOpen: false }),
  setSettingsSection: (section) => set({ settingsSection: section }),
  openSettings: (section = "general") =>
    set({ settingsOpen: true, settingsSection: section }),
  updatePreferences: (patch) =>
    set((state) => {
      const next: UserPreferences = { ...state.preferences, ...patch };
      persistUserPreferences(next);
      return {
        preferences: next,
        ...(patch.defaultDiffView ? { diffViewMode: patch.defaultDiffView } : {}),
      };
    }),
  resetPreferences: () =>
    set(() => {
      const next = { ...DEFAULT_USER_PREFERENCES };
      persistUserPreferences(next);
      return {
        preferences: next,
        diffViewMode: next.defaultDiffView,
      };
    }),
  setPublishPlaceholderOpen: (open) => set({ publishPlaceholderOpen: open }),
  setSearchQuery: (query) =>
    set({ searchQuery: query, activeSavedViewId: null }),
  setQueueSort: (queueSort) =>
    set({ queueSort, activeSavedViewId: null }),
  setQueueFilters: (patch) =>
    set((state) => ({
      queueFilters: { ...state.queueFilters, ...patch },
      activeSavedViewId: null,
    })),
  clearQueueFilters: () =>
    set({
      queueFilters: { ...DEFAULT_QUEUE_FILTERS },
      activeSavedViewId: null,
    }),
  saveCustomView: (rawName) => {
    const name = rawName.trim();
    if (!name) {
      return null;
    }
    let created: SavedInboxView | null = null;
    set((state) => {
      const nextView: SavedInboxView = {
        id: `custom-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
        name,
        builtIn: false,
        searchQuery: state.searchQuery,
        sortField: state.queueSort,
        filters: { ...state.queueFilters },
        view: state.selectedView,
        triage: state.triageFilter,
        repoId: state.selectedRepoId,
      };
      created = nextView;
      const savedViews = [...state.savedViews, nextView];
      persistCustomSavedViews(savedViews);
      return { savedViews, activeSavedViewId: nextView.id };
    });
    return created;
  },
  deleteCustomView: (viewId) =>
    set((state) => {
      const savedViews = state.savedViews.filter((v) => v.id !== viewId);
      persistCustomSavedViews(savedViews);
      return {
        savedViews,
        activeSavedViewId:
          state.activeSavedViewId === viewId ? null : state.activeSavedViewId,
      };
    }),
  applySavedView: (view) =>
    set({
      selectedView: view.view,
      triageFilter: view.triage,
      showArchived: view.triage === "archived",
      selectedRepoId: view.repoId,
      searchQuery: view.searchQuery,
      queueSort: view.sortField,
      queueFilters: { ...view.filters },
      activeSavedViewId: view.id,
      workbenchOpen: false, settingsOpen: false,
    }),
  pushToast: (input) => {
    const item = createToastItem(input);
    set((state) => ({ toasts: enqueueToast(state.toasts, item) }));
    return item.id;
  },
  notifyInfo: (message, title) => {
    const item = createToastItem({ severity: "info", message, title });
    set((state) => ({ toasts: enqueueToast(state.toasts, item) }));
    return item.id;
  },
  notifySuccess: (message, title) => {
    const item = createToastItem({ severity: "success", message, title });
    set((state) => ({ toasts: enqueueToast(state.toasts, item) }));
    return item.id;
  },
  notifyWarning: (message, title) => {
    const item = createToastItem({ severity: "warning", message, title });
    set((state) => ({ toasts: enqueueToast(state.toasts, item) }));
    return item.id;
  },
  notifyError: (message, title) => {
    const item = createToastItem({ severity: "error", message, title });
    set((state) => ({ toasts: enqueueToast(state.toasts, item) }));
    return item.id;
  },
  dismissToast: (id) =>
    set((state) => {
      const removed = state.toasts.find((item) => item.id === id);
      if (!removed) {
        return state;
      }
      return {
        toasts: state.toasts.filter((item) => item.id !== id),
        codeJumpNotice:
          removed.dedupeKey === CODE_JUMP_TOAST_KEY ? null : state.codeJumpNotice,
      };
    }),
  clearToasts: () => set({ toasts: [], codeJumpNotice: null }),
  setWsConnected: (connected) => set({ wsConnected: connected }),
  setAuthenticated: (authenticated) =>
    set({ authenticated, authPromptOpen: !authenticated }),
  setAuthPromptOpen: (open) => set({ authPromptOpen: open }),
  setAgentLiveProgress: (itemId, progress) =>
    set((state) => {
      if (progress === null) {
        if (!(itemId in state.agentLiveProgress)) {
          return state;
        }
        const next = { ...state.agentLiveProgress };
        delete next[itemId];
        return { agentLiveProgress: next };
      }
      return {
        agentLiveProgress: {
          ...state.agentLiveProgress,
          [itemId]: progress,
        },
      };
    }),
  clearAgentLiveProgress: (itemId, runId) =>
    set((state) => {
      const existing = state.agentLiveProgress[itemId];
      if (!existing) {
        return state;
      }
      if (runId !== undefined && existing.runId !== runId) {
        return state;
      }
      const next = { ...state.agentLiveProgress };
      delete next[itemId];
      return { agentLiveProgress: next };
    }),
  registerVisibleAgent: (itemId) =>
    set((state) => ({
      visibleAgentItemCounts: {
        ...state.visibleAgentItemCounts,
        [itemId]: (state.visibleAgentItemCounts[itemId] ?? 0) + 1,
      },
    })),
  unregisterVisibleAgent: (itemId) =>
    set((state) => {
      const current = state.visibleAgentItemCounts[itemId] ?? 0;
      if (current <= 0) return state;
      const next = { ...state.visibleAgentItemCounts };
      if (current <= 1) delete next[itemId];
      else next[itemId] = current - 1;
      return { visibleAgentItemCounts: next };
    }),
  closeAllOverlays: () =>
    set({
      commandPaletteOpen: false,
      shortcutsOpen: false,
      workbenchOpen: false, settingsOpen: false,
      publishPlaceholderOpen: false,
    }),
}));

// A desktop WebView uses a new loopback origin on each launch. Keep the
// selected families and sizes across ports without sending them to the daemon.
export async function restoreDesktopFonts() {
  if (!isTauri()) return;
  const choices = await invoke<{
    ui: string;
    code: string;
    uiSize?: number;
    codeSize?: number;
  } | null>("font_preferences", { choices: null }).catch(() => null);
  if (choices) {
    useUiStore.setState(({ preferences }) => ({
      preferences: {
        ...preferences,
        uiFontFamily: readFamily(choices.ui, uiFontMap, "inter"),
        uiFontSize: validFontSize("ui", choices.uiSize) ? choices.uiSize : preferences.uiFontSize,
        codeFontSize: validFontSize("code", choices.codeSize) ? choices.codeSize : preferences.codeFontSize,
        codeFontFamily: readFamily(choices.code, codeFontMap, "jetbrains-mono"),
      },
    }));
  }
  return useUiStore.subscribe(({ preferences: next }, { preferences: prev }) => {
    if (next.uiFontFamily === prev.uiFontFamily && next.codeFontFamily === prev.codeFontFamily &&
        next.uiFontSize === prev.uiFontSize && next.codeFontSize === prev.codeFontSize) return;
    const choices = {
      ui: next.uiFontFamily, code: next.codeFontFamily,
      uiSize: next.uiFontSize, codeSize: next.codeFontSize,
    };
    void invoke("font_preferences", { choices }).catch(() => {
      // Browser storage remains available if the desktop config directory is read-only.
    });
  });
}
