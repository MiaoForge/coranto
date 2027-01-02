import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { VerificationStrip } from "../components/VerificationStrip";
import { apiClient } from "../api/client";
import { decodeWsServerEvent } from "../api/decoders";
import {
  invalidateQueriesForWsEvent,
  MAX_LIVE_LOG_CHARS,
  queryKeys,
} from "../api/ws";
import type {
  BuildRecipeDto,
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
  ReplyDraftDto,
  SaveReplyDraftRequest,
  VerificationRunDto,
  WorktreeListResponse,
} from "../generated";
import { resetDraftQueueForTests } from "../utils/draftQueue";
import { useUiStore } from "../store/uiStore";

const ITEM: InboxItemSummaryDto = {
  id: "pr-1",
  repo_id: "repo-llvm",
  repo_slug: "llvm/llvm-project",
  repo_display_name: "LLVM",
  protocol: "github_pr",
  external_id: "pr:42",
  role: "authored",
  title: "Fix coroutine lifetime diagnostic",
  author_name: "ada",
  latest_revision: "abc1234",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 1,
  created_at: 100,
  updated_at: 200,
};

const DETAIL: ItemDetailResponse = {
  item: ITEM,
  mail_message_count: 0,
  pr_comment_count: 0,
  pr_check_count: 0,
  navigation_targets: [],
};

const DISCUSSION: ItemDiscussionResponse = {
  item_id: "pr-1",
  protocol: "github_pr",
  messages: [],
};

const DIFF: ItemDiffResponse = {
  item_id: "pr-1",
  protocol: "github_pr",
  revision: "abc1234",
  available_revisions: ["abc1234"],
  total_additions: 0,
  total_deletions: 0,
  viewed_count: 0,
  files: [],
};

const RECIPES: BuildRecipeDto[] = [
  {
    id: "rec-1",
    repo_id: "repo-llvm",
    name: "LLVM Lit",
    kind: "lit",
    steps: [
      {
        id: "compile",
        name: "Compile clang",
        program: "ninja",
        args: ["-C", "build", "clang"],
        env: {},
        timeout_secs: 300,
        continue_on_error: false,
      },
      {
        id: "lit",
        name: "Run llvm-lit",
        program: "llvm-lit",
        args: ["-v", "clang/test"],
        env: {},
        timeout_secs: 180,
        continue_on_error: false,
      },
    ],
    enabled: true,
    created_at: 100,
    updated_at: 100,
  },
];

const WORKTREES: WorktreeListResponse = {
  worktrees: [
    {
      id: "wt-1",
      item_id: "pr-1",
      repo_id: "repo-llvm",
      path: "/home/dev/.coranto/wt/llvm/pr-1",
      base_commit: "abc1234",
      applied_revision: "abc1234",
      status: "ready",
      disk_bytes: 2048,
      active_leases: 0,
      last_used_at: 150,
      created_at: 150,
      updated_at: 150,
    },
  ],
  disk_summary: { worktree_count: 1, total_disk_bytes: 2048 },
};

const MIXED_FAIL_RUN: VerificationRunDto = {
  id: "run-fail-1",
  item_id: "pr-1",
  repo_id: "repo-llvm",
  recipe_id: "rec-1",
  recipe_name: "LLVM Lit",
  worktree_id: "wt-1",
  worktree_path: "/home/dev/.coranto/wt/llvm/pr-1",
  revision: "abc1234",
  git_head_sha: "abc1234",
  worktree_tree_digest: "deadbeef1234567890",
  worktree_mutated_during_run: false,
  current_tree_digest: "deadbeef1234567890",
  status: "failed",
  source: "daemon_recipe_runner",
  started_at: 180,
  completed_at: 185,
  summary_text: "1/2 passed; step 'Run llvm-lit' failed (exit 1)",
  failure_attribution: "expected-warning line offset shifted by 2",
  tested_by_eligible: false,
  invalidation_reason: "run_did_not_pass",
  steps: [
    {
      id: "s-0",
      run_id: "run-fail-1",
      step_index: 0,
      step_id: "compile",
      name: "Compile clang",
      program: "ninja",
      args: ["-C", "build", "clang"],
      status: "passed",
      exit_code: 0,
      duration_ms: 1200,
      stdout: "compile ok\n",
      stderr: "",
      started_at: 180,
      completed_at: 182,
    },
    {
      id: "s-1",
      run_id: "run-fail-1",
      step_index: 1,
      step_id: "lit",
      name: "Run llvm-lit",
      program: "llvm-lit",
      args: ["-v", "clang/test"],
      status: "failed",
      exit_code: 1,
      duration_ms: 800,
      stdout: "",
      stderr: "FAIL: expected-warning not seen\n",
      started_at: 182,
      completed_at: 185,
    },
  ],
};

const PASSED_INVALIDATED_RUN: VerificationRunDto = {
  ...MIXED_FAIL_RUN,
  id: "run-pass-1",
  status: "passed",
  summary_text: "2/2 steps passed",
  failure_attribution: undefined,
  tested_by_eligible: false,
  invalidation_reason: "worktree_modified_after_run",
  steps: [
    {
      ...MIXED_FAIL_RUN.steps[0]!,
      run_id: "run-pass-1",
    },
    {
      ...MIXED_FAIL_RUN.steps[1]!,
      run_id: "run-pass-1",
      status: "passed",
      exit_code: 0,
      stdout: "lit all green\n",
      stderr: "",
    },
  ],
};

function makeJsonResponse(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function installFetchMock(
  runsRef: { current: VerificationRunDto[] },
  options?: {
    item?: InboxItemSummaryDto;
    detail?: ItemDetailResponse;
    discussion?: ItemDiscussionResponse;
    diff?: ItemDiffResponse;
    initialDraft?: ReplyDraftDto | null;
  },
) {
  const activeItem = options?.item ?? ITEM;
  const activeDetail = options?.detail ?? DETAIL;
  const activeDiscussion = options?.discussion ?? DISCUSSION;
  const activeDiff = options?.diff ?? DIFF;
  let storedDraft: ReplyDraftDto | null = options?.initialDraft ?? null;
  const savedDraftPayloads: SaveReplyDraftRequest[] = [];

  const spy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const raw =
      typeof input === "string"
        ? input
        : input instanceof URL
          ? input.toString()
          : input.url;
    const url = new URL(raw, "http://127.0.0.1:4173");
    const path = url.pathname;
    const method = init?.method ?? "GET";

    if (path === "/api/v1/updates/check") {
      return makeJsonResponse({ current: "0.1.2", latest: "0.1.2", signed: false, notes: "", checked_at: 1800000000, stale: false });
    }
    if (path === "/api/v1/agent/usage") {
      return makeJsonResponse({ records: [], windows: [], partial: false });
    }
    if (path === "/api/v1/auth/session") {
      return makeJsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
    }
    if (path === "/api/v1/repos/pinned") {
      return makeJsonResponse({ tiles: [] });
    }
    if (path === "/api/v1/repos") {
      return makeJsonResponse([]);
    }
    if (path === "/api/v1/subscriptions") {
      return makeJsonResponse([]);
    }
    if (path === "/api/v1/inbox") {
      return makeJsonResponse({
        items: [activeItem],
        total: 1,
        limit: 50,
        offset: 0,
        has_more: false,
      });
    }
    if (path === `/api/v1/items/${activeItem.id}` && method === "GET") {
      return makeJsonResponse(activeDetail);
    }
    if (path === `/api/v1/items/${activeItem.id}/discussion`) {
      return makeJsonResponse(activeDiscussion);
    }
    if (path === `/api/v1/items/${activeItem.id}/diff`) {
      return makeJsonResponse(activeDiff);
    }
    if (path === `/api/v1/items/${activeItem.id}/draft` && method === "GET") {
      return makeJsonResponse({ draft: storedDraft });
    }
    if (path === `/api/v1/items/${activeItem.id}/draft` && method === "PUT") {
      const payload = JSON.parse(String(init?.body ?? "{}")) as SaveReplyDraftRequest;
      savedDraftPayloads.push(payload);
      storedDraft = {
        id: `draft-${activeItem.id}`,
        item_id: activeItem.id,
        protocol: activeItem.protocol,
        ...payload,
        updated_at: 300,
      };
      return makeJsonResponse({ draft: storedDraft, audit_id: savedDraftPayloads.length });
    }
    if (path === `/api/v1/repos/${activeItem.repo_id}/recipes`) {
      return makeJsonResponse(RECIPES);
    }
    if (path === `/api/v1/items/${activeItem.id}/builds`) {
      return makeJsonResponse({ runs: runsRef.current });
    }
    if (path === "/api/v1/worktrees") {
      return makeJsonResponse(WORKTREES);
    }
    return makeJsonResponse({ code: "not_found", message: path }, 404);
  });

  return { spy, savedDraftPayloads };
}

class SilentWebSocket {
  static OPEN = 1;
  readyState = SilentWebSocket.OPEN;
  addEventListener(): void {}
  send(): void {}
  close(): void {}
}

describe("Dual Build UI (Issue #17)", () => {
  beforeEach(() => {
    resetDraftQueueForTests();
    apiClient.setCsrfToken("csrf-1");
    useUiStore.setState({
      selectedView: "all",
      triageFilter: "active",
      showArchived: false,
      selectedRepoId: null,
      selectedItemId: "pr-1",
      activePatchIndex: 0,
      activeTab: "thread",
      pendingBuildStepJump: null,
      authorIterationsByItem: {},
      authorChangelogsByItem: {},
      authenticated: true,
      authPromptOpen: false,
      toasts: [],
    });
    vi.stubGlobal("WebSocket", SilentWebSocket);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("opens the build tab from the header before the first run", async () => {
    installFetchMock({ current: [] });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const user = userEvent.setup();
    render(<QueryClientProvider client={qc}><App /></QueryClientProvider>);
    await user.click(await screen.findByRole("button", { name: /查看构建与验证/ }));
    expect(await screen.findByLabelText("选择构建配方")).toBeInTheDocument();
    expect(useUiStore.getState().activeTab).toBe("build");
  });

  it("renders inline verification strip across 讨论/改动/回信 and jumps directly to expanded step in 构建", async () => {
    const runsRef = { current: [MIXED_FAIL_RUN] };
    installFetchMock(runsRef);
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const user = userEvent.setup();

    render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    // Visible on 讨论
    await screen.findByTestId("inline-verify-strip");

    // Visible on 改动
    await user.click(screen.getByRole("button", { name: "改动" }));
    expect(screen.getByTestId("inline-verify-strip")).toBeInTheDocument();

    // Visible on 回信
    await user.click(screen.getByRole("button", { name: "回信" }));
    expect(screen.getByTestId("inline-verify-strip")).toBeInTheDocument();

    // Clicking the passed node badge jumps straight to 构建, hides strip, and expands/highlights step 0
    await user.click(screen.getByTestId("verify-strip-node-0"));
    await waitFor(() => {
      expect(useUiStore.getState().activeTab).toBe("build");
    });
    expect(screen.queryByTestId("inline-verify-strip")).not.toBeInTheDocument();

    const step0 = await screen.findByTestId("build-step-node-0");
    expect(step0).toHaveAttribute("data-expanded", "true");
    expect(step0).toHaveAttribute("data-highlighted", "true");
    expect(screen.getByText(/compile ok/)).toBeInTheDocument();
  });

  it("collapses passed steps by default and auto-expands failed steps with logs", async () => {
    const runsRef = { current: [MIXED_FAIL_RUN] };
    installFetchMock(runsRef);
    useUiStore.setState({ activeTab: "build" });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });

    render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    const step0 = await screen.findByTestId("build-step-node-0");
    const step1 = await screen.findByTestId("build-step-node-1");
    expect(step0).toHaveAttribute("data-expanded", "false");
    expect(step1).toHaveAttribute("data-expanded", "true");
    expect(screen.queryByTestId("build-step-logs-0")).not.toBeInTheDocument();
    expect(screen.getByTestId("build-step-logs-1")).toHaveTextContent(
      "FAIL: expected-warning not seen",
    );
  });

  it("persists failure attribution into GitHub PR PUT /draft preserving existing fields without ephemeral box", async () => {
    const runsRef = { current: [MIXED_FAIL_RUN] };
    const existingPrDraft: ReplyDraftDto = {
      id: "draft-pr-1",
      item_id: "pr-1",
      protocol: "github_pr",
      target_revision: "abc1234",
      to: [],
      cc: [],
      review_decision: "request_changes",
      body_text: "Existing PR summary",
      inline_comments: [
        {
          id: "c-1",
          file_path: "clang/lib/Sema.cpp",
          diff_side: "RIGHT",
          start_line: 12,
          body: "Check lifetime",
          origin: "manual",
        },
      ],
      dismissed_inline_ids: ["old-1"],
      trim_context: false,
      trailers: [],
      updated_at: 190,
    };
    const { spy: fetchSpy, savedDraftPayloads } = installFetchMock(runsRef, {
      initialDraft: existingPrDraft,
    });
    useUiStore.setState({ activeTab: "build" });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const invalidateSpy = vi.spyOn(qc, "invalidateQueries");
    const user = userEvent.setup();

    render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    const attachBtn = await screen.findByRole("button", {
      name: "附加失败归因到回信草稿",
    });
    await user.click(attachBtn);

    await waitFor(() => {
      expect(savedDraftPayloads).toHaveLength(1);
      expect(useUiStore.getState().activeTab).toBe("reply");
    });

    const savedPayload = savedDraftPayloads[0]!;
    expect(savedPayload.review_decision).toBe("request_changes");
    expect(savedPayload.body_text).toContain("Existing PR summary");
    expect(savedPayload.body_text).toContain("expected-warning line offset shifted by 2");
    expect(savedPayload.inline_comments).toEqual(existingPrDraft.inline_comments);
    expect(savedPayload.dismissed_inline_ids).toEqual(["old-1"]);
    expect(savedPayload.trim_context).toBe(false);
    expect(savedPayload.quote_block).toBeUndefined();
    expect(savedPayload.manual_body).toBeUndefined();
    expect(savedPayload.closing_note).toBeUndefined();
    expect(savedPayload.subject).toBeUndefined();

    expect(invalidateSpy).toHaveBeenCalledWith({
      queryKey: queryKeys.itemDraft("pr-1"),
    });
    expect(screen.queryByTestId("reply-draft-attachments")).not.toBeInTheDocument();

    // Verify no outbound send mutation was invoked.
    const postCalls = fetchSpy.mock.calls.filter(
      ([url, init]) =>
        init?.method === "POST" &&
        !String(url).startsWith("/api/v1/logs/frontend"),
    );
    expect(postCalls.map(([url, init]) => [String(url), JSON.parse(String(init?.body))])).toEqual([
      ["/api/v1/agent/usage", { source: "codex", scope: "limits", mode: "cached" }],
      ["/api/v1/agent/usage", { source: "agy", scope: "limits", mode: "cached" }],
      ["/api/v1/agent/usage", { source: "codex", scope: "limits", mode: "auto" }],
      ["/api/v1/agent/usage", { source: "agy", scope: "limits", mode: "auto" }],
      ["/api/v1/updates/check", { force: false }],
    ]);
  });

  it("persists verified summary into Mailing List PUT /draft preserving headers and trailers", async () => {
    const mlItem: InboxItemSummaryDto = {
      ...ITEM,
      id: "ml-1",
      protocol: "mailing_list",
      external_id: "series:1",
      title: "[PATCH v2] riscv: fix tlb",
      author_email: "ada@example.org",
    };
    const mlDetail: ItemDetailResponse = {
      ...DETAIL,
      item: mlItem,
    };
    const mlDiscussion: ItemDiscussionResponse = {
      item_id: "ml-1",
      protocol: "mailing_list",
      messages: [],
    };
    const mlDiff: ItemDiffResponse = {
      ...DIFF,
      item_id: "ml-1",
      protocol: "mailing_list",
    };
    const existingMlDraft: ReplyDraftDto = {
      id: "draft-ml-1",
      item_id: "ml-1",
      protocol: "mailing_list",
      target_revision: "abc1234",
      target_message_id: "root@example.org",
      reply_to_addr: "ada@example.org",
      subject: "Re: [PATCH v2] riscv: fix tlb",
      to: ["ada@example.org"],
      cc: ["linux-riscv@lists.infradead.org"],
      body_text: "> line\n\nLooks good overall.",
      quote_block: "> line",
      manual_body: "Looks good overall.",
      closing_note: "Thanks!",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: true,
      trailers: [{ key: "Reviewed-by", value: "Bob <bob@example.org>" }],
      updated_at: 190,
    };
    const mlPassedRun: VerificationRunDto = {
      ...PASSED_INVALIDATED_RUN,
      item_id: "ml-1",
    };
    const runsRef = { current: [mlPassedRun] };
    const { savedDraftPayloads } = installFetchMock(runsRef, {
      item: mlItem,
      detail: mlDetail,
      discussion: mlDiscussion,
      diff: mlDiff,
      initialDraft: existingMlDraft,
    });
    useUiStore.setState({ selectedItemId: "ml-1", activeTab: "build" });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const user = userEvent.setup();

    render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    await user.click(
      await screen.findByRole("button", { name: "附加验证结论到回信草稿" }),
    );

    await waitFor(() => {
      expect(savedDraftPayloads).toHaveLength(1);
    });
    const saved = savedDraftPayloads[0]!;
    expect(saved.subject).toBe("Re: [PATCH v2] riscv: fix tlb");
    expect(saved.target_message_id).toBe("root@example.org");
    expect(saved.reply_to_addr).toBe("ada@example.org");
    expect(saved.to).toEqual(["ada@example.org"]);
    expect(saved.cc).toEqual(["linux-riscv@lists.infradead.org"]);
    expect(saved.quote_block).toBe("> line");
    expect(saved.closing_note).toBe("Thanks!");
    expect(saved.trailers).toEqual(existingMlDraft.trailers);
    expect(saved.manual_body).toContain("Looks good overall.");
    expect(saved.manual_body).toContain("2/2 steps passed");
    expect(saved.body_text).toContain("2/2 steps passed");
    expect(saved.body_text).not.toContain("Tree digest:");
    expect(saved.body_text).not.toContain("daemon_recipe_runner");
    expect(saved.review_decision).toBeUndefined();
    expect(saved.inline_comments).toEqual([]);
    expect(saved.dismissed_inline_ids).toEqual([]);
  });

  it("disables draft attachment on non-terminal running and cancelled builds", async () => {
    const runningRun: VerificationRunDto = {
      ...MIXED_FAIL_RUN,
      id: "run-running",
      status: "running",
      completed_at: undefined,
      failure_attribution: undefined,
    };
    const cancelledRun: VerificationRunDto = {
      ...MIXED_FAIL_RUN,
      id: "run-cancelled",
      status: "cancelled",
      failure_attribution: undefined,
    };
    const runsRef = { current: [runningRun, cancelledRun] };
    installFetchMock(runsRef);
    useUiStore.setState({ activeTab: "build" });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const user = userEvent.setup();

    render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    const runningBtn = await screen.findByRole("button", {
      name: "构建完成后可附加到回信草稿",
    });
    expect(runningBtn).toBeDisabled();
    expect(
      screen.queryByRole("button", { name: "附加失败归因到回信草稿" }),
    ).not.toBeInTheDocument();

    await user.selectOptions(
      screen.getByLabelText("选择历史运行记录"),
      "run-cancelled",
    );
    const cancelledBtn = await screen.findByRole("button", {
      name: "已取消，不可附加到回信草稿",
    });
    expect(cancelledBtn).toBeDisabled();
    expect(
      screen.queryByRole("button", { name: "附加失败归因到回信草稿" }),
    ).not.toBeInTheDocument();
  });

  it("distinguishes a local Agent command from a stale trusted build", () => {
    render(<VerificationStrip latestRun={{
      ...PASSED_INVALIDATED_RUN,
      source: "agent_mcp_note",
      invalidation_reason: "untrusted_verification_source",
    }} onOpenBuildTab={vi.fn()} onJumpToStep={vi.fn()}/>);
    const strip = screen.getByTestId("inline-verify-strip");
    expect(strip).toHaveTextContent("退出码 0");
    expect(strip).not.toHaveTextContent("已失效");
    expect(strip).not.toHaveTextContent("工作树已变更");
  });

  it("shows invalidated Tested-by indicator and applies live WS BuildStepLog updates", async () => {
    const runsRef = { current: [PASSED_INVALIDATED_RUN] };
    installFetchMock(runsRef);
    useUiStore.setState({ activeTab: "build" });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });

    render(
      <QueryClientProvider client={qc}>
        <App />
      </QueryClientProvider>,
    );

    const indicator = await screen.findByTestId("tested-by-indicator");
    expect(indicator).toHaveTextContent("已失效");
    expect(indicator).toHaveTextContent("工作树在运行完成后发生修改");

    // Strict decoder accepts valid BuildStepLog and rejects malformed frames.
    const decoded = decodeWsServerEvent({
      type: "build_step_log",
      payload: {
        run_id: "run-pass-1",
        item_id: "pr-1",
        step_index: 1,
        step_id: "lit",
        status: "failed",
        stream: "stderr",
        chunk: "LIVE_WS_ERR_LINE\n",
        timestamp: 200,
      },
    });
    expect(decoded).not.toBeNull();
    expect(
      decodeWsServerEvent({
        type: "build_step_log",
        payload: { run_id: "x", status: "bogus" },
      }),
    ).toBeNull();

    // Applying the WS event updates cached run logs live and triggers auto-expand on failure.
    act(() => {
      if (decoded) {
        invalidateQueriesForWsEvent(qc, decoded, { activeItemId: "pr-1" });
      }
    });

    await waitFor(() => {
      expect(screen.getByTestId("build-step-logs-1")).toHaveTextContent(
        "LIVE_WS_ERR_LINE",
      );
    });
    expect(qc.getQueryData(queryKeys.itemBuilds("pr-1"))).toBeDefined();

    // Oversized live WS log chunks are tail-capped to MAX_LIVE_LOG_CHARS.
    const huge = "x".repeat(MAX_LIVE_LOG_CHARS + 1024);
    const hugeEv = decodeWsServerEvent({
      type: "build_step_log",
      payload: {
        run_id: "run-pass-1",
        item_id: "pr-1",
        step_index: 1,
        step_id: "lit",
        status: "failed",
        stream: "stdout",
        chunk: huge,
        timestamp: 201,
      },
    });
    act(() => {
      if (hugeEv) {
        invalidateQueriesForWsEvent(qc, hugeEv, { activeItemId: "pr-1" });
      }
    });
    await waitFor(() => {
      const logs = screen.getByTestId("build-step-logs-1");
      expect(logs.textContent).toContain("[output truncated]");
    });
    const cached = qc.getQueryData<{ runs: VerificationRunDto[] }>(
      queryKeys.itemBuilds("pr-1"),
    );
    expect(cached?.runs[0]?.steps[1]?.stdout.length).toBeLessThanOrEqual(
      MAX_LIVE_LOG_CHARS,
    );
  });

  it("does not present the previous revision as verified after sync", async () => {
    installFetchMock({ current: [{...PASSED_INVALIDATED_RUN, tested_by_eligible:true, revision:"old-head"}] });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const user = userEvent.setup();
    render(<QueryClientProvider client={qc}><App /></QueryClientProvider>);
    await user.click(await screen.findByRole("button", { name: /查看构建与验证/ }));
    await screen.findByTestId("tested-by-indicator");
    expect(screen.getByTestId("tested-by-indicator")).toHaveTextContent("此记录属于其他版本");
  });

  it("edits an existing multi-step recipe with env vars, reordering, timeout, and continue_on_error (#178)", async () => {
    const user = userEvent.setup();
    const onUpdateRecipe = vi.fn().mockResolvedValue(undefined);
    const existingRecipe: BuildRecipeDto = {
      id: "recipe-multi",
      repo_id: "repo-1",
      name: "Full CI",
      kind: "build" as const,
      enabled: true,
      steps: [
        {
          id: "s1",
          name: "Configure",
          program: "cmake",
          args: ["-B", "build"],
          env: { CC: "clang" },
          timeout_secs: 120,
          continue_on_error: false,
        },
        {
          id: "s2",
          name: "Test",
          program: "ctest",
          args: ["--test-dir", "build"],
          env: {},
          timeout_secs: 300,
          continue_on_error: false,
        },
      ],
      created_at: 100,
      updated_at: 100,
    };

    const { BuildTab } = await import("../components/BuildTab");
    render(
      <BuildTab
        itemId="pr-1"
        repoId="repo-1"
        recipes={[existingRecipe]}
        runs={[]}
        worktree={null}
        pendingJump={null}
        isLoading={false}
        isStarting={false}
        isCancelling={false}
        isPreparingWorktree={false}
        errorMessage={null}
        onClearPendingJump={vi.fn()}
        onPrepareWorktree={vi.fn()}
        onStartBuild={vi.fn()}
        onCancelBuild={vi.fn()}
        onCreateRecipe={vi.fn().mockResolvedValue(undefined)}
        onUpdateRecipe={onUpdateRecipe}
        onDeleteRecipe={vi.fn().mockResolvedValue(undefined)}
        onAttachToReplyDraft={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "配置配方" }));
    await user.click(screen.getByRole("button", { name: "编辑配方 Full CI" }));

    // Reorder step 2 above step 1.
    await user.click(screen.getByRole("button", { name: "上移步骤 2" }));
    // Add a third step.
    await user.click(screen.getByRole("button", { name: "添加步骤" }));
    await user.type(screen.getByLabelText("步骤 3 程序"), "echo");
    await user.type(screen.getByLabelText("步骤 3 参数"), "done");
    await user.type(screen.getByLabelText("步骤 3 环境变量"), "FOO=bar");
    await user.clear(screen.getByLabelText("步骤 3 超时（秒）"));
    await user.type(screen.getByLabelText("步骤 3 超时（秒）"), "45");

    const step3 = screen.getByTestId("recipe-step-editor-2");
    await user.click(within(step3).getByRole("checkbox", { name: /continue_on_error/ }));

    await user.click(screen.getByRole("button", { name: "更新配方" }));
    await waitFor(() => {
      expect(onUpdateRecipe).toHaveBeenCalledTimes(1);
    });
    const [calledId, payload] = onUpdateRecipe.mock.calls[0]!;
    expect(calledId).toBe("recipe-multi");
    expect(payload.steps.map((s: { name: string }) => s.name)).toEqual([
      "Test",
      "Configure",
      "Step 3",
    ]);
    expect(payload.steps[1].env).toEqual({ CC: "clang" });
    expect(payload.steps[2].env).toEqual({ FOO: "bar" });
    expect(payload.steps[2].timeout_secs).toBe(45);
    expect(payload.steps[2].continue_on_error).toBe(true);
  });

  it("preserves argument boundaries with whitespace, quotes, escapes, and empty args when editing recipes (#178)", async () => {
    const user = userEvent.setup();
    const onUpdateRecipe = vi.fn().mockResolvedValue(undefined);
    const { BuildTab } = await import("../components/BuildTab");
    const { formatRecipeArgs, parseRecipeArgs } = await import(
      "../utils/recipeArgs"
    );

    const trickyArgs = [
      "-c",
      'true && false && echo "hello world" && printf \'a\\tb\n\'',
      "",
      "plain-flag",
      "path\\with\\backslash",
    ];
    expect(parseRecipeArgs(formatRecipeArgs(trickyArgs))).toEqual({
      args: trickyArgs,
    });
    expect(parseRecipeArgs('-c "unterminated')).toEqual({
      error: "参数中存在未闭合的双引号",
    });

    const shellRecipe: BuildRecipeDto = {
      id: "recipe-shell",
      repo_id: "repo-1",
      name: "Shell Check",
      kind: "test" as const,
      enabled: true,
      steps: [
        {
          id: "s-bash",
          name: "Bash Guard",
          program: "bash",
          args: ["-c", "true && false"],
          env: {},
          timeout_secs: 60,
          continue_on_error: false,
        },
      ],
      created_at: 100,
      updated_at: 100,
    };

    render(
      <BuildTab
        itemId="pr-1"
        repoId="repo-1"
        recipes={[shellRecipe]}
        runs={[]}
        worktree={null}
        pendingJump={null}
        isLoading={false}
        isStarting={false}
        isCancelling={false}
        isPreparingWorktree={false}
        errorMessage={null}
        onClearPendingJump={vi.fn()}
        onPrepareWorktree={vi.fn()}
        onStartBuild={vi.fn()}
        onCancelBuild={vi.fn()}
        onCreateRecipe={vi.fn().mockResolvedValue(undefined)}
        onUpdateRecipe={onUpdateRecipe}
        onDeleteRecipe={vi.fn().mockResolvedValue(undefined)}
        onAttachToReplyDraft={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "配置配方" }));
    await user.click(screen.getByRole("button", { name: "编辑配方 Shell Check" }));

    const nameInput = screen.getByDisplayValue("Shell Check");
    await user.clear(nameInput);
    await user.type(nameInput, "Shell Check Renamed");

    await user.click(screen.getByRole("button", { name: "更新配方" }));
    await waitFor(() => {
      expect(onUpdateRecipe).toHaveBeenCalledTimes(1);
    });
    const [calledId, payload] = onUpdateRecipe.mock.calls[0]!;
    expect(calledId).toBe("recipe-shell");
    expect(payload.name).toBe("Shell Check Renamed");
    expect(payload.steps[0].args).toEqual(["-c", "true && false"]);
  });
});
