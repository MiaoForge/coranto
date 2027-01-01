import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { decodeWorkbench } from "../api/decoders";
import { Workbench } from "../components/Workbench";
import type { RepositoryDto } from "../generated";
import { updateBuffer, useBuffers } from "../store/sourceBuffers";
import {
  EMPTY_HISTORY,
  pushHistory,
  stepHistory,
  useWorkbenchHistory,
} from "../utils/workbenchHistory";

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
  useWorkbenchHistory.setState({ byRoot: {} });
});

describe("workbenchHistory pure stack", () => {
  it("records cursor positions, steps back/forward, and truncates forward stack on new jumps", () => {
    let h = pushHistory(EMPTY_HISTORY, { path: "a.ts", line: 1 });
    h = pushHistory(h, { path: "b.ts", line: 10 }, { path: "a.ts", line: 42, column: 5 });
    h = pushHistory(h, { path: "c.ts", line: 3 }, { path: "b.ts", line: 20, column: 2 });

    expect(h.index).toBe(2);
    expect(h.entries[0]).toEqual({ path: "a.ts", line: 42, column: 5 });
    expect(h.entries[1]).toEqual({ path: "b.ts", line: 20, column: 2 });

    const back1 = stepHistory(h, -1, { path: "c.ts", line: 9, column: 1 });
    expect(back1?.target).toEqual({ path: "b.ts", line: 20, column: 2 });
    const back2 = stepHistory(back1!.history, -1);
    expect(back2?.target).toEqual({ path: "a.ts", line: 42, column: 5 });
    expect(stepHistory(back2!.history, -1)).toBeNull();

    const fwd1 = stepHistory(back2!.history, 1);
    expect(fwd1?.target).toEqual({ path: "b.ts", line: 20, column: 2 });

    // Jumping to a new file from the middle truncates `c.ts`.
    const branched = pushHistory(fwd1!.history, { path: "d.ts", line: 5 });
    expect(branched.entries.map((e) => e.path)).toEqual(["a.ts", "b.ts", "d.ts"]);
    expect(stepHistory(branched, 1)).toBeNull();
  });

  it("deduplicates identical consecutive locations", () => {
    let h = pushHistory(EMPTY_HISTORY, { path: "a.ts", line: 12 });
    h = pushHistory(h, { path: "a.ts", line: 12 });
    expect(h.entries).toHaveLength(1);
  });
});

describe("Workbench back/forward navigation UI", () => {
  const repo: RepositoryDto = {
    id: "project",
    slug: "owner/project",
    display_name: "project",
    protocol: "github_pr",
    local_git_path: "/project",
    created_at: 1,
    updated_at: 1,
  };

  it("navigates back and forward via header buttons and Alt+Left / Alt+Right shortcuts", async () => {
    const user = userEvent.setup();
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    vi.spyOn(apiClient, "listWorktrees").mockResolvedValue({
      worktrees: [],
      disk_summary: { worktree_count: 0, total_disk_bytes: 0 },
    });
    vi.spyOn(apiClient, "source").mockImplementation(async (_repo, body) => ({
      directories: [],
      files: ["README.md", "LICENSE"],
      content: `content of ${body.path}`,
      version: "1",
    }));
    vi.spyOn(apiClient, "workbench").mockImplementation(async (_repo, body) =>
      decodeWorkbench({
        checkout: "/project",
        checkouts: [{ path: "/project", branch: "main" }],
        commits: [],
        local_branches: ["main"],
        upstream: null,
        ahead: null,
        behind: null,
        branches: ["main"],
        head: "abc",
        base: "abc",
        target: "abc",
        fingerprint: body.scope + "-v1",
        item_id: null,
        revision: null,
        files: [],
      }),
    );

    render(
      <QueryClientProvider client={client}>
        <Workbench repos={[repo]} />
      </QueryClientProvider>,
    );

    const backBtn = screen.getByRole("button", { name: "后退" });
    const forwardBtn = screen.getByRole("button", { name: "前进" });
    expect(backBtn).toBeDisabled();
    expect(forwardBtn).toBeDisabled();

    await user.click(await screen.findByText("README.md"));
    await screen.findByRole("button", { name: "关闭 README.md" });
    expect(backBtn).toBeDisabled();

    await user.click(screen.getByText("LICENSE"));
    await screen.findByRole("button", { name: "关闭 LICENSE" });
    expect(backBtn).toBeEnabled();
    expect(forwardBtn).toBeDisabled();

    // Go Back via header button -> returns to README.md
    await user.click(backBtn);
    expect(screen.getAllByRole("button", { name: "README.md", pressed: true }).length).toBeGreaterThanOrEqual(1);
    expect(backBtn).toBeDisabled();
    expect(forwardBtn).toBeEnabled();

    // Go Forward via Alt+ArrowRight -> returns to LICENSE
    fireEvent.keyDown(window, { key: "ArrowRight", altKey: true });
    expect((await screen.findAllByRole("button", { name: "LICENSE", pressed: true })).length).toBeGreaterThanOrEqual(1);
    expect(backBtn).toBeEnabled();
    expect(forwardBtn).toBeDisabled();

    // Go Back via Alt+ArrowLeft -> returns to README.md
    fireEvent.keyDown(window, { key: "ArrowLeft", altKey: true });
    expect((await screen.findAllByRole("button", { name: "README.md", pressed: true })).length).toBeGreaterThanOrEqual(1);
  });
});
