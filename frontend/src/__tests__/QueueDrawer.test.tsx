import { useState } from "react";
import {QueryClient,QueryClientProvider} from "@tanstack/react-query";
import {apiClient} from "../api/client";
import { createMemoryStorage } from "./memoryStorage";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QueueDrawer } from "../components/QueueDrawer";
import type {
  InboxItemSummaryDto,
  PinnedRepoTileDto,
  RepositoryDto,
} from "../generated";
import { orderQueueItems, useUiStore } from "../store/uiStore";
import {
  DEFAULT_QUEUE_FILTERS,
  filterAndSortInboxItems,
} from "../utils/inboxFilter";

const REPOS: RepositoryDto[] = [
  {
    id: "repo-coranto",
    slug: "acme/coranto",
    display_name: "Coranto",
    protocol: "github_pr",
    pinned_slot: 0,
    created_at: 100,
    updated_at: 100,
  },
  {
    id: "repo-linux",
    slug: "linux-riscv",
    display_name: "Linux",
    protocol: "mailing_list",
    pinned_slot: 1,
    created_at: 100,
    updated_at: 100,
  },
];

const TILES: PinnedRepoTileDto[] = [
  {
    slot: 0,
    repo_id: "repo-coranto",
    slug: "acme/coranto",
    display_name: "Coranto",
    protocol: "github_pr",
    to_review_count: 1,
    authored_count: 1,
    active_count: 2,
    snoozed_count: 0,
    archived_count: 0,
    muted_count: 0,
    failing_checks_count: 1,
    sync_status: "idle",
  },
];

const NOW = Math.floor(Date.now() / 1000);

const ITEMS: InboxItemSummaryDto[] = [
  {
    id: "pr-review",
    repo_id: "repo-coranto",
    repo_slug: "acme/coranto",
    repo_display_name: "Coranto",
    protocol: "github_pr",
    external_id: "pr:70",
    role: "to_review",
    title: "feat: auto-populate PR queues",
    author_name: "Alice",
    latest_revision: "abc1234",
    status: "open",
    triage_state: "inbox",
    pr_number: 70,
    is_draft: false,
    has_conflicts: false,
    review_decision: "REVIEW_REQUIRED",
    labels: ["backend", "enhancement", "ux", "extra-label"],
    additions: 120,
    deletions: 30,
    checks_state: "passing",
    checks_passed: 3,
    checks_total: 3,
    approval_count: 0,
    review_requested_for_me: true,
    message_or_comment_count: 2,
    created_at: NOW - 500,
    updated_at: NOW - 120,
  },
  {
    id: "pr-authored-draft",
    repo_id: "repo-coranto",
    repo_slug: "acme/coranto",
    repo_display_name: "Coranto",
    protocol: "github_pr",
    external_id: "pr:71",
    role: "authored",
    title: "alpha: draft fix with conflicts",
    author_name: "Me",
    latest_revision: "def5678",
    status: "draft",
    triage_state: "inbox",
    pr_number: 71,
    is_draft: true,
    has_conflicts: true,
    review_decision: "CHANGES_REQUESTED",
    labels: ["bug"],
    additions: 10,
    deletions: 5,
    checks_state: "failing",
    checks_passed: 1,
    checks_total: 2,
    approval_count: 1,
    review_requested_for_me: false,
    message_or_comment_count: 1,
    created_at: NOW - 100,
    updated_at: NOW - 600,
  },
  {
    id: "ml-watched",
    repo_id: "repo-linux",
    repo_slug: "linux-riscv",
    repo_display_name: "Linux",
    protocol: "mailing_list",
    external_id: "series:42",
    role: "watching",
    title: "riscv: cleanup timer irq",
    author_name: "Linus",
    latest_revision: "v2",
    status: "open",
    triage_state: "inbox",
    message_or_comment_count: 4,
    created_at: NOW - 900,
    updated_at: NOW - 300,
  },
];

function resetStore() {
  window.localStorage.clear();
  useUiStore.setState({
    selectedView: "all",
    triageFilter: "active",
    showArchived: false,
    selectedRepoId: null,
    selectedItemId: "pr-review",
    drawerCollapsed: false,
    searchQuery: "",
    queueSort: "updated",
    queueFilters: { ...DEFAULT_QUEUE_FILTERS },
    savedViews: [],
    activeSavedViewId: "builtin-all-active",
  });
}

function Harness({ onRefresh = vi.fn(), items = ITEMS }: { onRefresh?: () => void; items?: InboxItemSummaryDto[] }) {
  const [client]=useState(()=>new QueryClient());
  const searchQuery = useUiStore((s) => s.searchQuery);
  const queueFilters = useUiStore((s) => s.queueFilters);
  const queueSort = useUiStore((s) => s.queueSort);
  const selectedRepoId = useUiStore((s) => s.selectedRepoId);

  const scoped = selectedRepoId
    ? items.filter((i) => i.repo_id === selectedRepoId)
    : items;
  const visible = filterAndSortInboxItems(
    scoped,
    searchQuery,
    queueFilters,
    queueSort,
  );

  return (
    <QueryClientProvider client={client}><QueueDrawer
      tiles={TILES}
      repos={REPOS}
      items={visible}
      total={visible.length}
      isLoading={false}
      isSyncing={false}
      errorMessage={null}
      onTriage={() => {}}
      onRefresh={onRefresh}
    /></QueryClientProvider>
  );
}

describe("QueueDrawer rich PR inbox UX", () => {
  const origStorageDesc = Object.getOwnPropertyDescriptor(
    window,
    "localStorage",
  );

  beforeEach(() => {
    Object.defineProperty(window, "localStorage", {
      value: createMemoryStorage(),
      configurable: true,
      writable: true,
    });
    resetStore();
    vi.spyOn(apiClient, "storage").mockResolvedValue(REPOS.map((repo, i) => ({
      repo_id: repo.id, git_bytes: 1_000_000_000, cache_bytes: 250_000_000, index_bytes: 0,
      artifact_bytes: 100_000_000, worktree_bytes: 400_000_000, metadata_bytes: 500_000, worktree_count: i + 1,
      measured_at: 1000, partial: false,
    })));
    vi.spyOn(apiClient,"cachedPrPage").mockResolvedValue(null);
    vi.spyOn(apiClient,"cachedPrLabels").mockResolvedValue([]);
    vi.spyOn(apiClient,"loadPrPage").mockResolvedValue({count:20,next:"next",total:35,cached:false,limited:false});
    vi.spyOn(apiClient,"prLabels").mockResolvedValue([{name:"clang:frontend",color:"3388dd",local_count:7}]);
  });

  it("opens AI usage directly from the queue footer", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.click(screen.getByRole("button", { name: "AI 用量" }));
    expect(useUiStore.getState()).toMatchObject({ settingsOpen: true, settingsSection: "usage" });
    useUiStore.setState({ settingsOpen: false, settingsSection: "repositories" });
  });

  it("scopes the storage estimate and dismisses details without moving the queue", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const bar = await screen.findByRole("button", { name: /项目存储 · 全部仓库 · 3.5 GB/ });
    expect(bar).toHaveAttribute("aria-expanded", "false");
    await user.click(bar);
    const details = screen.getByRole("dialog", { name: "存储明细" });
    expect(bar).toHaveAttribute("aria-controls", details.id);
    expect(bar).toHaveAttribute("aria-expanded", "true");
    await user.tab();
    expect(within(details).getByRole("button", { name: "管理存储" })).toHaveFocus();
    expect(screen.getByLabelText("存储明细")).toHaveTextContent("3 个");
    expect(screen.getByLabelText("存储明细")).toHaveTextContent("构建产物");
    expect(screen.getByLabelText("存储明细")).toHaveTextContent("200 MB");
    await user.keyboard("{Escape}");
    expect(screen.queryByLabelText("存储明细")).toBeNull();
    expect(bar).toHaveFocus();
    await user.click(screen.getByRole("button", { name: "仓库范围" }));
    await user.click(within(screen.getByRole("dialog", { name: "仓库范围" })).getByRole("button", { name: "Coranto" }));
    await user.click(await screen.findByRole("button", {name:/项目存储 · acme\/coranto · 1.75 GB/}));
    expect(screen.getByLabelText("存储明细")).toHaveTextContent("500 KB");
    expect(screen.getByLabelText("存储明细")).toHaveTextContent("<0.1%");
    await user.click(screen.getByLabelText("仓库范围"));
    expect(screen.queryByLabelText("存储明细")).toBeNull();
    expect(apiClient.storage).toHaveBeenCalledTimes(1);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    if (origStorageDesc) {
      Object.defineProperty(window, "localStorage", origStorageDesc);
    }
  });

  it("dismisses queue popovers on Escape and outside interaction", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.click(screen.getByLabelText("筛选"));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByLabelText("筛选")).toHaveFocus();
    await user.click(screen.getByLabelText("视图"));
    await user.click(screen.getByLabelText("检索收件箱"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("renders a single timeline with rich PR metadata while keeping mailing list rows clean", () => {
    render(<Harness />);

    const listbox = screen.getByRole("listbox", { name: "补丁与 PR 队列" });
    expect(within(listbox).queryByText(/^(待我评审|我提交的|关注)$/)).toBeNull();
    const rows = within(listbox).getAllByRole("option");
    expect(rows).toHaveLength(3);
    expect(rows[0]).toHaveTextContent(ITEMS[0]!.title);
    expect(rows[1]).toHaveTextContent(ITEMS[2]!.title);
    expect(rows[2]).toHaveTextContent(ITEMS[1]!.title);

    // PR #70 rich row status
    const pr70 = within(listbox)
      .getAllByRole("option")
      .find((el) => el.textContent?.includes("#70"))!;
    expect(pr70).toHaveTextContent("Alice");
    expect(pr70).toHaveTextContent("acme/coranto");
    expect(pr70).toHaveTextContent("Checks passing 3/3");
    expect(pr70).toHaveTextContent("待评审");
    expect(pr70).toHaveTextContent("+120");
    expect(pr70).toHaveTextContent("-30");
    expect(pr70).toHaveTextContent("backend");
    expect(pr70).toHaveTextContent("+1"); // 4th label overflow

    // PR #71 draft + conflict + failing checks + changes requested
    const pr71 = within(listbox)
      .getAllByRole("option")
      .find((el) => el.textContent?.includes("#71"))!;
    expect(pr71).toHaveTextContent("Draft");
    expect(pr71).toHaveTextContent("冲突");
    expect(pr71).toHaveTextContent("Checks failing 1/2");
    expect(pr71).toHaveTextContent("需要修改");

    // Mailing list row stays compact without PR badges
    const mlRow = within(listbox)
      .getAllByRole("option")
      .find((el) => el.textContent?.includes("riscv: cleanup timer irq"))!;
    expect(mlRow).not.toHaveTextContent("Checks");
    expect(mlRow).not.toHaveTextContent("Draft");
    expect(mlRow).not.toHaveTextContent("冲突");
  });

  it("keeps the server order when personal PRs appear in the all inbox", () => {
    const watching: InboxItemSummaryDto = {
      ...ITEMS[0]!, id: "watched-pr", role: "watching", review_requested_for_me: false,
    };
    const client = new QueryClient();
    const drawer = (items: InboxItemSummaryDto[]) => (
      <QueryClientProvider client={client}>
        <QueueDrawer tiles={TILES} repos={REPOS} items={items} total={items.length}
          isLoading={false} isSyncing={false} errorMessage={null} onTriage={vi.fn()} onRefresh={vi.fn()} />
      </QueryClientProvider>
    );
    const view = render(drawer([watching]));
    expect(within(screen.getByRole("listbox")).getByRole("option")).toHaveTextContent(watching.title);
    expect(screen.queryByText(/其他 PR|仓库 PR/)).toBeNull();
    const items = [watching, ITEMS[1]!];
    expect(orderQueueItems(items, "active", "all")).toEqual(items);
    view.rerender(drawer(items));
    expect(screen.queryByText(/仓库 PR|我提交的/)).toBeNull();
    expect(within(screen.getByRole("listbox")).getAllByRole("option")[0]).toHaveTextContent(watching.title);
  });

  it("filters with search qualifiers (label:, is:draft, checks:failing)", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const search = screen.getByLabelText("检索收件箱");

    await user.type(search, "label:bug is:draft checks:failing");
    const listbox = screen.getByRole("listbox", { name: "补丁与 PR 队列" });
    const options = within(listbox).getAllByRole("option");
    expect(options).toHaveLength(1);
    expect(options[0]).toHaveTextContent("#71");

    await user.click(screen.getByLabelText("清空检索"));
    expect(within(listbox).getAllByRole("option")).toHaveLength(3);
  });

  it("navigates priority sorts and preserves daemon order across roles", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const trigger = screen.getByLabelText("排序");
    await user.click(trigger);
    expect(screen.getByRole("menuitemradio", { checked: true })).toHaveFocus();
    await user.keyboard("{ArrowUp}{Enter}");
    expect(useUiStore.getState().queueSort).toBe("attention");
    expect(trigger).toHaveFocus();
    await user.click(trigger);
    await user.keyboard("{Home}");
    expect(screen.getByRole("menuitemradio", { name: "合并就绪度" })).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger).toHaveFocus();
    const ranked = [...ITEMS].reverse();
    expect(orderQueueItems(ranked, "active", "all", "readiness")).toEqual(ranked);
  });

  it("supports sorting, filter popover with active count badge, and clear-all", async () => {
    const user = userEvent.setup();
    render(<Harness />);

    // Sort by title
    await user.click(screen.getByLabelText("排序"));
    await user.click(screen.getByRole("menuitemradio", { name: "标题" }));
    expect(useUiStore.getState().queueSort).toBe("title");

    // Open filter popover and apply 2 filters
    await user.click(screen.getByLabelText("筛选"));
    const dialog = screen.getByRole("dialog", { name: "筛选条件" });
    await user.selectOptions(within(dialog).getByLabelText("CI 检查"), "passing");
    await user.selectOptions(within(dialog).getByLabelText("草稿状态"), "ready");

    expect(screen.getByLabelText("已启用 2 个筛选")).toHaveTextContent("2");
    const listbox = screen.getByRole("listbox", { name: "补丁与 PR 队列" });
    expect(within(listbox).getAllByRole("option")).toHaveLength(1);
    expect(within(listbox).getAllByRole("option")[0]).toHaveTextContent("#70");

    // Clear all filters
    await user.click(within(dialog).getByRole("button", { name: "清空筛选" }));
    expect(screen.queryByLabelText("已启用 2 个筛选")).not.toBeInTheDocument();
    expect(within(listbox).getAllByRole("option")).toHaveLength(3);
  });

  it("saves, applies, and deletes custom views persisted in localStorage", async () => {
    const user = userEvent.setup();
    render(<Harness />);

    await user.type(screen.getByLabelText("检索收件箱"), "is:draft");
    await user.click(screen.getByLabelText("视图"));
    const dialog = screen.getByRole("dialog", { name: "保存的视图" });
    await user.type(within(dialog).getByLabelText("新视图名称"), "我的草稿");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));

    const stored = window.localStorage.getItem("coranto.savedInboxViews.v1");
    expect(stored).toContain("我的草稿");

    // Change search, then re-apply saved view
    useUiStore.getState().setSearchQuery("");
    await user.click(screen.getByLabelText("视图"));
    const reopened = screen.getByRole("dialog", { name: "保存的视图" });
    await user.click(within(reopened).getByRole("button", { name: "我的草稿" }));
    expect(useUiStore.getState().searchQuery).toBe("is:draft");

    // Delete saved view
    await user.click(screen.getByLabelText("视图"));
    const reopened2 = screen.getByRole("dialog", { name: "保存的视图" });
    await user.click(within(reopened2).getByLabelText("删除视图 我的草稿"));
    expect(useUiStore.getState().savedViews).toHaveLength(0);
  });

  it("groups personal rows in keyboard order and lets each section collapse independently", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ selectedView: "involved" });
    render(<Harness />);
    const queue = within(screen.getByRole("region", { name: "补丁与 PR 队列" }));
    const groups = queue.getAllByRole("listbox");
    expect(groups.map(group => group.getAttribute("aria-label"))).toEqual([
      "草稿", "请求我评审", "我参与的",
    ]);
    const rows = queue.getAllByRole("option");
    expect(rows).toHaveLength(3);
    expect(rows[0]).toHaveTextContent(ITEMS[1]!.title);
    expect(rows[1]).toHaveTextContent(ITEMS[0]!.title);
    expect(rows[2]).toHaveTextContent(ITEMS[2]!.title);
    const toggle = queue.getByRole("button", { name: /我创建的/ });
    await user.click(toggle);
    expect(groups[0]).not.toBeVisible();
    expect(groups[1]).toBeVisible();
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);
    expect(groups[0]).toBeVisible();
  });

  it("orders ready PRs first, remembers both folds and reveals a selected draft", async () => {
    const user = userEvent.setup();
    const ready = { ...ITEMS[0]!, id: "ready", role: "authored" as const, updated_at: NOW - 800 };
    const items = [...ITEMS, ready];
    useUiStore.setState({ selectedView: "involved" });
    expect(orderQueueItems(items, "active", "involved").map(i => i.id)).toEqual([
      "ready", "pr-authored-draft", "pr-review", "ml-watched",
    ]);
    const view = render(<Harness items={items} />);
    const authored = () => within(screen.getByRole("group", { name: "我创建的" }));
    const toggle = (name: RegExp) => authored().getByRole("button", { name });
    const rows = authored().getAllByRole("option");
    expect(rows[0]).toHaveTextContent(ready.title);
    expect(rows[1]).not.toHaveTextContent("Draft");
    await user.click(toggle(/草稿/));
    expect(authored().getAllByRole("option")).toHaveLength(1);
    await user.click(toggle(/已就绪/));
    view.unmount();
    render(<Harness items={items} />);
    expect(authored().queryAllByRole("option")).toHaveLength(0);
    act(() => useUiStore.getState().setSelectedItemId("pr-authored-draft"));
    expect(toggle(/草稿/)).toHaveAttribute("aria-expanded", "true");
    expect(toggle(/已就绪/)).toHaveAttribute("aria-expanded", "false");
    expect(authored().getByRole("option")).toHaveTextContent(ITEMS[1]!.title);
  });

  it("keeps authored rows flat without drafts and preserves other groups' draft badges", () => {
    useUiStore.setState({ selectedView: "involved" });
    render(<Harness items={[
      { ...ITEMS[0]!, role: "authored" },
      { ...ITEMS[1]!, role: "to_review" },
    ]} />);
    expect(screen.getByRole("listbox", { name: "我创建的" })).toHaveTextContent(ITEMS[0]!.title);
    expect(screen.getByRole("listbox", { name: "请求我评审" })).toHaveTextContent("Draft");
  });

  it("resizes adjacent personal groups, remembers the split and restores equal heights", async () => {
    const user = userEvent.setup();
    useUiStore.setState({ selectedView: "involved" });
    const view = render(<Harness />);
    const first = () => screen.getByRole("separator", { name: /调整「我创建的」/ });
    first().focus();
    await user.keyboard("{ArrowDown}");
    expect(first()).toHaveAttribute("aria-valuenow", "55");
    view.unmount();
    render(<Harness />);
    expect(first()).toHaveAttribute("aria-valuenow", "55");
    await user.dblClick(first());
    expect(first()).toHaveAttribute("aria-valuenow", "50");
    await user.click(screen.getByRole("button", { name: /请求我评审/ }));
    expect(first()).toHaveAccessibleName("调整「我创建的」与「我参与的」高度");
  });

  it("prioritizes ownership over requests and preserves the order within each group", () => {
    const items = [
      ITEMS[2]!,
      { ...ITEMS[0]!, role: "watching" as const },
      { ...ITEMS[1]!, review_requested_for_me: true },
      { ...ITEMS[0]!, id: "second" },
    ];
    expect(orderQueueItems(items, "active", "involved").map(item => item.id)).toEqual([
      "pr-authored-draft", "pr-review", "second", "ml-watched",
    ]);
  });

  it("uses each repository's cached label color without fetching GitHub", async () => {
    const second = { ...REPOS[0]!, id: "other", slug: "acme/other" };
    const items = [ITEMS[0]!, { ...ITEMS[0]!, id: "other-pr", repo_id: second.id }];
    vi.mocked(apiClient.cachedPrLabels).mockImplementation(async id => [
      { name: "backend", color: id === second.id ? "ffffff" : "123abc", local_count: 1 },
    ]);
    render(
      <QueryClientProvider client={new QueryClient()}>
        <QueueDrawer tiles={TILES} repos={[REPOS[0]!, second]} items={items} total={2}
          isLoading={false} isSyncing={false} errorMessage={null} onTriage={vi.fn()} onRefresh={vi.fn()} />
      </QueryClientProvider>,
    );
    const badges = screen.getAllByTitle("backend");
    await waitFor(() => expect(badges[0]?.firstElementChild).toHaveStyle({ backgroundColor: "#123abc" }));
    expect(badges[1]?.firstElementChild).toHaveStyle({ backgroundColor: "#ffffff" });
    expect(apiClient.prLabels).not.toHaveBeenCalled();
  });

  it("prewarms SQLite and shows stale labels and totals while GitHub is pending", async () => {
    const user = userEvent.setup();
    vi.mocked(apiClient.cachedPrLabels).mockResolvedValue([{ name: "offline", color: "c0ffee", local_count: 9 }]);
    vi.mocked(apiClient.cachedPrPage).mockResolvedValue({count: 20, next: "more", total: 420, cached: true, limited: false});
    vi.mocked(apiClient.loadPrPage).mockImplementation(() => new Promise(() => {}));
    vi.mocked(apiClient.prLabels).mockImplementation(() => new Promise(() => {}));
    useUiStore.setState({ selectedRepoId: "repo-coranto", selectedView: "all" });
    render(<Harness />);
    expect(await screen.findByText(/GitHub · 420 个 PR/)).toBeVisible();
    expect(apiClient.cachedPrLabels).toHaveBeenCalledTimes(1);
    await user.click(screen.getByLabelText("筛选"));
    expect(apiClient.prLabels).not.toHaveBeenCalled();
    await user.click(screen.getByLabelText("标签筛选"));
    await user.type(screen.getByLabelText("搜索标签"), "off");
    expect(screen.getByRole("button", {name:/offline 9/})).toBeVisible();
    expect(screen.queryByText("正在同步标签…")).toBeNull();
    expect(apiClient.prLabels).toHaveBeenCalledTimes(1);
  });

  it("searches cached labels locally and applies only checked names", async () => {
    const user = userEvent.setup();
    vi.mocked(apiClient.prLabels).mockResolvedValue([
      { name: "backend", color: "123abc", local_count: 7 },
      { name: "enhancement", color: "abc123", local_count: 3 },
    ]);
    useUiStore.setState({ selectedRepoId: "repo-coranto", selectedView: "involved" });
    render(<Harness />);
    await user.click(screen.getByLabelText("筛选"));
    await user.click(screen.getByLabelText("标签筛选"));
    const search = screen.getByLabelText("搜索标签");
    await user.type(search, "BACK");
    expect(useUiStore.getState().queueFilters.labels).toEqual([]);
    const menu = within(screen.getByRole("dialog", { name: "选择标签" }));
    expect(menu.queryByText("enhancement")).toBeNull();
    expect(menu.getByText("7")).toBeVisible();
    expect(menu.getByText("backend").previousElementSibling).toHaveStyle({ backgroundColor: "#123abc" });
    await user.click(menu.getByText("backend"));
    expect(screen.getByTitle("backend").firstElementChild).toHaveStyle({ backgroundColor: "#123abc" });
    await user.clear(search);
    await user.click(menu.getByText("enhancement"));
    expect(useUiStore.getState().queueFilters.labels).toEqual(["backend", "enhancement"]);
    expect(screen.getAllByRole("option").filter(o => o.getAttribute("aria-selected") !== null)).toHaveLength(1);
    await user.click(menu.getByLabelText("关闭标签列表"));
    await user.click(screen.getByLabelText("筛选"));
    await user.click(screen.getByLabelText("筛选"));
    await user.click(screen.getByLabelText("标签筛选"));
    expect(apiClient.prLabels).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: /backend 7/ })).toHaveAttribute("aria-pressed", "true");
    await user.click(screen.getByText("清空已选 (2)"));
    expect(useUiStore.getState().queueFilters.labels).toEqual([]);
  });

  it("loads a remote cursor only on demand and resets after changing filters",async()=>{
    const user=userEvent.setup();
    render(<Harness/>);
    await user.click(screen.getByRole("button", { name: "仓库范围" }));
    await user.click(within(screen.getByRole("dialog", { name: "仓库范围" })).getByRole("button", { name: "Coranto" }));
    await user.click(await screen.findByText("加载更多"));
    expect(apiClient.loadPrPage).toHaveBeenLastCalledWith("repo-coranto",expect.objectContaining({cursor:"next"}),expect.anything());
    await user.click(screen.getByLabelText("筛选"));
    await user.click(screen.getByLabelText("标签筛选"));
    await user.click(await screen.findByText("clang:frontend"));
    await user.keyboard("{Escape}");
    await user.click(screen.getByLabelText("排序"));
    await user.click(screen.getByRole("menuitemradio", { name: "最早创建" }));
    const status = await screen.findByTitle("本次查询已加载 20 条");
    expect(status).toHaveTextContent("GitHub · 35 个 PR");
    expect(status).not.toHaveTextContent("缓存");
    expect(apiClient.loadPrPage).toHaveBeenLastCalledWith("repo-coranto",expect.objectContaining({cursor:null,sort:"oldest",labels:["clang:frontend"]}),expect.anything());
  });

  it("switches repo scope and triggers one-click refresh", async () => {
    const user = userEvent.setup();
    const onRefresh = vi.fn();
    render(<Harness onRefresh={onRefresh} />);

    await user.click(screen.getByRole("button", { name: "仓库范围" }));
    await user.click(within(screen.getByRole("dialog", { name: "仓库范围" })).getByRole("button", { name: "Coranto" }));
    expect(useUiStore.getState().selectedRepoId).toBe("repo-coranto");
    const listbox = screen.getByRole("listbox", { name: "补丁与 PR 队列" });
    expect(within(listbox).getAllByRole("option")).toHaveLength(2);

    await user.click(screen.getByRole("button", { name: "仓库范围" }));
    await user.click(within(screen.getByRole("dialog", { name: "仓库范围" })).getByRole("button", { name: "全部仓库" }));
    expect(useUiStore.getState().selectedRepoId).toBeNull();
    expect(within(listbox).getAllByRole("option")).toHaveLength(3);

    await user.click(screen.getByLabelText("刷新队列"));
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });
});
