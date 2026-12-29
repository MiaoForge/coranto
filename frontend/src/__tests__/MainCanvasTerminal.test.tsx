import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { InboxItemSummaryDto, WorktreeDto } from "../generated";
import { useUiStore } from "../store/uiStore";

const capturedTerminals = vi.hoisted(() => ({
  mounts: [] as Array<{ cwd?: string }>,
  unmounts: 0,
  reset() {
    this.mounts = [];
    this.unmounts = 0;
  },
}));

vi.mock("../components/EmbeddedTerminal", async () => {
  const React = await import("react");
  return {
    EmbeddedTerminal: ({ cwd }: { cwd?: string }) => {
      React.useEffect(() => {
        capturedTerminals.mounts.push({ cwd });
        return () => {
          capturedTerminals.unmounts += 1;
        };
      }, [cwd]);
      return React.createElement(
        "div",
        { "data-testid": "mock-embedded-terminal", "data-cwd": cwd ?? "" },
        cwd ?? "no-cwd",
      );
    },
  };
});

import { MainCanvas } from "../components/MainCanvas";

const ITEM_A: InboxItemSummaryDto = {
  id: "item-a",
  repo_id: "repo-1",
  repo_slug: "torvalds/linux",
  repo_display_name: "Linux",
  protocol: "mailing_list",
  external_id: "series:a",
  role: "to_review",
  title: "Series A",
  author_name: "Ada",
  latest_revision: "v1",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 1,
  created_at: 100,
  updated_at: 200,
};

const ITEM_B: InboxItemSummaryDto = {
  ...ITEM_A,
  id: "item-b",
  external_id: "series:b",
  title: "Series B",
};

const WT_A_PREPARING: WorktreeDto = {
  id: "wt-a",
  item_id: "item-a",
  repo_id: "repo-1",
  path: "/home/dev/.coranto/wt/linux/item-a",
  base_commit: "aaa",
  applied_revision: "v1",
  status: "preparing",
  disk_bytes: 1024,
  active_leases: 0,
  last_used_at: 100,
  created_at: 100,
  updated_at: 100,
};

const WT_A_READY: WorktreeDto = {
  ...WT_A_PREPARING,
  status: "ready",
};

const WT_B_READY: WorktreeDto = {
  ...WT_A_READY,
  id: "wt-b",
  item_id: "item-b",
  path: "/home/dev/.coranto/wt/linux/item-b",
};

function renderCanvas(item: InboxItemSummaryDto, worktree: WorktreeDto | null) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return {
    qc,
    element: (
      <QueryClientProvider client={qc}>
        <MainCanvas
          selectedItem={item}
          detail={null}
          discussion={null}
          diff={null}
          navigationTargets={[]}
          recipes={[]}
          buildRuns={[]}
          worktree={worktree}
          worktreeList={null}
          availableItems={[ITEM_A, ITEM_B]}
          isDetailLoading={false}
          isDiscussionLoading={false}
          isDiffLoading={false}
          isBuildsLoading={false}
          isStartingBuild={false}
          isCancellingBuild={false}
          isPreparingWorktree={false}
          discussionError={null}
          diffError={null}
          buildError={null}
          isSyncing={false}
          onRefresh={vi.fn()}
          onJumpToCode={vi.fn()}
          onReplyToFloor={vi.fn()}
          onToggleViewed={vi.fn()}
          onPrepareWorktree={vi.fn()}
          onStartBuild={vi.fn()}
          onCancelBuild={vi.fn()}
          onCreateRecipe={vi.fn(async () => {})}
          onDeleteRecipe={vi.fn(async () => {})}
          onAttachBuildToReply={vi.fn(async () => {})}
        />
      </QueryClientProvider>
    ),
  };
}

describe("MainCanvas EmbeddedTerminal cwd wiring (#167)", () => {
  beforeEach(() => {
    capturedTerminals.reset();
    useUiStore.setState({
      activeTab: "build",
      authenticated: true,
      agentLiveProgress: {},
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("omits cwd until worktree is ready, then remounts with ready path and on item switch", () => {
    const initial = renderCanvas(ITEM_A, WT_A_PREPARING);
    const { rerender } = render(initial.element);

    expect(screen.getByTestId("mock-embedded-terminal")).toHaveAttribute(
      "data-cwd",
      "",
    );
    expect(capturedTerminals.mounts).toEqual([{ cwd: undefined }]);

    // Worktree transitions to ready -> remounts EmbeddedTerminal with ready path.
    rerender(
      <QueryClientProvider client={initial.qc}>
        <MainCanvas
          selectedItem={ITEM_A}
          detail={null}
          discussion={null}
          diff={null}
          navigationTargets={[]}
          recipes={[]}
          buildRuns={[]}
          worktree={WT_A_READY}
          worktreeList={null}
          availableItems={[ITEM_A, ITEM_B]}
          isDetailLoading={false}
          isDiscussionLoading={false}
          isDiffLoading={false}
          isBuildsLoading={false}
          isStartingBuild={false}
          isCancellingBuild={false}
          isPreparingWorktree={false}
          discussionError={null}
          diffError={null}
          buildError={null}
          isSyncing={false}
          onRefresh={vi.fn()}
          onJumpToCode={vi.fn()}
          onReplyToFloor={vi.fn()}
          onToggleViewed={vi.fn()}
          onPrepareWorktree={vi.fn()}
          onStartBuild={vi.fn()}
          onCancelBuild={vi.fn()}
          onCreateRecipe={vi.fn(async () => {})}
          onDeleteRecipe={vi.fn(async () => {})}
          onAttachBuildToReply={vi.fn(async () => {})}
        />
      </QueryClientProvider>,
    );

    expect(screen.getByTestId("mock-embedded-terminal")).toHaveAttribute(
      "data-cwd",
      WT_A_READY.path,
    );
    expect(capturedTerminals.unmounts).toBe(1);

    // Switching items tears down item-a terminal and mounts item-b terminal with its worktree path.
    rerender(
      <QueryClientProvider client={initial.qc}>
        <MainCanvas
          selectedItem={ITEM_B}
          detail={null}
          discussion={null}
          diff={null}
          navigationTargets={[]}
          recipes={[]}
          buildRuns={[]}
          worktree={WT_B_READY}
          worktreeList={null}
          availableItems={[ITEM_A, ITEM_B]}
          isDetailLoading={false}
          isDiscussionLoading={false}
          isDiffLoading={false}
          isBuildsLoading={false}
          isStartingBuild={false}
          isCancellingBuild={false}
          isPreparingWorktree={false}
          discussionError={null}
          diffError={null}
          buildError={null}
          isSyncing={false}
          onRefresh={vi.fn()}
          onJumpToCode={vi.fn()}
          onReplyToFloor={vi.fn()}
          onToggleViewed={vi.fn()}
          onPrepareWorktree={vi.fn()}
          onStartBuild={vi.fn()}
          onCancelBuild={vi.fn()}
          onCreateRecipe={vi.fn(async () => {})}
          onDeleteRecipe={vi.fn(async () => {})}
          onAttachBuildToReply={vi.fn(async () => {})}
        />
      </QueryClientProvider>,
    );

    expect(screen.getByTestId("mock-embedded-terminal")).toHaveAttribute(
      "data-cwd",
      WT_B_READY.path,
    );
    expect(capturedTerminals.unmounts).toBe(2);
    expect(capturedTerminals.mounts).toEqual([
      { cwd: undefined },
      { cwd: WT_A_READY.path },
      { cwd: WT_B_READY.path },
    ]);
  });
});
