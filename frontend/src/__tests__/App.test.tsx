import { useRepoSync } from "../store/repoSync";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import { invalidateQueriesForWsEvent, queryKeys } from "../api/ws";
import type {
  InboxItemSummaryDto,
  PinnedRepoTileDto,
  RepositoryDto,
} from "../generated";
import { useUiStore } from "../store/uiStore";

const SAMPLE_REPOS: RepositoryDto[] = [
  {
    id: "repo-linux",
    slug: "linux-riscv",
    display_name: "Linux",
    protocol: "mailing_list",
    pinned_slot: 0,
    created_at: 100,
    updated_at: 100,
  },
  {
    id: "repo-llvm",
    slug: "llvm/llvm-project",
    display_name: "LLVM",
    protocol: "github_pr",
    pinned_slot: 1,
    created_at: 100,
    updated_at: 100,
  },
];

const SAMPLE_TILES: PinnedRepoTileDto[] = [
  {
    slot: 0,
    repo_id: "repo-linux",
    slug: "linux-riscv",
    display_name: "Linux",
    protocol: "mailing_list",
    to_review_count: 1,
    authored_count: 0,
    active_count: 2,
    snoozed_count: 0,
    archived_count: 0,
    muted_count: 0,
    failing_checks_count: 0,
    sync_status: "idle",
  },
  {
    slot: 1,
    repo_id: "repo-llvm",
    slug: "llvm/llvm-project",
    display_name: "LLVM",
    protocol: "github_pr",
    to_review_count: 1,
    authored_count: 0,
    active_count: 1,
    snoozed_count: 0,
    archived_count: 0,
    muted_count: 0,
    failing_checks_count: 0,
    sync_status: "idle",
  },
];

const SAMPLE_ITEMS: InboxItemSummaryDto[] = [
  {
    id: "item-watch",
    repo_id: "repo-linux",
    repo_slug: "linux-riscv",
    repo_display_name: "Linux",
    protocol: "mailing_list",
    external_id: "series:watch",
    role: "watching",
    title: "riscv: watched cleanup patch",
    author_name: "Linus",
    latest_revision: "v1",
    status: "open",
    triage_state: "snoozed",
    snooze_until: 1, // Expired snooze: must NOT render "稍后" badge!
    message_or_comment_count: 1,
    created_at: 100,
    updated_at: 1100,
  },
  {
    id: "item-1",
    repo_id: "repo-linux",
    repo_slug: "linux-riscv",
    repo_display_name: "Linux",
    protocol: "mailing_list",
    external_id: "series:tlbflush",
    role: "to_review",
    title: "riscv: simplify tlbflush range handling",
    author_name: "Ada",
    author_email: "ada@example.org",
    latest_revision: "v3",
    status: "open",
    triage_state: "inbox",
    message_or_comment_count: 3,
    created_at: 100,
    updated_at: 1000,
  },
  {
    id: "item-2",
    repo_id: "repo-llvm",
    repo_slug: "llvm/llvm-project",
    repo_display_name: "LLVM",
    protocol: "github_pr",
    external_id: "pr:42",
    role: "to_review",
    title: "RISCV: tighten vector tail masking",
    author_name: "Grace",
    latest_revision: "abcdef123456",
    status: "open",
    triage_state: "inbox",
    ci_summary: "passing",
    message_or_comment_count: 2,
    created_at: 100,
    updated_at: 900,
  },
];

class MockWebSocket {
  static readonly OPEN = 1;
  static instances: MockWebSocket[] = [];
  readyState = MockWebSocket.OPEN;
  private listeners = new Map<string, Set<(event: Event) => void>>();

  constructor() {
    MockWebSocket.instances.push(this);
  }

  addEventListener(name: string, listener: EventListenerOrEventListenerObject) {
    if (typeof listener !== "function") {
      return;
    }
    let set = this.listeners.get(name);
    if (!set) {
      set = new Set();
      this.listeners.set(name, set);
    }
    set.add(listener as (event: Event) => void);
  }

  removeEventListener(name: string, listener: EventListenerOrEventListenerObject) {
    if (typeof listener !== "function") {
      return;
    }
    this.listeners.get(name)?.delete(listener as (event: Event) => void);
  }

  emitMessage(data: unknown) {
    const raw = typeof data === "string" ? data : JSON.stringify(data);
    for (const fn of this.listeners.get("message") ?? []) {
      fn(new MessageEvent("message", { data: raw }));
    }
  }

  send() {}
  close() {}
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function installFetchMock(options?: {
  startUnauthenticated?: boolean;
  requiredSecret?: string;
  sessionStatus?: number;
  createSessionStatus?: number;
  hasMoreFirstPage?: boolean;
  lazyPr?: boolean;
  cachedRevision?: string;
  syncFailed?: boolean;
  emptyInbox?: boolean;
}) {
  let authed = !(options?.startUnauthenticated ?? false);
  let activeCsrf = "hydrated-csrf";
  let opened = false;
  const inboxCalls: string[] = [];
  const triageCalls: Array<{ url: string; csrf: string | null; body: unknown }> = [];
  const syncCalls: string[] = [];
  const createSessionBodies: unknown[] = [];

  const mock = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = typeof input === "string" ? input : input.toString();
    const method = init?.method ?? "GET";

    if (url === "/api/v1/auth/session" && method === "GET") {
      if (options?.sessionStatus && options.sessionStatus >= 500) {
        return jsonResponse({ code: "internal", message: "daemon error" }, options.sessionStatus);
      }
      if (!authed) {
        return jsonResponse({ code: "unauthorized", message: "login required" }, 401);
      }
      return jsonResponse({
        csrf_token: activeCsrf,
        expires_at_unix_secs: 9999999999,
      });
    }

    if (url === "/api/v1/auth/session" && method === "POST") {
      const parsedBody: unknown =
        typeof init?.body === "string" ? JSON.parse(init.body) : null;
      createSessionBodies.push(parsedBody);
      if (options?.createSessionStatus && options.createSessionStatus >= 500) {
        return jsonResponse(
          { code: "internal", message: "session backend error" },
          options.createSessionStatus,
        );
      }
      if (options?.requiredSecret) {
        const provided =
          parsedBody &&
          typeof parsedBody === "object" &&
          "bootstrap_secret" in parsedBody
            ? (parsedBody as { bootstrap_secret?: unknown }).bootstrap_secret
            : null;
        if (provided !== options.requiredSecret) {
          return jsonResponse(
            { code: "invalid_bootstrap_secret", message: "invalid bootstrap secret" },
            401,
          );
        }
      }
      authed = true;
      activeCsrf = "test-csrf";
      return jsonResponse({
        csrf_token: activeCsrf,
        expires_at_unix_secs: 9999999999,
      });
    }

    if (!authed) {
      return jsonResponse({ code: "unauthorized", message: "login required" }, 401);
    }

    if (url === "/api/v1/repos/pinned") {
      return jsonResponse({ tiles: SAMPLE_TILES });
    }

    if (url === "/api/v1/repos" && method === "GET") {
      return jsonResponse(SAMPLE_REPOS);
    }

    if (url.startsWith("/api/v1/subscriptions") && method === "GET") {
      return jsonResponse([]);
    }

    if (url.startsWith("/api/v1/inbox")) {
      inboxCalls.push(url);
      const parsed = new URL(url, "http://localhost");
      const repoId = parsed.searchParams.get("repo_id");
      const triage = parsed.searchParams.get("triage");
      const offset = Number(parsed.searchParams.get("offset") ?? "0");

      if (triage === "snoozed" || triage === "muted" || triage === "archived") {
        return jsonResponse({
          items: [],
          total: 0,
          limit: 50,
          offset,
          has_more: false,
        });
      }

      if (options?.emptyInbox) {
        return jsonResponse({
          items: [],
          total: 0,
          limit: 50,
          offset,
          has_more: false,
        });
      }

      if (options?.lazyPr) {
        return jsonResponse({
          items: [{ ...SAMPLE_ITEMS[2], detail_pending: !opened, cached_revision: opened ? undefined : options.cachedRevision }],
          total: 1, limit: 50, offset, has_more: false,
        });
      }
      if (options?.hasMoreFirstPage) {
        const passing = parsed.searchParams.get("filters")?.includes('"checks":["passing"]');
        return jsonResponse({
          items: [SAMPLE_ITEMS[passing || offset === 50 ? 2 : 1]!],
          total: passing ? 1 : 51,
          limit: 50,
          offset,
          has_more: !passing && offset === 0,
        });
      }

      const filtered = repoId
        ? SAMPLE_ITEMS.filter((i) => i.repo_id === repoId)
        : SAMPLE_ITEMS;
      return jsonResponse({
        items: filtered,
        total: filtered.length,
        limit: 50,
        offset,
        has_more: false,
      });
    }

    if (url.endsWith("/draft") && method === "GET") {
      return jsonResponse({ draft: null });
    }

    if (url.startsWith("/api/v1/items/") && url.endsWith("/triage") && method === "POST") {
      const headers = new Headers(init?.headers);
      triageCalls.push({
        url,
        csrf: headers.get("X-Coranto-Csrf"),
        body: typeof init?.body === "string" ? JSON.parse(init.body) : null,
      });
      return jsonResponse({
        item: { ...SAMPLE_ITEMS.find(item => url.includes(`/${item.id}/`))!, triage_state: "archived" },
      });
    }

    if (url.startsWith("/api/v1/items/") && url.includes("/agent/suggestions")) {
      const pathname = new URL(url, "http://localhost").pathname;
      const parts = pathname.split("/");
      const itemId = parts[parts.length - 3] ?? "item-1";
      const item = SAMPLE_ITEMS.find((i) => i.id === itemId) ?? SAMPLE_ITEMS[1]!;
      return jsonResponse({
        item_id: item.id,
        revision: item.latest_revision,
        comments: [],
        build_notes: [],
        active_runs: [],
      });
    }

    if (url.startsWith("/api/v1/items/") && url.includes("/diff")) {
      const pathname = new URL(url, "http://localhost").pathname;
      const parts = pathname.split("/");
      const itemId = parts[parts.length - 2] ?? "item-1";
      const item = SAMPLE_ITEMS.find((i) => i.id === itemId) ?? SAMPLE_ITEMS[1]!;
      return jsonResponse({
        item_id: item.id,
        protocol: item.protocol,
        revision: item.latest_revision,
        available_revisions: [item.latest_revision],
        files: [],
        total_additions: 0,
        total_deletions: 0,
        viewed_count: 0,
      });
    }

    if (url.startsWith("/api/v1/items/") && url.endsWith("/discussion")) {
      const parts = url.split("/");
      const itemId = parts[parts.length - 2] ?? "item-1";
      const item = SAMPLE_ITEMS.find((i) => i.id === itemId) ?? SAMPLE_ITEMS[1]!;
      return jsonResponse({
        item_id: item.id,
        protocol: item.protocol,
        messages: [],
      });
    }

    if (url.startsWith("/api/v1/items/")) {
      if (url.endsWith("/open") && method === "POST") opened = true;
      const itemId = url.replace(/\/open$/, "").split("/").pop() ?? "item-1";
      const item = SAMPLE_ITEMS.find((i) => i.id === itemId) ?? SAMPLE_ITEMS[1]!;
      const navigation_targets =
        item.id === "item-1"
          ? [
              {
                id: "v2-1@e",
                label: "[PATCH v2 1/2] first",
                subtitle: "Patch 1",
                patch_index: 1,
                message_id: "v2-1@e",
              },
              {
                id: "v2-2@e",
                label: "[PATCH v2 2/2] second",
                subtitle: "Patch 2",
                patch_index: 2,
                message_id: "v2-2@e",
              },
            ]
          : item.id === "item-2"
            ? [
                {
                  id: "src/a.rs",
                  label: "src/a.rs",
                  subtitle: "+1 -1",
                  file_path: "src/a.rs",
                },
                {
                  id: "src/b.rs",
                  label: "src/b.rs",
                  subtitle: "+2 -0",
                  file_path: "src/b.rs",
                },
              ]
            : [];
      return jsonResponse({
        item,
        mail_message_count: item.id === "item-1" ? 5 : item.message_or_comment_count,
        pr_comment_count: 0,
        pr_check_count: 0,
        navigation_targets,
      });
    }

    if (url.endsWith("/sync") && method === "POST") {
      syncCalls.push(url);
      if (options?.syncFailed) {
        return jsonResponse({
          repo_id: "repo-linux",
          status: "failed",
          items_touched: 0,
          records_processed: 0,
          error: "gh rate limit exceeded",
          synced_at: 2000,
        });
      }
      return jsonResponse({
        repo_id: "repo-linux",
        status: "succeeded",
        items_touched: 1,
        records_processed: 4,
        synced_at: 2000,
      });
    }

    return jsonResponse({ code: "not_found", message: url }, 404);
  });

  return { mock, inboxCalls, triageCalls, syncCalls, createSessionBodies };
}

function renderApp() {
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
    },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>,
  );
}

describe("Coranto frontend shell (M1.5a)", () => {
  beforeEach(() => {
    useRepoSync.setState({recent: {}, pending: {}, progress: {}});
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

  it("opens the involved inbox on startup and allows switching to all", async () => {
    useUiStore.setState(useUiStore.getInitialState());
    const { inboxCalls } = installFetchMock();
    renderApp();

    await waitFor(() => expect(inboxCalls.length).toBeGreaterThan(0));
    expect(inboxCalls[0]).toContain("view=involved");
    expect(screen.getByRole("button", { name: "与我相关" })).toHaveAttribute("aria-pressed", "true");

    await userEvent.setup().click(screen.getByRole("button", { name: "全部信箱" }));
    await waitFor(() => expect(inboxCalls.at(-1)).toContain("view=all"));
  });

  it("hydrates CSRF on reload via GET /api/v1/auth/session and succeeds on triage mutations", async () => {
    const user = userEvent.setup();
    const { inboxCalls, triageCalls } = installFetchMock();
    renderApp();

    // The newest item comes first even when it is only watched.
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });
    expect(screen.queryByLabelText("Bootstrap Secret")).not.toBeInTheDocument();
    expect(apiClient.getCsrfToken()).toBe("hydrated-csrf");

    // Four tabs in exact order.
    const tabNav = screen.getByRole("navigation", { name: "主工作区标签" });
    const tabLabels = within(tabNav)
      .getAllByRole("button")
      .map((btn) => btn.textContent);
    expect(tabLabels).toEqual(["讨论", "改动", "回信", "构建"]);

    // Expired snooze item MUST NOT render the "稍后" badge.
    const queue = screen.getByRole("listbox", { name: "补丁与 PR 队列" });
    const watchedOption = within(queue)
      .getAllByRole("option")
      .find((el) => el.textContent?.includes(SAMPLE_ITEMS[0]!.title));
    expect(watchedOption).toBeDefined();
    expect(within(watchedOption!).queryByTitle("已稍后处理")).not.toBeInTheDocument();

    // Click triage tabs (稍后 / 静音 / 归档 / 活跃).
    const filterTabs = screen.getByRole("tablist", { name: "队列状态筛选" });
    await user.click(within(filterTabs).getByRole("tab", { name: "静音" }));
    await waitFor(() => {
      expect(inboxCalls.some((u) => u.includes("triage=muted"))).toBe(true);
    });
    await user.click(within(filterTabs).getByRole("tab", { name: "活跃" }));
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });

    // Hover Archive sends hydrated CSRF token without re-login!
    const refreshedQueue = screen.getByRole("listbox", { name: "补丁与 PR 队列" });
    const firstOption = within(refreshedQueue).getAllByRole("option")[0]!;
    await user.click(within(firstOption).getByRole("button", { name: "归档" }));
    await waitFor(() => {
      expect(triageCalls).toHaveLength(1);
    });
    expect(triageCalls[0]?.csrf).toBe("hydrated-csrf");
    expect(triageCalls[0]?.body).toEqual({
      action: "archive",
      snooze_until: undefined,
    });
  });

  it("auto-creates a passwordless session on initial 401 without showing AuthGate", async () => {
    const { createSessionBodies } = installFetchMock({ startUnauthenticated: true });
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });
    expect(screen.queryByLabelText("Bootstrap Secret")).not.toBeInTheDocument();
    expect(createSessionBodies).toEqual([{ bootstrap_secret: null }]);
    expect(apiClient.getCsrfToken()).toBe("test-csrf");
  });

  it("falls back to AuthGate when auto-session creation returns 401 and signs in with secret", async () => {
    const user = userEvent.setup();
    const { createSessionBodies } = installFetchMock({
      startUnauthenticated: true,
      requiredSecret: "my-secret-123",
    });
    renderApp();

    const secretInput = await screen.findByLabelText("Bootstrap Secret");
    expect(createSessionBodies).toEqual([{ bootstrap_secret: null }]);

    await user.type(secretInput, "my-secret-123");
    await user.click(screen.getByRole("button", { name: "登录工作台" }));

    await waitFor(() => {
      expect(screen.queryByLabelText("Bootstrap Secret")).not.toBeInTheDocument();
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });
    expect(createSessionBodies).toEqual([
      { bootstrap_secret: null },
      { bootstrap_secret: "my-secret-123" },
    ]);
    expect(apiClient.getCsrfToken()).toBe("test-csrf");
  });

  it("shows connection error with retry button on initial 5xx instead of AuthGate", async () => {
    installFetchMock({ sessionStatus: 500 });
    renderApp();

    expect(
      await screen.findByRole("alertdialog", { name: "连接守护进程失败" }),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Bootstrap Secret")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "重试连接" })).toBeInTheDocument();
  });

  it("shows connection error with retry button when auto-session POST fails with 5xx", async () => {
    installFetchMock({ startUnauthenticated: true, createSessionStatus: 500 });
    renderApp();

    expect(
      await screen.findByRole("alertdialog", { name: "连接守护进程失败" }),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Bootstrap Secret")).not.toBeInTheDocument();
  });

  it("supports PRD FR-1 keyboard shortcuts, pagination, sync failures, and modal/input guards", async () => {
    const user = userEvent.setup();
    const { syncCalls } = installFetchMock({ syncFailed: true });
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });

    const tabs = within(screen.getByRole("navigation", { name: "主工作区标签" }));
    expect(tabs.getByRole("button", { name: "讨论", pressed: true })).toBeInTheDocument();
    await user.click(tabs.getByRole("button", { name: "改动" }));
    expect(tabs.getByRole("button", { name: "改动", pressed: true })).toBeInTheDocument();

    // Follow the timeline and wrap: watched -> item-1 -> item-2 -> watched.
    fireEvent.keyDown(window, { key: "j" });
    await screen.findByRole("heading", { name: SAMPLE_ITEMS[1]!.title });
    fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[2]!.title })).toBeInTheDocument();
    });
    fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });
    fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[1]!.title })).toBeInTheDocument();
    });

    expect(tabs.getByRole("button", { name: "讨论", pressed: true })).toBeInTheDocument();
    await user.click(tabs.getByRole("button", { name: "改动" }));

    // [ / ] step real navigation_targets (5 mail messages, ONLY 2 actual v2 patches!).
    await waitFor(() => {
      expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("[PATCH v2 1/2] first");
      expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("1 / 2");
    });
    fireEvent.keyDown(window, { key: "]" });
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("[PATCH v2 2/2] second");
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("2 / 2");
    // Wraps cleanly back to 1 / 2 — never steps to nonexistent patches 3..5.
    fireEvent.keyDown(window, { key: "]" });
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("1 / 2");
    fireEvent.keyDown(window, { key: "[" });
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("2 / 2");

    expect(tabs.getByRole("button", { name: "改动", pressed: true })).toBeInTheDocument();

    // Multi-file GitHub PR: [ / ] steps through actual diff files.
    fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[2]!.title })).toBeInTheDocument();
    });
    expect(tabs.getByRole("button", { name: "讨论", pressed: true })).toBeInTheDocument();
    await user.click(tabs.getByRole("button", { name: "改动" }));
    await waitFor(() => expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("src/a.rs"));
    fireEvent.keyDown(window, { key: "]" });
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("src/b.rs");
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("2 / 2");

    // Move back to item-1 for remaining assertions.
    fireEvent.keyDown(window, { key: "k" });
    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[1]!.title })).toBeInTheDocument();
    });

    await user.click(screen.getByLabelText("筛选"));
    expect(screen.getByRole("dialog", { name: "筛选条件" })).toBeInTheDocument();
    // `r` switches to 回信 tab (does NOT trigger sync!).
    fireEvent.keyDown(window, { key: "r" });
    expect(
      await screen.findByText(/原位引述回信|GitHub PR 批量 Review 草稿/),
    ).toBeInTheDocument();
    expect(syncCalls).toHaveLength(0);

    expect(screen.queryByRole("dialog", { name: "筛选条件" })).not.toBeInTheDocument();

    // `b` collapses and expands queue drawer.
    fireEvent.keyDown(window, { key: "b" });
    expect(screen.queryByLabelText("队列抽屉")).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: "b" });
    expect(screen.getByLabelText("队列抽屉")).toBeInTheDocument();

    // Clicking Refresh handles SyncRunResultDto.status === "failed" cleanly.
    await user.click(screen.getByRole("button", { name: "刷新" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("gh rate limit exceeded");

    const opener = screen.getByRole("button", { name: "刷新" });
    opener.focus();
    // Background shortcuts (including Ctrl+K) are blocked while a modal is open.
    fireEvent.keyDown(window, { key: "?" });
    expect(screen.getByRole("dialog", { name: "键盘快捷键" })).toBeInTheDocument();
    await user.tab();
    expect(screen.getByLabelText("关闭快捷键弹窗")).toHaveFocus();
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    expect(screen.queryByRole("dialog", { name: "命令面板" })).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: "j" });
    expect(useUiStore.getState().selectedItemId).toBe("item-1");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "键盘快捷键" })).not.toBeInTheDocument();

    expect(opener).toHaveFocus();
    fireEvent.keyDown(window, { key: "/" });
    const command = screen.getByPlaceholderText("输入命令、视图或补丁标题…");
    await user.tab({ shift: true });
    expect(command).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(opener).toHaveFocus();

    // Strict input guard: single-key shortcuts must NOT fire inside editable elements,
    // while Cmd+K / Ctrl+K toggles the command palette open and closed (#173).
    const searchInput = screen.getByLabelText("检索收件箱");
    const textarea = document.createElement("textarea");
    const select = document.createElement("select");
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    document.body.append(textarea, select, editable);

    for (const target of [searchInput, textarea, select, editable]) {
      for (const key of ["j", "k", "[", "]", "1", "2", "3", "4", "r", "b", "/", "?"]) {
        fireEvent.keyDown(target, { key, bubbles: true });
      }
    }

    expect(useUiStore.getState().selectedItemId).toBe("item-1");
    expect(useUiStore.getState().activeTab).toBe("reply");
    expect(useUiStore.getState().drawerCollapsed).toBe(false);
    expect(useUiStore.getState().commandPaletteOpen).toBe(false);
    expect(useUiStore.getState().shortcutsOpen).toBe(false);

    // Cmd+K / Ctrl+K toggles the command palette even while focused inside input/textarea.
    fireEvent.keyDown(searchInput, { key: "k", ctrlKey: true, bubbles: true });
    expect(useUiStore.getState().commandPaletteOpen).toBe(true);
    fireEvent.keyDown(searchInput, { key: "k", ctrlKey: true, bubbles: true });
    expect(useUiStore.getState().commandPaletteOpen).toBe(false);
    fireEvent.keyDown(textarea, { key: "k", metaKey: true, bubbles: true });
    expect(useUiStore.getState().commandPaletteOpen).toBe(true);
    fireEvent.keyDown(textarea, { key: "k", metaKey: true, bubbles: true });
    expect(useUiStore.getState().commandPaletteOpen).toBe(false);

    textarea.remove();
    select.remove();
    editable.remove();
  });

  it("keeps an old snapshot readable after a failed update and retries explicitly", async () => {
    const user = userEvent.setup();
    const { mock } = installFetchMock({lazyPr: true, cachedRevision: "old-head"});
    const open = vi.spyOn(apiClient, "openItem").mockRejectedValueOnce(new Error("offline"));
    renderApp();
    await user.click(await screen.findByText(SAMPLE_ITEMS[2]!.title));
    expect(await screen.findByText("更新失败，已保留本地快照")).toBeVisible();
    expect(screen.getByText(/old-head · 只读/)).toBeVisible();
    expect(screen.queryByRole("button", {name:"回信"})).toBeNull();
    await user.click(screen.getByRole("button", {name:"改动"}));
    await waitFor(() => expect(mock.mock.calls.some(([url]) => String(url).includes("diff?revision=old-head"))).toBe(true));
    await user.click(screen.getByRole("button", { name: "重试更新" }));
    expect(await screen.findByRole("button", {name:"回信"})).toBeVisible();
    expect(open).toHaveBeenCalledTimes(2);
  });

  it("opens a listed PR only on selection and waits for the snapshot before requesting Diff", async () => {
    const user = userEvent.setup();
    const { mock } = installFetchMock({lazyPr: true});
    renderApp();
    const title = await screen.findByText(SAMPLE_ITEMS[2]!.title);
    const calls = () => mock.mock.calls.map(([url]) => String(url));
    expect(calls().some(url => url.includes("/items/item-2"))).toBe(false);
    await user.click(title);
    await screen.findByRole("heading", {name:SAMPLE_ITEMS[2]!.title});
    await waitFor(() => expect(calls().some(url => url.includes("/items/item-2/diff"))).toBe(true));
    expect(screen.getByRole("button", { name: "讨论", pressed: true })).toBeInTheDocument();
    const open = calls().indexOf("/api/v1/items/item-2/open");
    expect(open).toBeGreaterThan(-1);
    expect(calls().findIndex(url => url.includes("/items/item-2/diff"))).toBeGreaterThan(open);
  });

  it("sends CI filtering before pagination without downloading other pages", async () => {
    const { inboxCalls } = installFetchMock({ hasMoreFirstPage: true });
    useUiStore.setState({ searchQuery: "checks:passing" });
    renderApp();
    expect(await screen.findByRole("heading", { name: SAMPLE_ITEMS[2]!.title })).toBeInTheDocument();
    expect(inboxCalls.every((url) => url.includes("offset=0"))).toBe(true);
  });

  it("keeps progress visible until the repository finishes", async () => {
    installFetchMock();
    renderApp();
    await screen.findByRole("heading", { name: SAMPLE_ITEMS[0]!.title });
    const ws = MockWebSocket.instances.at(-1)!;
    act(() => ws.emitMessage({ type: "sync_progress", payload: {
      repo_id: "repo-llvm", stage: "pr_detail", message: "正在同步 #42 · 2/8",
    }}));
    const tasks = await screen.findByLabelText("后台任务");
    expect(within(tasks).getByText(/正在同步 #42 · 2\/8/)).toBeVisible();
    const bar = within(tasks).getByRole("progressbar", {name: "llvm/llvm-project"});
    expect(bar).not.toHaveAttribute("value");
    act(() => ws.emitMessage({type:"sync_progress",payload:{
      repo_id:"repo-llvm",stage:"pr_page",message:"第 2 页 · 完成 40 · 缓存 20 · 失败 0 · 剩余 60",completed:40,total:100,
    }}));
    expect(bar).toHaveAttribute("max","100");
    expect(bar).toHaveAttribute("value","40");
    const stop=vi.spyOn(apiClient,"stopSync").mockResolvedValue(true);
    const toggle = within(tasks).getByRole("button",{name:/后台任务/});
    await userEvent.click(toggle);
    expect(bar).not.toBeVisible();
    await userEvent.click(toggle);
    expect(bar).toBeVisible();
    await userEvent.click(within(tasks).getByRole("button",{name:"停止 llvm/llvm-project"}));
    expect(stop).toHaveBeenCalledWith("repo-llvm");
    act(() => ws.emitMessage({ type: "sync_completed", payload: {
      repo_id: "repo-llvm", status: "cancelled", items_touched: 8, synced_at: 123,
    }}));
    await waitFor(() => expect(screen.queryByLabelText("后台任务")).not.toBeInTheDocument());
  });

  it("uses the latest Ninja counter only during the matching local build", async () => {
    installFetchMock();
    renderApp();
    await screen.findByRole("heading", { name: SAMPLE_ITEMS[0]!.title });
    const ws = MockWebSocket.instances.at(-1)!;
    const live = {runId: "local", stage: "review_test", revision: "abc", message: "准备中"};
    act(() => useUiStore.getState().setAgentLiveProgress("test-item", live));
    const log = (step_id = "clang-basic") => ws.emitMessage({type:"build_step_log",payload:{
      run_id:"build", item_id:"test-item", step_index:0,step_id,
      status:"running",stream:"stdout",timestamp:123,chunk:"[1/10] first\n[2/10] next\n",
    }});
    act(() => log());
    const bar = within(screen.getByLabelText("后台任务")).getByRole("progressbar");
    expect(bar).toHaveAttribute("value","2");
    expect(bar).toHaveAttribute("max","10");
    act(() => {
      useUiStore.getState().setAgentLiveProgress("test-item", {...live,message:"Agent · 构建当前提交"});
      log("agent-check-local");
    });
    expect(within(screen.getByLabelText("后台任务")).getByText(/构建当前提交/)).toBeInTheDocument();
    expect(bar).toHaveAttribute("value","2");
    act(() => {
      useUiStore.getState().setAgentLiveProgress("test-item", {...live,stage:"review_merge"});
      log();
    });
    expect(bar).not.toHaveAttribute("value");
    // Suppress the background task card while the user is actively viewing that Agent panel.
    act(() => useUiStore.getState().registerVisibleAgent("test-item"));
    expect(screen.queryByLabelText("后台任务")).not.toBeInTheDocument();
    // Show it again once the user closes or collapses the Agent panel.
    act(() => useUiStore.getState().unregisterVisibleAgent("test-item"));
    expect(screen.getByLabelText("后台任务")).toBeInTheDocument();
    act(() => useUiStore.getState().clearAgentLiveProgress("test-item"));
  });

  it("keeps filters open across page size changes and sends structured search parameters", async () => {
    const user = userEvent.setup();
    const { inboxCalls } = installFetchMock();
    renderApp();
    await screen.findByRole("heading", { name: SAMPLE_ITEMS[0]!.title });
    await user.click(screen.getByLabelText("筛选"));
    await user.selectOptions(screen.getByLabelText("每页条数"), "5");
    await waitFor(() => expect(inboxCalls.at(-1)).toContain("limit=5"));
    expect(screen.getByRole("dialog", { name: "筛选条件" })).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("检索收件箱"), {
      target: { value: "is:open author:@Grace path:tests/ #42" },
    });
    await waitFor(() => {
      const params = new URL(inboxCalls.at(-1)!, "http://localhost").searchParams;
      expect(params.get("open_only")).toBe("true");
      expect(params.get("author")).toBe("grace");
      expect(params.get("path")).toBe("tests/");
      expect(params.get("pr_number")).toBe("42");
      expect(params.has("q")).toBe(false);
    });
  });

  it("loads next inbox page when has_more is true", async () => {
    const user = userEvent.setup();
    installFetchMock({ hasMoreFirstPage: true });
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[1]!.title })).toBeInTheDocument();
    });
    await user.click(screen.getByRole("button", { name: "下一页" }));
    expect(await screen.findByRole("heading", {name:SAMPLE_ITEMS[2]!.title})).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "下一页" })).toBeDisabled();
    const target = screen.getByLabelText("跳转页码");
    await user.clear(target);
    await user.type(target,"1");
    await user.click(screen.getByRole("button", {name:"跳转"}));
    expect(await screen.findByRole("heading", {name:SAMPLE_ITEMS[1]!.title})).toBeInTheDocument();
  });

  it("auto-recreates session once after mid-session 401 expiry without showing AuthGate", async () => {
    const { createSessionBodies } = installFetchMock();
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });
    expect(createSessionBodies).toHaveLength(0);

    // Simulate a subsequent API 401 (e.g. session TTL elapsed or daemon restarted).
    const baseFetch = globalThis.fetch;
    let firstTriageUnauthorized = true;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.endsWith("/triage") && firstTriageUnauthorized) {
        firstTriageUnauthorized = false;
        return jsonResponse({ code: "unauthorized", message: "expired" }, 401);
      }
      return baseFetch(input, init);
    });

    await expect(apiClient.mutateTriage("item-1", { action: "archive" })).rejects.toThrow();

    await waitFor(() => {
      expect(createSessionBodies).toEqual([{ bootstrap_secret: null }]);
      expect(apiClient.getCsrfToken()).toBe("test-csrf");
    });
    expect(screen.queryByLabelText("Bootstrap Secret")).not.toBeInTheDocument();
  });

  it("falls back to AuthGate once when mid-session auto-reauth receives 401", async () => {
    const { createSessionBodies } = installFetchMock({ requiredSecret: "secret-only" });
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });

    const baseFetch = globalThis.fetch;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.endsWith("/triage")) {
        return jsonResponse({ code: "unauthorized", message: "expired" }, 401);
      }
      return baseFetch(input, init);
    });

    await expect(apiClient.mutateTriage("item-1", { action: "archive" })).rejects.toThrow();

    expect(await screen.findByLabelText("Bootstrap Secret")).toBeInTheDocument();
    expect(createSessionBodies).toEqual([{ bootstrap_secret: null }]);
  });

  it("finds and opens loaded inbox items past the first 20 in command palette", async () => {
    const user = userEvent.setup();
    const manyItems: InboxItemSummaryDto[] = Array.from(
      { length: 25 },
      (_, idx) => ({
        id: `item-bulk-${idx + 1}`,
        repo_id: "repo-linux",
        repo_slug: "linux-riscv",
        repo_display_name: "Linux",
        protocol: "mailing_list",
        external_id: `series:${idx + 1}`,
        role: "to_review",
        title:
          idx === 22
            ? "riscv: unique needle patch twenty-three"
            : `riscv: bulk series ${idx + 1}`,
        author_name: "Ada",
        latest_revision: "v1",
        status: "open",
        triage_state: "inbox",
        message_or_comment_count: 1,
        created_at: 100,
        updated_at: 2000 - idx,
      }),
    );

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-cp", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned") {
        return jsonResponse({ tiles: SAMPLE_TILES });
      }
      if (url === "/api/v1/repos") {
        return jsonResponse(SAMPLE_REPOS);
      }
      if (url.startsWith("/api/v1/subscriptions")) {
        return jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({
          items: manyItems,
          total: manyItems.length,
          limit: 50,
          offset: 0,
          has_more: false,
        });
      }
      if (url.endsWith("/draft")) {
        return jsonResponse({ draft: null });
      }
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "item-bulk-1",
          revision: "v1",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url.includes("/diff")) {
        return jsonResponse({
          item_id: "item-bulk-1",
          protocol: "mailing_list",
          revision: "v1",
          available_revisions: ["v1"],
          files: [],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
        });
      }
      if (url.endsWith("/discussion")) {
        return jsonResponse({
          item_id: "item-bulk-1",
          protocol: "mailing_list",
          messages: [],
        });
      }
      if (url.startsWith("/api/v1/items/")) {
        const id = url.split("/").pop() ?? "item-bulk-1";
        const item = manyItems.find((i) => i.id === id) ?? manyItems[0]!;
        return jsonResponse({
          item,
          mail_message_count: 1,
          pr_comment_count: 0,
          pr_check_count: 0,
          navigation_targets: [],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    await waitFor(() => {
      expect(
        screen.getByRole("heading", { name: manyItems[0]!.title }),
      ).toBeInTheDocument();
    });

    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const dialog = await screen.findByRole("dialog", { name: "命令面板" });
    const input = within(dialog).getByPlaceholderText("输入命令、视图或补丁标题…");
    await user.type(input, "unique needle patch twenty-three");

    const targetOption = await within(dialog).findByText(
      "riscv: unique needle patch twenty-three",
    );
    await user.click(targetOption);

    await waitFor(() => {
      expect(
        screen.getByRole("heading", {
          name: "riscv: unique needle patch twenty-three",
        }),
      ).toBeInTheDocument();
    });
  });

  it("syncs all configured repositories in All Inbox even when empty, and only selected repo when filtered (#172)", async () => {
    const user = userEvent.setup();
    const { syncCalls } = installFetchMock({ emptyInbox: true });
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "立即同步" })).toBeInTheDocument();
    });

    // Empty All Inbox: must still sync ALL configured repos.
    await user.click(screen.getByRole("button", { name: "刷新" }));
    await waitFor(() => {
      expect(syncCalls).toContain("/api/v1/repos/repo-linux/sync");
      expect(syncCalls).toContain("/api/v1/repos/repo-llvm/sync");
    });

    // Filtered to a single repository: must sync ONLY that repo.
    syncCalls.length = 0;
    useUiStore.setState({ selectedRepoId: "repo-llvm" });
    await user.click(screen.getByRole("button", { name: "刷新" }));
    await waitFor(() => {
      expect(syncCalls).toEqual(["/api/v1/repos/repo-llvm/sync"]);
    });
  });

  it("syncs all configured repositories in All Inbox when an item is selected (#172)", async () => {
    const user = userEvent.setup();
    const { syncCalls } = installFetchMock();
    renderApp();

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "刷新" }));
    await waitFor(() => {
      expect(syncCalls).toContain("/api/v1/repos/repo-linux/sync");
      expect(syncCalls).toContain("/api/v1/repos/repo-llvm/sync");
    });
  });

  it("invalidates all daemon query families on WS reconnect and events_lagged (#175)", () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const spy = vi.spyOn(qc, "invalidateQueries");
    const expectedKeys = [
      queryKeys.inbox,
      queryKeys.pinnedRepos,
      queryKeys.repos,
      queryKeys.subscriptions,
      queryKeys.worktrees,
      queryKeys.itemDetail("item-1"),
      queryKeys.itemDiscussion("item-1"),
      queryKeys.itemDiff("item-1"),
      queryKeys.itemBuilds("item-1"),
      queryKeys.agentSuggestions("item-1"),
      queryKeys.ensembleRuns("item-1"),
      queryKeys.itemDraft("item-1"),
      queryKeys.seriesPrep("item-1"),
    ];

    invalidateQueriesForWsEvent(
      qc,
      { type: "ready", payload: { version: "0.1.0", api_version: "v1" } },
      { isReconnectReady: true, activeItemId: "item-1" },
    );
    for (const key of expectedKeys) {
      expect(spy).toHaveBeenCalledWith({ queryKey: key });
    }

    spy.mockClear();
    invalidateQueriesForWsEvent(
      qc,
      { type: "error", payload: { code: "events_lagged", message: "lagged" } },
      { activeItemId: "item-1" },
    );
    for (const key of expectedKeys) {
      expect(spy).toHaveBeenCalledWith({ queryKey: key });
    }
  });

  it("defers file_viewed_updated invalidation while optimistic Viewed toggle is in flight (#175)", () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const spy = vi.spyOn(qc, "invalidateQueries");
    const onDeferred = vi.fn();

    invalidateQueriesForWsEvent(
      qc,
      {
        type: "file_viewed_updated",
        payload: {
          item_id: "item-1",
          repo_id: "repo-linux",
          revision: "v3",
          file_path: "src/a.rs",
          viewed: true,
          updated_at: 100,
        },
      },
      {
        activeItemId: "item-1",
        isViewedToggleInFlight: (id) => id === "item-1",
        onViewedInvalidationDeferred: onDeferred,
      },
    );

    expect(spy).not.toHaveBeenCalled();
    expect(onDeferred).toHaveBeenCalledWith("item-1");

    // Different item without in-flight toggle invalidates immediately.
    invalidateQueriesForWsEvent(
      qc,
      {
        type: "file_viewed_updated",
        payload: {
          item_id: "item-2",
          repo_id: "repo-llvm",
          revision: "v1",
          file_path: "src/b.rs",
          viewed: true,
          updated_at: 101,
        },
      },
      {
        activeItemId: "item-1",
        isViewedToggleInFlight: (id) => id === "item-1",
        onViewedInvalidationDeferred: onDeferred,
      },
    );

    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.itemDiff("item-2") });
  });
});
