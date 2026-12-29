import type { AgentRunDto } from "../generated";

// Runs arrive newest first. A retry or follow-up can branch from an older answer.
export function conversation(runs: AgentRunDto[], leaf?: AgentRunDto) {
  const turns: AgentRunDto[] = [];
  const index = new Map(runs.map(run => [run.run_id, run]));
  while (leaf && index.delete(leaf.run_id)) {
    turns.unshift(leaf);
    leaf = leaf.parent_run_id ? index.get(leaf.parent_run_id) : undefined;
  }
  return turns;
}

export function activityLabel(label: string) {
  // MCP returns after accepting a long job. Only the individual build
  // records can say whether compilation or tests passed.
  return label.replace("verify_cmake ·", "提交 CMake 验证计划 ·")
    .replace("run_verification ·", "执行本地命令 ·").replace("wait_verification ·", "等待本地结果 ·").replace("Analyzing…", "分析中").replace("Permission check", "检查权限")
    .replace("Tool ·", "工具调用 ·").replace(" · running", " · 执行中")
    .replace(" · completed", " · 完成").replace(" · failed", " · 失败");
}

export function agentPhase(run: { stage: string; message: string }) {
  return run.stage === "initializing" ? "正在启动隔离会话…" :
    run.stage === "thinking" ? "正在分析…" :
    run.stage === "streaming" ? "正在接收回复…" :
    run.stage === "tool_call" ? activityLabel(run.message) :
    run.stage === "permission" ? "正在检查权限…" :
    run.message === "Tool finished" ? "工具执行完成，继续分析…" :
    run.message === "Tool failed" ? "工具执行失败，等待 Agent 处理…" :
    run.message || `${run.stage}…`;
}
