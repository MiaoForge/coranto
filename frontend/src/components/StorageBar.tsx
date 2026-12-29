import { useUiStore } from "../store/uiStore";
import { useEffect, useId, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronUp, HardDrive, LoaderCircle, RefreshCw } from "lucide-react";
import { apiClient } from "../api/client";
import type { ProjectStorageDto, RepositoryDto } from "../generated";

const groups = [
  ["git_bytes", "Git 仓库", "bg-[#397CEC]"],

  ["worktree_bytes", "工作树源码", "bg-[#139D85]"],
  ["artifact_bytes", "构建产物", "bg-[#8864D9]"],
  ["cache_bytes", "共享缓存", "bg-[#E79539]"],
  ["metadata_bytes", "元数据", "bg-[#77839B]"],
] as const;

export function formatSize(bytes: number) {
  if (!bytes) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log10(bytes) / 3));
  return (bytes / 1000 ** i).toLocaleString("zh-CN", { maximumFractionDigits: 2 }) + " " + units[i];
}

function proportion(bytes: number, total: number) {
  if (!bytes || !total) return "0%";
  const percent = bytes / total * 100;
  return percent < 0.1 ? "<0.1%" : percent.toFixed(1) + "%";
}

function Meter({ rows, expanded }: { rows: ProjectStorageDto[]; expanded?: boolean }) {
  return (
    <span className={`flex min-w-0 gap-px overflow-hidden rounded-full bg-black/5 ${expanded ? "h-2.5 w-full" : "h-1.5 flex-1"}`}>
      {groups.map(([key, label, color]) => {
        const bytes = rows.reduce((sum, row) => sum + row[key], 0);
        return bytes > 0 && (
          <span key={key} title={label + " · " + formatSize(bytes)}
            className={color + " min-w-[3px] basis-0"} style={{ flexGrow: bytes }} />
        );
      })}
    </span>
  );
}

export function StorageBar({ repos, scope }: { repos: readonly RepositoryDto[]; scope?: RepositoryDto }) {
  const openSettings = useUiStore(s => s.openSettings);
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useId();
  const ids = repos.map(r => r.id).sort();
  const usage = useQuery({
    queryKey: ["project-storage", ids],
    queryFn: ({signal}) => apiClient.storage(signal),
    staleTime: 120_000,
    refetchInterval: 125_000,
    retry: false,
  });
  useEffect(() => {
    if (!open) return;
    function outside(event: Event) {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    }
    function escape(event: KeyboardEvent) {
      if (event.key === "Escape") {
        event.stopPropagation();
        setOpen(false);
        button.current?.focus();
      }
    }
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open]);

  const rows = usage.data?.filter(row => scope ? scope.id === row.repo_id : ids.includes(row.repo_id)) ?? [];
  const sum = (key: "worktree_count" | typeof groups[number][0]) =>
    rows.reduce((n, row) => n + row[key], 0);
  const total = groups.reduce((n, [key]) => n + sum(key), 0);
  const partial = rows.some(row => row.partial) || rows.length !== (scope ? 1 : repos.length);
  const name = scope?.slug ?? "全部仓库";
  const time = rows[0] && new Date(rows[0].measured_at * 1000).toLocaleTimeString("zh-CN");
  const unavailable = !rows.length && !usage.isFetching;
  return (
    <div ref={root} className="relative mx-2 mb-3 mt-1 flex shrink-0 justify-center text-[#27364D] tabular-nums">
      {open && rows.length > 0 && (
        <section id={panel} aria-label="存储明细"
          className="absolute bottom-full z-30 mb-2 max-h-[65vh] w-full overflow-y-auto rounded-2xl border border-white/90 bg-white/[.98] p-4 text-ui-sm shadow-[0_8px_32px_#23345425,0_0_0_1px_#2334540d] backdrop-blur-xl">
          <div className="flex items-center justify-between gap-2 text-ui-meta text-[#55647A]">
            <span className="truncate" title={name}>{name}</span>
            <span className="shrink-0">估算占用</span>
          </div>
          <div className="mb-3 mt-1 text-[24px] font-semibold leading-tight tracking-tight">{formatSize(total)}</div>
          <Meter rows={rows} expanded />
          <dl className="my-3 space-y-2">
            {groups.map(([key, label, color]) => (
              <div key={key} className="grid grid-cols-[1fr_auto_minmax(5.4em,auto)] items-center gap-2">
                <dt className="flex items-center gap-2">
                  <span className={color + " size-2 rounded-full"}/>{label}
                  {key === "worktree_bytes" && <span className="text-ui-meta text-[#637089]">{sum("worktree_count")} 个</span>}
                </dt>
                <dd className="text-right text-ui-meta text-[#637089]">{proportion(sum(key), total)}</dd>
                <dd className="text-right font-medium">{formatSize(sum(key))}</dd>
              </div>
            ))}
          </dl>
          <div className="border-t border-black/[.07] pt-2 text-ui-meta text-[#59677C]">
            {usage.isError ? "刷新失败，显示上次结果" : partial ? "部分数据无法统计" : "更新于 " + time}
            {repos.some(r => (!scope || scope.id === r.id) && r.local_git_path && !r.managed) &&
              <p>不含自行接入的本地 Git 仓库</p>}
          </div>
          <button type="button" className="mt-2 w-full rounded-lg bg-blue-50 py-1.5 font-medium text-blue-700 hover:bg-blue-100" onClick={() => { setOpen(false); openSettings("storage"); }}>管理存储</button>
        </section>
      )}
      <button type="button" ref={button} disabled={usage.isFetching && !rows.length}
        aria-label={unavailable ? "重试存储统计" : `项目存储 · ${name} · ${rows.length ? formatSize(total) : "统计中"}`}
        aria-expanded={open} aria-controls={open ? panel : undefined}
        onClick={() => unavailable ? void usage.refetch() : setOpen(!open)}
        className="flex h-9 w-full max-w-[242px] items-center gap-2.5 rounded-full border border-white/75 bg-white/70 px-3.5 text-ui-sm font-medium shadow-[0_2px_10px_#24324b12,0_0_0_1px_#24324b0a] backdrop-blur-xl transition-colors hover:bg-white/95 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-500">
        <HardDrive size={15} className="shrink-0 text-[#586A82]"/>
        {rows.length ? <>
          <span>{formatSize(total)}</span>
          <Meter rows={rows}/>
          <ChevronUp size={14} className={open ? "rotate-180" : ""}/>
        </> : unavailable ? <>统计失败，点击重试<RefreshCw className="ml-auto" size={14}/></>
          : <>正在统计存储<LoaderCircle size={14} className="ml-auto animate-spin"/></>}
      </button>
    </div>
  );
}
