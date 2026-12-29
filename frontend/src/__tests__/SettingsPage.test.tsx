import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import { SettingsPage } from "../components/SettingsPage";
import { Toast } from "../components/Toast";
import type {
  InboxItemSummaryDto,
  PinnedRepoTileDto,
  RepositoryDto,
  SubscriptionDto,
} from "../generated";
import { useUiStore } from "../store/uiStore";

const SAMPLE_REPOS: RepositoryDto[] = [
  {
    id: "repo-linux",
    slug: "torvalds/linux",
    display_name: "Linux",
    protocol: "github_pr",
    local_git_path: "/src/linux",
    pinned_slot: 0,
    created_at: 100,
    updated_at: 100,
  },
];

const SAMPLE_SUBS: SubscriptionDto[] = [
  {
    id: "sub-1",
    repo_id: "repo-linux",
    kind: "github_pr_query",
    query: "is:open label:riscv",
    enabled: true,
    created_at: 100,
    updated_at: 100,
  },
];

const SAMPLE_TILES: PinnedRepoTileDto[] = [
  {
    slot: 0,
    repo_id: "repo-linux",
    slug: "torvalds/linux",
    display_name: "Linux",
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
    id: "item-1",
    repo_id: "repo-linux",
    repo_slug: "torvalds/linux",
    repo_display_name: "Linux",
    protocol: "github_pr",
    external_id: "pr:101",
    role: "to_review",
    title: "riscv: clean up cache barrier",
    author_name: "Ada",
    latest_revision: "abc123",
    status: "open",
    triage_state: "inbox",
    message_or_comment_count: 1,
    created_at: 100,
    updated_at: 200,
  },
  {
    id: "item-2",
    repo_id: "repo-linux",
    repo_slug: "torvalds/linux",
    repo_display_name: "Linux",
    protocol: "github_pr",
    external_id: "pr:102",
    role: "to_review",
    title: "riscv: fix timer irq mask",
    author_name: "Grace",
    latest_revision: "def456",
    status: "open",
    triage_state: "inbox",
    message_or_comment_count: 1,
    created_at: 100,
    updated_at: 190,
  },
];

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

function installAppFetchMock(options?: { emptyInbox?: boolean }) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = typeof input === "string" ? input : input.toString();
    if (url === "/api/v1/auth/session") {
      return jsonResponse({
        csrf_token: "csrf-1",
        expires_at_unix_secs: 9999999999,
      });
    }
    if (url === "/api/v1/info") {
      return jsonResponse({
        name: "corantod",
        version: "0.1.0",
        api_version: "v1",
        bind_addr: "127.0.0.1:3737",
        static_assets_available: true,
      });
    }
    if (url === "/api/v1/repos/pinned") {
      return jsonResponse({ tiles: SAMPLE_TILES });
    }
    if (url === "/api/v1/repos") {
      return jsonResponse(SAMPLE_REPOS);
    }
    if (url.startsWith("/api/v1/subscriptions")) {
      return jsonResponse(SAMPLE_SUBS);
    }
    if (url.endsWith("/mailing-lists")) {
      return jsonResponse({
        repo_id: "repo-linux",
        slug: "torvalds/linux",
        items: [],
      });
    }
    if (url.startsWith("/api/v1/inbox")) {
      const items = options?.emptyInbox ? [] : SAMPLE_ITEMS;
      return jsonResponse({
        items,
        total: items.length,
        limit: 50,
        offset: 0,
        has_more: false,
      });
    }
    if (url.includes("/agent/suggestions")) {
      return jsonResponse({
        item_id: "item-1",
        revision: "abc123",
        comments: [],
        build_notes: [],
        active_runs: [],
      });
    }
    if (url.includes("/diff")) {
      return jsonResponse({
        item_id: "item-1",
        protocol: "github_pr",
        revision: "abc123",
        available_revisions: ["abc123"],
        files: [],
        total_additions: 0,
        total_deletions: 0,
        viewed_count: 0,
      });
    }
    if (url.endsWith("/discussion")) {
      return jsonResponse({
        item_id: "item-1",
        protocol: "github_pr",
        messages: [],
      });
    }
    if (url.startsWith("/api/v1/items/")) {
      return jsonResponse({
        item: SAMPLE_ITEMS[0]!,
        mail_message_count: 0,
        pr_comment_count: 1,
        pr_check_count: 0,
        navigation_targets: [],
      });
    }
    return jsonResponse({ code: "not_found", message: url }, 404);
  });
}

function renderWithQuery(node: React.ReactElement) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

describe("SettingsPage and navigation entry points", () => {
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
      wsConnected: true,
      authenticated: false,
      authPromptOpen: false,
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("opens from IconRail gear, empty state, command palette, and Cmd/Ctrl+, and blocks single-key shortcuts", async () => {
    const user = userEvent.setup();
    installAppFetchMock();
    renderWithQuery(<App />);

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: SAMPLE_ITEMS[0]!.title })).toBeInTheDocument();
    });

    // 1. Enter via IconRail gear button and verify active pressed state.
    const settingsBtn = screen.getByRole("button", { name: "设置" });
    expect(settingsBtn).toHaveAttribute("aria-pressed", "false");
    await user.click(settingsBtn);

    expect(await screen.findByRole("main", { name: "设置页面" })).toBeInTheDocument();
    expect(settingsBtn).toHaveAttribute("aria-pressed", "true");

    // 2. Single-key workspace shortcuts must NOT fire while Settings is open.
    for (const key of ["j", "k", "1", "2", "3", "4", "r", "b"]) {
      fireEvent.keyDown(window, { key });
    }
    expect(useUiStore.getState().selectedItemId).toBe("item-1");
    expect(useUiStore.getState().activeTab).toBe("diff");
    expect(useUiStore.getState().drawerCollapsed).toBe(false);

    // 3. Cmd+K works from Settings, Esc closes palette first, second Esc returns to workspace.
    fireEvent.keyDown(window, { key: "k", metaKey: true });
    expect(screen.getByRole("dialog", { name: "命令面板" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "命令面板" })).not.toBeInTheDocument();
    expect(screen.getByRole("main", { name: "设置页面" })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("main", { name: "设置页面" })).not.toBeInTheDocument();

    // 4. Ctrl+, toggles Settings on and off.
    fireEvent.keyDown(window, { key: ",", ctrlKey: true });
    expect(await screen.findByRole("main", { name: "设置页面" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: ",", ctrlKey: true });
    expect(screen.queryByRole("main", { name: "设置页面" })).not.toBeInTheDocument();

    // 5. Open via Command Palette "打开设置".
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    await user.click(await screen.findByText("打开设置"));
    expect(await screen.findByRole("main", { name: "设置页面" })).toBeInTheDocument();

    // 6. Clicking a top-level view in IconRail exits Settings back to workspace.
    await user.click(screen.getByRole("button", { name: "全部信箱" }));
    expect(screen.queryByRole("main", { name: "设置页面" })).not.toBeInTheDocument();

    // 7. Return button exits Settings.
    await user.click(screen.getByRole("button", { name: "设置" }));
    await user.click(screen.getByRole("button", { name: "返回工作台" }));
    expect(screen.queryByRole("main", { name: "设置页面" })).not.toBeInTheDocument();
  });

  it("opens repositories section from the empty state CTA", async () => {
    const user = userEvent.setup();
    installAppFetchMock({ emptyInbox: true });
    renderWithQuery(<App />);

    const cta = await screen.findByRole("button", { name: "配置仓库与订阅" });
    await user.click(cta);

    expect(await screen.findByRole("main", { name: "设置页面" })).toBeInTheDocument();
    expect(useUiStore.getState().settingsSection).toBe("repositories");
  });

  it("switches all categories and runs repository, subscription, backup, and daemon info flows", async () => {
    const user = userEvent.setup();
    useUiStore.setState({
      authenticated: true,
      wsConnected: true,
      settingsOpen: true,
      settingsSection: "repositories",
    });
    installAppFetchMock();

    const onCreateRepo = vi.fn().mockResolvedValue(undefined);
    const onDeleteRepo = vi.fn().mockResolvedValue(undefined);
    const onSyncRepo = vi.fn().mockResolvedValue(undefined);
    const onCreateSubscription = vi.fn().mockResolvedValue(undefined);
    const onToggleSubscription = vi.fn().mockResolvedValue(undefined);
    const onDeleteSubscription = vi.fn().mockResolvedValue(undefined);
    const onExportJson = vi.fn().mockResolvedValue(undefined);

    renderWithQuery(
      <>
        <SettingsPage
          repos={SAMPLE_REPOS}
          subscriptions={SAMPLE_SUBS}
          onCreateRepo={onCreateRepo}
          onDeleteRepo={onDeleteRepo}
          onSyncRepo={onSyncRepo}
          onCreateSubscription={onCreateSubscription}
          onToggleSubscription={onToggleSubscription}
          onDeleteSubscription={onDeleteSubscription}
          onExportJson={onExportJson}
        />
        <Toast />
      </>,
    );

    const nav = screen.getByRole("navigation", { name: "设置导航" });

    // Repositories validation error -> persistent toast.
    await user.click(screen.getByRole("button", { name: "添加仓库" }));
    expect(within(screen.getByTestId("toast-stack")).getByRole("alert")).toHaveTextContent(
      "请填写仓库 slug 与显示名称",
    );

    // Repositories CRUD & sync actions.
    await user.type(screen.getByPlaceholderText("Slug（如 torvalds/linux）"), "llvm/llvm-project");
    await user.type(screen.getByPlaceholderText("显示名（如 Linux）"), "LLVM");
    await user.click(screen.getByRole("button", { name: "添加仓库" }));
    await waitFor(() => {
      expect(onCreateRepo).toHaveBeenCalledWith({
        slug: "llvm/llvm-project",
        display_name: "LLVM",
        protocol: "github_pr",
        local_git_path: undefined,
        pinned_slot: undefined,
      });
    });

    await user.click(screen.getByRole("button", { name: "同步 Linux" }));
    await user.click(screen.getByRole("button", { name: "删除 Linux" }));
    expect(onSyncRepo).toHaveBeenCalledWith("repo-linux");
    expect(onDeleteRepo).toHaveBeenCalledWith("repo-linux");

    // Subscriptions category.
    await user.click(within(nav).getByRole("button", { name: "订阅规则" }));
    await user.click(screen.getByRole("button", { name: "已启用" }));
    expect(onToggleSubscription).toHaveBeenCalledWith(SAMPLE_SUBS[0]);
    await user.type(screen.getByPlaceholderText("查询表达式或 PR 号"), "author:@me");
    await user.click(screen.getByRole("button", { name: "添加订阅" }));
    await waitFor(() => {
      expect(onCreateSubscription).toHaveBeenCalledWith({
        repo_id: "repo-linux",
        kind: "github_pr_query",
        query: "author:@me",
        enabled: true,
      });
    });
    await user.click(screen.getByRole("button", { name: "删除订阅 is:open label:riscv" }));
    expect(onDeleteSubscription).toHaveBeenCalledWith("sub-1");

    // Data & backup category.
    await user.click(within(nav).getByRole("button", { name: "数据与备份" }));
    await user.click(screen.getByRole("button", { name: "导出 JSON 备份" }));
    expect(onExportJson).toHaveBeenCalledTimes(1);

    // System category shows read-only daemon info.
    await user.click(within(nav).getByRole("button", { name: "守护进程与环境" }));
    expect(await screen.findByText("corantod 0.1.0")).toBeInTheDocument();
    expect(screen.getByText("127.0.0.1:3737")).toBeInTheDocument();
    expect(screen.getByText("已连接")).toBeInTheDocument();

    // Shortcuts category shows shared shortcut cheat sheet including Cmd/Ctrl+,.
    await user.click(within(nav).getByRole("button", { name: "快捷键" }));
    expect(screen.getByText("打开或切换设置页面")).toBeInTheDocument();
    expect(screen.getByText("⌘, / Ctrl+,")).toBeInTheDocument();
  });

  it("supports GitHub search prefill, local fork upstream confirmation, and opt-in mailing list toggles", async () => {
    const user = userEvent.setup();
    const mlRepo: RepositoryDto = {
      id: "repo-linux-ml",
      slug: "torvalds/linux",
      display_name: "Linux ML",
      protocol: "mailing_list",
      local_git_path: "/src/linux",
      created_at: 100,
      updated_at: 100,
    };
    const disabledSub: SubscriptionDto = {
      id: "sub-riscv-off",
      repo_id: "repo-linux-ml",
      kind: "lei_query",
      query: "l:linux-riscv.lists.infradead.org",
      enabled: false,
      created_at: 100,
      updated_at: 100,
    };

    let mailingListItems = [
      {
        id: "ml-linux-kernel",
        name: "linux-kernel",
        list_address: "linux-kernel@vger.kernel.org",
        description: "Linux kernel main development list (LKML).",
        kind: "lei_query",
        query_expr: "l:linux-kernel.vger.kernel.org",
        source: "catalog",
        subscribed: false,
      },
      {
        id: "ml-linux-riscv",
        name: "linux-riscv",
        list_address: "linux-riscv@lists.infradead.org",
        description: "Linux RISC-V architecture mailing list.",
        kind: "lei_query",
        query_expr: "l:linux-riscv.lists.infradead.org",
        source: "catalog",
        subscribed: false,
        subscription_id: "sub-riscv-off",
      },
    ];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.startsWith("/api/v1/onboarding/github-repos?q=llvm")) {
        return jsonResponse({
          query: "llvm",
          items: [
            {
              full_name: "llvm/llvm-project",
              name: "llvm-project",
              description: "The LLVM Project",
              url: "https://github.com/llvm/llvm-project",
              stargazers_count: 32000,
              is_private: false,
            },
          ],
        });
      }
      if (url === "/api/v1/onboarding/inspect-local-repo") {
        return jsonResponse({
          local_path: "/src/linux-fork",
          remotes: [
            {
              name: "origin",
              fetch_url: "git@github.com:alice/linux.git",
              github_slug: "alice/linux",
            },
          ],
          detected_slug: "alice/linux",
          upstream_slug: "torvalds/linux",
          is_fork: true,
          suggested_display_name: "linux",
          suggested_protocol: "github_pr",
          discovered_mailing_lists: [
            {
              id: "ml-linux-kernel",
              name: "linux-kernel",
              list_address: "linux-kernel@vger.kernel.org",
              description: "LKML",
              kind: "lei_query",
              query_expr: "l:linux-kernel.vger.kernel.org",
              source: "catalog",
              subscribed: false,
            },
          ],
        });
      }
      if (url === "/api/v1/repos/repo-linux-ml/mailing-lists") {
        return jsonResponse({
          repo_id: "repo-linux-ml",
          slug: "torvalds/linux",
          items: mailingListItems,
        });
      }
      if (url.endsWith("/mailing-lists")) {
        return jsonResponse({
          repo_id: "repo-linux",
          slug: "torvalds/linux",
          items: mailingListItems.map((i) => ({
            ...i,
            subscribed: false,
            subscription_id: undefined,
          })),
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({
      authenticated: true,
      wsConnected: true,
      settingsOpen: true,
      settingsSection: "repositories",
    });

    const onCreateRepo = vi.fn().mockResolvedValue(undefined);
    const onCreateSubscription = vi.fn().mockImplementation(async () => {
      mailingListItems = mailingListItems.map((item) =>
        item.id === "ml-linux-kernel"
          ? {
              ...item,
              subscribed: true,
              subscription_id: "sub-lkml-new",
            }
          : item,
      );
    });
    const onToggleSubscription = vi.fn().mockImplementation(async (sub: SubscriptionDto) => {
      mailingListItems = mailingListItems.map((item) =>
        item.subscription_id === sub.id
          ? { ...item, subscribed: !sub.enabled }
          : item,
      );
    });
    const onDeleteSubscription = vi.fn().mockResolvedValue(undefined);

    renderWithQuery(
      <SettingsPage
        repos={[SAMPLE_REPOS[0]!, mlRepo]}
        subscriptions={[disabledSub]}
        onCreateRepo={onCreateRepo}
        onDeleteRepo={vi.fn().mockResolvedValue(undefined)}
        onSyncRepo={vi.fn().mockResolvedValue(undefined)}
        onCreateSubscription={onCreateSubscription}
        onToggleSubscription={onToggleSubscription}
        onDeleteSubscription={onDeleteSubscription}
        onExportJson={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    // 1. GitHub search-to-prefill.
    await user.type(screen.getByLabelText("搜索 GitHub 仓库"), "llvm");
    await user.click(screen.getByRole("button", { name: "搜索 GitHub" }));
    const results = await screen.findByLabelText("GitHub 搜索结果");
    await user.click(within(results).getByText("llvm/llvm-project"));

    const slugInput = screen.getByPlaceholderText("Slug（如 torvalds/linux）");
    const nameInput = screen.getByPlaceholderText("显示名（如 Linux）");
    expect(slugInput).toHaveValue("llvm/llvm-project");
    expect(nameInput).toHaveValue("llvm-project");

    // 2. Local Git checkout upstream inspection + confirmation card.
    const pathInput = screen.getByPlaceholderText("可选本地 Git 路径");
    await user.type(pathInput, "/src/linux-fork");
    await user.click(screen.getByRole("button", { name: "检测上游" }));

    const inspectCard = await screen.findByLabelText("本地仓库检测结果");
    expect(within(inspectCard).getByText("alice/linux")).toBeInTheDocument();
    expect(within(inspectCard).getByText("torvalds/linux")).toBeInTheDocument();

    // Form values should not be overwritten until the user confirms/applies.
    expect(slugInput).toHaveValue("llvm/llvm-project");
    await user.click(within(inspectCard).getByRole("button", { name: "应用推荐配置" }));
    expect(slugInput).toHaveValue("torvalds/linux");
    expect(nameInput).toHaveValue("linux");

    await user.click(screen.getByRole("button", { name: "添加仓库" }));
    await waitFor(() => {
      expect(onCreateRepo).toHaveBeenCalledWith({
        slug: "torvalds/linux",
        display_name: "linux",
        protocol: "github_pr",
        local_git_path: "/src/linux-fork",
        pinned_slot: undefined,
      });
    });

    // 3. Opt-in discovered mailing lists in Subscriptions.
    const nav = screen.getByRole("navigation", { name: "设置导航" });
    await user.click(within(nav).getByRole("button", { name: "订阅规则" }));

    // Initially GitHub PR repo is selected -> hint shown & checkbox disabled.
    expect(
      await screen.findByText(/当前仓库为 GitHub PR 协议/),
    ).toBeInTheDocument();
    expect(
      screen.getByLabelText("订阅邮件列表 linux-kernel@vger.kernel.org"),
    ).toBeDisabled();

    // Switch to Mailing List repo -> checkboxes become enabled & never auto-subscribe.
    await user.selectOptions(
      screen.getByLabelText("选择要查看邮件列表的仓库"),
      "repo-linux-ml",
    );
    const lkmlCheckbox = await screen.findByLabelText(
      "订阅邮件列表 linux-kernel@vger.kernel.org",
    );
    const riscvCheckbox = screen.getByLabelText(
      "订阅邮件列表 linux-riscv@lists.infradead.org",
    );
    expect(lkmlCheckbox).not.toBeDisabled();
    expect(lkmlCheckbox).not.toBeChecked();
    expect(riscvCheckbox).not.toBeChecked();
    expect(onCreateSubscription).not.toHaveBeenCalled();

    // Toggle ON new discovered list -> creates subscription.
    await user.click(lkmlCheckbox);
    await waitFor(() => {
      expect(onCreateSubscription).toHaveBeenCalledWith({
        repo_id: "repo-linux-ml",
        kind: "lei_query",
        query: "l:linux-kernel.vger.kernel.org",
        enabled: true,
      });
    });

    // Toggle ON previously disabled list -> re-enables existing subscription.
    await user.click(riscvCheckbox);
    await waitFor(() => {
      expect(onToggleSubscription).toHaveBeenCalledWith(disabledSub);
    });

    // Manual custom subscription rule form remains available below.
    expect(screen.getByText("手动添加自定义订阅规则")).toBeInTheDocument();
  });

  it("edits an existing repository display name, local Git path, and pinned slot inline (#178)", async () => {
    const user = userEvent.setup();
    const onUpdateRepo = vi.fn().mockResolvedValue(undefined);

    renderWithQuery(
      <SettingsPage
        repos={[SAMPLE_REPOS[0]!]}
        subscriptions={[]}
        onCreateRepo={vi.fn().mockResolvedValue(undefined)}
        onUpdateRepo={onUpdateRepo}
        onDeleteRepo={vi.fn().mockResolvedValue(undefined)}
        onSyncRepo={vi.fn().mockResolvedValue(undefined)}
        onCreateSubscription={vi.fn().mockResolvedValue(undefined)}
        onToggleSubscription={vi.fn().mockResolvedValue(undefined)}
        onDeleteSubscription={vi.fn().mockResolvedValue(undefined)}
        onExportJson={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    await user.click(screen.getByRole("button", { name: `编辑 ${SAMPLE_REPOS[0]!.display_name}` }));
    const nameInput = screen.getByLabelText("编辑显示名称");
    const pathInput = screen.getByLabelText("编辑本地 Git 路径");
    const slotSelect = screen.getByLabelText("编辑固定槽位");

    await user.clear(nameInput);
    await user.type(nameInput, "Linux Mainline");
    await user.clear(pathInput);
    await user.type(pathInput, "/src/linux-mainline");
    await user.selectOptions(slotSelect, "2");
    await user.click(screen.getByRole("button", { name: "保存修改" }));

    await waitFor(() => {
      expect(onUpdateRepo).toHaveBeenCalledWith(SAMPLE_REPOS[0]!.id, {
        display_name: "Linux Mainline",
        local_git_path: "/src/linux-mainline",
        clear_local_git_path: false,
        pinned_slot: 2,
        clear_pinned_slot: false,
      });
    });
  });
});
