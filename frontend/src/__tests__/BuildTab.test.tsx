import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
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
  VerificationRunDto,
  WorktreeListResponse,
} from "../generated";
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

function installFetchMock(runsRef: { current: VerificationRunDto[] }) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const raw =
      typeof input === "string"
        ? input
        : input instanceof URL
          ? input.toString()
          : input.url;
    const url = new URL(raw, "http://127.0.0.1:4173");
    const path = url.pathname;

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
        items: [ITEM],
        total: 1,
        limit: 50,
        offset: 0,
        has_more: false,
      });
    }
    if (path === "/api/v1/items/pr-1") {
      return makeJsonResponse(DETAIL);
    }
    if (path === "/api/v1/items/pr-1/discussion") {
      return makeJsonResponse(DISCUSSION);
    }
    if (path === "/api/v1/items/pr-1/diff") {
      return makeJsonResponse(DIFF);
    }
    if (path === "/api/v1/repos/repo-llvm/recipes") {
      return makeJsonResponse(RECIPES);
    }
    if (path === "/api/v1/items/pr-1/builds") {
      return makeJsonResponse({ runs: runsRef.current });
    }
    if (path === "/api/v1/worktrees") {
      return makeJsonResponse(WORKTREES);
    }
    return makeJsonResponse({ code: "not_found", message: path }, 404);
  });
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
      replyDraftAttachments: {},
      authenticated: true,
      authPromptOpen: false,
      toastMessage: null,
      syncMessage: null,
    });
    vi.stubGlobal("WebSocket", SilentWebSocket);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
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

  it("attaches failure attribution or verified summary to Reply draft without auto-sending", async () => {
    const runsRef = { current: [MIXED_FAIL_RUN] };
    const fetchSpy = installFetchMock(runsRef);
    useUiStore.setState({ activeTab: "build" });
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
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
      expect(useUiStore.getState().activeTab).toBe("reply");
    });
    const attachments = await screen.findByTestId("reply-draft-attachments");
    expect(attachments).toHaveTextContent("expected-warning line offset shifted by 2");
    expect(attachments).toHaveTextContent("未自动发送");

    // Verify no outbound send mutation was invoked.
    const postCalls = fetchSpy.mock.calls.filter(([, init]) => init?.method === "POST");
    expect(postCalls).toHaveLength(0);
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
});
