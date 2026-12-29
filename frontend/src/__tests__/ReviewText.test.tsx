import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import { compareReviews } from "../utils/reviewDiff";
import { ReviewText } from "../components/ReviewText";

it("renders GitHub tables and inline code without leaking metadata or fetching images", () => {
  const text = [
    "<!-- hidden metadata -->",
    "",
    "| Review | Status |",
    "| --- | --- |",
    "| **Build** | `OK` |",
    "",
    "[docs](https://example.org/doc) ![badge](https://example.org/image)",
    "[unsafe](javascript:alert) <img src='https://example.org/raw' />",
  ].join("\n");
  const { container } = render(<ReviewText text={text} />);
  expect(screen.getByRole("table")).toHaveTextContent("Build");
  expect(container.querySelector("code")).toHaveTextContent("OK");
  expect(container).not.toHaveTextContent("hidden metadata");
  expect(container.querySelector("img")).toBeNull();
  expect(screen.getAllByRole("link")).toHaveLength(1);
  expect(screen.getByRole("link", {name: "docs"})).toHaveAttribute("href", "https://example.org/doc");
});

it("keeps rich review diffs inside formatted cells and preserves safe link behavior", () => {
  const before = "| Result |\n| --- |\n| stable |\n\n[docs](https://example.org/a)";
  const after = [
    "| Result |\n| --- |\n| **stable** |",
    "[docs](https://example.org/b) [blocked](javascript:alert)",
    "![badge](https://example.org/image)",
    "<img src='https://example.org/raw' />",
    "<!-- hidden metadata -->",
  ].join("\n\n");
  const comparison = compareReviews(before, after);
  const {container} = render(<ReviewText text={after} tree={comparison?.right} />);
  expect(container.querySelector("td strong ins")).toHaveTextContent("stable");
  expect(container.querySelector("th ins")).toBeNull();
  expect(screen.getByRole("link")).toHaveAttribute("href", "https://example.org/b");
  expect(container.querySelector("a ins")).toHaveTextContent("docs");
  expect(container.querySelector("img")).toBeNull();
  expect(container).not.toHaveTextContent("hidden metadata");
});

it("keeps code fences and quotations intact and avoids unbounded comparisons", () => {
  const before = "> Rerun\n\n```sh\nrun --old\n```";
  const after = "> Retry\n\n```sh\nrun --new\n```";
  const comparison = compareReviews(before, after);
  const {container} = render(<ReviewText text={after} tree={comparison?.right} />);
  expect(container.querySelector("blockquote ins")).toHaveTextContent("Retry");
  expect(container.querySelector("pre code ins")).toHaveTextContent("new");
  expect(container.querySelector("pre code")?.textContent).toBe("run --new\n");
  expect(compareReviews("x".repeat(32001), after)).toBeUndefined();
});

it("softens broad rewrites without muting a small edit or dropping changed text", () => {
  const before = "Read all input files and report the total number of completed tasks together.";
  const after = "Could we add a regression case for two checklists with matching names?";
  const rewrite = compareReviews(before, after);
  expect(rewrite?.dense).toBe(true);
  expect(compareReviews(before, before.replace("completed", "remaining"))?.dense).toBe(false);
  expect(compareReviews("yes", "no")?.dense).toBe(false);
  const {container} = render(<ReviewText text={after} tree={rewrite?.right} />);
  expect(container).toHaveTextContent(after);
  expect(container.querySelector("ins")).toHaveTextContent("Could");
});
