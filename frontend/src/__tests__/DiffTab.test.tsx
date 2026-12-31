import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import {
  decodeDiffContextResponse,
  decodeRangeDiffResponse,
  decodeSetFileViewedResponse,
} from "../api/decoders";
import type {
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
} from "../generated";
import { useMarginStore } from "../store/marginStore";
import { useUiStore } from "../store/uiStore";
import { buildFileDirectoryTree, buildSplitRows, flattenDiffRows } from "../utils/diffLayout";
import { detectShikiLanguage } from "../utils/shiki";

const PR_ITEM: InboxItemSummaryDto = {
  id: "pr-diff-1",
  repo_id: "repo-1",
  repo_slug: "example/repo",
  repo_display_name: "Repo",
  protocol: "github_pr",
  external_id: "pr:12",
  role: "to_review",
  title: "Refactor diff viewer",
  author_name: "grace",
  latest_revision: "sha-v2",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 1,
  created_at: 100,
  updated_at: 300,
};

const MULTI_FILE_DIFF: ItemDiffResponse = {
  item_id: "pr-diff-1",
  protocol: "github_pr",
  revision: "sha-v2",
  available_revisions: ["sha-v1", "sha-v2"],
  total_additions: 3,
  total_deletions: 2,
  viewed_count: 1,
  files: [
    {
      old_path: "crates/core/src/lib.rs",
      new_path: "crates/core/src/lib.rs",
      display_path: "crates/core/src/lib.rs",
      status: "modified",
      additions: 2,
      deletions: 1,
      viewed: false,
      hunks: [
        {
          header: "@@ -10,3 +10,4 @@",
          old_start: 10,
          old_lines: 3,
          new_start: 10,
          new_lines: 4,
          lines: [
            { kind: "context", old_line: 10, new_line: 10, content: "fn run() {", no_newline_at_eof: false },
            { kind: "deletion", old_line: 11, content: "  old_call();", no_newline_at_eof: false },
            { kind: "addition", new_line: 11, content: "  new_call();", no_newline_at_eof: false },
            { kind: "addition", new_line: 12, content: "  extra_call();", no_newline_at_eof: false },
            { kind: "context", old_line: 12, new_line: 13, content: "}", no_newline_at_eof: false },
          ],
        },
      ],
    },
    {
      old_path: "docs/notes.md",
      new_path: "docs/notes.md",
      display_path: "docs/notes.md",
      status: "modified",
      additions: 1,
      deletions: 1,
      viewed: true,
      hunks: [
        {
          header: "@@ -5,2 +5,2 @@",
          old_start: 5,
          old_lines: 2,
          new_start: 5,
          new_lines: 2,
          lines: [
            { kind: "deletion", old_line: 5, content: "Old note", no_newline_at_eof: false },
            { kind: "addition", new_line: 5, content: "New note", no_newline_at_eof: false },
          ],
        },
      ],
    },
  ],
};

const PR_DETAIL: ItemDetailResponse = {
  item: PR_ITEM,
  mail_message_count: 0,
  pr_comment_count: 1,
  pr_check_count: 0,
  navigation_targets: [
    { id: "crates/core/src/lib.rs", label: "crates/core/src/lib.rs", subtitle: "+2 -1", file_path: "crates/core/src/lib.rs" },
    { id: "docs/notes.md", label: "docs/notes.md", subtitle: "+1 -1", file_path: "docs/notes.md" },
  ],
};

const PR_DISCUSSION: ItemDiscussionResponse = {
  item_id: "pr-diff-1",
  protocol: "github_pr",
  messages: [
    {
      id: "c-1",
      depth: 0,
      author_name: "bob",
      author_login: "bob",
      body: "Check docs/notes.md:5 please.",
      sent_at: 200,
      revision: "sha-v2",
      is_reply: false,
      is_resolved: false,
      is_outdated: false,
      file_refs: [{ path: "docs/notes.md", start_line: 5 }],
    },
  ],
};

class MockWebSocket {
  static readonly OPEN = 1;
  static instances: MockWebSocket[] = [];
  readyState = MockWebSocket.OPEN;
  private listeners = new Map<string, Array<(ev: { data?: string }) => void>>();
  constructor() {
    MockWebSocket.instances.push(this);
  }
  addEventListener(type: string, cb: (ev: { data?: string }) => void) {
    const list = this.listeners.get(type) ?? [];
    list.push(cb);
    this.listeners.set(type, list);
  }
  emit(type: string, ev: { data?: string } = {}) {
    for (const cb of this.listeners.get(type) ?? []) {
      cb(ev);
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

function renderApp() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  );
}

describe("Diff utilities and decoders", () => {
  it("validates context, range-diff, and viewed response schemas strictly", () => {
    const ctx = decodeDiffContextResponse({
      available: true,
      item_id: "i1",
      revision: "v1",
      file_path: "a.rs",
      side: "new",
      start_line: 1,
      end_line: 2,
      has_more: false,
      lines: [{ line_number: 1, content: "let x = 1;" }],
    });
    expect(ctx.available).toBe(true);
    expect(() => decodeDiffContextResponse({ available: "yes" })).toThrow();

    const rd = decodeRangeDiffResponse({
      available: false,
      item_id: "i1",
      from_revision: "v1",
      to_revision: "v2",
      entries: [],
      raw_output: "",
      unavailable_reason: "missing_git_objects",
      unavailable_message: "missing objects",
    });
    expect(rd.unavailable_reason).toBe("missing_git_objects");

    const viewed = decodeSetFileViewedResponse({
      item_id: "i1",
      revision: "v2",
      file_path: "a.rs",
      viewed: true,
      updated_at: 123,
    });
    expect(viewed.viewed).toBe(true);
  });

  it("builds nested directory tree, split row pairs, and detects Shiki languages", () => {
    const tree = buildFileDirectoryTree(MULTI_FILE_DIFF.files);
    expect(tree.map((n) => n.name)).toEqual(["crates", "docs"]);

    const pairs = buildSplitRows(MULTI_FILE_DIFF.files[0]!.hunks[0]!.lines);
    // context, (del 11 vs add 11), (spacer vs add 12), context
    expect(pairs).toHaveLength(4);
    expect(pairs[1]?.left?.line.old_line).toBe(11);
    expect(pairs[1]?.right?.line.new_line).toBe(11);
    expect(pairs[2]?.left).toBeNull();
    expect(pairs[2]?.right?.line.new_line).toBe(12);

    expect(detectShikiLanguage("crates/core/src/lib.rs")).toBe("rust");
    expect(detectShikiLanguage("arch/riscv/tlbflush.c")).toBe("c");
    expect(detectShikiLanguage("llvm/test/tools/llubi/controlflow.ll")).toBe("llvm");
    expect(detectShikiLanguage("llvm/test/MC/test.s")).toBe("asm");
    expect(detectShikiLanguage("llvm/CMakeLists.txt")).toBe("cmake");
    expect(detectShikiLanguage("README.unknownext")).toBeNull();
  });
});

describe("DiffTab virtualized viewer (M1.6b)", () => {
  beforeEach(() => {
    MockWebSocket.instances = [];
    vi.stubGlobal("WebSocket", MockWebSocket);
    apiClient.setCsrfToken(null);
    useMarginStore.getState().resetAll();
    useUiStore.setState({
      selectedView: "all",
      triageFilter: "active",
      showArchived: false,
      selectedRepoId: null,
      selectedItemId: PR_ITEM.id,
      activePatchIndex: 0,
      pendingExplicitNav: null,
      activeTab: "diff",
      diffViewMode: "unified",
      lastCodeViewMode: "unified",
      fileTreeCollapsed: false,
      pendingCodeJump: null,
      codeJumpNotice: null,
      replyTarget: null,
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

  it("renders file tree, toggles Viewed with CSRF, switches Unified/Split/range-diff, and expands context", async () => {
    const user = userEvent.setup();
    const viewedCalls: Array<{ csrf: string | null; body: unknown }> = [];
    let rangeAvailable = true;
    let expandCount = 0;

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";

      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "diff-csrf", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff/context")) {
        expandCount += 1;
        if (expandCount === 1) {
          return jsonResponse({
            available: true,
            item_id: "pr-diff-1",
            revision: "sha-v2",
            file_path: "crates/core/src/lib.rs",
            side: "new",
            start_line: 9,
            end_line: 9,
            has_more: false,
            lines: [{ line_number: 9, content: "// expanded top context" }],
          });
        }
        return jsonResponse({
          available: false,
          item_id: "pr-diff-1",
          revision: "sha-v2",
          file_path: "crates/core/src/lib.rs",
          side: "new",
          start_line: 14,
          end_line: 14,
          has_more: false,
          lines: [],
          unavailable_reason: "local_repo_unset",
          unavailable_message: "no local git path",
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/range-diff")) {
        if (rangeAvailable) {
          rangeAvailable = false;
          return jsonResponse({
            available: true,
            item_id: "pr-diff-1",
            from_revision: "sha-v1",
            to_revision: "sha-v2",
            entries: [
              {
                old_index: 1,
                old_sha: "aaaaaaa",
                new_index: 1,
                new_sha: "bbbbbbb",
                status: "modified",
                title: "Refactor diff viewer",
                raw_diff: "@@ -1 +1 @@\n-old\n+new",
              },
            ],
            raw_output: "",
          });
        }
        return jsonResponse({
          available: false,
          item_id: "pr-diff-1",
          from_revision: "sha-v1",
          to_revision: "sha-v2",
          entries: [],
          raw_output: "",
          unavailable_reason: "missing_git_objects",
          unavailable_message: "commit not found locally",
        });
      }
      if (url === "/api/v1/items/pr-diff-1/viewed" && method === "PUT") {
        viewedCalls.push({
          csrf: new Headers(init?.headers).get("X-Coranto-Csrf"),
          body: typeof init?.body === "string" ? JSON.parse(init.body) : null,
        });
        return jsonResponse({
          item_id: "pr-diff-1",
          revision: "sha-v2",
          file_path: "crates/core/src/lib.rs",
          viewed: true,
          updated_at: 400,
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();

    // Directory tree & initial viewed progress (1 / 2).
    const tree = await screen.findByLabelText("改动文件树");
    expect(within(tree).getByText("crates")).toBeInTheDocument();
    expect(within(tree).getByText("lib.rs")).toBeInTheDocument();
    expect(screen.getByLabelText("已阅进度")).toHaveTextContent("已阅 1 / 2");

    const divider = screen.getByRole("separator", { name: "文件树宽度" });
    const initialWidth = Number(divider.getAttribute("aria-valuenow"));
    divider.focus();
    await user.keyboard("{ArrowRight}");
    expect(divider).toHaveAttribute("aria-valuenow", String(initialWidth + 16));
    await user.keyboard("{Home}");
    expect(divider).toHaveAttribute("aria-valuenow", String(initialWidth));

    // Viewed file `docs/notes.md` starts collapsed; `lib.rs` is expanded.
    expect(screen.queryByText("New note")).not.toBeInTheDocument();
    // Syntax highlighting splits each source line across token spans.
    const hasCode = (text: string) => (_: string, node: Element | null) =>
      node?.tagName === "SPAN" && node.textContent?.trim() === text && node.childElementCount > 0;
    expect(screen.getByText(hasCode("old_call();"))).toBeInTheDocument();

    // Top context expansion is capped to lines 1..9 (9 lines above hunk starting at 10);
    // bottom context shows inline unavailable notice.
    await user.click(screen.getByRole("button", { name: "向上展开 9 行" }));
    expect(await screen.findByText("// expanded top context")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "向下展开 20 行" }));
    expect(await screen.findByRole("status")).toHaveTextContent("未配置本地 Git 仓库路径");

    // A narrow Split workspace borrows the queue width only until we leave Split.
    const media = new EventTarget();
    vi.stubGlobal("matchMedia", () => Object.assign(media, { matches: true }));
    expect(screen.getByLabelText("队列抽屉")).toBeInTheDocument();
    const modeGroup = screen.getByRole("group", { name: "Diff 视图模式" });
    await user.click(within(modeGroup).getByRole("button", { name: "Split" }));
    expect(screen.getByText(hasCode("extra_call();"))).toBeInTheDocument();
    expect(screen.queryByLabelText("队列抽屉")).not.toBeInTheDocument();
    await user.click(within(modeGroup).getByRole("button", { name: "Unified" }));

    expect(screen.getByLabelText("队列抽屉")).toBeInTheDocument();

    // Deletion-before-addition ordering in Unified.
    const kinds = Array.from(document.querySelectorAll("[data-line-kind]")).map((el) =>
      el.getAttribute("data-line-kind"),
    );
    expect(kinds).toEqual(["context", "deletion", "addition", "addition", "context"]);

    // Toggle Viewed checkbox sends CSRF-protected PUT and updates progress counter.
    await user.click(screen.getByRole("checkbox", { name: "标记 crates/core/src/lib.rs 已阅" }));
    await waitFor(() => {
      expect(viewedCalls).toHaveLength(1);
    });
    expect(viewedCalls[0]?.csrf).toBe("diff-csrf");
    expect(viewedCalls[0]?.body).toEqual({
      revision: "sha-v2",
      file_path: "crates/core/src/lib.rs",
      viewed: true,
    });

    // Switch to range-diff mode: renders entry first, then unavailable notice on revision change.
    await user.click(within(modeGroup).getByRole("button", { name: "range-diff" }));
    expect(await screen.findByText(/有改动/)).toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText("range-diff 旧版本"), "sha-v2");
    expect(await screen.findByLabelText("range-diff 不可用")).toHaveTextContent(
      "本地缺少所需的 Git 对象",
    );
  });

  it("auto-expands a viewed/collapsed file when jumping from Discussion and flashes the exact line", async () => {
    const user = userEvent.setup();
    const scrollSpy = vi.fn();
    Element.prototype.scrollIntoView = scrollSpy;
    useUiStore.setState({ activeTab: "thread" });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    const jumpBtns = await screen.findAllByRole("button", { name: "docs/notes.md:5" });
    await user.click(jumpBtns[0]!);

    // Viewed/collapsed `docs/notes.md` is auto-expanded, scrolled, and flashed!
    expect(await screen.findByText("New note")).toBeInTheDocument();
    expect(document.querySelectorAll('[data-flashing="true"]').length).toBeGreaterThanOrEqual(1);
    expect(scrollSpy).toHaveBeenCalled();
  });

  it("switches out of range-diff to last code view on deep-link and stays in range-diff when chosen manually afterward", async () => {
    const user = userEvent.setup();
    Element.prototype.scrollIntoView = vi.fn();
    useUiStore.setState({
      activeTab: "diff",
      diffViewMode: "range-diff",
      lastCodeViewMode: "split",
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/range-diff")) {
        return jsonResponse({
          available: true,
          item_id: "pr-diff-1",
          from_revision: "sha-v1",
          to_revision: "sha-v2",
          entries: [],
          raw_output: "",
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    // Switch to Discussion tab and click file:line while diffViewMode is range-diff.
    await user.click(await screen.findByRole("button", { name: "讨论" }));
    const jumpBtns = await screen.findAllByRole("button", { name: "docs/notes.md:5" });
    await user.click(jumpBtns[0]!);

    // Switches out of range-diff into lastCodeViewMode ("split") and flashes target.
    expect(await screen.findByText("New note")).toBeInTheDocument();
    expect(useUiStore.getState().diffViewMode).toBe("split");
    expect(document.querySelectorAll('[data-flashing="true"]').length).toBeGreaterThanOrEqual(1);

    // Manually switching back to range-diff keeps range-diff active.
    const modeGroup = screen.getByRole("group", { name: "Diff 视图模式" });
    await user.click(within(modeGroup).getByRole("button", { name: "range-diff" }));
    expect(useUiStore.getState().diffViewMode).toBe("range-diff");
    expect(await screen.findByText("两个版本范围之间没有差异条目。")).toBeInTheDocument();
  });

  it("syncs [ / ] navigation and file tree clicks bidirectionally without snapping back to stale deep-link", async () => {
    const user = userEvent.setup();
    Element.prototype.scrollIntoView = vi.fn();

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    // `docs/notes.md` starts viewed/collapsed.
    await screen.findByLabelText("改动文件树");
    expect(screen.queryByText("New note")).not.toBeInTheDocument();

    const files = within(screen.getByLabelText("改动文件树"));
    await user.click(files.getByRole("button", { name: "docs" }));
    expect(files.queryByText("notes.md")).not.toBeInTheDocument();

    // Pressing `]` moves to target 2/2 (`docs/notes.md`) and auto-expands it.
    await user.keyboard("]");
    expect(await screen.findByText("New note")).toBeInTheDocument();
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("2 / 2");

    expect(files.getByRole("button", { name: /notes\.md/ })).toHaveAttribute("aria-current", "true");

    // Set a deep-link jump to `docs/notes.md:5`, then click `lib.rs` in the tree.
    act(() => {
      useUiStore.getState().jumpToCodeAnchor({
        itemId: "pr-diff-1",
        revision: "sha-v2",
        filePath: "docs/notes.md",
        startLine: 5,
      });
    });
    expect(await screen.findByLabelText("代码定位高亮")).toBeInTheDocument();

    // Clicking `lib.rs` in tree clears stale jump banner & syncs activePatchIndex back to 0 (1 / 2).
    const tree = screen.getByLabelText("改动文件树");
    await user.click(within(tree).getByRole("button", { name: /lib\.rs/ }));
    expect(screen.queryByLabelText("代码定位高亮")).not.toBeInTheDocument();
    expect(useUiStore.getState().pendingCodeJump).toBeNull();
    expect(useUiStore.getState().activePatchIndex).toBe(0);
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("1 / 2");

    // Triggering a deep-link jump and then manually collapsing that file must stay collapsed.
    act(() => {
      useUiStore.getState().jumpToCodeAnchor({
        itemId: "pr-diff-1",
        revision: "sha-v2",
        filePath: "docs/notes.md",
        startLine: 5,
      });
    });
    expect(await screen.findByText("New note")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "折叠 docs/notes.md" }));
    expect(screen.queryByText("New note")).not.toBeInTheDocument();
  });

  it("scrolls via scrollTo on every consecutive ] [ ] [ ] navigation in Diff tab", async () => {
    const user = userEvent.setup();
    const scrollTops: number[] = [];
    const clientHeightSpy = vi
      .spyOn(HTMLElement.prototype, "clientHeight", "get")
      .mockReturnValue(125);
    const clientWidthSpy = vi
      .spyOn(HTMLElement.prototype, "clientWidth", "get")
      .mockReturnValue(900);
    const scrollHeightSpy = vi
      .spyOn(HTMLElement.prototype, "scrollHeight", "get")
      .mockReturnValue(1500);
    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.getAttribute("aria-label") === "Diff 代码区") {
          return {
            x: 0,
            y: 0,
            top: 0,
            left: 0,
            right: 900,
            bottom: 125,
            width: 900,
            height: 125,
            toJSON: () => ({}),
          };
        }
        return origGetRect.call(this);
      });
    const origScrollTo = HTMLElement.prototype.scrollTo;
    const scrollToSpy = vi.fn(function (this: HTMLElement, options?: ScrollToOptions | number) {
      if (this.getAttribute("aria-label") === "Diff 代码区") {
        const top = typeof options === "number" ? options : options?.top;
        if (typeof top === "number") {
          scrollTops.push(top);
        }
      }
    });
    Object.defineProperty(HTMLElement.prototype, "scrollTo", {
      configurable: true,
      writable: true,
      value: scrollToSpy,
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    try {
      renderApp();
      await screen.findByText("old_call();");
      // Ignore any initial virtualizer mount scroll stabilization before keyboard navigation.
      scrollTops.length = 0;

      await user.keyboard("]");
      await waitFor(() => {
        expect(scrollTops).toHaveLength(1);
        expect(scrollTops[0]).toBeGreaterThan(0);
      });
      const file2Top = scrollTops[0]!;
      await user.keyboard("[[");
      await waitFor(() => {
        expect(scrollTops).toHaveLength(2);
        expect(scrollTops[1]).toBe(0);
      });
      await user.keyboard("]");
      await waitFor(() => {
        expect(scrollTops).toHaveLength(3);
        expect(scrollTops[2]).toBe(file2Top);
      });
      await user.keyboard("[[");
      await waitFor(() => {
        expect(scrollTops).toHaveLength(4);
        expect(scrollTops[3]).toBe(0);
      });
      await user.keyboard("]");
      await waitFor(() => {
        expect(scrollTops).toHaveLength(5);
        expect(scrollTops[4]).toBe(file2Top);
      });

      expect(useUiStore.getState().pendingExplicitNav).toBeNull();
    } finally {
      Object.defineProperty(HTMLElement.prototype, "scrollTo", {
        configurable: true,
        writable: true,
        value: origScrollTo,
      });
      rectSpy.mockRestore();
      scrollHeightSpy.mockRestore();
      clientHeightSpy.mockRestore();
      clientWidthSpy.mockRestore();
    }
  });

  it("consumes one-shot ] navigation from Discussion and range-diff, expands target, scrolls, and does not replay on remount", async () => {
    const user = userEvent.setup();
    const scrollTops: number[] = [];
    useUiStore.setState({
      activeTab: "thread",
      diffViewMode: "unified",
      lastCodeViewMode: "split",
    });

    const clientHeightSpy = vi
      .spyOn(HTMLElement.prototype, "clientHeight", "get")
      .mockReturnValue(125);
    const clientWidthSpy = vi
      .spyOn(HTMLElement.prototype, "clientWidth", "get")
      .mockReturnValue(900);
    const scrollHeightSpy = vi
      .spyOn(HTMLElement.prototype, "scrollHeight", "get")
      .mockReturnValue(1500);
    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.getAttribute("aria-label") === "Diff 代码区") {
          return {
            x: 0,
            y: 0,
            top: 0,
            left: 0,
            right: 900,
            bottom: 125,
            width: 900,
            height: 125,
            toJSON: () => ({}),
          };
        }
        return origGetRect.call(this);
      });
    const origScrollTo = HTMLElement.prototype.scrollTo;
    const scrollToSpy = vi.fn(function (this: HTMLElement, options?: ScrollToOptions | number) {
      if (this.getAttribute("aria-label") === "Diff 代码区") {
        const top = typeof options === "number" ? options : options?.top;
        if (typeof top === "number") {
          scrollTops.push(top);
        }
      }
    });
    Object.defineProperty(HTMLElement.prototype, "scrollTo", {
      configurable: true,
      writable: true,
      value: scrollToSpy,
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/range-diff")) {
        return jsonResponse({
          available: true,
          item_id: "pr-diff-1",
          from_revision: "sha-v1",
          to_revision: "sha-v2",
          entries: [],
          raw_output: "",
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    try {
      renderApp();
      await screen.findAllByRole("button", { name: "docs/notes.md:5" });

      // (a) From Discussion tab, pressing `]` switches to Diff, auto-expands viewed `docs/notes.md`,
      // calls scrollTo with non-zero offset, and clears the one-shot pending request.
      scrollTops.length = 0;
      await user.keyboard("]");
      expect(await screen.findByText("New note")).toBeInTheDocument();
      expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("2 / 2");
      await waitFor(() => {
        expect(scrollTops.some((top) => top > 0)).toBe(true);
      });
      expect(useUiStore.getState().pendingExplicitNav).toBeNull();

      // (b) Normal remount (Discussion -> Diff) must NOT replay scrolling to docs/notes.md.
      await user.click(screen.getByRole("button", { name: "讨论" }));
      await screen.findAllByRole("button", { name: "docs/notes.md:5" });
      scrollTops.length = 0;
      await user.click(screen.getByRole("button", { name: "改动" }));
      await screen.findByLabelText("Diff 代码区");
      expect(scrollTops.filter((top) => top > 0)).toHaveLength(0);

      // (c) In range-diff mode, pressing `[` switches back to lastCodeViewMode ("split") and scrolls.
      const modeGroup = screen.getByRole("group", { name: "Diff 视图模式" });
      await user.click(within(modeGroup).getByRole("button", { name: "range-diff" }));
      await screen.findByText("两个版本范围之间没有差异条目。");
      scrollTops.length = 0;
      await user.keyboard("[[");
      await waitFor(() => {
        expect(useUiStore.getState().diffViewMode).toBe("split");
        expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("1 / 2");
        expect(scrollTops).toContain(0);
      });
      expect(useUiStore.getState().pendingExplicitNav).toBeNull();
    } finally {
      Object.defineProperty(HTMLElement.prototype, "scrollTo", {
        configurable: true,
        writable: true,
        value: origScrollTo,
      });
      rectSpy.mockRestore();
      scrollHeightSpy.mockRestore();
      clientHeightSpy.mockRestore();
      clientWidthSpy.mockRestore();
    }
  });

  it("drops delayed context expansion responses from an older revision after switching revisions", async () => {
    const user = userEvent.setup();
    let resolveV2Expand: ((resp: Response) => void) | null = null;
    let currentRevision = "sha-v2";

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({
          items: [{ ...PR_ITEM, latest_revision: currentRevision }],
          total: 1,
          limit: 50,
          offset: 0,
          has_more: false,
        });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff/context")) {
        return new Promise<Response>((resolve) => {
          resolveV2Expand = resolve;
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse({ ...MULTI_FILE_DIFF, revision: currentRevision });
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse({
          ...PR_DETAIL,
          item: { ...PR_ITEM, latest_revision: currentRevision },
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    await user.click(await screen.findByRole("button", { name: "向上展开 9 行" }));
    expect(resolveV2Expand).not.toBeNull();

    // Switch revision to sha-v3 via WS sync_completed before sha-v2 expansion resolves.
    currentRevision = "sha-v3";
    const ws = MockWebSocket.instances[0];
    expect(ws).toBeDefined();
    act(() => {
      ws?.emit("message", {
        data: JSON.stringify({
          type: "sync_completed",
          payload: {
            repo_id: "repo-1",
            status: "succeeded",
            items_touched: 1,
            synced_at: 600,
          },
        }),
      });
    });
    await waitFor(() => {
      expect(screen.getAllByText(/sha-v3/).length).toBeGreaterThanOrEqual(1);
      expect(screen.getByText(/pr:12/)).toHaveTextContent("sha-v3");
    });

    // Now resolve the stale sha-v2 context expansion — must NOT appear in sha-v3!
    await act(async () => {
      resolveV2Expand!(
        jsonResponse({
          available: true,
          item_id: "pr-diff-1",
          revision: "sha-v2",
          file_path: "crates/core/src/lib.rs",
          side: "new",
          start_line: 9,
          end_line: 9,
          has_more: false,
          lines: [{ line_number: 9, content: "V2_STALE_CONTEXT_LINE" }],
        }),
      );
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.queryByText("V2_STALE_CONTEXT_LINE")).not.toBeInTheDocument();
    });
  });

  it("caps adjacent hunk context expansion to the exact gap, clips overflow lines, and hides both buttons when filled", async () => {
    const user = userEvent.setup();
    const expandUrls: string[] = [];

    const twoHunkDiff: ItemDiffResponse = {
      item_id: "pr-diff-1",
      protocol: "github_pr",
      revision: "sha-v2",
      available_revisions: ["sha-v2"],
      total_additions: 2,
      total_deletions: 0,
      viewed_count: 0,
      files: [
        {
          old_path: "src/gap.rs",
          new_path: "src/gap.rs",
          display_path: "src/gap.rs",
          status: "modified",
          additions: 2,
          deletions: 0,
          viewed: false,
          hunks: [
            {
              header: "@@ -10,4 +10,4 @@",
              old_start: 10,
              old_lines: 4,
              new_start: 10,
              new_lines: 4,
              lines: [
                { kind: "context", old_line: 10, new_line: 10, content: "line10", no_newline_at_eof: false },
                { kind: "addition", new_line: 11, content: "line11", no_newline_at_eof: false },
                { kind: "context", old_line: 11, new_line: 12, content: "line12", no_newline_at_eof: false },
                { kind: "context", old_line: 12, new_line: 13, content: "line13", no_newline_at_eof: false },
              ],
            },
            {
              header: "@@ -21,2 +22,2 @@",
              old_start: 21,
              old_lines: 2,
              new_start: 22,
              new_lines: 2,
              lines: [
                { kind: "addition", new_line: 22, content: "line22_hunk2", no_newline_at_eof: false },
                { kind: "context", old_line: 22, new_line: 23, content: "line23_hunk2", no_newline_at_eof: false },
              ],
            },
          ],
        },
      ],
    };

    const flat = flattenDiffRows(twoHunkDiff.files, "unified", new Set(), {}, new Set());
    const downBtnRow = flat.rows.find(
      (r) => r.kind === "expand_control" && r.hunkIndex === 0 && r.direction === "down",
    );
    expect(downBtnRow?.kind === "expand_control" && downBtnRow.maxLines).toBe(8);

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff/context")) {
        expandUrls.push(url);
        return jsonResponse({
          available: true,
          item_id: "pr-diff-1",
          revision: "sha-v2",
          file_path: "src/gap.rs",
          side: "new",
          start_line: 14,
          end_line: 23,
          has_more: true,
          lines: [
            { line_number: 14, content: "gap_14" },
            { line_number: 15, content: "gap_15" },
            { line_number: 16, content: "gap_16" },
            { line_number: 17, content: "gap_17" },
            { line_number: 18, content: "gap_18" },
            { line_number: 19, content: "gap_19" },
            { line_number: 20, content: "gap_20" },
            { line_number: 21, content: "gap_21" },
            // Overflow line that MUST be clipped out!
            { line_number: 22, content: "DUPLICATE_22_OVERFLOW" },
          ],
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(twoHunkDiff);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse({
          ...PR_DETAIL,
          navigation_targets: [{ id: "src/gap.rs", label: "src/gap.rs", file_path: "src/gap.rs" }],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    // Both hunk 0 downward and hunk 1 upward show exactly 8 lines.
    const gapButtons = await screen.findAllByRole("button", { name: /展开 8 行/ });
    expect(gapButtons).toHaveLength(2);
    await user.click(screen.getByRole("button", { name: "向下展开 8 行" }));

    expect(await screen.findByText("gap_14")).toBeInTheDocument();
    expect(screen.getByText("gap_21")).toBeInTheDocument();
    expect(screen.queryByText("DUPLICATE_22_OVERFLOW")).not.toBeInTheDocument();
    expect(expandUrls[0]).toContain("lines=8");
    // Gap is now completely filled, so BOTH adjacent expand buttons vanish.
    expect(screen.queryByRole("button", { name: /展开 8 行/ })).not.toBeInTheDocument();
  });

  it("enables horizontal scrolling and side-specific flashing in Split view", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    useUiStore.setState({
      activeTab: "diff",
      diffViewMode: "split",
      lastCodeViewMode: "split",
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    await screen.findByText("old_call();");
    act(() => {
      useUiStore.getState().jumpToCodeAnchor({
        itemId: "pr-diff-1",
        revision: "sha-v2",
        filePath: "crates/core/src/lib.rs",
        side: "old",
        startLine: 11,
      });
    });

    await waitFor(() => {
      const flashing = Array.from(document.querySelectorAll('[data-flashing="true"]'));
      expect(flashing).toHaveLength(1);
      expect(flashing[0]?.getAttribute("data-split-side")).toBe("left");
      expect(flashing[0]?.className).toContain("overflow-x-auto");
    });

    const rightCells = Array.from(document.querySelectorAll('[data-split-side="right"]'));
    expect(rightCells.every((el) => el.getAttribute("data-flashing") !== "true")).toBe(true);
    expect(rightCells.every((el) => el.className.includes("overflow-x-auto"))).toBe(true);
  });

  it("virtualizes a 1,000-line diff to a bounded DOM window and handles deep jumps cleanly", async () => {
    Element.prototype.scrollIntoView = vi.fn();
    const bigLines = Array.from({ length: 1000 }, (_, i) => ({
      kind: "context" as const,
      old_line: i + 1,
      new_line: i + 1,
      content: `const line_${i + 1} = ${i + 1};`,
      no_newline_at_eof: false,
    }));
    const bigDiff: ItemDiffResponse = {
      item_id: "pr-diff-1",
      protocol: "github_pr",
      revision: "sha-v2",
      available_revisions: ["sha-v2"],
      total_additions: 0,
      total_deletions: 0,
      viewed_count: 0,
      files: [
        {
          old_path: "src/big.ts",
          new_path: "src/big.ts",
          display_path: "src/big.ts",
          status: "modified",
          additions: 0,
          deletions: 0,
          viewed: false,
          hunks: [
            {
              header: "@@ -1,1000 +1,1000 @@",
              old_start: 1,
              old_lines: 1000,
              new_start: 1,
              new_lines: 1000,
              lines: bigLines,
            },
          ],
        },
      ],
    };

    const clientHeightSpy = vi
      .spyOn(HTMLElement.prototype, "clientHeight", "get")
      .mockReturnValue(500);
    const clientWidthSpy = vi
      .spyOn(HTMLElement.prototype, "clientWidth", "get")
      .mockReturnValue(900);
    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.getAttribute("aria-label") === "Diff 代码区") {
          return {
            x: 0,
            y: 0,
            top: 0,
            left: 0,
            right: 900,
            bottom: 500,
            width: 900,
            height: 500,
            toJSON: () => ({}),
          };
        }
        return origGetRect.call(this);
      });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(bigDiff);
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse({
          ...PR_DETAIL,
          navigation_targets: [{ id: "src/big.ts", label: "src/big.ts", file_path: "src/big.ts" }],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    try {
      renderApp();
      await waitFor(() => {
        const line1 = document.querySelector('[data-line-number="1"]');
        expect(line1).not.toBeNull();
        expect(line1?.textContent).toContain("const line_1 = 1;");
      });
      const mountedCount = document.querySelectorAll("[data-diff-line]").length;
      expect(mountedCount).toBeGreaterThan(0);
      expect(mountedCount).toBeLessThan(80);

      // Jump to line 800 on a 1,000-line diff; bounded render window handles it cleanly.
      act(() => {
        useUiStore.getState().jumpToCodeAnchor({
          itemId: "pr-diff-1",
          revision: "sha-v2",
          filePath: "src/big.ts",
          startLine: 800,
        });
      });
      await waitFor(() => {
        expect(screen.getByLabelText("代码定位高亮")).toHaveTextContent("src/big.ts:800");
      });
      expect(document.querySelectorAll("[data-diff-line]").length).toBeLessThan(130);
    } finally {
      rectSpy.mockRestore();
      clientHeightSpy.mockRestore();
      clientWidthSpy.mockRestore();
    }
  });

  it("persists Viewed across reloads, rolls back only the failed file on concurrent PUTs, and syncs WS file_viewed_updated", async () => {
    const user = userEvent.setup();
    const persistedViewed = new Map<string, boolean>([
      ["crates/core/src/lib.rs", false],
      ["docs/notes.md", false],
    ]);
    let failLibPut = false;
    let resolveLibPut: ((resp: Response) => void) | null = null;
    let resolveNotesPut: ((resp: Response) => void) | null = null;

    const currentDiff = (): ItemDiffResponse => {
      const files = MULTI_FILE_DIFF.files.map((f) => ({
        ...f,
        viewed: persistedViewed.get(f.display_path) ?? f.viewed,
      }));
      return {
        ...MULTI_FILE_DIFF,
        files,
        viewed_count: files.filter((f) => f.viewed).length,
      };
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-v", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url === "/api/v1/items/pr-diff-1/viewed" && method === "PUT") {
        const body = JSON.parse(typeof init?.body === "string" ? init.body : "{}") as {
          file_path: string;
          viewed: boolean;
        };
        if (failLibPut) {
          return new Promise<Response>((resolve) => {
            if (body.file_path === "crates/core/src/lib.rs") {
              resolveLibPut = resolve;
            } else {
              resolveNotesPut = resolve;
            }
          });
        }
        persistedViewed.set(body.file_path, body.viewed);
        return jsonResponse({
          item_id: "pr-diff-1",
          revision: "sha-v2",
          file_path: body.file_path,
          viewed: body.viewed,
          updated_at: 500,
        });
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(currentDiff());
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // (a) Initial toggle persists across unmount/remount reload.
    const view1 = renderApp();
    await user.click(await screen.findByRole("checkbox", { name: "标记 docs/notes.md 已阅" }));
    await waitFor(() => {
      expect(screen.getByLabelText("已阅进度")).toHaveTextContent("已阅 1 / 2");
    });
    view1.unmount();

    persistedViewed.set("docs/notes.md", false);
    failLibPut = true;
    renderApp();
    await screen.findByLabelText("改动文件树");
    expect(screen.getByLabelText("已阅进度")).toHaveTextContent("已阅 0 / 2");

    // (b) Fire two concurrent PUTs: lib.rs fails, docs/notes.md succeeds.
    await user.click(screen.getByRole("checkbox", { name: "标记 crates/core/src/lib.rs 已阅" }));
    await user.click(screen.getByRole("checkbox", { name: "标记 docs/notes.md 已阅" }));
    await waitFor(() => {
      expect(resolveLibPut).not.toBeNull();
      expect(resolveNotesPut).not.toBeNull();
    });
    persistedViewed.set("docs/notes.md", true);
    resolveLibPut!(jsonResponse({ code: "internal", message: "boom" }, 500));
    resolveNotesPut!(
      jsonResponse({
        item_id: "pr-diff-1",
        revision: "sha-v2",
        file_path: "docs/notes.md",
        viewed: true,
        updated_at: 501,
      }),
    );

    await waitFor(() => {
      expect(screen.getByRole("checkbox", { name: "标记 crates/core/src/lib.rs 已阅" })).not.toBeChecked();
      expect(screen.getByRole("checkbox", { name: "标记 docs/notes.md 已阅" })).toBeChecked();
      expect(screen.getByLabelText("已阅进度")).toHaveTextContent("已阅 1 / 2");
    });

    // (c) WS `file_viewed_updated` refreshes checkbox & counter.
    persistedViewed.set("crates/core/src/lib.rs", true);
    const ws = MockWebSocket.instances[MockWebSocket.instances.length - 1];
    act(() => {
      ws?.emit("message", {
        data: JSON.stringify({
          type: "file_viewed_updated",
          payload: {
            item_id: "pr-diff-1",
            repo_id: "repo-1",
            revision: "sha-v2",
            file_path: "crates/core/src/lib.rs",
            viewed: true,
            updated_at: 502,
          },
        }),
      });
    });
    await waitFor(() => {
      expect(screen.getByRole("checkbox", { name: "标记 crates/core/src/lib.rs 已阅" })).toBeChecked();
      expect(screen.getByLabelText("已阅进度")).toHaveTextContent("已阅 2 / 2");
    });
  });

  it("supports Split view line comment creation, inline drafts, and margin discussions (#176)", async () => {
    const user = userEvent.setup();
    useUiStore.setState({
      selectedItemId: "pr-diff-1",
      activeTab: "diff",
      diffViewMode: "split",
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-split", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-diff-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-diff-1/diff")) {
        return jsonResponse(MULTI_FILE_DIFF);
      }
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "pr-diff-1",
          revision: "sha-v2",
          comments: [
            {
              suggestion_id: "sug-split-1",
              session_id: "sess-1",
              item_id: "pr-diff-1",
              revision: "sha-v2",
              file_path: "crates/core/src/lib.rs",
              side: "new",
              line_start: 11,
              line_end: 11,
              severity: "high",
              category: "correctness",
              title: "Split margin suggestion",
              body: "Ensure this check holds in split view too.",
              suggested_comment: "Double-check split view anchor.",
              provider: "codex",
              evidence_snippet: "  new_call();",
              status: "open",
              created_at: 200,
            },
          ],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url.endsWith("/draft")) {
        return jsonResponse({ draft: null });
      }
      if (url === "/api/v1/items/pr-diff-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();

    // Margin card rail is visible in Split view (not suppressed).
    const rail = await screen.findByLabelText("行间讨论与 AI 建议");
    expect(within(rail).getByText("Split margin suggestion")).toBeInTheDocument();

    const panel = screen.getByRole("region", { name: "Agent 悬浮窗" });
    await user.click(within(panel).getByRole("button", { name: "问 Agent" }));
    const input = within(panel).getByRole("textbox", { name: "Coding Agent 指令输入" });
    expect(input).toHaveAttribute("rows", "1");
    await user.type(input, "Check{Shift>}{Enter}{/Shift}regression");
    expect(within(panel).getByRole("button", { name: "历史会话" })).toBeVisible();
    expect(within(panel).getByText("Split margin suggestion")).toBeVisible();
    expect(panel).toHaveClass("absolute");
    expect(within(panel).getByLabelText("Coding Agent 建议与构建观察")).toHaveClass("overflow-y-auto");
    await user.click(screen.getByLabelText("已阅进度"));
    expect(within(panel).queryByText("Split margin suggestion")).toBeNull();
    expect(input).not.toBeInTheDocument();
    await user.click(within(panel).getByRole("button", { name: "继续输入 Agent 指令" }));
    expect(within(panel).getByRole("textbox", {name:"Coding Agent 指令输入"})).toHaveValue("Check\nregression");

    const tree = within(screen.getByLabelText("改动文件树"));
    await user.click(tree.getByRole("button", { name: "crates" }));
    expect(tree.queryByText("lib.rs")).not.toBeInTheDocument();
    const toggle = screen.getByRole("button", { name: /^批注 \d+$/ });
    await user.click(toggle);
    expect(rail).toHaveAttribute("aria-hidden", "true");
    await user.click(toggle);
    expect(rail).toHaveAttribute("aria-hidden", "false");
    expect(within(rail).getByText("Split margin suggestion")).toBeInTheDocument();

    expect(await screen.findByLabelText("代码定位高亮")).toBeInTheDocument();
    expect(document.querySelector('[data-anchored-card][data-flashing="true"]')).not.toBeNull();

    expect(tree.getByRole("button", { name: /lib\.rs/ })).toHaveAttribute("aria-current", "true");

    // Clicking `+` on a right/new Split view line opens the inline composer and saves an inline draft.
    const addBtn = await screen.findByRole("button", {
      name: "在 crates/core/src/lib.rs:11 (new) 添加评论",
    });
    await user.click(addBtn);

    const textarea = await screen.findByLabelText("人工行间评论输入");
    expect(textarea).toHaveFocus();
    await user.type(textarea, "Split inline note");
    await user.click(screen.getByRole("button", { name: "保存草稿" }));

    expect(await screen.findByText("Split inline note")).toBeInTheDocument();
  });

  it("batches Shiki syntax highlighting per hunk and preserves multi-line block comments (#177)", async () => {
    const shiki = await import("../utils/shiki");
    const { createHighlighter, createJavaScriptRegexEngine } = await import("shiki");
    shiki.clearShikiBlockCache();
    const hl = await createHighlighter({
      themes: [shiki.SHIKI_THEME],
      langs: ["c"],
      engine: createJavaScriptRegexEngine(),
    });
    const spy = vi.spyOn(hl, "codeToTokens");

    const lines = [
      "/* start multi-line",
      " * still inside comment",
      " */",
      "int x = 1;",
    ];
    const first = shiki.tokenizeLinesCached(hl, "c", lines);
    const second = shiki.tokenizeLinesCached(hl, "c", lines);

    // Single batched call per hunk (and cached on subsequent reads).
    expect(spy).toHaveBeenCalledTimes(1);
    expect(second).toBe(first);
    expect(first).toHaveLength(4);
    // Line 1 (middle of block comment) shares the comment color of line 0.
    expect(first[1]?.[0]?.color).toBeDefined();
    expect(first[1]?.[0]?.color).toBe(first[0]?.[0]?.color);
    // Code line 3 is not tokenized as a comment.
    expect(first[3]?.[0]?.color).not.toBe(first[0]?.[0]?.color);
  });
});
