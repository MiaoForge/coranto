import { useState } from "react";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it } from "vitest";
import { ReviewEditor } from "../components/ReviewEditor";
import { GithubReviewPreview } from "../components/GithubReviewPreview";

function Editor({ label }: { label: string }) {
  const [value, setValue] = useState("Review this");
  return <ReviewEditor label={label} value={value} onChange={setValue} placeholder="意见" />;
}

it("keeps independent Markdown views and preserves the selected source", async () => {
  const user = userEvent.setup();
  render(<><Editor label="总结" /><Editor label="评论" /></>);
  const summary = within(screen.getByRole("group", { name: "总结编辑器" }));
  const input = summary.getByRole("textbox");
  if (!(input instanceof HTMLTextAreaElement)) throw new Error("missing textarea");
  input.setSelectionRange(7, 11);
  await user.click(summary.getByRole("button", { name: "加粗" }));
  expect(input).toHaveValue("Review **this**");
  await user.click(summary.getByRole("button", { name: "预览" }));
  expect(summary.getByText("this").tagName).toBe("STRONG");
  expect(screen.getByRole("textbox", {name: "评论"})).toHaveValue("Review this");
  await user.click(summary.getByRole("button", { name: "编写" }));
  expect(input).toHaveFocus();
  expect(input.value.slice(input.selectionStart, input.selectionEnd)).toBe("this");
  expect(input).toHaveValue("Review **this**");
});

it("renders both parts of the outbound review and exposes their exact Markdown", async () => {
  const user = userEvent.setup();
  render(<GithubReviewPreview payload={{
    kind: "github_pr_review", repo_slug: "team/project", pr_number: 1, item_id: "pr",
    head_sha: "123", decision: "comment", summary: "**Overview**",
    inline_comments: [{ file_path: "tasks.py", start_line: 40, diff_side: "RIGHT", body: "Check `total`" }],
  }} />);
  expect(screen.getByText("Overview").tagName).toBe("STRONG");
  expect(screen.getByText("total").tagName).toBe("CODE");
  await user.click(screen.getByText("查看 Markdown 原文"));
  expect(await screen.findByText("**Overview**")).toBeVisible();
  expect(screen.getByText("Check `total`")).toBeVisible();
});
