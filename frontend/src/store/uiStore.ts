import { create } from "zustand";
import type { InboxItemSummaryDto, InboxView } from "../generated";

export type WorkspaceTab = "thread" | "diff" | "reply" | "build";
export type QueueTriageFilter = "active" | "snoozed" | "muted" | "archived";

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

export interface UiState {
  selectedView: InboxView;
  triageFilter: QueueTriageFilter;
  showArchived: boolean;
  selectedRepoId: string | null;
  selectedItemId: string | null;
  activePatchIndex: number;
  activeTab: WorkspaceTab;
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

  setSelectedView: (view: InboxView) => void;
  setTriageFilter: (filter: QueueTriageFilter) => void;
  setShowArchived: (show: boolean) => void;
  toggleShowArchived: () => void;
  toggleRepoFilter: (repoId: string) => void;
  clearRepoFilter: () => void;
  setSelectedItemId: (itemId: string | null) => void;
  setActivePatchIndex: (index: number) => void;
  setActiveTab: (tab: WorkspaceTab) => void;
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
  closeAllOverlays: () => void;
}

export const useUiStore = create<UiState>((set) => ({
  selectedView: "all",
  triageFilter: "active",
  showArchived: false,
  selectedRepoId: null,
  selectedItemId: null,
  activePatchIndex: 0,
  activeTab: "diff",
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
        : { selectedItemId: itemId, activePatchIndex: 0 },
    ),
  setActivePatchIndex: (index) => set({ activePatchIndex: Math.max(0, index) }),
  setActiveTab: (tab) => set({ activeTab: tab }),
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
  closeAllOverlays: () =>
    set({
      commandPaletteOpen: false,
      shortcutsOpen: false,
      settingsOpen: false,
      publishPlaceholderOpen: false,
    }),
}));
