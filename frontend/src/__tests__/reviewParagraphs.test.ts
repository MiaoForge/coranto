import { expect, it } from "vitest";
import { restoreReviewParagraphs } from "../utils/reviewParagraphs";

it("rejoins historical review tokens without losing inline code or paragraph breaks", () => {
  const tokens = ["三", "点", "差", "异", "只", "涉及", " ", "`Inst", "Combine", "` 和", " ", "`add", "2", ".ll", "`。"];
  const fenced = ["~~~", ...tokens, "~~~"].join("\n\n");
  expect(restoreReviewParagraphs(fenced)).toBe(fenced);
  const suffix = "\n\n## Review 结论\n\n通过";
  expect(restoreReviewParagraphs(tokens.join("\n\n") + suffix)).toBe(tokens.join("") + suffix);
});

it("leaves ordinary short Markdown paragraphs alone", () => {
  const text = ["## 结果", "甲", "乙", "丙", "丁", "1. a", "2. b", " ", "甲", "乙", "丙", "丁", "通过"].join("\n\n");
  expect(restoreReviewParagraphs(text)).toBe(text);
});
