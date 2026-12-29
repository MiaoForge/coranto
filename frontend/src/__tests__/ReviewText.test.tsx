import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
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
