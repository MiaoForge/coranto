import { create } from "zustand";
import type { InboxItemSummaryDto, InboxView, ProtocolKind } from "../generated";

export type WorkspaceTab = "thread" | "diff" | "reply" | "build";
export type QueueTriageFilter = "active" | "snoozed" | "muted" | "archived";
export type DiscussionViewMode = "tree" | "chronological";
export type DiffViewMode = "unified" | "split" | "range-diff";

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
  replyDraftAttachments: Record<string, string[]>;
  replyTarget: ReplyTarget | null;
  drawerCollapsed: boolean;
  commandPaletteOpen: boolean;
  shortcutsOpen: boolean;
  settingsOpen: boolean;
  publishPlaceholderOpen: boolean;
  searchQuery: string;
  toastMessage: string | null;
  syncMessage: string | null;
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
  appendReplyDraftAttachment: (itemId: string, text: string) => void;
  clearReplyDraftAttachments: (itemId: string) => void;
  setReplyTarget: (target: ReplyTarget | null) => void;
  clearReplyTarget: () => void;
  setDrawerCollapsed: (collapsed: boolean) => void;
  toggleDrawer: () => void;
  setCommandPaletteOpen: (open: boolean) => void;
  setShortcutsOpen: (open: boolean) => void;
  setSettingsOpen: (open: boolean) => void;
  setPublishPlaceholderOpen: (open: boolean) => void;
  setSearchQuery: (query: string) => void;
  setToastMessage: (message: string | null) => void;
  setSyncMessage: (message: string | null) => void;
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
  replyDraftAttachments: {},
  replyTarget: null,
  drawerCollapsed: false,
  commandPaletteOpen: false,
  shortcutsOpen: false,
  settingsOpen: false,
  publishPlaceholderOpen: false,
  searchQuery: "",
  toastMessage: null,
  syncMessage: null,
  wsConnected: false,
  authenticated: false,
  authPromptOpen: false,
  agentLiveProgress: {},

  setSelectedView: (view) =>
    set({ selectedView: view, triageFilter: "active", showArchived: false }),
  setTriageFilter: (filter) =>
    set({ triageFilter: filter, showArchived: filter === "archived" }),
  setShowArchived: (show) =>
    set({ showArchived: show, triageFilter: show ? "archived" : "active" }),
  toggleShowArchived: () =>
    set((state) => {
      const next = !state.showArchived;
      return { showArchived: next, triageFilter: next ? "archived" : "active" };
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
    set({
      pendingExplicitNav: null,
      pendingCodeJump: null,
      codeJumpNotice: null,
      pendingBuildStepJump: null,
      replyTarget: null,
    }),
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
      activeTab: "diff",
      diffViewMode:
        state.diffViewMode === "range-diff"
          ? state.lastCodeViewMode
          : state.diffViewMode,
    }));
  },
  clearPendingCodeJump: () => set({ pendingCodeJump: null }),
  setCodeJumpNotice: (notice) => set({ codeJumpNotice: notice }),
  jumpToBuildStep: (runId, stepIndex) => {
    const nonce = nextJumpNonce++;
    set({
      pendingBuildStepJump: { runId, stepIndex, nonce },
      activeTab: "build",
    });
  },
  clearPendingBuildStepJump: () => set({ pendingBuildStepJump: null }),
  appendReplyDraftAttachment: (itemId, text) =>
    set((state) => {
      const existing = state.replyDraftAttachments[itemId] ?? [];
      if (existing.includes(text)) {
        return state;
      }
      return {
        replyDraftAttachments: {
          ...state.replyDraftAttachments,
          [itemId]: [...existing, text],
        },
      };
    }),
  clearReplyDraftAttachments: (itemId) =>
    set((state) => {
      const next = { ...state.replyDraftAttachments };
      delete next[itemId];
      return { replyDraftAttachments: next };
    }),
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
  setPublishPlaceholderOpen: (open) => set({ publishPlaceholderOpen: open }),
  setSearchQuery: (query) => set({ searchQuery: query }),
  setToastMessage: (message) => set({ toastMessage: message }),
  setSyncMessage: (message) => set({ syncMessage: message }),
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
