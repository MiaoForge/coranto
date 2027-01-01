import { act, render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { markNextRouteReplace, useUrlRouting } from "../hooks/useUrlRouting";
import { useUiStore } from "../store/uiStore";
import {
  buildDocumentTitle,
  buildRouteUrl,
  parseRoute,
  type RouteState,
} from "../utils/router";

function RoutingHarness({ title = null }: { title?: string | null }) {
  useUrlRouting(title);
  return null;
}

function resetStore() {
  useUiStore.setState({
    settingsOpen: false,
    settingsSection: "general",
    workbenchOpen: false,
    selectedView: "all",
    triageFilter: "active",
    showArchived: false,
    selectedRepoId: null,
    selectedItemId: null,
    activeTab: "thread",
    searchQuery: "",
  });
}

describe("URL routing utilities", () => {
  it("parses and builds canonical URLs for settings, workbench, items, and filters", () => {
    expect(buildRouteUrl(parseRoute("/settings", ""))).toBe("/settings/general");
    expect(buildRouteUrl(parseRoute("/settings/translation", ""))).toBe(
      "/settings/translation",
    );
    expect(buildRouteUrl(parseRoute("/settings/not-a-section", ""))).toBe(
      "/settings/general",
    );
    expect(buildRouteUrl(parseRoute("/workbench", ""))).toBe("/workbench");

    const itemRoute = parseRoute(
      "/items/gh%3Aowner%2Frepo.rs%2342/diff",
      "?view=to_review&repo=repo-llvm&triage=snoozed&q=mutex",
    );
    expect(itemRoute.selectedItemId).toBe("gh:owner/repo.rs#42");
    expect(itemRoute.activeTab).toBe("diff");
    expect(itemRoute.selectedView).toBe("to_review");
    expect(itemRoute.selectedRepoId).toBe("repo-llvm");
    expect(itemRoute.triageFilter).toBe("snoozed");
    expect(itemRoute.searchQuery).toBe("mutex");
    expect(buildRouteUrl(itemRoute)).toBe(
      "/items/gh%3Aowner%2Frepo.rs%2342/diff?view=to_review&triage=snoozed&repo=repo-llvm&q=mutex",
    );

    // Default tab `thread` is omitted in canonical URLs.
    expect(buildRouteUrl(parseRoute("/items/item-1/thread", ""))).toBe(
      "/items/item-1",
    );
  });

  it("formats document titles for active views", () => {
    const base: RouteState = {
      settingsOpen: false,
      settingsSection: "general",
      workbenchOpen: false,
      selectedView: "all",
      triageFilter: "active",
      selectedRepoId: null,
      selectedItemId: null,
      activeTab: "thread",
      searchQuery: "",
    };
    expect(buildDocumentTitle(base)).toBe("Coranto");
    expect(
      buildDocumentTitle({ ...base, settingsOpen: true, settingsSection: "translation" }),
    ).toContain("Coranto");
    expect(
      buildDocumentTitle({ ...base, selectedItemId: "item-1", activeTab: "diff" }, "Fix race"),
    ).toContain("Fix race");
  });
});

describe("useUrlRouting hook", () => {
  beforeEach(() => {
    resetStore();
    window.history.replaceState(null, "", "/");
  });

  it("hydrates Zustand state from deep-link URLs on mount and normalizes canonical paths", () => {
    window.history.replaceState(null, "", "/settings");
    render(<RoutingHarness />);

    expect(useUiStore.getState().settingsOpen).toBe(true);
    expect(useUiStore.getState().settingsSection).toBe("general");
    expect(window.location.pathname).toBe("/settings/general");
  });

  it("hydrates item, tab, and queue query parameters on mount", () => {
    window.history.replaceState(
      null,
      "",
      "/items/item-42/reply?view=involved&repo=repo-linux",
    );
    render(<RoutingHarness title="Fix panic" />);

    const state = useUiStore.getState();
    expect(state.selectedItemId).toBe("item-42");
    expect(state.activeTab).toBe("reply");
    expect(state.selectedView).toBe("involved");
    expect(state.selectedRepoId).toBe("repo-linux");
    expect(document.title).toContain("Fix panic");
  });

  it("pushes history entries on explicit navigation and replaces on search typing or markNextRouteReplace", () => {
    const pushSpy = vi.spyOn(window.history, "pushState");
    const replaceSpy = vi.spyOn(window.history, "replaceState");

    render(<RoutingHarness />);
    pushSpy.mockClear();
    replaceSpy.mockClear();

    act(() => {
      useUiStore.getState().setSelectedItemId("item-1");
    });
    expect(window.location.pathname).toBe("/items/item-1");
    expect(pushSpy).toHaveBeenCalledTimes(1);

    act(() => {
      useUiStore.getState().setActiveTab("diff");
    });
    expect(window.location.pathname).toBe("/items/item-1/diff");
    expect(pushSpy).toHaveBeenCalledTimes(2);

    act(() => {
      useUiStore.getState().setSearchQuery("tlb");
    });
    expect(window.location.search).toBe("?q=tlb");
    expect(pushSpy).toHaveBeenCalledTimes(2);
    expect(replaceSpy).toHaveBeenCalledTimes(1);

    act(() => {
      markNextRouteReplace();
      useUiStore.getState().setSelectedItemId("item-2");
    });
    expect(window.location.pathname).toBe("/items/item-2");
    expect(pushSpy).toHaveBeenCalledTimes(2);
    expect(replaceSpy).toHaveBeenCalledTimes(2);

    pushSpy.mockRestore();
    replaceSpy.mockRestore();
  });

  it("restores store state on browser popstate without pushing duplicate entries", () => {
    render(<RoutingHarness />);

    act(() => {
      useUiStore.getState().openSettings("translation");
    });
    expect(window.location.pathname).toBe("/settings/translation");

    const pushSpy = vi.spyOn(window.history, "pushState");
    act(() => {
      window.history.replaceState(null, "", "/workbench");
      window.dispatchEvent(new PopStateEvent("popstate"));
    });

    const state = useUiStore.getState();
    expect(state.settingsOpen).toBe(false);
    expect(state.workbenchOpen).toBe(true);
    expect(pushSpy).not.toHaveBeenCalled();

    pushSpy.mockRestore();
  });
});
