import { useAgentDrafts } from "../store/useAgentDraft";
import { createMemoryStorage } from "./memoryStorage";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import type {
  DiscussionMessageDto,
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
} from "../generated";
import { loadDiscussionDrafts, useUiStore } from "../store/uiStore";
import {
  computeHiddenDescendantCounts,
  resolveDiffAnchor,
  splitBodyWithFileLinks,
} from "../utils/discussion";

const ML_ITEM: InboxItemSummaryDto = {
  id: "ml-1",
  repo_id: "repo-linux",
  repo_slug: "linux-riscv",
  repo_display_name: "Linux",
  protocol: "mailing_list",
  external_id: "series:tlbflush",
  role: "to_review",
  title: "[PATCH v2 0/2] tlbflush cleanup",
  author_name: "Ada",
  author_email: "ada@example.org",
  latest_revision: "v2",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 4,
  created_at: 100,
  updated_at: 300,
};

const PR_ITEM: InboxItemSummaryDto = {
  id: "pr-1",
  repo_id: "repo-llvm",
  repo_slug: "llvm/llvm-project",
  repo_display_name: "LLVM",
  protocol: "github_pr",
  external_id: "pr:7",
  role: "authored",
  title: "Tighten vector mask",
  author_name: "grace",
  latest_revision: "sha-head",
  status: "open",
  triage_state: "inbox",
  ci_summary: "failing",
  message_or_comment_count: 2,
  created_at: 100,
  updated_at: 250,
};

const ML_DETAIL: ItemDetailResponse = {
  item: ML_ITEM,
  mail_message_count: 4,
  pr_comment_count: 0,
  pr_check_count: 0,
  navigation_targets: [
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
  ],
};

const ML_DIFF: ItemDiffResponse = {
  item_id: "ml-1",
  protocol: "mailing_list",
  revision: "v2",
  available_revisions: ["v1", "v2"],
  total_additions: 2,
  total_deletions: 1,
  viewed_count: 0,
  files: [
    {
      old_path: "src/a.rs",
      new_path: "src/a.rs",
      display_path: "src/a.rs",
      status: "modified",
      additions: 1,
      deletions: 1,
      viewed: false,
      patch_index: 1,
      message_id: "v2-1@e",
      hunks: [
        {
          header: "@@ -11,2 +11,2 @@",
          old_start: 11,
          old_lines: 2,
          new_start: 11,
          new_lines: 2,
          lines: [
            { kind: "context", old_line: 11, new_line: 11, content: "fn a() {", no_newline_at_eof: false },
            { kind: "deletion", old_line: 12, content: "  old_a();", no_newline_at_eof: false },
            { kind: "addition", new_line: 12, content: "  new_a();", no_newline_at_eof: false },
          ],
        },
      ],
    },
    {
      old_path: "arch/riscv/mm/tlbflush.c",
      new_path: "arch/riscv/mm/tlbflush.c",
      display_path: "arch/riscv/mm/tlbflush.c",
      status: "modified",
      additions: 1,
      deletions: 0,
      viewed: false,
      patch_index: 2,
      message_id: "v2-2@e",
      hunks: [
        {
          header: "@@ -41,2 +41,3 @@",
          old_start: 41,
          old_lines: 2,
          new_start: 41,
          new_lines: 3,
          lines: [
            { kind: "context", old_line: 41, new_line: 41, content: "void flush_tlb(void) {", no_newline_at_eof: false },
            { kind: "addition", new_line: 42, content: "  local_flush_tlb_all();", no_newline_at_eof: false },
            { kind: "context", old_line: 42, new_line: 43, content: "}", no_newline_at_eof: false },
          ],
        },
      ],
    },
  ],
};

const ML_DISCUSSION: ItemDiscussionResponse = {
  item_id: "ml-1",
  protocol: "mailing_list",
  messages: [
    {
      id: "root@e",
      message_id: "root@e",
      depth: 0,
      author_name: "Ada",
      author_address: "ada@example.org",
      subject: "[PATCH v2 0/2] tlbflush cleanup",
      body: "Root series overview.",
      sent_at: 100,
      revision: "v2",
      patch_index: 0,
      is_reply: false,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
    {
      id: "reply-1@e",
      message_id: "reply-1@e",
      parent_id: "root@e",
      depth: 1,
      author_name: "Palmer",
      author_address: "palmer@example.org",
      subject: "Re: [PATCH v2 0/2] tlbflush cleanup",
      body: "Check src/a.rs:12 (plain reply without patch_index) and arch/riscv/mm/tlbflush.c:42.",
      sent_at: 300,
      revision: "v2",
      // NO patch_index on plain reply!
      is_reply: true,
      is_resolved: false,
      is_outdated: false,
      file_refs: [
        { path: "src/a.rs", start_line: 12 },
        { path: "arch/riscv/mm/tlbflush.c", start_line: 42 },
      ],
    },
    {
      id: "reply-2@e",
      message_id: "reply-2@e",
      parent_id: "reply-1@e",
      depth: 2,
      author_name: "Ada",
      author_address: "ada@example.org",
      subject: "Re: [PATCH v2 0/2] tlbflush cleanup",
      body: "Will update in v3.",
      sent_at: 200,
      revision: "v2",
      is_reply: true,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
    {
      id: "v1-old@e",
      message_id: "v1-old@e",
      parent_id: "root@e",
      depth: 1,
      author_name: "OldReviewer",
      author_address: "old@example.org",
      subject: "Re: [PATCH v1 1/1] old",
      body: "Old v1 patch 1 mentioned missing.rs:5.",
      sent_at: 350,
      revision: "v1",
      patch_index: 1,
      is_reply: true,
      is_resolved: false,
      is_outdated: false,
      file_refs: [{ path: "missing.rs", start_line: 5 }],
    },
  ],
};

const PR_DETAIL: ItemDetailResponse = {
  item: PR_ITEM,
  mail_message_count: 0,
  pr_comment_count: 2,
  pr_check_count: 1,
  navigation_targets: [
    {
      id: "src/mask.rs",
      label: "src/mask.rs",
      subtitle: "+3 -1",
      file_path: "src/mask.rs",
    },
  ],
  author_checklist: {
    item_id: "pr-1",
    protocol: "github_pr",
    failing_check_count: 1,
    feedback_comment_count: 2,
    entries: [
      {
        id: "chk-1",
        kind: "failing_check",
        title: "ci/llvm-check",
        body: "Assertion failed in VectorMask test",
        source_id: "check-1",
        is_resolved: false,
        is_outdated: false,
        file_refs: [],
        timestamp: 200,
      },
      {
        id: "cmt-1",
        kind: "reviewer_comment",
        title: "Review comment",
        author: "bob",
        body: "Check bounds here",
        source_id: "rc-1",
        file_path: "src/mask.rs",
        start_line: 10,
        end_line: 12,
        is_resolved: false,
        is_outdated: false,
        file_refs: [],
        timestamp: 210,
      },
      {
        id: "cmt-missing-line",
        kind: "reviewer_comment",
        title: "Missing line ref",
        author: "carol",
        body: "See src/mask.rs:999",
        source_id: "rc-2",
        is_resolved: false,
        is_outdated: false,
        file_refs: [{ path: "src/mask.rs", start_line: 999 }],
        timestamp: 220,
      },
      {
        id: "cmt-missing-file",
        kind: "reviewer_comment",
        title: "Missing file ref",
        author: "dave",
        body: "See absent.rs:99",
        source_id: "rc-3",
        is_resolved: false,
        is_outdated: false,
        file_refs: [{ path: "absent.rs", start_line: 99 }],
        timestamp: 230,
      },
    ],
  },
};

const PR_DIFF: ItemDiffResponse = {
  item_id: "pr-1",
  protocol: "github_pr",
  revision: "sha-head",
  available_revisions: ["sha-head"],
  total_additions: 3,
  total_deletions: 0,
  viewed_count: 0,
  files: [
    {
      old_path: "src/mask.rs",
      new_path: "src/mask.rs",
      display_path: "src/mask.rs",
      status: "modified",
      additions: 3,
      deletions: 0,
      viewed: false,
      hunks: [
        {
          header: "@@ -10,3 +10,3 @@",
          old_start: 10,
          old_lines: 3,
          new_start: 10,
          new_lines: 3,
          lines: [
            { kind: "addition", new_line: 10, content: "let mask = 0;", no_newline_at_eof: false },
            { kind: "addition", new_line: 11, content: "let len = 4;", no_newline_at_eof: false },
            { kind: "addition", new_line: 12, content: "apply(mask, len);", no_newline_at_eof: false },
          ],
        },
      ],
    },
  ],
};

const PR_DISCUSSION: ItemDiscussionResponse = {
  item_id: "pr-1",
  protocol: "github_pr",
  messages: [
    {
      id: "pr-body:pr-1",
      depth: 0,
      author_name: "grace",
      author_login: "grace",
      subject: "Tighten vector mask",
      body: "Updates src/mask.rs:10-12.",
      sent_at: 100,
      revision: "sha-head",
      is_reply: false,
      is_resolved: false,
      is_outdated: false,
      file_refs: [{ path: "src/mask.rs", start_line: 10, end_line: 12 }],
    },
    {
      id: "rc-1",
      parent_id: "pr-body:pr-1",
      depth: 1,
      author_name: "bob",
      author_login: "bob",
      body: "Check bounds here.",
      sent_at: 210,
      is_reply: true,
      thread_id: "thread-9",
      file_path: "src/mask.rs",
      diff_side: "LEFT",
      start_line: 10,
      end_line: 12,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
  ],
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

function installMock(
  items: InboxItemSummaryDto[],
  overrides?: { mlDetail?: ItemDetailResponse; prDiscussion?: ItemDiscussionResponse },
) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = typeof input === "string" ? input : input.toString();
    if (url.endsWith("/draft") && (!init?.method || init.method === "GET")) {
      return jsonResponse({ draft: null });
    }
    if (url.endsWith("/draft") && init?.method === "PUT") {
      return jsonResponse({
        draft: {
          id: "reply-draft:x",
          item_id: "x",
          protocol: url.includes("pr-") ? "github_pr" : "mailing_list",
          to: [],
          cc: [],
          body_text: "",
          inline_comments: [],
          trim_context: !url.includes("pr-"),
          trailers: [],
          updated_at: 1,
        },
        audit_id: 1,
      });
    }
    if (url === "/api/v1/auth/session") {
      return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
    }
    if (url === "/api/v1/repos/pinned") {
      return jsonResponse({ tiles: [] });
    }
    if (url === "/api/v1/repos") {
      return jsonResponse([]);
    }
    if (url.startsWith("/api/v1/subscriptions")) {
      return jsonResponse([]);
    }
    if (url.startsWith("/api/v1/inbox")) {
      return jsonResponse({
        items,
        total: items.length,
        limit: 50,
        offset: 0,
        has_more: false,
      });
    }
    if (url === "/api/v1/items/ml-1/discussion") {
      return jsonResponse(ML_DISCUSSION);
    }
    if (url.startsWith("/api/v1/items/ml-1/diff")) {
      return jsonResponse(ML_DIFF);
    }
    if (url === "/api/v1/items/ml-1") {
      return jsonResponse(overrides?.mlDetail ?? ML_DETAIL);
    }
    if (url === "/api/v1/items/pr-1/discussion") {
      return jsonResponse(overrides?.prDiscussion ?? PR_DISCUSSION);
    }
    if (url.startsWith("/api/v1/items/pr-1/diff")) {
      return jsonResponse(PR_DIFF);
    }
    if (url === "/api/v1/items/pr-1") {
      return jsonResponse(PR_DETAIL);
    }
    return jsonResponse({ code: "not_found", message: url }, 404);
  });
}

function renderApp(qc?: QueryClient) {
  const client =
    qc ?? new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <App />
    </QueryClientProvider>,
  );
}

describe("Discussion utilities", () => {
  it("matches only token-boundary inline file:line references (rejecting URLs and trailing suffixes)", () => {
    const segments = splitBodyWithFileLinks(
      "src/a.rs:12 https://example.org/src/a.rs:12 src/a.rs:12oops",
      [{ path: "src/a.rs", start_line: 12 }],
    );
    const refs = segments.filter((s) => s.kind === "ref");
    expect(refs).toHaveLength(1);
    expect(refs[0]?.text).toBe("src/a.rs:12");
  });

  it("computes descendant counts iteratively on a 10,000-node chain without stack overflow", () => {
    const chain: DiscussionMessageDto[] = [];
    for (let i = 0; i < 10_000; i += 1) {
      chain.push({
        id: `m-${i}`,
        parent_id: i === 0 ? undefined : `m-${i - 1}`,
        depth: i,
        author_name: "u",
        body: "b",
        sent_at: i,
        is_reply: i > 0,
        is_resolved: false,
        is_outdated: false,
        file_refs: [],
      });
    }
    const counts = computeHiddenDescendantCounts(chain);
    expect(counts.get("m-0")).toBe(9_999);
    expect(counts.get("m-9999")).toBe(0);
  });

  it("scans all same-path multi-patch candidates by line number before falling back", () => {
    const multiPatchDiff: ItemDiffResponse = {
      item_id: "ml-mp",
      protocol: "mailing_list",
      revision: "v2",
      available_revisions: ["v2"],
      total_additions: 2,
      total_deletions: 0,
      viewed_count: 0,
      files: [
        {
          old_path: "src/a.rs",
          new_path: "src/a.rs",
          display_path: "src/a.rs",
          status: "modified",
          additions: 1,
          deletions: 0,
          viewed: false,
          patch_index: 1,
          message_id: "p1@e",
          hunks: [
            {
              header: "@@ -3,1 +3,2 @@",
              old_start: 3,
              old_lines: 1,
              new_start: 3,
              new_lines: 2,
              lines: [
                { kind: "addition", new_line: 3, content: "line3();", no_newline_at_eof: false },
              ],
            },
          ],
        },
        {
          old_path: "src/a.rs",
          new_path: "src/a.rs",
          display_path: "src/a.rs",
          status: "modified",
          additions: 1,
          deletions: 0,
          viewed: false,
          patch_index: 2,
          message_id: "p2@e",
          hunks: [
            {
              header: "@@ -12,1 +12,2 @@",
              old_start: 12,
              old_lines: 1,
              new_start: 12,
              new_lines: 2,
              lines: [
                { kind: "addition", new_line: 12, content: "line12();", no_newline_at_eof: false },
              ],
            },
          ],
        },
      ],
    };

    const res = resolveDiffAnchor(multiPatchDiff, {
      itemId: "ml-mp",
      revision: "v2",
      filePath: "src/a.rs",
      startLine: 12,
    });
    expect(res.status).toBe("matched");
    if (res.status === "matched") {
      expect(res.fileIndex).toBe(1);
      expect(res.file.patch_index).toBe(2);
      expect(res.primaryLineKey).toBe("1:0:0");
    }
  });

  it("rejects stale diff revisions with revision_mismatch instead of matching wrong version", () => {
    const staleV1Diff: ItemDiffResponse = {
      ...PR_DIFF,
      revision: "v1",
    };
    const v2Anchor = {
      itemId: "pr-1",
      revision: "v2",
      filePath: "src/mask.rs",
      startLine: 10,
    };
    expect(resolveDiffAnchor(null, v2Anchor)).toEqual({ status: "loading" });
    expect(resolveDiffAnchor(staleV1Diff, v2Anchor)).toEqual({
      status: "revision_mismatch",
    });

    const freshV2Diff: ItemDiffResponse = {
      ...PR_DIFF,
      revision: "v2",
    };
    const matched = resolveDiffAnchor(freshV2Diff, v2Anchor);
    expect(matched.status).toBe("matched");
  });
});

describe("Discussion tab (M1.5b)", () => {
  beforeEach(() => {
    useAgentDrafts.setState({}, true);
    vi.stubGlobal("WebSocket", MockWebSocket);
    vi.stubGlobal("localStorage", createMemoryStorage());
    apiClient.setCsrfToken(null);
    useUiStore.setState({
      threadReplies: {},
      selectedView: "all",
      triageFilter: "active",
      showArchived: false,
      selectedRepoId: null,
      selectedItemId: null,
      activePatchIndex: 0,
      activeTab: "thread",
      discussionViewMode: "tree",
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

  it("toggles tree vs chronological order and collapses/expands floors cleanly", async () => {
    const user = userEvent.setup();
    installMock([ML_ITEM]);
    renderApp();

    const list = await screen.findByRole("list", { name: "讨论楼层列表" });
    const treeItems = within(list).getAllByRole("listitem");
    expect(treeItems.map((el) => el.getAttribute("data-depth"))).toEqual(["0", "1", "2", "1"]);

    await user.click(
      within(treeItems[0]!).getByRole("button", { name: "折叠 Ada 的发言" }),
    );
    expect(within(list).getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByText("已隐藏 3 条回复")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "展开全部" }));
    expect(within(list).getAllByRole("listitem")).toHaveLength(4);

    await user.click(screen.getByRole("button", { name: "时间顺序" }));
    const chronoTexts = within(list)
      .getAllByRole("listitem")
      .map((el) => el.textContent ?? "");
    expect(chronoTexts[0]).toContain("Root series overview.");
    expect(chronoTexts[1]).toContain("Will update in v3.");
    expect(chronoTexts[2]).toContain("Check src/a.rs:12");
    expect(chronoTexts[3]).toContain("Old v1 patch 1 mentioned missing.rs:5.");

    await user.click(screen.getByRole("button", { name: "折叠全部" }));
    expect(within(list).getAllByRole("button", { expanded: false })).toHaveLength(4);
  });

  it("resolves unnumbered ML reply jumps against real diff files, rejects historical missing files, and clears stale state", async () => {
    const user = userEvent.setup();
    installMock([ML_ITEM]);
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderApp(qc);

    await screen.findByRole("list", { name: "讨论楼层列表" });

    // Historical v1 Patch 1 mentioning `missing.rs:5` must NOT falsely match v2 Patch 1!
    const oldMissingBtns = await screen.findAllByRole("button", { name: "missing.rs:5" });
    await user.click(oldMissingBtns[0]!);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "未在当前版本 v2 的改动中找到文件 missing.rs（引用自历史版本 v1）",
    );
    expect(useUiStore.getState().pendingCodeJump).toBeNull();

    // Unnumbered plain reply mentioning `src/a.rs:12` matches real diff file and flashes the exact row.
    await user.click(screen.getByRole("button", { name: "讨论" }));
    const aBtns = await screen.findAllByRole("button", { name: "src/a.rs:12" });
    await user.click(aBtns[0]!);
    expect(await screen.findByLabelText("代码定位高亮")).toHaveTextContent(
      "已定位：src/a.rs:12",
    );
    const flashingRows = document.querySelectorAll('[data-flashing="true"]');
    expect(flashingRows.length).toBeGreaterThanOrEqual(1);
    expect(screen.getByLabelText("当前导航目标")).toHaveTextContent("[PATCH v2 1/2] first");

    // Manual target step (`]`) clears stale pendingCodeJump / notice.
    fireEvent.keyDown(window, { key: "]" });
    expect(useUiStore.getState().pendingCodeJump).toBeNull();
    expect(screen.queryByLabelText("代码定位高亮")).not.toBeInTheDocument();

    // Direct reply targeting preserves Mailing List identity; revision update clears stale reply/jump.
    await user.click(screen.getByRole("button", { name: "讨论" }));
    const palmerFloor = (await screen.findByText("Palmer")).closest("article")!;
    await user.click(within(palmerFloor).getByRole("button", { name: "回复" }));
    const toInput = await screen.findByLabelText("To");
    expect(toInput).toHaveValue("palmer@example.org");
    expect(screen.getByLabelText("In-Reply-To")).toHaveValue("reply-1@e");
    expect(screen.getByLabelText("Subject")).toHaveValue(
      "Re: [PATCH v2 0/2] tlbflush cleanup",
    );

    // Simulate item revision updating v2 -> v3: stale reply target clears cleanly.
    qc.setQueryData(["item", "ml-1"], {
      ...ML_DETAIL,
      item: { ...ML_ITEM, latest_revision: "v3" },
    });
    await waitFor(() => {
      expect(useUiStore.getState().replyTarget).toBeNull();
    });
  });

  it("keeps regular comments separate from reviews and restores browser drafts", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    renderApp();
    await user.click(await screen.findByRole("button", {name:"写下普通评论…"}));
    const editor = screen.getByRole("textbox", {name:"普通评论"});
    expect(screen.getByRole("button", {name:"预检并评论"})).toBeDisabled();
    await user.type(editor, "**Hello**");
    expect(editor).toHaveAttribute("rows", "1");
    const tools = within(screen.getByRole("group", { name: "普通评论编辑器" }));
    await user.click(tools.getByRole("button", { name: "预览" }));
    expect(tools.getByText("Hello").tagName).toBe("STRONG");
    await user.click(tools.getByRole("button", { name: "编写" }));
    expect(editor).toHaveFocus();
    expect(loadDiscussionDrafts()["pr-1:comment"]).toBe("**Hello**");
    expect(screen.getByRole("button", {name:"预检并评论"})).toBeEnabled();
    await user.clear(editor);
    expect(loadDiscussionDrafts()["pr-1:comment"]).toBeUndefined();
  });

  it("collapses on outside clicks without losing drafts or swallowing a reply click", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    renderApp();
    const panel = within(await screen.findByRole("region", { name: "讨论悬浮窗" }));
    const outside = screen.getByRole("article", { name: "PR 描述" });
    const click = (name: string) => user.click(panel.getByRole("button", {name}));
    await click("写下普通评论…");
    await user.type(panel.getByRole("textbox"), "Top draft");
    await click("预览");
    expect(panel.getByLabelText("普通评论预览")).toHaveTextContent("Top draft");
    await user.click(outside);
    expect(panel.queryByRole("textbox")).toBeNull();
    await click("Top draft");
    expect(panel.getByRole("textbox")).toHaveValue("Top draft");
    await click("问 Agent");
    await user.type(panel.getByRole("textbox"), "Check changes");
    await click("附加上下文");
    expect(panel.getByRole("button", {name:"附加上下文"})).toHaveAttribute("aria-expanded", "true");
    await user.click(outside);
    expect(panel.queryByRole("textbox")).toBeNull();
    await click("问 Agent");
    expect(panel.getByRole("textbox")).toHaveValue("Check changes");
    expect(panel.getByRole("button", {name:"附加上下文"})).toHaveAttribute("aria-expanded", "false");
    await user.click(within(outside).getByRole("button", {name: "回复"}));
    await user.keyboard("Thanks");
    await user.click(outside);
    await click("继续回复");
    expect(panel.getByRole("textbox")).toHaveValue("@grace Thanks");
  });

  it("keeps the agent conversation and draft open across workspace tabs", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    renderApp();
    await user.click(await screen.findByRole("button", {name:"问 Agent"}));
    const input = screen.getByRole("textbox", {name:"Coding Agent 指令输入"});
    await user.type(input, "Follow up");
    for (const tab of ["改动", "构建", "讨论"]) {
      await user.click(screen.getByRole("button", {name: tab}));
      expect(screen.getByRole("textbox", {name:"Coding Agent 指令输入"})).toHaveValue("Follow up");
      expect(screen.getByRole("button", {name:"历史会话"})).toBeVisible();
    }
    await user.click(screen.getByRole("button", {name:"收起 Agent 面板"}));
    expect(screen.queryByRole("button", {name:"历史会话"})).toBeNull();
    await user.click(screen.getByRole("button", {name:"继续输入 Agent 指令"}));
    expect(screen.getByRole("button", {name:"历史会话"})).toBeVisible();
    expect(screen.getByRole("textbox", {name:"Coding Agent 指令输入"})).toHaveFocus();
  });

  it("reserves space for the expanded composer without scrolling the discussion", async () => {
    const user = userEvent.setup();
    const observers = new Map<Element, () => void>();
    vi.stubGlobal("ResizeObserver", class {
      constructor(private callback: () => void) {}
      observe(element: Element) { observers.set(element, this.callback); }
      disconnect() { observers.clear(); }
    });
    installMock([PR_ITEM]);
    renderApp();
    const panel = await screen.findByRole("region", {name: "讨论悬浮窗"});
    const area = panel.previousElementSibling;
    if (!(area instanceof HTMLElement)) throw new Error("Missing discussion scroll area");
    Object.defineProperties(area, {
      clientHeight: {value: 800},
      scrollHeight: {value: 1000},
    });
    area.scrollTop = 200;
    await user.click(screen.getByRole("button", {name: "写下普通评论…"}));
    Object.defineProperty(panel, "offsetHeight", {value: 225});
    observers.get(panel)?.();
    expect(area.style.paddingBottom).toBe("245px");
    expect(area.scrollTop).toBe(200);
  });

  it("moves above a covered reply target until dragged or switched back to a top-level comment", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    renderApp();
    const panel = await screen.findByRole("region", { name: "讨论悬浮窗" });
    const area = panel.previousElementSibling;
    if (!(area instanceof HTMLElement)) throw new Error("Missing discussion scroll area");
    const target = screen.getByRole("article", { name: "PR 描述" });
    vi.spyOn(area, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 60, 1000, 800));
    vi.spyOn(target, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 720, 1000, 130));
    Object.defineProperty(panel, "offsetHeight", {value: 116});
    const bottom = () => panel.style.getPropertyValue("--reply-bottom");
    await user.click(within(target).getByRole("button", {name: "回复"}));
    expect(bottom()).toBe("152px");
    fireEvent.keyDown(within(panel).getByRole("button", {name:"移动讨论悬浮窗"}), {key: "ArrowUp"});
    expect(bottom()).toBe("");
    await user.click(within(panel).getByRole("button", {name:"复位悬浮窗"}));
    expect(bottom()).toBe("152px");
    await user.click(within(panel).getByRole("button", {name:"写顶层评论"}));
    expect(bottom()).toBe("");
  });

  it("keeps the PR composer outside the scrolling discussion and separates replies from top-level drafts", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    renderApp();
    const composer = await screen.findByRole("region", { name: "PR 普通评论" });
    const discussion = await screen.findByRole("group", { name: "讨论排序模式" });
    const floating = screen.getByRole("region", { name: "讨论悬浮窗" });
    expect(floating.parentElement).toBe(discussion.closest("main"));
    expect(floating).toContainElement(composer);
    expect(floating).not.toContainElement(discussion);
    const grip = within(floating).getByRole("button", {name: "移动讨论悬浮窗"});
    fireEvent.keyDown(grip, {key: "ArrowUp"});
    expect(floating.style.top).toContain("-12px");
    await user.click(within(floating).getByRole("button", {name: "复位悬浮窗"}));
    expect(floating.style.top).toBe("");
    expect(composer.closest("main")).toContainElement(discussion);
    const controls = within(composer);
    await user.click(controls.getByRole("button", { name: "发评论" }));
    const editor = () => controls.getByRole("textbox", { name: "普通评论" });
    expect(editor()).toHaveFocus();
    await user.type(editor(), "Top level");
    expect(screen.queryByRole("textbox", {name:"Coding Agent 指令输入"})).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", {name:"问 Agent"}));
    expect(screen.queryByRole("textbox", {name:"普通评论"})).not.toBeInTheDocument();
    const agentInput = () => screen.getByRole("textbox", {name:"Coding Agent 指令输入"});
    expect(floating).toContainElement(agentInput());
    expect(agentInput()).toHaveAttribute("rows", "1");
    expect(within(floating).queryByRole("button", {name:"预览"})).toBeNull();
    await user.type(agentInput(), "Check{Shift>}{Enter}{/Shift}diff");
    expect(agentInput()).toHaveValue("Check\ndiff");
    await user.click(within(floating).getByRole("button", {name:"收起 Agent 面板"}));
    await user.click(within(floating).getByRole("button", {name:"继续输入 Agent 指令"}));
    await user.click(screen.getByRole("button", {name:"发评论"}));
    expect(editor()).toHaveValue("Top level");
    await user.click(screen.getByRole("button", {name:"问 Agent"}));
    expect(agentInput()).toHaveValue("Check\ndiff");
    const root = screen.getByRole("article", { name: "PR 描述" });
    expect(root).not.toHaveTextContent(PR_ITEM.title);
    expect(root).toHaveTextContent("Updates src/mask.rs:10-12.");
    expect(screen.queryByRole("dialog", {name: "作者迭代清单"})).toBeNull();
    expect(screen.queryByText("ci/llvm-check")).toBeNull();
    expect(root.compareDocumentPosition(screen.getByLabelText("讨论楼层列表")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.getByLabelText("讨论楼层列表")).not.toContainElement(root);
    if (!root) throw new Error("Missing PR description");
    const reply = within(root).getByRole("button", { name: "回复" });
    await user.click(reply);
    expect(editor()).toHaveValue("@grace ");
    expect(controls.getByRole("button", {name:"预检并评论"})).toBeDisabled();
    await user.keyboard("Thanks");
    expect(editor()).toHaveValue("@grace Thanks");
    await user.click(controls.getByRole("button", {name:"写顶层评论"}));
    expect(editor()).toHaveValue("Top level");
    await user.click(reply);
    expect(editor()).toHaveValue("@grace Thanks");
    await user.click(screen.getByRole("button", { name: "改动" }));
    expect(screen.queryByRole("region", { name: "PR 普通评论" })).not.toBeInTheDocument();
    for (const tab of ["改动", "回信", "构建"]) {
      await user.click(screen.getByRole("button", { name: tab }));
      const window = screen.getByRole("region", { name: "Agent 悬浮窗" });
      const area = window.previousElementSibling;
      if (!(area instanceof HTMLElement)) throw new Error("Missing tab scroll area");
      expect(window).toHaveClass("absolute");
      expect(area.className).not.toMatch(/\bmb-/);
      // Diff has its own scroller. Only document tabs extend the outer scroll range.
      expect(area.style.paddingBottom).toBe(tab === "改动" ? "" : "20px");
      const panel = within(window);
      await user.click(panel.getByRole("button", { name: "问 Agent" }));
      expect(agentInput()).toHaveValue("Check\ndiff");
      await user.click(panel.getByRole("button", { name: "发评论" }));
      expect(editor()).toHaveValue("Top level");
      expect(panel.getByRole("button", { name: "预检并评论" })).toBeVisible();
    }
  });

  it("folds marked Actions reports while keeping failure counts and human replies visible", async () => {
    const user = userEvent.setup();
    const [description] = PR_DISCUSSION.messages;
    if (!description) throw new Error("Missing PR fixture");
    const bot = { ...description, author_login: "github-actions" };
    const body = "<!--PREMERGE ADVISOR COMMENT: Linux-->\n# :penguin: Linux x64 Test Results\n\n* 1 test failed\n\nFailure log";
    installMock([PR_ITEM], { prDiscussion: {
      ...PR_DISCUSSION,
      messages: [
        description,
        { ...bot, id: "linux", body },
        { ...bot, id: "windows", author_login: "github-actions[bot]",
          body: "<!--PREMERGE ADVISOR COMMENT: Windows-->\n# :window: Windows x64 Test Results\n\n* 42 tests passed\n\nSuccess log" },
        { ...bot, id: "other", body: "Other Actions message" },
        { ...description, id: "human", body: body.replace("Failure log", "Human response") },
      ],
    }});
    renderApp();
    const list = await screen.findByLabelText("讨论楼层列表");
    expect(list).toHaveTextContent("Linux x64 Test Results · 1 test failed");
    expect(list).toHaveTextContent("Windows x64 Test Results · 42 tests passed");
    expect(list).not.toHaveTextContent("Failure log");
    expect(list).not.toHaveTextContent("Success log");
    expect(list).toHaveTextContent("Human response");
    expect(list).toHaveTextContent("Other Actions message");
    await user.click(screen.getByRole("button", { name: "展开 @github-actions 的发言" }));
    expect(list).toHaveTextContent("Failure log");
    await user.click(screen.getByRole("button", { name: "展开全部" }));
    expect(list).toHaveTextContent("Success log");
  });

  it("folds only marked LLVM bot summaries and respects manual expansion", async () => {
    const user = userEvent.setup();
    const [description] = PR_DISCUSSION.messages;
    if (!description) throw new Error("Missing PR fixture");
    const bot = { ...description, id: "bot", author_login: "llvmorg-github-actions" };
    const marker = "<!--LLVM PR SUMMARY COMMENT-->";
    installMock([PR_ITEM], { prDiscussion: {
      ...PR_DISCUSSION,
      messages: [
        description,
        { ...bot, body: `\n${marker}\n\n@llvm/pr-subscribers-foo\n\nFull diff: generated` },
        { ...bot, id: "failure", body: "Build failed" },
        { ...description, id: "human", body: `${marker}\n\nHuman comment` },
      ],
    }});
    renderApp();
    const list = await screen.findByLabelText("讨论楼层列表");
    expect(list).toHaveTextContent("Build failed");
    expect(list).toHaveTextContent("Human comment");
    expect(list).toHaveTextContent("@llvm/pr-subscribers-foo");
    expect(list).not.toHaveTextContent(marker);
    expect(list).not.toHaveTextContent("Full diff: generated");
    await user.click(screen.getByRole("button", { name: "展开 @llvmorg-github-actions 的发言" }));
    expect(list).toHaveTextContent("Full diff: generated");
    await user.click(screen.getByRole("button", { name: "折叠全部" }));
    expect(list).not.toHaveTextContent("Full diff: generated");
    await user.click(screen.getByRole("button", { name: "展开全部" }));
    expect(list).toHaveTextContent("Full diff: generated");
  });

  it("orders PR blocks by publication time without reversing a review thread", async () => {
    const user = userEvent.setup();
    const [description, comment] = PR_DISCUSSION.messages;
    if (!description || !comment) throw new Error("Missing PR fixture");
    installMock([PR_ITEM], { prDiscussion: {
      ...PR_DISCUSSION,
      messages: [
        description,
        { ...comment, review_id: "review1", diff_hunk: "@@ -12 +12 @@\n-old bounds" },
        { ...comment, id: "reply", review_id: "review2", parent_id: comment.id, depth: 2, sent_at: 500, body: "Later reply" },
        { ...description, id: "summary", review_id: "review1", sent_at: 300, body: "Review summary" },
        { ...description, id: "early", sent_at: 250, body: "Earlier comment" },
        { ...description, id: "late", sent_at: 400, body: "Latest comment" },
      ],
    }});
    renderApp();
    const list = await screen.findByLabelText("讨论楼层列表");
    expect(list.textContent).toMatch(/Latest comment.*Review summary.*Check bounds here.*Later reply.*Earlier comment/s);
    await user.click(screen.getByRole("button", {name: "最早在前"}));
    expect(list.textContent).toMatch(/Earlier comment.*Review summary.*Check bounds here.*Later reply.*Latest comment/s);
    expect(localStorage.getItem("coranto.preferences.v1")).toContain('"prCommentOrder":"oldest"');
    await user.click(screen.getByRole("button", {name: "时间顺序"}));
    expect(list.textContent).toMatch(/Check bounds here.*Earlier comment.*Review summary.*Latest comment.*Later reply/s);
    await user.click(screen.getByRole("button", {name: "最新在前"}));
    expect(list.textContent).toMatch(/Later reply.*Latest comment.*Review summary.*Earlier comment.*Check bounds here/s);
  });

  it("groups a GitHub review even when its summary follows the thread", async () => {
    const user = userEvent.setup();
    const [description, comment] = PR_DISCUSSION.messages;
    if (!description || !comment) throw new Error("Missing PR fixture");
    installMock([PR_ITEM], { prDiscussion: {
      ...PR_DISCUSSION,
      messages: [
        description,
        { ...comment, review_id: "review1", diff_hunk: "@@ -12 +12 @@\n-old bounds" },
        { ...comment, id: "reply", review_id: "review2", parent_id: comment.id, body: "Following up" },
        { ...description, id: "review1", review_id: "review1", body: "**Summary**" },
      ],
    }});
    renderApp();
    const article = (await screen.findByText("Summary")).closest("article");
    if (!article) throw new Error("Missing review card");
    expect(article).toHaveTextContent("Check bounds here.");
    expect(article).toHaveTextContent("Following up");
    const parentLink = within(article).getByRole("button", { name: "回复 @bob" });
    const parent = screen.getByText("Check bounds here.").closest("li");
    expect(parentLink).toHaveAttribute("aria-controls", parent?.id);
    expect(parentLink.closest("li")).not.toBe(parent);
    await user.click(parentLink);
    expect(parentLink).toHaveAttribute("aria-pressed", "true");
    await user.click(parentLink);
    expect(parentLink).toHaveAttribute("aria-pressed", "false");
    expect(article).toHaveTextContent("-old bounds");
    expect(screen.getAllByText("Check bounds here.")).toHaveLength(1);
    await user.click(within(article).getByRole("button", {name: "写下回复…"}));
    expect(within(article).getByRole("button", {name: "预检并回复"})).toBeDisabled();
    expect(within(article).getByRole("button", {name: "解决讨论"})).toBeEnabled();
    await user.type(within(article).getByLabelText("回复讨论"), "Still checking");
    expect(loadDiscussionDrafts()["pr-1:thread-9"]).toBe("Still checking");
    expect(article.querySelector("img")).toHaveAttribute("referrerpolicy", "no-referrer");
    await user.click(within(article).getByRole("button", {name:"查看改动"}));
    await user.click(await screen.findByRole("button", { name: "讨论" }));
    await user.click(await screen.findByRole("button", { name: "Still checking" }));
    expect(await screen.findByLabelText("回复讨论")).toHaveValue("Still checking");
  });

  it("keeps the author checklist out of the PR timeline until requested", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    renderApp();
    const trigger = await screen.findByRole("button", {name: "作者迭代清单"});
    expect(screen.queryByText("ci/llvm-check")).toBeNull();
    await user.click(trigger);
    const dialog = screen.getByRole("dialog", {name: "作者迭代清单"});
    expect(dialog).toHaveTextContent("ci/llvm-check");
    await user.click(within(dialog).getByRole("button", {name: "关闭"}));
    expect(screen.queryByRole("dialog", {name: "作者迭代清单"})).toBeNull();
    expect(trigger).toHaveFocus();
  });

  it("renders PR hunk lines with scroll+flash, handles missing line/file fallbacks, and preserves diff_side on reply", async () => {
    const user = userEvent.setup();
    installMock([PR_ITEM]);
    const scrollSpy = vi.fn();
    Element.prototype.scrollIntoView = scrollSpy;
    renderApp();

    await user.click(await screen.findByRole("button", { name: "作者迭代清单" }));
    const checklist = await screen.findByRole("dialog", { name: "作者迭代清单" });
    expect(checklist).toHaveTextContent("ci/llvm-check");
    expect(checklist).toHaveTextContent("仅在本地修改，不会自动推送或发信");

    // Valid range jump renders diff hunk, scrolls exact line into view, and flashes range rows.
    await user.click(within(checklist).getByRole("button", { name: "src/mask.rs:10-12" }));
    expect(await screen.findByLabelText("代码定位高亮")).toHaveTextContent(
      "已定位：src/mask.rs:10-12",
    );
    expect(document.querySelectorAll('[data-flashing="true"]')).toHaveLength(3);
    expect(scrollSpy).toHaveBeenCalled();

    // Missing line inside existing file surfaces line-specific fallback notice (no false flash!).
    await user.click(screen.getByRole("button", { name: "讨论" }));
    await user.click(await screen.findByRole("button", { name: "作者迭代清单" }));
    const missingLineBtn = await screen.findByRole("button", { name: "src/mask.rs:999" });
    await user.click(missingLineBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "在 src/mask.rs（sha-head）的当前改动 hunk 中未找到第 999 行",
    );
    expect(document.querySelectorAll('[data-flashing="true"]')).toHaveLength(0);

    // Missing file surfaces file-not-found fallback notice.
    await user.click(screen.getByRole("button", { name: "讨论" }));
    await user.click(await screen.findByRole("button", { name: "作者迭代清单" }));
    const missingFileBtn = await screen.findByRole("button", { name: "absent.rs:99" });
    await user.click(missingFileBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "未在当前版本 sha-head 的改动中找到文件 absent.rs",
    );

    // PR floor reply preserves `side: "old"` mapped from `LEFT`.
    await user.click(screen.getByRole("button", { name: "讨论" }));
    const bobFloor = (await screen.findByText("Check bounds here.")).closest("article")!;
    await user.click(within(bobFloor).getByRole("button", { name: "回复" }));
    expect(await screen.findByText("回复对象：@bob")).toBeInTheDocument();
    expect(useUiStore.getState().replyTarget?.threadId).toBe("thread-9");
    expect(useUiStore.getState().replyTarget?.filePath).toBe("src/mask.rs");
    expect(useUiStore.getState().replyTarget?.startLine).toBe(10);
    expect(useUiStore.getState().replyTarget?.endLine).toBe(12);
    expect(useUiStore.getState().replyTarget?.side).toBe("old");
  });

  it("waits cleanly for delayed /diff response and then scrolls and flashes the exact line", async () => {
    const user = userEvent.setup();
    const scrollSpy = vi.fn();
    Element.prototype.scrollIntoView = scrollSpy;

    let resolveDiff!: (res: Response) => void;
    const delayedDiffPromise = new Promise<Response>((resolve) => {
      resolveDiff = resolve;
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
      if (url === "/api/v1/items/pr-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-1/diff")) {
        return delayedDiffPromise;
      }
      if (url === "/api/v1/items/pr-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    await user.click(await screen.findByRole("button", { name: "作者迭代清单" }));
    const checklist = await screen.findByRole("dialog", { name: "作者迭代清单" });
    await user.click(within(checklist).getByRole("button", { name: "src/mask.rs:10-12" }));

    // While /diff is pending, shows loading state and NO false missing_file notice.
    expect(await screen.findByText("正在加载 Diff…")).toBeInTheDocument();
    expect(screen.queryByText(/未在当前版本/)).not.toBeInTheDocument();

    // Once /diff resolves, automatically renders hunk, scrolls & flashes lines 10-12.
    resolveDiff(jsonResponse(PR_DIFF));
    expect(await screen.findByLabelText("代码定位高亮")).toHaveTextContent(
      "已定位：src/mask.rs:10-12",
    );
    expect(document.querySelectorAll('[data-flashing="true"]')).toHaveLength(3);
    expect(scrollSpy).toHaveBeenCalled();
  });

  it("uses detail.item.latest_revision for jump anchors when inbox list cache lags behind", async () => {
    const user = userEvent.setup();
    const scrollSpy = vi.fn();
    Element.prototype.scrollIntoView = scrollSpy;

    const v3Detail: ItemDetailResponse = {
      ...ML_DETAIL,
      item: { ...ML_ITEM, latest_revision: "v3" },
    };
    const v3Diff: ItemDiffResponse = {
      ...ML_DIFF,
      revision: "v3",
      available_revisions: ["v1", "v2", "v3"],
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        // Inbox list cache is still stale at v2!
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-1/diff?revision=v3")) {
        return jsonResponse(v3Diff);
      }
      if (url === "/api/v1/items/ml-1") {
        // Detail has already updated to v3!
        return jsonResponse(v3Detail);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    const aBtns = await screen.findAllByRole("button", { name: "src/a.rs:12" });
    await user.click(aBtns[0]!);

    expect(await screen.findByLabelText("代码定位高亮")).toHaveTextContent(
      "已定位：src/a.rs:12",
    );
    expect(document.querySelectorAll('[data-flashing="true"]').length).toBeGreaterThanOrEqual(1);
    expect(useUiStore.getState().pendingCodeJump?.anchor.revision).toBe("v3");
    expect(useUiStore.getState().pendingCodeJump?.anchor.sourceRevision).toBe("v2");
    expect(scrollSpy).toHaveBeenCalled();
  });
});
