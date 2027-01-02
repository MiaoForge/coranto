import { useAgentDrafts } from "../store/useAgentDraft";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
import { agentCommentToMarginSuggestion, marginScopeKey } from "../utils/marginLayout";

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
    sessionStorage.clear();
    useAgentDrafts.setState({}, true);
    apiClient.setCsrfToken("csrf-test");
    useMarginStore.getState().resetAll();
    useUiStore.setState({
      authenticated: true,
      agentSelections: {},
      agentLiveProgress: {},
      toasts: [],
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("navigates slash commands without sending a partial command or running a review", async () => {
    const user = userEvent.setup();
    const send = vi.spyOn(apiClient, "startAgentRun");
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    renderAgentBar();
    const field = screen.getByRole("textbox");
    await user.type(field, "/");
    expect(screen.getByRole("option", {selected:true})).toHaveTextContent("/model");
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("option", {selected:true})).toHaveTextContent("/new");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(field).toHaveValue("/");
    await user.keyboard("hsty{Enter}");
    expect(await screen.findByText("此版本暂无会话")).toBeVisible();
    expect(field).toHaveValue("");
    await user.keyboard("/model{Enter}");
    expect(screen.getByRole("dialog", {name:"选择 Coding Agent Provider"})).toBeVisible();
    await user.keyboard("{Escape}");
    expect(field).toHaveFocus();
    await user.keyboard("/ctx{Tab}");
    expect(screen.getByRole("button", {name:"附加上下文"})).toHaveAttribute("aria-expanded","true");
    await user.keyboard("/rev");
    await user.click(screen.getByRole("option", {name:/review --quick/}));
    expect(field).toHaveValue("/review --quick");
    expect(field).toHaveFocus();
    expect(send).not.toHaveBeenCalled();
  });

  it("leaves the reader in place until jumping to the latest message and resumes typing", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    renderAgentBar();
    const pane = screen.getByLabelText("Coding Agent 建议与构建观察");
    Object.defineProperties(pane, {scrollHeight: {value: 1200}, clientHeight: {value: 400}});
    pane.scrollTop = 125;
    fireEvent.scroll(pane);
    const field = screen.getByRole("textbox");
    await user.type(field, "continue");
    expect(pane.scrollTop).toBe(125);
    await user.click(screen.getByRole("button", {name: "跳至最新"}));
    expect(pane.scrollTop).toBeGreaterThanOrEqual(800);
    expect(field).toHaveFocus();
    expect(field).toHaveValue("continue");
  });

  it("isolates unsent drafts by revision across unmounts", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    const first = renderAgentBar();
    await user.type(screen.getByRole("textbox"), "my draft");
    first.unmount();
    const other = render(<QueryClientProvider client={new QueryClient()}>
      <AgentBar itemId="item-1" revision="v4" protocol="mailing_list" />
    </QueryClientProvider>);
    expect(screen.getByRole("textbox")).toHaveValue("");
    other.unmount();
    renderAgentBar();
    expect(screen.getByRole("textbox")).toHaveValue("my draft");
  });

  it("links submitted findings to the original GitHub comment without offering restore", async () => {
    const url = "https://github.com/org/repo/pull/7#discussion_r5088858412";
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[{...SAMPLE_COMMENT,
        status:"submitted", submitted_url:url, submitted_author:"alice", submitted_at:1700000000, submitted_body:"**Final version**\n\n```sh\nrun-test\n```"}], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    renderAgentBar();
    expect(await screen.findByRole("link", {name:"在 GitHub 查看原评论"})).toHaveAttribute("href", url);
    expect(screen.getByText(/codex · 已发布/)).toBeVisible();
    expect(screen.getByLabelText("AI 原始建议")).toHaveTextContent(SAMPLE_COMMENT.suggested_comment);
    const published = screen.getByLabelText("最终发布的评论");
    expect(published.querySelector("strong")).toHaveTextContent("Final version");
    expect(published.querySelector("pre code")).toHaveTextContent("run-test");
    expect(published).not.toHaveTextContent(SAMPLE_COMMENT.suggested_comment);
    expect(screen.getByText("已编辑后发布")).toBeVisible();
    expect(screen.getByText("@alice")).toBeVisible();
    expect(document.querySelector("time")).toHaveAttribute("datetime", "2023-11-14T22:13:20.000Z");
    const divider = screen.getByRole("separator", {name:"原始建议栏宽度"});
    expect(divider).toHaveAttribute("aria-valuenow", "40");
    divider.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(divider).toHaveAttribute("aria-valuenow", "42");
    await userEvent.click(screen.getByRole("button", {name:"查看差异"}));
    expect(divider).toHaveAttribute("aria-valuenow", "42");
    divider.focus();
    await userEvent.keyboard("{ArrowRight>20/}");
    expect(divider).toHaveAttribute("aria-valuenow", "68");
    await userEvent.keyboard("{ArrowLeft>30/}");
    expect(divider).toHaveAttribute("aria-valuenow", "32");
    await userEvent.keyboard("{Home}");
    expect(divider).toHaveAttribute("aria-valuenow", "40");
    await userEvent.keyboard("{ArrowLeft}");
    // jsdom has no layout or pointer capture.
    const captured = new Set<number>();
    divider.setPointerCapture = id => { captured.add(id); };
    divider.hasPointerCapture = id => captured.has(id);
    const grid = divider.parentElement;
    if (!grid) throw new Error("Missing comparison grid");
    vi.spyOn(grid, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 0, 700, 200));
    const mouse = userEvent.setup();
    await mouse.pointer([
      {target:divider, keys:"[MouseLeft>]", coords:{x:366}},
      {target:divider, coords:{x:450}},
      {target:divider, keys:"[/MouseLeft]"},
    ]);
    expect(divider).toHaveAttribute("aria-valuenow", "50");
    captured.clear();
    await mouse.pointer({target:divider, coords:{x:500}});
    expect(divider).toHaveAttribute("aria-valuenow", "50");
    await userEvent.dblClick(divider);
    expect(divider).toHaveAttribute("aria-valuenow", "40");
    expect(document.querySelector("del")).toHaveTextContent("Could");
    expect(published.querySelector("strong ins")).toHaveTextContent("Final");
    expect(published.querySelector("pre code ins")).toHaveTextContent("run-test");
    await userEvent.click(screen.getByRole("button", {name:"完整正文"}));
    expect(published.querySelector("strong")).toHaveTextContent("Final version");
    await userEvent.click(screen.getByText("查看 AI 分析依据"));
    expect(screen.getByText(SAMPLE_COMMENT.body)).toBeVisible();
    expect(screen.queryByRole("button", {name:"退回"})).toBeNull();
    expect(screen.queryByRole("button", {name:"采纳到草稿"})).toBeNull();
  });

  it.each([SAMPLE_COMMENT.suggested_comment, `${SAMPLE_COMMENT.title}\n${SAMPLE_COMMENT.suggested_comment}`])(
    "shows unchanged comments once for current and legacy drafts (%s)", async (submitted_body) => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[{...SAMPLE_COMMENT,
        status:"submitted", submitted_body}], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    renderAgentBar();
    expect(await screen.findByText("原文发布")).toBeVisible();
    expect(screen.queryByRole("button", {name:"查看差异"})).toBeNull();
    expect(screen.queryByRole("separator", {name:"原始建议栏宽度"})).toBeNull();
    expect(screen.queryByLabelText("AI 原始建议")).toBeNull();
    expect(screen.getByLabelText("最终发布的评论")).toHaveTextContent(SAMPLE_COMMENT.suggested_comment);
  });

  it("separates historical claims from current publication counts for this review", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[SAMPLE_COMMENT,
        {...SAMPLE_COMMENT, suggestion_id:"published", status:"submitted", submitted_body:"Edited"}],
        build_notes:[], active_runs:[{
          run_id:"run-1", session_id:"sess-1", item_id:"item-1", revision:"v3", contexts:[], stage:"completed", progress_message:"Done", provider:"codex", review_steps:["准备"],
          prompt:"Review", status:"completed", started_at:100, response:"均已通过 Coranto 成功提交。",
        }]}) : jsonResponse({providers:[]}));
    renderAgentBar();
    expect(await screen.findByText("已记录到本地 2 条 · 已发布 1 条")).toBeVisible();
    expect(screen.getByText("1 条待处理 · 已发布 1 条")).toBeVisible();
    const claim = screen.getByText("均已通过 Coranto 成功提交。");
    expect(claim).not.toBeVisible();
    await userEvent.click(screen.getByText("查看 Agent 原始回复"));
    expect(claim).toBeVisible();
  });

  it("highlights rendered Chinese text and code while preserving unchanged emphasis", async () => {
    const original = "请检查 `count`。\n\n保留 **原文**";
    const published = "请核对 `total`。\n\n保留 **原文**";
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[{...SAMPLE_COMMENT,
        status:"submitted", suggested_comment:original, submitted_body:published}], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    renderAgentBar();
    await userEvent.click(await screen.findByRole("button", {name:"查看差异"}));
    const left = screen.getByLabelText("AI 原始建议");
    const right = screen.getByLabelText("最终发布的评论");
    expect(left.querySelector("code del")).toHaveTextContent("count");
    expect(right.querySelector("code ins")).toHaveTextContent("total");
    for (const side of [left, right]) {
      expect(side.querySelector("strong")).toHaveTextContent("原文");
      expect(side.querySelector("strong ins, strong del")).toBeNull();
      expect(side).not.toHaveTextContent(/[`*]/);
    }
    expect(document.querySelector("del")).toHaveTextContent("检查");
    expect(document.querySelector("ins")).toHaveTextContent("核对");
  });

  it("compares same-line drafts across sessions before sending another decision", async () => {
    const user = userEvent.setup();
    const old = agentCommentToMarginSuggestion({ ...SAMPLE_COMMENT, suggestion_id: "old", suggested_comment: "Earlier finding" });
    const draft = useMarginStore.getState().adoptSuggestion(old);
    const decide = vi.spyOn(apiClient, "updateAgentSuggestionDecision");
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({item_id:"item-1", revision:"v3", comments:[SAMPLE_COMMENT], build_notes:[], active_runs:[]})
      : jsonResponse({providers:[]}));
    renderAgentBar();
    await user.click(await screen.findByRole("button", {name: "对比已有草稿"}));
    expect(screen.getByText(/Earlier finding/)).toBeVisible();
    expect(screen.getByText("作为不同问题另存")).toBeVisible();
    await user.click(screen.getByRole("button", {name:"保留原稿"}));
    expect(decide).not.toHaveBeenCalled();
    expect(useMarginStore.getState().draftsByScope[marginScopeKey("item-1", "v3")]).toEqual([draft]);
  });

  it("does not show startup after a native session resumes", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => input.toString().includes("/agent/suggestions")
      ? jsonResponse({ item_id: "item-1", revision: "v3", comments: [], build_notes: [],
        active_runs: [{run_id: "r", session_id: "s", item_id: "item-1", revision: "v3",
          provider: "codex", contexts: [], prompt: "follow up", session_mode: "session/resume",
          status: "running", stage: "initializing", progress_message: "Starting", started_at: 100}] })
      : jsonResponse({providers:[]}));
    renderAgentBar();
    expect(await screen.findByText("正在分析…")).toBeVisible();
    expect(screen.queryByText("正在启动隔离会话…")).toBeNull();
    expect(useUiStore.getState().agentLiveProgress["item-1"]).toMatchObject({
      runId: "r", stage: "thinking", revision: "v3",
    });
  });

  it.each(["failed", "completed"] as const)("shows the %s run even without structured suggestions", async (status) => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      if (input.toString().includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "item-1", revision: "v3", comments: [], build_notes: [],
          active_runs: [{
            run_id: "run-1", session_id: "s1", item_id: "item-1", revision: "v3",
            provider: "codex", contexts: ["worktree_logs"], prompt: "Check edge cases",
            review_steps: ["工作树已就绪", "验证失败 · 0/1", "合并冲突 · tests/a.py"], session_mode: "session/resume", activity: ["verify_cmake · completed", "git · completed", "git · failed · 缺少 Git 对象（退出码 128）"], status, stage: status, progress_message: "Done", started_at: 100, completed_at: 110,
            ...(status === "failed" ? { error: "Adapter disconnected" } : { response: "## Review\nNo findings" }),
          }],
        });
      }
      return jsonResponse({providers: []});
    });
    renderAgentBar();
    await screen.findByLabelText("独立评审进度");
    expect(screen.queryByText(/暂无 AI 评审建议/)).toBeNull();
    expect(screen.queryByRole("button", {name:"停止"})).toBeNull();
    if (status === "failed") {
      expect(screen.getByRole("alert")).toHaveTextContent("Adapter disconnected");
      await user.click(screen.getByRole("button", {name: "恢复指令以重试"}));
      expect(screen.getByRole("textbox")).toHaveValue("Check edge cases");
      await user.click(screen.getByRole("button", {name: "附加上下文"}));
      expect(screen.getByRole("button", {name: /✓ 工作树日志/})).toBeVisible();
    } else {
      expect(screen.getByRole("heading", {name:"Review"})).toBeVisible();
      expect(screen.getByText("No findings")).toBeVisible();
      expect(screen.getByText(/发布状态以建议卡片为准/)).toBeVisible();
      expect(screen.getByLabelText("独立评审进度")).toHaveTextContent("验证失败 · 0/1");
      expect(screen.getByText("原生会话已恢复")).toHaveAttribute("title", "session/resume");
      await user.click(screen.getByText(/运行过程/));
      expect(screen.getByText("提交 CMake 验证计划 · 完成")).toBeVisible();
      expect(screen.getByText("git · 完成")).toBeVisible();
      expect(screen.getByText("合并冲突 · tests/a.py")).toHaveClass("text-amber-800");
      expect(screen.getByText("git · 失败 · 缺少 Git 对象（退出码 128）")).toBeVisible();
      await user.click(screen.getByRole("button", {name:"追问"}));
      await user.type(screen.getByRole("textbox"), "/new{Enter}");
      expect(screen.queryByText("No findings")).toBeNull();
      await user.type(screen.getByRole("textbox"), "/resume{Enter}");
      await user.click(screen.getByText("Check edge cases"));
      expect(screen.getByText("No findings")).toBeVisible();
    }
  });

  it("remembers the chosen conversation and attachments across a remount", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async input =>
      input.toString().includes("/agent/suggestions") ? jsonResponse({
        item_id: "item-1", revision: "v3", comments: [], build_notes: [],
        active_runs: ["one", "two"].map((id, index) => ({
          run_id: id, session_id: id, item_id: "item-1", revision: "v3",
          provider: "codex", contexts: index ? ["current_diff"] : ["worktree_logs"],
          prompt: id, response: "answer " + id, status: "completed",
          stage: "completed", progress_message: "done", started_at: index,
        })),
      }) : jsonResponse({providers: []}));
    const view = renderAgentBar();
    await user.click(screen.getByRole("button", {name:"历史会话"}));
    await user.click(await screen.findByText("one"));
    view.unmount();
    renderAgentBar();
    expect(await screen.findByText("answer one")).toBeVisible();
    expect(screen.queryByText("answer two")).toBeNull();
    await user.click(screen.getByRole("button", {name:"附加上下文"}));
    expect(screen.getByRole("button", {name:/✓ 工作树日志/})).toBeVisible();
  });

  it("distinguishes equal-length branches by their latest question", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async input =>
      input.toString().includes("/agent/suggestions") ? jsonResponse({
        item_id: "item-1", revision: "v3", comments: [], build_notes: [],
        active_runs: ["root", "first branch", "second branch"].map((prompt, index) => ({
          run_id: prompt, session_id: prompt, item_id: "item-1", revision: "v3",
          parent_run_id: index ? "root" : undefined, provider: "codex", contexts: [],
          prompt, response: "reply " + index, status: "completed", stage: "completed",
          progress_message: "done", started_at: index,
        })),
      }) : jsonResponse({providers: []}));
    renderAgentBar();
    await user.click(screen.getByRole("button", {name:"历史会话"}));
    expect(await screen.findByRole("button", {name:/second branch/})).toHaveAttribute("aria-current","true");
    await user.click(screen.getByRole("button", {name:/first branch/}));
    expect(screen.getByText("reply 1")).toBeVisible();
    expect(screen.queryByText("reply 2")).toBeNull();
  });

  it("restores a model from history, resets incompatible effort and sends the new pair", async () => {
    const user = userEvent.setup();
    const calls: unknown[] = [];
    const run = { run_id: "prior", session_id: "s", item_id: "item-1", revision: "v3",
      provider: "codex", contexts: [], prompt: "first", status: "completed", stage: "completed",
      progress_message: "done", started_at: 100, model_selection: { model: "alpha", reasoning_effort: "max" } };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = input.toString();
      if (url.includes("/agent/providers")) return jsonResponse({ providers: [], codex_models: [
        {id: "alpha", name: "Alpha", efforts: ["low", "max"], default_effort: "low"},
        {id: "beta", name: "Beta", efforts: ["medium", "xhigh"], default_effort: "medium"},
      ]});
      if (url.includes("/agent/suggestions")) return jsonResponse({
        item_id: "item-1", revision: "v3", comments: [], build_notes: [], active_runs: [run],
      });
      if (url.endsWith("/agent/usage")) return jsonResponse({ records: [], windows: [], partial: false });
      if (typeof init?.body === "string") calls.push(JSON.parse(init.body));
      return jsonResponse({...run, run_id: "next"}, 202);
    });
    renderAgentBar();
    const trigger = screen.getByRole("button", {name: "选择 Coding Agent Provider"});
    await waitFor(() => expect(trigger).toHaveTextContent("Alpha · Max"));
    await user.click(trigger);
    await user.click(screen.getByRole("button", {name: "跟随 CLI 默认设置"}));
    expect(trigger).toHaveTextContent("Codex");
    await user.click(trigger);
    await user.keyboard("beta");
    await user.click(await screen.findByRole("option", {name:"Beta"}));
    expect(trigger).toHaveTextContent("Beta · Medium");
    expect(screen.queryByRole("button", {name:"Max"})).toBeNull();
    await user.click(screen.getByRole("button", {name:"Extra High"}));
    expect(trigger).toHaveTextContent("Beta · Extra High");
    await user.type(screen.getByRole("textbox", { name: "Coding Agent 指令输入" }), "continue");
    await user.click(screen.getByRole("button", { name: "发送给 Coding Agent" }));
    await waitFor(() => expect(calls[0]).toMatchObject({
      provider: "codex", parent_run_id: "prior", model_selection: {model:"beta", reasoning_effort:"xhigh"},
    }));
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
    await user.click(screen.getByRole("button", { name: /\+ 工作树日志/ }));
    expect(
      screen.getByRole("button", { name: /✓ 工作树日志/ }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "选择 Coding Agent Provider" }));
    expect(screen.getByRole("button", { name: "工作树日志" })).toHaveAttribute("aria-pressed", "true");
    await user.click(screen.getByRole("option", { name: "Ensemble" }));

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

    expect(await screen.findByText("Switch to irqsave lock")).toBeInTheDocument();
    expect(
      screen.getByText(/Agent 观察 · 未获 Tested-by 资格/),
    ).toBeInTheDocument();

    expect(screen.getByText("make ARCH=riscv")).not.toBeVisible();
    await user.click(screen.getByText(/查看命令 · codex/));
    expect(screen.getByText("make ARCH=riscv")).toBeVisible();
    await user.click(screen.getByRole("button", {name: "定位到 arch/riscv/mm/tlbflush.c:42"}));
    expect(useUiStore.getState().pendingCodeJump?.anchor).toMatchObject({
      suggestionId: SAMPLE_COMMENT.suggestion_id, startLine: 42, endLine: 44, side: "new",
    });
    await user.click(screen.getByRole("button", {name: "继续输入 Agent 指令"}));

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
      body: SAMPLE_COMMENT.suggested_comment,
      sourceTitle: SAMPLE_COMMENT.title,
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

    const trigger = screen.getByRole("button", { name: "选择 Coding Agent Provider" });
    await user.click(trigger);
    expect(await screen.findByRole("option", { name: /Codex.*未登录/ })).toBeVisible();
    expect(screen.getByRole("option", { name: /OMP.*ACP 不可用/ })).toBeVisible();
    expect(screen.getByRole("option", { name: /AGY.*未安装/ })).toBeVisible();
    await user.keyboard("{Escape}");
    expect(screen.getByRole("textbox", {name:"Coding Agent 指令输入"})).toHaveFocus();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    await user.click(trigger);
    await user.click(screen.getByRole("button", { name: "工作树日志" }));
    await user.click(screen.getByRole("textbox", { name: "Coding Agent 指令输入" }));
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    await user.click(trigger);
    await user.keyboard("generic");
    expect(screen.queryByRole("option", {name: /Codex/})).toBeNull();
    await user.keyboard("{Enter}");
    expect(trigger).toHaveTextContent("Generic ACP");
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
      contexts: ["current_diff", "worktree_logs"],
      revision: "v3",
    });
    expect(
      await screen.findByText(/就绪 · custom-acp 2.0.0/),
    ).toBeInTheDocument();
  });

  it("chains Agent selection directly into model selection when the chosen Agent supports models", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url.endsWith("/agent/providers") && method === "GET") {
        return jsonResponse({
          codex_models: [
            { id: "codex-a", name: "Codex A", efforts: ["medium"], default_effort: "medium" },
          ],
          providers: [
            {
              kind: "codex",
              display_name: "Codex",
              executable: "codex",
              installed: true,
              resolved_path: "/usr/bin/codex",
              version: "codex 1.0",
              auth_state: "authenticated",
              acp_capable: true,
            },
            {
              kind: "agy",
              display_name: "AGY",
              executable: "agy",
              installed: true,
              resolved_path: "/usr/bin/agy",
              version: "agy 1.0",
              auth_state: "authenticated",
              acp_capable: true,
            },
          ],
        });
      }
      if (url.endsWith("/agent/providers/probe") && method === "POST") {
        return jsonResponse({
          models: [
            { id: "gemini-neon", name: "Gemini Neon", efforts: ["medium", "high"], default_effort: "medium" },
          ],
          current: null,
          reply: null,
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
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const user = userEvent.setup();
    renderAgentBar();

    const trigger = screen.getByRole("button", { name: "选择 Coding Agent Provider" });
    await user.click(trigger);
    await user.click(await screen.findByRole("button", { name: "Agent" }));
    await user.click(await screen.findByRole("option", { name: /AGY/ }));

    // Picker stays open and transitions straight into AGY's model list.
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(await screen.findByRole("option", { name: "Gemini Neon" })).toBeVisible();
    await user.click(screen.getByRole("option", { name: "Gemini Neon" }));
    await user.click(screen.getByRole("button", { name: "High" }));
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger).toHaveTextContent("Gemini Neon · High");
  });
});
