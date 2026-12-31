import { useEffect } from "react";
import { useUiStore, type WorkspaceTab } from "../store/uiStore";

const TAB_BY_KEY: Readonly<Record<string, WorkspaceTab>> = {
  "1": "thread",
  "2": "diff",
  "3": "reply",
  "4": "build",
};

/**
 * Returns `true` when the event target is an editable form control or
 * `contentEditable` element so single-key shortcuts never hijack typing.
 */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  const tagName = target.tagName;
  if (tagName === "INPUT" || tagName === "TEXTAREA" || tagName === "SELECT") {
    return true;
  }
  if (target.isContentEditable) {
    return true;
  }
  return target.closest("[contenteditable='true']") !== null;
}

export interface KeyboardShortcutHandlers {
  itemIds: ReadonlyArray<string>;
  patchCount: number;
}

export function useKeyboardShortcuts({
  itemIds,
  patchCount,
}: KeyboardShortcutHandlers): void {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const store = useUiStore.getState();
      const blockingModalOpen =
        store.authPromptOpen ||
        store.shortcutsOpen ||
        store.publishPlaceholderOpen;
      const nonCmdOverlayOpen = blockingModalOpen || store.settingsOpen || store.workbenchOpen;

      if (event.key === "Escape") {
        if (store.commandPaletteOpen) {
          event.preventDefault();
          store.setCommandPaletteOpen(false);
        } else if (store.shortcutsOpen) {
          event.preventDefault();
          store.setShortcutsOpen(false);
        } else if (store.publishPlaceholderOpen) {
          event.preventDefault();
          store.setPublishPlaceholderOpen(false);
        } else if (store.settingsOpen) {
          event.preventDefault();
          store.setSettingsOpen(false);
        }
        return;
      }

      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        if (blockingModalOpen || !store.authenticated) {
          return;
        }
        event.preventDefault();
        store.setCommandPaletteOpen(!store.commandPaletteOpen);
        return;
      }

      if (isEditableTarget(event.target)) {
        return;
      }

      if ((event.metaKey || event.ctrlKey) && event.key === ",") {
        if (blockingModalOpen || !store.authenticated) {
          return;
        }
        event.preventDefault();
        store.setCommandPaletteOpen(false);
        store.setSettingsOpen(!store.settingsOpen);
        return;
      }

      if (event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }

      if (nonCmdOverlayOpen || store.commandPaletteOpen || !store.authenticated) {
        return;
      }

      if (event.key === "/") {
        event.preventDefault();
        store.setCommandPaletteOpen(true);
        return;
      }

      if (event.key === "j" || event.key === "k") {
        if (itemIds.length === 0) {
          return;
        }
        event.preventDefault();
        const currentIndex = store.selectedItemId
          ? itemIds.indexOf(store.selectedItemId)
          : -1;
        let nextIndex: number;
        if (currentIndex === -1) {
          nextIndex = event.key === "j" ? 0 : itemIds.length - 1;
        } else if (event.key === "j") {
          nextIndex = (currentIndex + 1) % itemIds.length;
        } else {
          nextIndex = (currentIndex - 1 + itemIds.length) % itemIds.length;
        }
        const nextId = itemIds[nextIndex];
        if (nextId !== undefined) {
          store.setSelectedItemId(nextId);
        }
        return;
      }

      if (event.key === "[" || event.key === "]") {
        if (patchCount <= 1) {
          return;
        }
        event.preventDefault();
        const nextPatch =
          event.key === "]"
            ? (store.activePatchIndex + 1) % patchCount
            : (store.activePatchIndex - 1 + patchCount) % patchCount;
        store.requestExplicitPatchNav(nextPatch);
        return;
      }

      if (event.key === "b") {
        event.preventDefault();
        store.toggleDrawer();
        return;
      }

      const tab = TAB_BY_KEY[event.key];
      if (tab !== undefined) {
        event.preventDefault();
        store.setActiveTab(tab);
        return;
      }

      if (event.key === "r") {
        event.preventDefault();
        store.setActiveTab("reply");
        return;
      }

      if (event.key === "?") {
        event.preventDefault();
        store.setShortcutsOpen(true);
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [itemIds, patchCount]);
}
