import { tr } from "../i18n";
import { useState } from "react";
import { ChevronRight, FilePenLine, FileText, Loader2, Search, Terminal, Wrench } from "lucide-react";
import type { AgentActionDto, AgentRunDto, VerificationRunDto } from "../generated";
import { activityLabel } from "../utils/agentConversation";

function actionGroup(kind: string) {
  switch (kind) {
    case "read": return { Icon: FileText, label: tr("读取") };
    case "edit": case "delete": case "move": return { Icon: FilePenLine, label: tr("改动") };
    case "search": return { Icon: Search, label: tr("搜索") };
    case "execute": return { Icon: Terminal, label: tr("命令") };
    default: return { Icon: Wrench, label: tr("工具") };
  }
}

function Action({ row, inspect }: { row: AgentActionDto; inspect: () => void }) {
  const { Icon, label } = actionGroup(row.kind);
  const status = new Map([
    ["running", tr("执行中")], ["failed", tr("失败")], ["completed", tr("完成")], ["cancelled", tr("已停止")],
  ]).get(row.status) ?? tr("结果未知");
  return <details onToggle={e => { if (e.currentTarget.open) inspect(); }}>
    <summary className="group flex cursor-pointer items-center gap-2 rounded-md py-1 hover:bg-black/5">
      <ChevronRight size={12} className="group-open:rotate-90"/>
      <Icon size={14}/>
      <code className="truncate">{row.tool}</code>
      <span className={row.status === "failed" ? "font-medium text-amber-800" : ""}>{status}</span>
      {row.duration_ms != null && <span className="ml-auto tabular-nums">{row.duration_ms < 1000
        ? `${row.duration_ms} ms` : tr("{0} 秒", (row.duration_ms / 1000).toFixed(1))}</span>}
    </summary>
    <div className="ml-5 rounded-lg bg-black/[.035] px-3 py-2">
      <p>{label} · {row.tool}{row.exit_code != null && tr(" · 退出码 {0}", row.exit_code)}</p>
      {row.diagnostic ? <p>{activityLabel(row.diagnostic)}</p> :
        <p className="text-[#666672]">{tr("仅记录操作摘要，不保存原始参数和终端输出。")}</p>}
    </div>
  </details>;
}

export function AgentTimeline({ run, builds, openLog, reading, pause }: {
  run: AgentRunDto;
  builds: readonly VerificationRunDto[];
  openLog: (id: string) => void;
  reading: boolean;
  pause: () => void;
}) {
  const live = run.status === "running" || run.status === "pending";
  const [wasLive, setWasLive] = useState(live);
  const [override, setOverride] = useState<boolean>();
  // Only sample scroll intent at completion. Later scrolling must not reopen past turns.
  if (wasLive !== live) {
    setWasLive(live);
    if (!live && reading && override === undefined) setOverride(true);
  }
  const open = override ?? live;
  const logs = builds.filter(b => b.source === "agent_mcp_note" &&
    b.steps[0]?.step_id === `agent-check-${run.run_id}`);
  const rows = run.timeline ?? [];
  const legacy = rows.length ? [] : (run.activity ?? []).filter(x => x !== "Analyzing…");
  if (!live && !rows.length && !legacy.length && !logs.length) return null;
  const counts = new Map<string, number>();
  for (const row of rows) {
    const { label } = actionGroup(row.kind);
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }
  const failures = rows.filter(r => r.status === "failed").length +
    legacy.filter(x => x.includes(" · failed")).length;
  return <div className="text-ui-sm text-[#5B6370]">
    <button type="button" aria-expanded={open} onClick={() => { setOverride(!open); if (!open) pause(); }}
      className="flex flex-wrap items-center gap-1.5 text-left hover:text-[#0062C4]">
      <ChevronRight size={14} className={open ? "rotate-90" : ""}/>
      {live && <Loader2 size={14} className="animate-spin"/>}
      {tr("运行过程")}
      {run.completed_at != null && <span>· {Math.max(0, run.completed_at - run.started_at)} {tr("秒")}</span>}
      {[...counts].map(([label, count]) => <span key={label}>· {count} {tr("次")}{label}</span>)}
      {!!legacy.length && <span>· {legacy.length} {tr("个事件")}</span>}
      {!!failures && <span className="text-amber-800">· {failures} {tr("次失败")}</span>}
      {run.timeline_truncated && <span>{tr("· 仅显示部分记录")}</span>}
    </button>
    {open && <div className="ml-2 mt-2 border-l border-black/10 pl-3">
      <ol>
        {rows.map((row, index) => <li key={index}><Action row={row} inspect={() => {
          setOverride(true);
          pause();
        }}/></li>)}
        {legacy.map((event, i) => <li key={i} className={event.includes(" · failed") ? "text-amber-800" : undefined}>{activityLabel(event)}</li>)}
      </ol>
      {live && run.stage === "thinking" && <span>{tr("分析中…")}</span>}
      {logs.map(build => <button key={build.id} type="button" onClick={() => openLog(build.id)}
        className="block py-1 text-left text-[#0062C4] hover:underline">{build.recipe_name} {tr("· 查看日志")}</button>)}
    </div>}
  </div>;
}
