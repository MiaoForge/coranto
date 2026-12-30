import { decodeAgentRun } from "../api/decoders";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { AgentTimeline } from "../components/AgentTimeline";
import type { AgentRunDto } from "../generated";

const run: AgentRunDto = {
  run_id: "turn", session_id: "s", item_id: "i", revision: "v", provider: "codex",
  contexts: [], prompt: "build", started_at: 1, status: "running", stage: "tool_call",
  progress_message: "", timeline: [
    { kind: "execute", tool: "cargo build", status: "failed", exit_code: 101, duration_ms: 12000, diagnostic: null },
    { kind: "execute", tool: "cargo build", status: "running", exit_code: null, duration_ms: null, diagnostic: null },
  ],
};
const done: AgentRunDto = { ...run, status: "completed", completed_at: 49,
  timeline: run.timeline?.map(r => r.status === "running" ? { ...r, status: "completed", exit_code: 0 } : r) };

it("keeps the inspected failure open through a retry and collapses restored turns", async () => {
  const user = userEvent.setup();
  const props = { builds: [], openLog: vi.fn(), reading: false, pause: vi.fn() };
  const view = render(<AgentTimeline {...props} run={run}/>);
  await user.click(screen.getByText("失败"));
  expect(screen.getByText(/退出码 101/)).toBeVisible();
  view.rerender(<AgentTimeline {...props} run={decodeAgentRun(done)}/>);
  expect(screen.getByText(/退出码 101/)).toBeVisible();
  expect(screen.getByText(/退出码 0/)).not.toBeVisible();
  view.unmount();
  render(<AgentTimeline {...props} run={decodeAgentRun(done)}/>);
  const button = screen.getByRole("button", { name: /48 秒.*2 次命令.*1 次失败/ });
  expect(button).toHaveAttribute("aria-expanded", "false");
  button.focus();
  await user.keyboard("{Enter}");
  expect(screen.getByText("完成")).toBeVisible();
  expect(screen.getByText("失败")).toBeVisible();
});

it("auto-collapses on completion while following the tail", () => {
  const props = { builds: [], openLog: vi.fn(), reading: false, pause: vi.fn() };
  const view = render(<AgentTimeline {...props} run={run}/>);
  view.rerender(<AgentTimeline {...props} run={decodeAgentRun(done)}/>);
  expect(screen.getByRole("button")).toHaveAttribute("aria-expanded", "false");
});
