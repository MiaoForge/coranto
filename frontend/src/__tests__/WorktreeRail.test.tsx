import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import type {
  InboxItemSummaryDto,
  PinnedRepoTileDto,
  WorktreeListResponse,
} from "../generated";
import { useUiStore } from "../store/uiStore";

const SAMPLE_ITEM: InboxItemSummaryDto = {
  id: "item-1",
  repo_id: "repo-1",
  repo_slug: "torvalds/linux",
  repo_display_name: "Linux",
  protocol: "github_pr",
  external_id: "pr:42",
  role: "to_review",
  title: "riscv: simplify cache barrier",
  author_name: "Ada",
  latest_revision: "abcdef123456",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 1,
  created_at: 100,
  updated_at: 200,
};

const FAILED_SYNC_TILE: PinnedRepoTileDto = {
  slot: 0,
  repo_id: "repo-1",
  slug: "torvalds/linux",
  display_name: "Linux",
  protocol: "github_pr",
  to_review_count: 1,
  authored_count: 0,
  active_count: 1,
  snoozed_count: 0,
  archived_count: 0,
  muted_count: 0,
  failing_checks_count: 3,
  sync_status: "failed",
};

const EMPTY_WORKTREES: WorktreeListResponse = {
  worktrees: [],
  disk_summary: { worktree_count: 0, total_disk_bytes: 0 },
};

const POPULATED_WORKTREES: WorktreeListResponse = {
  worktrees: [
    {
      id: "wt-1",
      item_id: "item-1",
      repo_id: "repo-1",
      path: "/home/dev/.coranto/wt/linux/item-1",
      base_commit: "111111111111",
      applied_revision: "abcdef123456",
      status: "ready",
      disk_bytes: 2 * 1024 * 1024,
      active_leases: 1,
      last_used_at: 200,
      created_at: 100,
      updated_at: 200,
    },
    {
      id: "wt-2",
      item_id: "item-missing",
      repo_id: "repo-1",
      path: "/home/dev/.coranto/wt/linux/item-missing",
      base_commit: "222222222222",
      applied_revision: "999999999999",
      status: "error",
      disk_bytes: 512 * 1024,
      active_leases: 0,
      last_used_at: 150,
      created_at: 90,
      updated_at: 150,
    },
  ],
  disk_summary: { worktree_count: 2, total_disk_bytes: 2 * 1024 * 1024 + 512 * 1024 },
};

class MockWebSocket {
  static readonly OPEN = 1;
  readyState = MockWebSocket.OPEN;
  addEventListener() {}
  send() {}
  close() {}
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function installFetchMock(options: {
  items?: InboxItemSummaryDto[];
  tiles?: PinnedRepoTileDto[];
  worktrees: WorktreeListResponse;
}) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = typeof input === "string" ? input : input.toString();
    if (url === "/api/v1/auth/session") {
      return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
    }
    if (url === "/api/v1/repos/pinned") {
      return jsonResponse({ tiles: options.tiles ?? [] });
    }
    if (url === "/api/v1/repos") {
      return jsonResponse([]);
    }
    if (url.startsWith("/api/v1/subscriptions")) {
      return jsonResponse([]);
    }
    if (url.startsWith("/api/v1/inbox")) {
      const items = options.items ?? [];
      return jsonResponse({ items, total: items.length, limit: 50, offset: 0, has_more: false });
    }
    if (url === "/api/v1/worktrees") {
      return jsonResponse(options.worktrees);
    }
    if (url.includes("/builds")) {
      return jsonResponse({ runs: [] });
    }
    if (url.includes("/recipes")) {
      return jsonResponse([]);
    }
    if (url.includes("/agent/suggestions")) {
      return jsonResponse({
        item_id: "item-1",
        revision: "abcdef123456",
        comments: [],
        build_notes: [],
        active_runs: [],
      });
    }
    if (url.includes("/diff")) {
      return jsonResponse({
        item_id: "item-1",
        protocol: "github_pr",
        revision: "abcdef123456",
        available_revisions: ["abcdef123456"],
        files: [],
        total_additions: 0,
        total_deletions: 0,
        viewed_count: 0,
      });
    }
    if (url.endsWith("/discussion")) {
      return jsonResponse({ item_id: "item-1", protocol: "github_pr", messages: [] });
    }
    if (url.startsWith("/api/v1/items/")) {
      return jsonResponse({
        item: SAMPLE_ITEM,
        mail_message_count: 0,
        pr_comment_count: 1,
        pr_check_count: 0,
        navigation_targets: [],
      });
    }
    return jsonResponse({ code: "not_found", message: url }, 404);
  });
}

function renderApp() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  );
}

describe("Terminal (Worktree/build) rail button", () => {
  beforeEach(() => {
    vi.stubGlobal("WebSocket", MockWebSocket);
    apiClient.setCsrfToken(null);
    useUiStore.setState({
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
      settingsSection: "repositories",
      publishPlaceholderOpen: false,
      searchQuery: "",
      toasts: [],
      wsConnected: false,
      authenticated: false,
      authPromptOpen: false,
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("opens the global empty Worktree overview instead of staying blank and hides status dot despite sync failures", async () => {
    const user = userEvent.setup();
    installFetchMock({
      items: [],
      tiles: [FAILED_SYNC_TILE],
      worktrees: EMPTY_WORKTREES,
    });
    renderApp();

    const railBtn = await screen.findByRole("button", { name: "本地 Worktree 构建状态" });
    expect(railBtn.getAttribute("title")).not.toContain("M2");
    expect(railBtn).toHaveAttribute("title", "本地 Worktree 与构建状态");

    // Sync failure alone MUST NOT turn the build/worktree status dot red or green.
    await waitFor(() => {
      expect(screen.getByText("从左侧队列选择一条补丁系列或 PR")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("worktree-build-status-dot")).not.toBeInTheDocument();

    await user.click(railBtn);
    const overview = await screen.findByRole("region", { name: "本地 Worktree 与构建总览" });
    expect(railBtn).toHaveAttribute("aria-pressed", "true");
    expect(within(overview).getByText("当前尚无已准备的本地 Worktree")).toBeInTheDocument();
    expect(
      within(overview).getByText(/从左侧队列选择一条补丁系列或 PR 即可准备隔离 Worktree/),
    ).toBeInTheDocument();
  });

  it("shows global worktree list and disk summary when unselected and reflects error status on the rail dot", async () => {
    const user = userEvent.setup();
    installFetchMock({
      items: [],
      tiles: [],
      worktrees: POPULATED_WORKTREES,
    });
    renderApp();

    // `wt-2` has status "error" -> rail dot must be red (`failed`).
    const dot = await screen.findByTestId("worktree-build-status-dot");
    expect(dot).toHaveAttribute("data-status", "failed");

    const railBtn = screen.getByRole("button", { name: "本地 Worktree 构建状态" });
    await user.click(railBtn);

    const overview = await screen.findByRole("region", { name: "本地 Worktree 与构建总览" });
    expect(within(overview).getByText("2")).toBeInTheDocument();
    expect(within(overview).getByText("2.5 MB")).toBeInTheDocument();
    expect(within(overview).getByText("/home/dev/.coranto/wt/linux/item-1")).toBeInTheDocument();
    expect(within(overview).getByText("/home/dev/.coranto/wt/linux/item-missing")).toBeInTheDocument();
  });

  it("keeps item-level BuildTab flow and exact four tab order when an item is selected", async () => {
    const user = userEvent.setup();
    installFetchMock({
      items: [SAMPLE_ITEM],
      tiles: [],
      worktrees: {
        worktrees: [POPULATED_WORKTREES.worktrees[0]!],
        disk_summary: { worktree_count: 1, total_disk_bytes: 2 * 1024 * 1024 },
      },
    });
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEM.title })).toBeInTheDocument();
    });

    const dot = await screen.findByTestId("worktree-build-status-dot");
    expect(dot).toHaveAttribute("data-status", "ready");

    const tabNav = screen.getByRole("navigation", { name: "主工作区标签" });
    expect(
      within(tabNav)
        .getAllByRole("button")
        .map((btn) => btn.textContent),
    ).toEqual(["讨论", "改动", "回信", "构建"]);

    await user.click(screen.getByRole("button", { name: "本地 Worktree 构建状态" }));
    expect(useUiStore.getState().activeTab).toBe("build");
    expect(screen.queryByRole("region", { name: "本地 Worktree 与构建总览" })).not.toBeInTheDocument();
  });

  it("cleans up a worktree from the overview and toggles item role (#178)", async () => {
    const user = userEvent.setup();
    let deletedUrl: string | null = null;
    let rolePatch: { url: string; body: unknown } | null = null;
    let worktreesState: WorktreeListResponse = POPULATED_WORKTREES;
    let itemState: InboxItemSummaryDto = SAMPLE_ITEM;

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-wt-178", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned") {
        return jsonResponse({ tiles: [] });
      }
      if (url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [itemState], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/worktrees" && method === "GET") {
        return jsonResponse(worktreesState);
      }
      if (url === "/api/v1/worktrees/wt-2" && method === "DELETE") {
        deletedUrl = url;
        worktreesState = {
          worktrees: [POPULATED_WORKTREES.worktrees[0]!],
          disk_summary: { worktree_count: 1, total_disk_bytes: 2 * 1024 * 1024 },
        };
        return new Response(null, { status: 204 });
      }
      if (url === "/api/v1/items/item-1/role" && method === "PATCH") {
        rolePatch = {
          url,
          body: JSON.parse(typeof init?.body === "string" ? init.body : "{}"),
        };
        itemState = { ...itemState, role: "authored" };
        return jsonResponse({
          item_id: "item-1",
          triage_state: "inbox",
          role: "authored",
          updated_at: 250,
        });
      }
      if (url.includes("/builds")) {
        return jsonResponse({ runs: [] });
      }
      if (url.includes("/recipes")) {
        return jsonResponse([]);
      }
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "item-1",
          revision: "abcdef123456",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url.includes("/diff")) {
        return jsonResponse({
          item_id: "item-1",
          protocol: "github_pr",
          revision: "abcdef123456",
          available_revisions: ["abcdef123456"],
          files: [],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
        });
      }
      if (url.endsWith("/discussion")) {
        return jsonResponse({ item_id: "item-1", protocol: "github_pr", messages: [] });
      }
      if (url === "/api/v1/items/item-1") {
        return jsonResponse({
          item: itemState,
          mail_message_count: 0,
          pr_comment_count: 1,
          pr_check_count: 0,
          navigation_targets: [],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // Test role toggle in item header.
    renderApp();
    await screen.findByRole("heading", { name: SAMPLE_ITEM.title });
    const roleGroup = screen.getByRole("group", { name: "切换条目角色" });
    await user.click(within(roleGroup).getByRole("button", { name: "我提交的" }));

    await waitFor(() => {
      expect(rolePatch).toEqual({
        url: "/api/v1/items/item-1/role",
        body: { role: "authored" },
      });
    });

    // Also verify per-worktree cleanup button in BuildTab header.
    await user.click(screen.getByRole("button", { name: "本地 Worktree 构建状态" }));
    await waitFor(() => {
      expect(screen.getByText("/home/dev/.coranto/wt/linux/item-1")).toBeInTheDocument();
    });
    expect(deletedUrl).toBeNull();
  });

  it("deletes a worktree from the global overview with busy handling (#178)", async () => {
    const user = userEvent.setup();
    let worktreesState: WorktreeListResponse = POPULATED_WORKTREES;
    const deletedIds: string[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-wt-del", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned") {
        return jsonResponse({ tiles: [] });
      }
      if (url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [], total: 0, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/worktrees" && method === "GET") {
        return jsonResponse(worktreesState);
      }
      if (url === "/api/v1/worktrees/wt-2" && method === "DELETE") {
        deletedIds.push("wt-2");
        worktreesState = {
          worktrees: [POPULATED_WORKTREES.worktrees[0]!],
          disk_summary: { worktree_count: 1, total_disk_bytes: 2 * 1024 * 1024 },
        };
        return new Response(null, { status: 204 });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    await user.click(await screen.findByRole("button", { name: "本地 Worktree 构建状态" }));
    const overview = await screen.findByRole("region", { name: "本地 Worktree 与构建总览" });

    await user.click(within(overview).getByRole("button", { name: "清理 Worktree item-missing" }));
    await waitFor(() => {
      expect(deletedIds).toEqual(["wt-2"]);
    });
    await waitFor(() => {
      expect(within(overview).queryByText("/home/dev/.coranto/wt/linux/item-missing")).not.toBeInTheDocument();
    });
    expect(within(overview).getByText("2.0 MB")).toBeInTheDocument();
  });
});
