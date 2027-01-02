import { tr, currentLocale } from "../i18n";
import { agentPhase } from "../utils/agentConversation";
import { apiClient } from "../api/client";
import { useEffect, useState } from "react";
import { ChevronDown, ChevronUp, Loader2 } from "lucide-react";
import type { InboxItemSummaryDto, RepositoryDto } from "../generated";
import { useRepoSync } from "../store/repoSync";
import { useUiStore } from "../store/uiStore";

type Task = {
  id: string;
  title: string;
  phase: string;
  stop: () => Promise<unknown>;
  counts?: { completed: number; total: number };
};

function TaskRow({ task }: { task: Task }) {
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState(false);
  const [start] = useState(Date.now);
  const [elapsed, setElapsed] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(
      () => setElapsed(Math.floor((Date.now() - start) / 1000)),
      1000,
    );
    return () => window.clearInterval(timer);
  }, [start]);
  const { counts, title, phase } = task;
  return (
    <li className="space-y-1.5 py-2.5">
      <div className="flex items-center gap-2 text-ui-sm">
        <span className="truncate font-medium" title={title}>
          {title}
        </span>
        <span className="ml-auto shrink-0 tabular-nums text-xs text-[#5B6370]">
          {elapsed >= 60 ? Math.floor(elapsed / 60) + tr(" 分 ") : ""}
          {elapsed % 60} {tr("秒")}
        </span>
        <button
          type="button"
          aria-label={tr("停止 ") + title}
          className="px-2 py-0.5 text-xs rounded-md bg-black/5 hover:bg-black/10 shrink-0"
          disabled={stopping}
          onClick={() => {
            setError(false);
            setStopping(true);
            void task.stop().catch(() => {
              setError(true);
              setStopping(false);
            });
          }}
        >
          {stopping ? tr("停止中…") : tr("停止")}
        </button>
      </div>
      {error && (
        <p role="alert" className="text-xs text-red-700">
          {tr("停止失败，请重试")}
        </p>
      )}
      <div className="flex justify-between gap-2 text-xs text-[#495464]">
        <span className="break-all">{phase}</span>
        {counts && (
          <span className="shrink-0 tabular-nums">
            {counts.completed.toLocaleString(currentLocale())} /{" "}
            {counts.total.toLocaleString(currentLocale())}
          </span>
        )}
      </div>
      <progress
        className="block h-1.5 w-full overflow-hidden rounded-full accent-[#0071E3]"
        aria-label={title}
        max={counts?.total ?? 100}
        value={counts?.completed}
      />
    </li>
  );
}

export function TaskProgress({
  repos,
  items,
  opening,
}: {
  repos: Pick<RepositoryDto, "id" | "slug">[];
  items: InboxItemSummaryDto[];
  opening?: InboxItemSummaryDto | null;
}) {
  const progress = useRepoSync((s) => s.progress);
  const pending = useRepoSync((s) => s.pending);
  const counts = useRepoSync((s) => s.counts);
  const agents = useUiStore((s) => s.agentLiveProgress);
  const visibleAgents = useUiStore((s) => s.visibleAgentItemCounts);
  const [collapsed, setCollapsed] = useState(false);
  const tasks: Task[] = [];
  for (const repo of repos) {
    if (!progress[repo.id] && !pending[repo.id]) continue;
    const message = progress[repo.id] || tr("正在连接仓库…");
    // Older daemons report only the human-readable page message.
    const page =
      /^第 (\d+) 页 · 完成 (\d+) · 缓存 (\d+) · 失败 (\d+) · 剩余 (\d+)$/.exec(
        message,
      );
    const total = page ? Number(page[2]) + Number(page[5]) : 0;
    tasks.push({
      stop: () => apiClient.stopSync(repo.id),
      id: "repo-" + repo.id,
      title: repo.slug,
      phase: page
        ? tr("同步开放 PR · 第 {0} 页 · 缓存 {1}", page[1], page[3])
        : message,
      counts:
        counts[repo.id] ??
        (page && total ? { completed: Number(page[2]), total } : undefined),
    });
  }
  if (opening)
    tasks.push({
      stop: async () => useUiStore.getState().setSelectedItemId(null),
      id: "open-" + opening.id,
      title: opening.repo_slug + " #" + opening.pr_number,
      phase: tr("正在加载讨论和 Diff…"),
    });
  for (const [id, run] of Object.entries(agents)) {
    if ((visibleAgents[id] ?? 0) > 0) continue;
    const item = items.find((i) => i.id === id);
    const phase = agentPhase(run, id.startsWith("workspace-"));
    const build = run.stage === "review_test" && / · (\d+)\/(\d+)$/.exec(phase);
    tasks.push({
      stop: () => apiClient.stopAgentRun(run.runId),
      id: run.runId,
      title: item
        ? `Agent · ${item.repo_slug} ${item.external_id}`
        : `Agent · ${run.revision.slice(0, 10)}`,
      phase: build ? phase.slice(0, build.index) : phase,
      counts:
        build && Number(build[2])
          ? { completed: Number(build[1]), total: Number(build[2]) }
          : undefined,
    });
  }
  if (!tasks.length) return null;
  return (
    <aside
      aria-label={tr("后台任务")}
      className="pointer-events-auto w-[328px] max-w-full rounded-2xl border border-black/10 bg-white/95 px-3.5 text-[#1D1D1F] shadow-lg backdrop-blur-md"
    >
      <button
        type="button"
        aria-expanded={!collapsed}
        onClick={() => setCollapsed(!collapsed)}
        className="flex w-full items-center gap-2 py-2.5 text-ui-sm font-medium"
      >
        <Loader2
          className="motion-safe:animate-spin text-[#0071E3]"
          size={15}
        />
        {tr("后台任务 ·")} {tasks.length}
        {collapsed ? (
          <ChevronUp size={15} className="ml-auto" />
        ) : (
          <ChevronDown size={15} className="ml-auto" />
        )}
      </button>
      <ul
        hidden={collapsed}
        className="max-h-[30vh] divide-y divide-black/5 overflow-auto border-t border-black/5"
      >
        {tasks.map((task) => (
          <TaskRow key={task.id} task={task} />
        ))}
      </ul>
    </aside>
  );
}
