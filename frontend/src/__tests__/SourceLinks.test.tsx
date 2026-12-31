import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { it, expect, vi } from "vitest";
import { ReviewText } from "../components/ReviewText";
import type { Root } from "hast";
import { SourceLinks, linkSourceFiles } from "../utils/sourceLinks";

it("opens checkout paths from text, inline code and markdown at their exact locations", async () => {
  const open = vi.fn();
  const user = userEvent.setup();
  const text =
    "见 src/a.cpp:24:5 和 `/repo/lib/b.h#L38`、[实现](file:///repo/lib/c.cc#L7-L9) 及 README.md。";
  render(
    <SourceLinks.Provider value={{ root: "/repo", open }}>
      <ReviewText text={text} />
    </SourceLinks.Provider>,
  );
  for (const name of [
    "src/a.cpp:24:5",
    "/repo/lib/b.h#L38",
    "实现",
    "README.md",
  ])
    await user.click(screen.getByRole("button", { name }));
  expect(open.mock.calls.map(([loc]) => loc)).toEqual([
    { path: "src/a.cpp", line: 24, column: 5 },
    { path: "lib/b.h", line: 38 },
    { path: "lib/c.cc", line: 7 },
    { path: "README.md" },
  ]);
});
it("keeps external URLs, fenced examples and paths outside the checkout out of navigation", () => {
  const text =
    "[/tmp/demo.cpp](/tmp/demo.cpp) [docs](https://example.org/file.md) ../a.cc .git/config:1 /repo2/main.c [bad](%2e%2e/escape.rs)\n\n~~~cpp\nsrc/test.cc:8\n~~~";
  render(
    <SourceLinks.Provider value={{ root: "/repo", open: vi.fn() }}>
      <ReviewText text={text} />
    </SourceLinks.Provider>,
  );
  expect(screen.queryAllByRole("button")).toHaveLength(0);
  expect(screen.getByRole("link", { name: "docs" })).toHaveAttribute(
    "href",
    "https://example.org/file.md",
  );
});

it("keeps prompts literal while linking filenames in the workspace", async () => {
  const open = vi.fn();
  const text = "**inspect** llvm/lib/IR/Instruction.cpp:80";
  const tree: Root = {
    type: "root",
    children: [{ type: "text", value: text }],
  };
  linkSourceFiles()(tree);
  render(
    <SourceLinks.Provider value={{ root: "/repo", open }}>
      <ReviewText tree={tree} text={text} />
    </SourceLinks.Provider>,
  );
  expect(screen.getByText(/\*\*inspect\*\*/)).toBeInTheDocument();
  await userEvent.click(
    screen.getByRole("button", { name: "llvm/lib/IR/Instruction.cpp:80" }),
  );
  expect(open).toHaveBeenCalledWith({
    path: "llvm/lib/IR/Instruction.cpp",
    line: 80,
  });
});
