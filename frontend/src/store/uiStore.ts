import { create } from "zustand";
import type {
  AuthorIterationResultDto,
  InboxItemSummaryDto,
  InboxView,
  ProtocolKind,
} from "../generated";

export type WorkspaceTab = "thread" | "diff" | "reply" | "build";
export type QueueTriageFilter = "active" | "snoozed" | "muted" | "archived";
export type DiscussionViewMode = "tree" | "chronological";
export type DiffViewMode = "unified" | "split" | "range-diff";
export type ToastSeverity = "info" | "success" | "warning" | "error";
export type SettingsSection =
  | "repositories"
  | "subscriptions"
  | "data"
  | "system"
  | "shortcuts";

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
): InboxItemSummaryDto[] {
  if (triageFilter !== "active") {
    return [...items];
  }
  const actionItems = items.filter((item) => item.role !== "watching");
  const watchingItems = items.filter((item) => item.role === "watching");
  return [...actionItems, ...watchingItems];
}

export const WORKSPACE_TABS: ReadonlyArray<{ id: WorkspaceTab; label: string; keyHint: string }> = [
  { id: "thread", label: "讨论", keyHint: "1" },
  { id: "diff", label: "改动", keyHint: "2" },
  { id: "reply", label: "回信", keyHint: "3" },
  { id: "build", label: "构建", keyHint: "4" },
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
  authorChangelogsByItem: Record<string, string>;
  replyTarget: ReplyTarget | null;
  drawerCollapsed: boolean;
  commandPaletteOpen: boolean;
  shortcutsOpen: boolean;
  settingsOpen: boolean;
  settingsSection: SettingsSection;
  publishPlaceholderOpen: boolean;
  searchQuery: string;
  toasts: ToastItem[];
  wsConnected: boolean;
  authenticated: boolean;
  authPromptOpen: boolean;
  agentLiveProgress: Record<
    string,
    { runId: string; revision: string; stage: string; message: string }
  >;

  setSelectedView: (view: InboxView) => void;
  setTriageFilter: (filter: QueueTriageFilter) => void;
  setShowArchived: (show: boolean) => void;
  toggleShowArchived: () => void;
  toggleRepoFilter: (repoId: string) => void;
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
  setPublishPlaceholderOpen: (open: boolean) => void;
  setSearchQuery: (query: string) => void;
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
  closeAllOverlays: () => void;
}

export const useUiStore = create<UiState>((set) => ({
  selectedView: "all",
  triageFilter: "active",
  showArchived: false,
  selectedRepoId: null,
  selectedItemId: null,
  activePatchIndex: 0,
  pendingExplicitNav: null,
  activeTab: "diff",
  discussionViewMode: "tree",
  diffViewMode: "unified",
  lastCodeViewMode: "unified",
  fileTreeCollapsed: false,
  pendingCodeJump: null,
  codeJumpNotice: null,
  pendingBuildStepJump: null,
  authorIterationsByItem: {},
  authorChangelogsByItem: {},
  replyTarget: null,
  drawerCollapsed: false,
  commandPaletteOpen: false,
  shortcutsOpen: false,
  settingsOpen: false,
  settingsSection: "repositories",
  publishPlaceholderOpen: false,
  searchQuery: "",
  toasts: [],
  wsConnected: false,
  authenticated: false,
  authPromptOpen: false,
  agentLiveProgress: {},

  setSelectedView: (view) =>
    set({
      selectedView: view,
      triageFilter: "active",
      showArchived: false,
      settingsOpen: false,
    }),
  setTriageFilter: (filter) =>
    set({
      triageFilter: filter,
      showArchived: filter === "archived",
      settingsOpen: false,
    }),
  setShowArchived: (show) =>
    set({
      showArchived: show,
      triageFilter: show ? "archived" : "active",
      settingsOpen: false,
    }),
  toggleShowArchived: () =>
    set((state) => {
      const next = !state.showArchived;
      return {
        showArchived: next,
        triageFilter: next ? "archived" : "active",
        settingsOpen: false,
      };
    }),
  toggleRepoFilter: (repoId) =>
    set((state) => ({
      selectedRepoId: state.selectedRepoId === repoId ? null : repoId,
    })),
  clearRepoFilter: () => set({ selectedRepoId: null }),
  setSelectedItemId: (itemId) =>
    set((state) =>
      state.selectedItemId === itemId
        ? state
        : {
            selectedItemId: itemId,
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
  setSettingsOpen: (open) => set({ settingsOpen: open }),
  setSettingsSection: (section) => set({ settingsSection: section }),
  openSettings: (section) =>
    set((state) => ({
      settingsOpen: true,
      settingsSection: section ?? state.settingsSection,
    })),
  setPublishPlaceholderOpen: (open) => set({ publishPlaceholderOpen: open }),
  setSearchQuery: (query) => set({ searchQuery: query }),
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
  closeAllOverlays: () =>
    set({
      commandPaletteOpen: false,
      shortcutsOpen: false,
      settingsOpen: false,
      publishPlaceholderOpen: false,
    }),
}));
