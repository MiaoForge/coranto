import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { decodeWsServerEvent } from "../api/decoders";
import { invalidateQueriesForWsEvent } from "../api/ws";
import { Directory } from "../components/SourceFiles";
import { SourceTabs } from "../components/SourcePane";
import type { DiffFileDto } from "../generated";
import { bufferKey, updateBuffer, useBuffers } from "../store/sourceBuffers";
import {
  buildGitStatusIndex,
  computeEditorGutterChanges,
  extractHunkGutterChanges,
  reconstructBeforeText,
} from "../utils/workbenchGit";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useBuffers.setState(useBuffers.getInitialState());
});

function makeFile(
  path: string,
  status: DiffFileDto["status"],
  hunks: DiffFileDto["hunks"] = [],
  extra?: Partial<DiffFileDto>,
): DiffFileDto {
  return {
    display_path: path,
    new_path: path,
    status,
    additions: 1,
    deletions: 0,
    viewed: false,
    hunks,
    ...extra,
  };
}

describe("workbenchGit utilities", () => {
  it("builds file badges and parent folder rollups from staged and unstaged diffs", () => {
    const staged: DiffFileDto[] = [
      makeFile("src/new.ts", "added"),
      makeFile("src/moved.ts", "renamed", [], {
        old_path: "src/old.ts",
        display_path: "src/old.ts -> src/moved.ts",
      }),
    ];
    const unstaged: DiffFileDto[] = [
      makeFile("src/new.ts", "modified"), // staged added + unstaged edit stays green A
      makeFile("src/sub/app.ts", "modified"),
      makeFile("notes/todo.md", "added"), // unstaged added -> U
    ];

    const index = buildGitStatusIndex(unstaged, staged);
    expect(index.files.get("src/new.ts")?.badge).toBe("A");
    expect(index.files.get("src/moved.ts")?.badge).toBe("R");
    expect(index.files.get("src/sub/app.ts")?.badge).toBe("M");
    expect(index.files.get("notes/todo.md")?.badge).toBe("U");

    // Parent folders inherit highest-priority child status (M > R > A/U).
    expect(index.folders.get("src")?.badge).toBe("M");
    expect(index.folders.get("src/sub")?.badge).toBe("M");
    expect(index.folders.get("notes")?.badge).toBe("U");
  });

  it("extracts added, modified, and deleted gutter ranges from diff hunks", () => {
    const changes = extractHunkGutterChanges([
      {
        header: "@@ -1,5 +1,5 @@",
        old_start: 1,
        old_lines: 5,
        new_start: 1,
        new_lines: 5,
        lines: [
          { kind: "context", old_line: 1, new_line: 1, content: "a", no_newline_at_eof: false },
          { kind: "deletion", old_line: 2, content: "b-old", no_newline_at_eof: false },
          { kind: "addition", new_line: 2, content: "b-new", no_newline_at_eof: false },
          { kind: "context", old_line: 3, new_line: 3, content: "c", no_newline_at_eof: false },
          { kind: "addition", new_line: 4, content: "d-added", no_newline_at_eof: false },
          { kind: "context", old_line: 4, new_line: 5, content: "e", no_newline_at_eof: false },
          { kind: "deletion", old_line: 5, content: "f-deleted", no_newline_at_eof: false },
        ],
      },
    ]);

    expect(changes).toEqual([
      {
        kind: "modified",
        startLine: 2,
        endLine: 2,
        removedLines: ["b-old"],
        addedLines: ["b-new"],
      },
      {
        kind: "added",
        startLine: 4,
        endLine: 4,
        removedLines: [],
        addedLines: ["d-added"],
      },
      {
        kind: "deleted",
        startLine: 5,
        endLine: 5,
        removedLines: ["f-deleted"],
        addedLines: [],
      },
    ]);
  });

  it("reconstructs HEAD baseline and updates gutter changes live while editing", () => {
    const saved = "line1\nline2-edited\nline3\n";
    const unstaged = makeFile("demo.ts", "modified", [
      {
        header: "@@ -1,3 +1,3 @@",
        old_start: 1,
        old_lines: 3,
        new_start: 1,
        new_lines: 3,
        lines: [
          { kind: "context", old_line: 1, new_line: 1, content: "line1", no_newline_at_eof: false },
          { kind: "deletion", old_line: 2, content: "line2", no_newline_at_eof: false },
          { kind: "addition", new_line: 2, content: "line2-edited", no_newline_at_eof: false },
          { kind: "context", old_line: 3, new_line: 3, content: "line3", no_newline_at_eof: false },
        ],
      },
    ]);

    expect(reconstructBeforeText(saved, unstaged.hunks)).toBe("line1\nline2\nline3\n");

    // Saved disk state reflects line 2 modified.
    expect(computeEditorGutterChanges({ saved, draft: saved, unstaged })).toEqual([
      {
        kind: "modified",
        startLine: 2,
        endLine: 2,
        removedLines: ["line2"],
        addedLines: ["line2-edited"],
      },
    ]);

    // Typing an extra line 4 immediately adds a green gutter range on line 4.
    expect(
      computeEditorGutterChanges({
        saved,
        draft: "line1\nline2-edited\nline3\nline4\n",
        unstaged,
      }),
    ).toEqual([
      {
        kind: "modified",
        startLine: 2,
        endLine: 2,
        removedLines: ["line2"],
        addedLines: ["line2-edited"],
      },
      {
        kind: "added",
        startLine: 4,
        endLine: 4,
        removedLines: [],
        addedLines: ["line4"],
      },
    ]);

    // Reverting line 2 back to HEAD clears the gutter decoration completely.
    expect(
      computeEditorGutterChanges({
        saved,
        draft: "line1\nline2\nline3\n",
        unstaged,
      }),
    ).toEqual([]);
  });

  it("marks all lines as added for new untracked files", () => {
    const unstaged = makeFile("brand-new.ts", "added");
    expect(
      computeEditorGutterChanges({
        saved: "a\nb\n",
        draft: "a\nb\nc\n",
        unstaged,
      }),
    ).toEqual([
      {
        kind: "added",
        startLine: 1,
        endLine: 3,
        removedLines: [],
        addedLines: ["a", "b", "c"],
      },
    ]);
  });

  it("rejects stale hunks whose context or additions do not match saved text", () => {
    // HEAD was "a\nb\nc\n", initial disk was "a\nc\n", then an external edit
    // prepended "x\n" so saved is now "x\na\nc\n" while cached hunks are stale.
    const staleUnstaged = makeFile("demo.ts", "modified", [
      {
        header: "@@ -1,3 +1,2 @@",
        old_start: 1,
        old_lines: 3,
        new_start: 1,
        new_lines: 2,
        lines: [
          { kind: "context", old_line: 1, new_line: 1, content: "a", no_newline_at_eof: false },
          { kind: "deletion", old_line: 2, content: "b", no_newline_at_eof: false },
          { kind: "context", old_line: 3, new_line: 2, content: "c", no_newline_at_eof: false },
        ],
      },
    ]);

    expect(reconstructBeforeText("x\na\nc\n", staleUnstaged.hunks)).toBeNull();
    expect(
      computeEditorGutterChanges({
        saved: "x\na\nc\n",
        draft: "x\na\nc\n",
        unstaged: staleUnstaged,
      }),
    ).toEqual([]);
  });
});

describe("Directory and SourceTabs Git decorations", () => {
  it("renders Git status badges on changed files and dots on parent folders", async () => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    vi.spyOn(apiClient, "source").mockResolvedValue({
      directories: ["src"],
      files: ["README.md", "new-file.ts"],
      content: null,
      version: null,
    });
    const gitIndex = buildGitStatusIndex(
      [
        makeFile("src/main.rs", "modified"),
        makeFile("new-file.ts", "added"),
      ],
      [],
    );

    const { container } = render(
      <QueryClientProvider client={client}>
        <Directory
          repo="r1"
          root="/repo"
          path=""
          open={() => {}}
          gitIndex={gitIndex}
        />
      </QueryClientProvider>,
    );

    expect(await screen.findByText("new-file.ts")).toBeVisible();
    expect(container.querySelector('[data-git-status="U"]')).toHaveTextContent("U");
    expect(container.querySelector('[data-git-folder-status="M"]')).toBeInTheDocument();
  });

  it("renders Git status badges in SourceTabs", () => {
    const root = "/repo";
    updateBuffer(bufferKey(root, "src/main.rs"), () => ({
      root,
      path: "src/main.rs",
      version: "1",
      content: "fn main() {}",
      draft: "fn main() {}",
    }));
    const gitIndex = buildGitStatusIndex([makeFile("src/main.rs", "modified")], []);

    const { container } = render(
      <SourceTabs
        root={root}
        active="src/main.rs"
        open={() => {}}
        exit={() => {}}
        gitIndex={gitIndex}
      />,
    );

    expect(screen.getByText("main.rs")).toBeVisible();
    expect(container.querySelector('[data-git-tab-status="M"]')).toHaveTextContent("M");
  });

  it("decodes workbench_changed WS events and invalidates targeted queries", () => {
    const ev = decodeWsServerEvent({
      type: "workbench_changed",
      payload: {
        repo_id: "repo-1",
        checkout: "/tmp/demo",
        kinds: ["tree", "content"],
        paths: ["src/session.rs"],
      },
    });
    expect(ev).toEqual({
      type: "workbench_changed",
      payload: {
        repo_id: "repo-1",
        checkout: "/tmp/demo",
        kinds: ["tree", "content"],
        paths: ["src/session.rs"],
      },
    });

    const client = new QueryClient();
    const spy = vi.spyOn(client, "invalidateQueries");
    invalidateQueriesForWsEvent(client, ev!);
    const keys = spy.mock.calls.map((c) => c[0]?.queryKey);
    expect(keys).toContainEqual(["local-changes", "repo-1"]);
    expect(keys).toContainEqual(["source-list", "repo-1", "/tmp/demo"]);
    expect(keys).toContainEqual(["source-content", "repo-1", "/tmp/demo", "src/session.rs"]);
  });
});
