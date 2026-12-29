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
  return label.replace("Analyzing…", "分析中").replace("Permission check", "检查权限")
    .replace("Tool ·", "工具调用 ·").replace(" · running", " · 执行中")
    .replace(" · completed", " · 完成").replace(" · failed", " · 失败");
}
