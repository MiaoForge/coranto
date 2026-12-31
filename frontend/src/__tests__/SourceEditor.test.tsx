import { QuickOpen } from "../components/SourceFiles";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import userEvent from "@testing-library/user-event";
import { afterEach, it, expect, vi } from "vitest";
import type { AgentReviewCommentDto } from "../generated";
import { SourceLog } from "../components/SourceLog";
import { SourcePane, SourceTabs } from "../components/SourcePane";
import {
  bufferKey,
  useBuffers,
  updateBuffer,
  reconcile,
  replacement,
} from "../store/sourceBuffers";
import { apiClient, CorantoApiError } from "../api/client";
vi.mock("../components/MonacoSource", () => ({
  default: function MockEditor({ id }: { id: string }) {
    const tab = useBuffers((s) => s.tabs[id]);
    return (
      <textarea
        aria-label="source"
        value={tab?.draft ?? ""}
        onChange={(e) =>
          updateBuffer(id, (b) => b && { ...b, draft: e.target.value })
        }
      />
    );
  },
}));
afterEach(() => {
  cleanup();
  useBuffers.setState({ tabs: {} });
  vi.restoreAllMocks();
});
const path = "src/test.c",
  root = "/checkout",
  id = bufferKey(root, path);
const comment: AgentReviewCommentDto = {
  suggestion_id: "s",
  session_id: "a",
  item_id: "i",
  revision: "sha",
  file_path: path,
  line_start: 2,
  line_end: 2,
  side: "new",
  severity: "medium",
  category: "code",
  title: "fix",
  body: "change",
  provider: "local",
  status: "open",
  created_at: 1,
  suggested_comment: "Try this\n```suggestion\n  return a;\n```",
  evidence_snippet: "  return b;",
};
const original = "int f() {\r\n  return b;\r\n}\r\n";
const disk = { version: "v1", content: original, files: [], directories: [] };
function setup() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const refresh = vi.fn();
  render(
    <QueryClientProvider client={client}>
      <SourceTabs root={root} active={path} open={vi.fn()} exit={vi.fn()} />
      <SourcePane
        open={vi.fn()}
        repo="r"
        root={root}
        location={{ path, suggestion: comment }}
        refresh={refresh}
        dismiss={vi.fn()}
      />
    </QueryClientProvider>,
  );
  return refresh;
}
it("previews exact new-side replacements and saves only on request", async () => {
  const user = userEvent.setup();
  const api = vi
    .spyOn(apiClient, "source")
    .mockResolvedValueOnce(disk)
    .mockResolvedValue({ ...disk, version: "v2", content: null });
  const refresh = setup();
  await user.click(await screen.findByText("应用到草稿"));
  expect(screen.getByText("● test.c")).toBeVisible();
  expect(api).toHaveBeenCalledTimes(1);
  await user.click(screen.getByText("保存"));
  await waitFor(() => expect(refresh).toHaveBeenCalled());
  expect(api).toHaveBeenLastCalledWith("r", {
    checkout: root,
    path,
    operation: {
      action: "write",
      version: "v1",
      content: original.replace("return b", "return a"),
    },
  });
  expect(screen.queryByText("● test.c")).toBeNull();
});
it("retains local edits when a concurrent save returns 409", async () => {
  const user = userEvent.setup();
  vi.spyOn(apiClient, "source")
    .mockResolvedValueOnce(disk)
    .mockRejectedValueOnce(new CorantoApiError(409, "local_changed", "changed"))
    .mockResolvedValue({ ...disk, content: "outside", version: "new" });
  setup();
  await user.click(await screen.findByText("应用到草稿"));
  await user.click(screen.getByText("保存"));
  await user.click(await screen.findByText("比较"));
  expect(screen.getByText("outside")).toBeVisible();
  expect(screen.getByText("保存")).toBeDisabled();
  await user.click(screen.getByText("保留草稿"));
  expect(useBuffers.getState().tabs[id]?.draft).toContain("return a");
  expect(useBuffers.getState().tabs[id]?.version).toBe("new");
  expect(screen.getByText("保存")).toBeEnabled();
});
it("rejects outdated or ambiguous suggestions and isolates dirty files by checkout", () => {
  expect(replacement(original.replace("b", "x"), comment)).toBeNull();
  expect(replacement(original, { ...comment, side: "old" })).toBeNull();
  expect(
    replacement(original, { ...comment, suggested_comment: "plain text" }),
  ).toBeNull();
  expect(
    replacement(original, {
      ...comment,
      suggested_comment:
        comment.suggested_comment + "\n" + comment.suggested_comment,
    }),
  ).toBeNull();
  expect(bufferKey("/other", path)).not.toBe(id);
  expect(
    reconcile(
      { ...disk, root, path, draft: original },
      { version: "2", content: "external" },
    ).draft,
  ).toBe("external");
});
it("opens ordinary and clang verify diagnostics only within the checkout", async () => {
  const open = vi.fn(),
    user = userEvent.setup();
  render(
    <SourceLog
      root="/tmp/wt"
      open={open}
      text={
        "File /tmp/wt/src/test.c Line 8: unknown\nsrc/test.c:4:2: error\n/else/path.c:5: error\n../bad.c:9"
      }
    />,
  );
  const buttons = screen.getAllByRole("button");
  expect(buttons).toHaveLength(2);
  for (const b of buttons) await user.click(b);
  expect(open).toHaveBeenNthCalledWith(1, { path, line: 8, column: 1 });
  expect(open).toHaveBeenNthCalledWith(2, { path, line: 4, column: 2 });
});

it("consumes the Quick Open enter key before refocusing a source model", async () => {
  const user = userEvent.setup();
  const open = vi.fn();
  vi.spyOn(apiClient, "source").mockResolvedValue({ ...disk, files: [path] });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <QuickOpen repo="r" root={root} open={open} close={vi.fn()} />
    </QueryClientProvider>,
  );
  const input = screen.getByPlaceholderText("输入文件名或路径，至少两个字符");
  await user.type(input, "test.c:12:3");
  await screen.findByText("test.c");
  expect(
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        bubbles: true,
        cancelable: true,
      }),
    ),
  ).toBe(false);
  expect(open).toHaveBeenCalledWith({ path, line: 12, column: 3 });
});
