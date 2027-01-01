import { useBuffers, updateBuffer } from "../store/sourceBuffers";
import { useUiStore } from "../store/uiStore";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, onTestFinished, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { WorkbenchDiff } from "../components/WorkbenchDiff";
import { Workbench } from "../components/Workbench";
import { decodeWorkbench } from "../api/decoders";
import type { DiffFileDto, RepositoryDto } from "../generated";

vi.mock("../utils/warmSource", () => ({
  warmSource: vi.fn(),
  loadEditor: async () => ({
    default: function Editor({ id }: { id: string }) {
      const draft = useBuffers((s) => s.tabs[id]?.draft);
      return (
        <textarea
          aria-label="source"
          value={draft ?? ""}
          onChange={(e) =>
            updateBuffer(id, (b) => b && { ...b, draft: e.target.value })
          }
        />
      );
    },
  }),
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useBuffers.setState(useBuffers.getInitialState());
});

const repo: RepositoryDto = {
  id: "project",
  slug: "owner/project",
  display_name: "project",
  protocol: "github_pr",
  local_git_path: "/project",
  created_at: 1,
  updated_at: 1,
};

function setup() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  vi.spyOn(apiClient, "listWorktrees").mockResolvedValue({
    worktrees: [],
    disk_summary: { worktree_count: 0, total_disk_bytes: 0 },
  });
  vi.spyOn(apiClient, "source").mockResolvedValue({
    directories: [],
    files: ["README.md", "LICENSE"],
    content: "hello",
    version: "1",
  });
  const request = vi
    .spyOn(apiClient, "workbench")
    .mockImplementation(async (_, body) =>
      decodeWorkbench({
        checkout: "/project",
        checkouts: [{ path: "/project", branch: "main" }],
        commits: ["abc Add file", "def Initial changes"],
        local_branches: ["main", "topic"],
        upstream: "origin/main",
        ahead: 2,
        behind: 1,
        branches: ["main", "topic"],
        head: "abc",
        base: "abc",
        target: "abc",
        fingerprint: body.scope + "-v1",
        item_id: null,
        revision: null,
        files: [
          {
            display_path: "src/demo.cc",
            status: "modified",
            viewed: false,
            additions: 1,
            deletions: 0,
            hunks: [
              {
                header: "@@ -0,0 +1 @@",
                old_start: 0,
                new_start: 1,
                old_lines: 0,
                new_lines: 1,
                lines: [
                  {
                    kind: "addition",
                    new_line: 1,
                    content: "int demo;",
                    no_newline_at_eof: false,
                  },
                ],
              },
            ],
          },
        ],
      }),
    );
  render(
    <QueryClientProvider client={client}>
      <Workbench repos={[repo]} />
    </QueryClientProvider>,
  );
  return request;
}

it("starts in Files and restores the active draft after leaving the workbench", async () => {
  const user = userEvent.setup();
  setup();
  expect(screen.getByRole("button", { name: "文件", pressed: true })).toBeVisible();
  await user.click(await screen.findByText("LICENSE"));
  await screen.findByRole("button", { name: "关闭 LICENSE" });
  await user.click(screen.getByText("README.md"));
  const editor = await screen.findByLabelText("source");
  await waitFor(() => expect(editor).toHaveValue("hello"));
  await user.type(editor, "!");
  cleanup();
  vi.restoreAllMocks();
  setup();
  expect(await screen.findByDisplayValue("hello!")).toBeVisible();
  expect(screen.getByRole("button", { name: /● README.md/, pressed: true })).toBeVisible();
  await user.click(screen.getByRole("button", { name: /改动/, pressed: false }));
  await screen.findByText("暂存 Hunk");
  await user.click(screen.getByRole("button", { name: "文件" }));
  expect(await screen.findByDisplayValue("hello!")).toBeVisible();
});

it("binds index writes to the displayed file, hunk, scope and fingerprint", async () => {
  const user = userEvent.setup();
  const request = setup();
  await user.click(screen.getByRole("button", { name: /改动/, pressed: false }));
  await screen.findAllByText("demo.cc");
  expect(screen.getAllByRole("button", { name: /M demo.cc src/ })).toHaveLength(
    2,
  );
  await user.click(await screen.findByText("暂存 Hunk"));
  expect(request).toHaveBeenCalledWith(
    "project",
    expect.objectContaining({
      scope: "unstaged",
      operation: {
        action: "stage",
        fingerprint: "unstaged-v1",
        file: 0,
        hunk: 0,
      },
    }),
  );
  await waitFor(() => expect(screen.getAllByText("demo.cc")[0]).toBeEnabled());
  await user.click(
    screen.getByRole("button", { name: /M demo.cc src/, pressed: false }),
  );
  await user.click(await screen.findByText("取消暂存"));
  expect(request).toHaveBeenCalledWith(
    "project",
    expect.objectContaining({
      scope: "staged",
      operation: {
        action: "unstage",
        fingerprint: "staged-v1",
        file: 0,
        hunk: null,
      },
    }),
  );
});

it("selects the source ref without switching the developer checkout", async () => {
  const user = userEvent.setup();
  const request = setup();
  await screen.findByText("README.md");
  await user.click(screen.getByRole("button", { name: "工作区" }));
  await user.click(screen.getByText("合并预览"));
  await user.selectOptions(await screen.findByLabelText("来源分支"), "topic");
  await waitFor(() =>
    expect(request).toHaveBeenLastCalledWith(
      "project",
      expect.objectContaining({
        scope: "merge",
        target: "topic",
        operation: { action: "inspect" },
      }),
    ),
  );
  expect(apiClient.listWorktrees).toHaveBeenCalledTimes(1);
});

it("opens local branches explicitly in a separate checkout", async () => {
  const user = userEvent.setup();
  const request = setup();
  await screen.findByText("origin/main ↑2 ↓1");
  await user.click(screen.getByRole("button", { name: "工作区" }));
  await user.type(screen.getByPlaceholderText("搜索分支或工作区"), "top");
  await user.click(screen.getByText("topic"));
  expect(
    request.mock.calls.every(([, req]) => req.operation.action === "inspect"),
  ).toBe(true);
  await user.click(screen.getByText("在新工作区打开"));
  expect(request).toHaveBeenCalledWith(
    "project",
    expect.objectContaining({
      operation: { action: "open_branch", name: "topic" },
    }),
  );
});

it("switches to history and back without staging changes", async () => {
  const user = userEvent.setup();
  const request = setup();
  await screen.findByText("README.md");
  await user.click(screen.getByText("提交历史"));
  await user.click(await screen.findByText("Initial changes"));
  await waitFor(() =>
    expect(request).toHaveBeenCalledWith(
      "project",
      expect.objectContaining({ scope: "commit", target: "def" }),
    ),
  );
  expect(screen.queryByText("暂存 Hunk")).toBeNull();
  await user.click(
    screen.getByRole("button", { name: /改动/, pressed: false }),
  );
  await screen.findByText("暂存 Hunk");
  await user.click(screen.getByRole("button", { name: "收起文件树" }));
  expect(screen.queryByText("提交历史")).toBeNull();
  await user.click(screen.getByRole("button", { name: "展开文件树" }));
  expect(screen.getByText("提交历史")).toBeVisible();
});

it("colors LLVM IR tokens in unified and split diffs", async () => {
  const line = "define i32 @answer() { ret i32 42 }";
  const file: DiffFileDto = {
    display_path: "llvm/test/answer.ll",
    status: "added",
    viewed: false,
    additions: 1,
    deletions: 0,
    hunks: [
      {
        header: "@@ -0,0 +1 @@",
        old_start: 0,
        new_start: 1,
        old_lines: 0,
        new_lines: 1,
        lines: [
          {
            kind: "addition",
            new_line: 1,
            content: line,
            no_newline_at_eof: false,
          },
        ],
      },
    ],
  };
  const view = render(
    <WorkbenchDiff file={file} split={false} staged={false} busy={false} />,
  );
  const colors = () =>
    new Set(
      Array.from(view.container.querySelectorAll("span[style]"), (s) =>
        s.getAttribute("style"),
      ),
    );
  await waitFor(() => expect(colors().size).toBeGreaterThan(1));
  view.rerender(
    <WorkbenchDiff file={file} split staged={false} busy={false} />,
  );
  expect(colors().size).toBeGreaterThan(1);
  expect(view.container.textContent).toContain(line);
});

it("opens one development chat and sends a diff without a snapshot", async () => {
  const { authenticated } = useUiStore.getState();
  useUiStore.setState({ authenticated: true });
  onTestFinished(() => {
    useUiStore.setState({ authenticated });
  });
  const user = userEvent.setup();
  const open = vi
    .spyOn(apiClient, "openWorkspaceChat")
    .mockResolvedValue({
      full_access: true,
      item_id: "workspace-agent",
      revision: "agent",
    });
  vi.spyOn(apiClient, "listAgentProviders").mockResolvedValue({
    providers: [],
    codex_models: [],
  });
  vi.spyOn(apiClient, "listAgentSuggestions").mockImplementation(
    async (item_id, revision) => ({
      item_id,
      revision: revision ?? "",
      comments: [],
      build_notes: [],
      active_runs: [],
    }),
  );
  const send = vi
    .spyOn(apiClient, "startWorkspaceRun")
    .mockRejectedValue(new Error("offline"));
  const request = setup();
  await user.click(screen.getByRole("button", { name: /改动/, pressed: false }));
  await screen.findByText("暂存 Hunk");
  await user.click(screen.getByRole("button", { name: "AI 助手" }));
  expect(await screen.findByText(/完全访问/)).toBeInTheDocument();
  expect(open).toHaveBeenCalledWith("project", { checkout: "/project" });
  expect(screen.queryByRole("button", { name: /^(Ask|Review)$/ })).toBeNull();
  await user.click(await screen.findByRole("button", { name: "附加上下文" }));
  await user.click(screen.getByRole("button", { name: "Diff" }));
  expect(
    await screen.findByRole("textbox", { name: "Coding Agent 指令输入" }),
  ).toHaveDisplayValue(/int demo/);
  const sendButton = () =>
    screen.getByRole("button", { name: "发送给 Coding Agent" });
  await waitFor(() => expect(sendButton()).toBeEnabled());
  await user.click(sendButton());
  await waitFor(() =>
    expect(send).toHaveBeenCalledWith(
      "project",
      expect.objectContaining({
        workspace: { checkout: "/project" },
        run: expect.objectContaining({
          prompt: expect.stringContaining("+int demo;"),
          contexts: [],
          revision: "agent",
        }),
      }),
    ),
  );
  expect(
    request.mock.calls.every(([, req]) => req.operation.action === "inspect"),
  ).toBe(true);
});
