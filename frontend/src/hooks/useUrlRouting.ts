import { useEffect, useLayoutEffect, useRef } from "react";
import { useLocale } from "../i18n";
import { useUiStore } from "../store/uiStore";
import {
  buildDocumentTitle,
  buildRouteUrl,
  isNonDefaultLocation,
  parseRoute,
  type RouteState,
} from "../utils/router";

/**
 * Signals that the next route state change (such as automatic queue item
 * selection or fallback when a deep-linked item is no longer present) should
 * use `history.replaceState` instead of pushing a new browser history entry.
 */
let nextRouteShouldReplace = false;

export function markNextRouteReplace(): void {
  nextRouteShouldReplace = true;
}

function currentRouteState(): RouteState {
  const s = useUiStore.getState();
  return {
    settingsOpen: s.settingsOpen,
    settingsSection: s.settingsSection,
    workbenchOpen: s.workbenchOpen,
    selectedView: s.selectedView,
    triageFilter: s.triageFilter,
    selectedRepoId: s.selectedRepoId,
    selectedItemId: s.selectedItemId,
    activeTab: s.activeTab,
    searchQuery: s.searchQuery,
  };
}

function currentBrowserUrl(): string {
  if (typeof window === "undefined") {
    return "/";
  }
  return `${window.location.pathname}${window.location.search}`;
}

function applyParsedRoute(parsed: RouteState): void {
  useUiStore.setState({
    settingsOpen: parsed.settingsOpen,
    settingsSection: parsed.settingsSection,
    workbenchOpen: parsed.workbenchOpen,
    selectedView: parsed.selectedView,
    triageFilter: parsed.triageFilter,
    showArchived: parsed.triageFilter === "archived",
    selectedRepoId: parsed.selectedRepoId,
    selectedItemId: parsed.selectedItemId,
    activeTab: parsed.activeTab,
    searchQuery: parsed.searchQuery,
  });
}

/**
 * Synchronizes Coranto's Zustand navigation state with the browser URL via
 * the HTML5 History API (`pushState` / `replaceState` / `popstate`) and keeps
 * `document.title` aligned with the active view.
 */
export function useUrlRouting(selectedItemTitle: string | null): void {
  const locale = useLocale();
  const settingsOpen = useUiStore((s) => s.settingsOpen);
  const settingsSection = useUiStore((s) => s.settingsSection);
  const workbenchOpen = useUiStore((s) => s.workbenchOpen);
  const selectedView = useUiStore((s) => s.selectedView);
  const triageFilter = useUiStore((s) => s.triageFilter);
  const selectedRepoId = useUiStore((s) => s.selectedRepoId);
  const selectedItemId = useUiStore((s) => s.selectedItemId);
  const activeTab = useUiStore((s) => s.activeTab);
  const searchQuery = useUiStore((s) => s.searchQuery);

  const initializedRef = useRef(false);
  const prevStateRef = useRef<RouteState | null>(null);

  // Hydrate store from a non-default URL on initial mount (deep link / page reload).
  // When the browser starts at bare `/`, preserve any pre-seeded store state and
  // canonicalize the URL in place via `replaceState`.
  useLayoutEffect(() => {
    if (typeof window === "undefined" || initializedRef.current) {
      return;
    }
    initializedRef.current = true;
    const { pathname, search } = window.location;
    if (isNonDefaultLocation(pathname, search)) {
      const parsed = parseRoute(pathname, search);
      const canonical = buildRouteUrl(parsed);
      if (canonical !== currentBrowserUrl()) {
        window.history.replaceState(null, "", canonical);
      }
      prevStateRef.current = parsed;
      applyParsedRoute(parsed);
    } else {
      const state = currentRouteState();
      const canonical = buildRouteUrl(state);
      if (canonical !== currentBrowserUrl()) {
        window.history.replaceState(null, "", canonical);
      }
      prevStateRef.current = state;
    }
  }, []);

  // Listen for browser Back / Forward navigation.
  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const handlePopState = () => {
      const parsed = parseRoute(window.location.pathname, window.location.search);
      const canonical = buildRouteUrl(parsed);
      if (canonical !== currentBrowserUrl()) {
        window.history.replaceState(null, "", canonical);
      }
      prevStateRef.current = parsed;
      applyParsedRoute(parsed);
    };

    window.addEventListener("popstate", handlePopState);
    return () => {
      window.removeEventListener("popstate", handlePopState);
    };
  }, []);

  // Push or replace URL whenever navigation state changes.
  useEffect(() => {
    if (typeof window === "undefined" || !initializedRef.current) {
      return;
    }
    const nextState: RouteState = {
      settingsOpen,
      settingsSection,
      workbenchOpen,
      selectedView,
      triageFilter,
      selectedRepoId,
      selectedItemId,
      activeTab,
      searchQuery,
    };

    const nextUrl = buildRouteUrl(nextState);
    const prevState = prevStateRef.current;
    prevStateRef.current = nextState;

    const shouldReplace =
      nextRouteShouldReplace ||
      (prevState !== null &&
        prevState.settingsOpen === nextState.settingsOpen &&
        prevState.settingsSection === nextState.settingsSection &&
        prevState.workbenchOpen === nextState.workbenchOpen &&
        prevState.selectedView === nextState.selectedView &&
        prevState.triageFilter === nextState.triageFilter &&
        prevState.selectedRepoId === nextState.selectedRepoId &&
        prevState.selectedItemId === nextState.selectedItemId &&
        prevState.activeTab === nextState.activeTab &&
        prevState.searchQuery !== nextState.searchQuery);
    nextRouteShouldReplace = false;

    if (nextUrl === currentBrowserUrl()) {
      return;
    }

    if (shouldReplace) {
      window.history.replaceState(null, "", nextUrl);
    } else {
      window.history.pushState(null, "", nextUrl);
    }
  }, [
    settingsOpen,
    settingsSection,
    workbenchOpen,
    selectedView,
    triageFilter,
    selectedRepoId,
    selectedItemId,
    activeTab,
    searchQuery,
  ]);

  // Keep document.title synchronized with the active route and locale.
  useEffect(() => {
    if (typeof document === "undefined") {
      return;
    }
    document.title = buildDocumentTitle(
      {
        settingsOpen,
        settingsSection,
        workbenchOpen,
        selectedView,
        triageFilter,
        selectedRepoId,
        selectedItemId,
        activeTab,
        searchQuery,
      },
      selectedItemTitle,
    );
  }, [
    locale,
    settingsOpen,
    settingsSection,
    workbenchOpen,
    selectedView,
    triageFilter,
    selectedRepoId,
    selectedItemId,
    activeTab,
    searchQuery,
    selectedItemTitle,
  ]);
}
