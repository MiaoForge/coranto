import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { AgentBar } from "../components/AgentBar";
import type {
  AgentReviewCommentDto,
  AgentSuggestionDecision,
  AgentSuggestionsResponse,
} from "../generated";
import { useMarginStore } from "../store/marginStore";
import { useUiStore } from "../store/uiStore";
import { marginScopeKey } from "../utils/marginLayout";

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function extractDecision(body: BodyInit | null | undefined): AgentSuggestionDecision {
  if (typeof body !== "string") {
    return "adopt";
  }
  const parsed: unknown = JSON.parse(body);
  if (
    typeof parsed === "object" &&
    parsed !== null &&
    "decision" in parsed &&
    (parsed.decision === "adopt" ||
      parsed.decision === "dismiss" ||
      parsed.decision === "restore")
  ) {
    return parsed.decision;
  }
  throw new Error("unexpected decision payload");
}

const SAMPLE_COMMENT: AgentReviewCommentDto = {
  suggestion_id: "sess-1-rev-1",
  session_id: "sess-1",
  item_id: "item-1",
  revision: "v3",
  file_path: "arch/riscv/mm/tlbflush.c",
  line_start: 42,
  line_end: 44,
  side: "new",
  severity: "high",
  category: "locking",
  title: "Switch to irqsave lock",
  body: "Interrupts can fire while holding this lock.",
  suggested_comment: "Could we use raw_spin_lock_irqsave() here?",
  provider: "codex",
  evidence_snippet: "raw_spin_lock(&ctx->lock);",
  status: "open",
  created_at: 1000,
};

function renderAgentBar() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <AgentBar itemId="item-1" revision="v3" protocol="mailing_list" />
    </QueryClientProvider>,
  );
}

describe("AgentBar", () => {
  beforeEach(() => {
    apiClient.setCsrfToken("csrf-test");
    useMarginStore.getState().resetAll();
    useUiStore.setState({
      authenticated: true,
      agentLiveProgress: {},
      toasts: [],
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("mounts context chips, switches provider, starts run, and stops cleanly", async () => {
    const startCalls: unknown[] = [];
    const stopCalls: string[] = [];

    const initialData: AgentSuggestionsResponse = {
      item_id: "item-1",
      revision: "v3",
      comments: [],
      build_notes: [],
      active_runs: [],
    };

    const runningRun = {
      run_id: "run-42",
      session_id: "sess-42",
      item_id: "item-1",
      revision: "v3",
      provider: "ensemble" as const,
      contexts: ["current_diff", "worktree_logs"],
      prompt: "Check locking",
      status: "running" as const,
      stage: "analyzing",
      progress_message: "Scanning hunks…",
      started_at: 1000,
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";

      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse(initialData);
      }
      if (url.endsWith("/agent/runs") && method === "POST") {
        startCalls.push(
          typeof init?.body === "string" ? JSON.parse(init.body) : null,
        );
        return jsonResponse(runningRun, 202);
      }
      if (url.endsWith("/agent/runs/run-42/stop") && method === "POST") {
        stopCalls.push(url);
        return jsonResponse({ ...runningRun, status: "cancelled" });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    await user.click(screen.getByRole("button", { name: "附加上下文" }));
    await user.click(screen.getByRole("button", { name: /\+ Worktree logs/ }));
    expect(
      screen.getByRole("button", { name: /✓ Worktree logs/ }),
    ).toBeInTheDocument();

    await user.selectOptions(
      screen.getByRole("combobox", { name: "选择 Coding Agent Provider" }),
      "ensemble",
    );

    await user.type(
      screen.getByRole("textbox", { name: "Coding Agent 指令输入" }),
      "Check locking",
    );
    await user.click(
      screen.getByRole("button", { name: "发送给 Coding Agent" }),
    );

    await waitFor(() => {
      expect(startCalls).toHaveLength(1);
    });
    expect(startCalls[0]).toEqual({
      prompt: "Check locking",
      provider: "ensemble",
      contexts: ["current_diff", "worktree_logs"],
      revision: "v3",
    });

    expect(await screen.findByText("Scanning hunks…")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "停止" }));

    await waitFor(() => {
      expect(stopCalls).toHaveLength(1);
    });
  });

  it("displays suggestions and untrusted build notes with reversible adopt/restore", async () => {
    let currentStatus: "open" | "adopted" | "dismissed" = "open";
    const decisions: AgentSuggestionDecision[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";

      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse({
          item_id: "item-1",
          revision: "v3",
          comments: [{ ...SAMPLE_COMMENT, status: currentStatus }],
          build_notes: [
            {
              note_id: "sess-1-bld-1",
              session_id: "sess-1",
              item_id: "item-1",
              revision: "v3",
              summary: "QEMU smoke run",
              command: "make ARCH=riscv",
              exit_code: 0,
              notes: "Agent observation only",
              provider: "codex",
              source: "agent_mcp_note",
              tested_by_eligible: false,
              created_at: 1001,
            },
          ],
          active_runs: [],
        });
      }
      if (url.endsWith("/decision") && method === "POST") {
        const decision = extractDecision(init?.body);
        decisions.push(decision);
        currentStatus =
          decision === "adopt"
            ? "adopted"
            : decision === "dismiss"
              ? "dismissed"
              : "open";
        return jsonResponse({
          suggestion_id: SAMPLE_COMMENT.suggestion_id,
          item_id: "item-1",
          revision: "v3",
          decision,
          status: currentStatus,
          audit_id: 7,
          updated_at: 1002,
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    await user.click(await screen.findByRole("button", { name: "展开 Agent 建议" }));
    expect(await screen.findByText("Switch to irqsave lock")).toBeInTheDocument();
    expect(
      screen.getByText(/agent_mcp_note · 未获 Tested-by 资格/),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "采纳到草稿" }));
    await waitFor(() => {
      expect(decisions).toEqual(["adopt"]);
    });

    const scope = marginScopeKey("item-1", "v3");
    const adoptedDrafts = useMarginStore.getState().draftsByScope[scope] ?? [];
    expect(adoptedDrafts).toHaveLength(1);
    expect(adoptedDrafts[0]).toMatchObject({
      itemId: "item-1",
      revision: "v3",
      filePath: "arch/riscv/mm/tlbflush.c",
      side: "new",
      startLine: 42,
      endLine: 44,
      origin: "ai",
      sourceSuggestionId: SAMPLE_COMMENT.suggestion_id,
    });

    expect(await screen.findByRole("button", { name: "退回" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "退回" }));
    await waitFor(() => {
      expect(decisions).toEqual(["adopt", "restore"]);
    });
    expect(useMarginStore.getState().draftsByScope[scope] ?? []).toHaveLength(0);
  });

  it("does not mutate marginStore when decision API fails", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse({
          item_id: "item-1",
          revision: "v3",
          comments: [SAMPLE_COMMENT],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url.endsWith("/decision") && method === "POST") {
        return jsonResponse(
          { code: "server_error", message: "boom" },
          500,
        );
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    await user.click(await screen.findByRole("button", { name: "展开 Agent 建议" }));
    await user.click(await screen.findByRole("button", { name: "采纳到草稿" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("boom");
    const scope = marginScopeKey("item-1", "v3");
    expect(useMarginStore.getState().draftsByScope[scope] ?? []).toHaveLength(0);
    expect(
      useMarginStore.getState().adoptedSuggestionIdsByScope[scope] ?? [],
    ).toHaveLength(0);
  });

  it("offers non-destructive translation suggestion preserving manual editing", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse({
          item_id: "item-1",
          revision: "v3",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url.endsWith("/agent/translate") && method === "POST") {
        return jsonResponse({
          item_id: "item-1",
          target: "mailing_list72_col",
          provider: "codex",
          suggested_text: "Could we use raw_spin_lock_irqsave() here?",
          used_fallback: false,
          stripped_forbidden_trailers: false,
          warnings: [],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    await user.click(screen.getByRole("button", { name: "打开翻译辅助" }));

    const textarea = screen.getByRole("textbox", { name: "待翻译草稿" });
    await user.type(textarea, "请这里改用 irqsave");
    await user.click(screen.getByRole("button", { name: "生成译文建议" }));

    expect(
      await screen.findByText("Could we use raw_spin_lock_irqsave() here?"),
    ).toBeInTheDocument();
    expect(textarea).toHaveValue("请这里改用 irqsave");
    expect(textarea).toBeEnabled();

    await user.click(screen.getByRole("button", { name: "应用到编辑框" }));
    expect(textarea).toHaveValue("Could we use raw_spin_lock_irqsave() here?");
    expect(textarea).toBeEnabled();
  });

  it("scopes live progress by revision and ignores out-of-order completion for another runId", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "item-1",
          revision: "v3",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // Progress belonging to v2 must NOT appear while viewing v3.
    useUiStore.setState({
      agentLiveProgress: {
        "item-1": {
          runId: "run-v2",
          revision: "v2",
          stage: "analyzing",
          message: "Old v2 progress",
        },
      },
    });
    const { rerender } = renderAgentBar();
    expect(screen.queryByText("Old v2 progress")).not.toBeInTheDocument();

    // Progress belonging to v3 appears, and clearing with a stale runId does NOT clear it.
    act(() => {
      useUiStore.getState().setAgentLiveProgress("item-1", {
        runId: "run-v3-active",
        revision: "v3",
        stage: "running",
        message: "Active v3 progress",
      });
    });
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    rerender(
      <QueryClientProvider client={client}>
        <AgentBar itemId="item-1" revision="v3" protocol="mailing_list" />
      </QueryClientProvider>,
    );
    expect(await screen.findByText("Active v3 progress")).toBeInTheDocument();

    act(() => {
      useUiStore.getState().clearAgentLiveProgress("item-1", "run-other-stale");
    });
    expect(
      useUiStore.getState().agentLiveProgress["item-1"]?.runId,
    ).toBe("run-v3-active");

    act(() => {
      useUiStore.getState().clearAgentLiveProgress("item-1", "run-v3-active");
    });
    expect(useUiStore.getState().agentLiveProgress["item-1"]).toBeUndefined();
  });

  it("removes dismissed suggestion ID from marginStore when restoring (#174)", async () => {
    const scope = marginScopeKey("item-1", "v3");
    useMarginStore.getState().dismissSuggestion(scope, "sug-dismissed");
    expect(
      useMarginStore.getState().dismissedSuggestionIdsByScope[scope],
    ).toEqual(["sug-dismissed"]);

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse({
          item_id: "item-1",
          revision: "v3",
          comments: [
            {
              ...SAMPLE_COMMENT,
              suggestion_id: "sug-dismissed",
              status: "dismissed",
            },
          ],
          build_notes: [],
          active_runs: [],
        });
      }
      if (
        url === "/api/v1/agent/suggestions/sug-dismissed/decision" &&
        method === "POST"
      ) {
        return jsonResponse({
          suggestion_id: "sug-dismissed",
          item_id: "item-1",
          revision: "v3",
          decision: "restore",
          status: "open",
          audit_id: 99,
          updated_at: 300,
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    await user.click(await screen.findByRole("button", { name: "展开 Agent 建议" }));
    await user.click(await screen.findByRole("button", { name: "退回" }));

    await waitFor(() => {
      expect(
        useMarginStore.getState().dismissedSuggestionIdsByScope[scope] ?? [],
      ).toEqual([]);
    });
  });

  it("displays discovered provider availability and allows selecting generic_acp", async () => {
    const startCalls: unknown[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";

      if (url.endsWith("/agent/providers") && method === "GET") {
        return jsonResponse({
          providers: [
            {
              kind: "codex",
              display_name: "Codex",
              executable: "codex",
              installed: true,
              resolved_path: "/usr/local/bin/codex",
              version: "codex-cli 1.2.3",
              auth_state: "unauthenticated",
              auth_hint: "not logged in",
              acp_capable: true,
            },
            {
              kind: "omp",
              display_name: "OMP",
              executable: "omp",
              installed: true,
              resolved_path: "/usr/local/bin/omp",
              version: "omp 0.9.0",
              auth_state: "authenticated",
              acp_capable: false,
              detail: "version probe failed (exit 1)",
            },
            {
              kind: "agy",
              display_name: "Antigravity",
              executable: "agy",
              installed: false,
              auth_state: "unknown",
              acp_capable: false,
              detail: "not found on PATH",
            },
            {
              kind: "generic_acp",
              display_name: "Generic ACP",
              executable: "/opt/bin/custom-acp",
              installed: true,
              resolved_path: "/opt/bin/custom-acp",
              version: "custom-acp 2.0.0",
              auth_state: "unknown",
              acp_capable: true,
            },
          ],
        });
      }
      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse({
          item_id: "item-1",
          revision: "v3",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url.endsWith("/agent/runs") && method === "POST") {
        startCalls.push(
          typeof init?.body === "string" ? JSON.parse(init.body) : null,
        );
        return jsonResponse(
          {
            run_id: "run-generic",
            session_id: "sess-generic",
            item_id: "item-1",
            revision: "v3",
            provider: "generic_acp",
            contexts: ["current_diff"],
            prompt: "Run generic",
            status: "running",
            stage: "initializing",
            progress_message: "Generic ACP starting…",
            started_at: 1000,
          },
          202,
        );
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    const select = screen.getByRole("combobox", {
      name: "选择 Coding Agent Provider",
    });
    expect(
      await screen.findByRole("option", { name: "Codex (未登录)" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "OMP (不可用)" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "AGY (未安装)" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "Generic ACP" }),
    ).toBeInTheDocument();

    await user.selectOptions(select, "generic_acp");
    await user.type(
      screen.getByRole("textbox", { name: "Coding Agent 指令输入" }),
      "Run generic",
    );
    await user.click(
      screen.getByRole("button", { name: "发送给 Coding Agent" }),
    );

    await waitFor(() => {
      expect(startCalls).toHaveLength(1);
    });
    expect(startCalls[0]).toEqual({
      prompt: "Run generic",
      provider: "generic_acp",
      contexts: ["current_diff"],
      revision: "v3",
    });
    expect(
      await screen.findByText(/就绪 · custom-acp 2.0.0/),
    ).toBeInTheDocument();
  });
});
