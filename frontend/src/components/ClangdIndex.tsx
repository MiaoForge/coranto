import { useIndex, busy } from "./useIndex";
import { useEffect, useRef } from "react";
import { LoaderCircle, Database, ChevronUp } from "lucide-react";
import type { IndexAction, IndexProgress } from "../generated";
import { tr, currentLocale } from "../i18n";
import { Menu } from "./WorkbenchControls";
import { formatSize } from "./StorageBar";

function phase(p: IndexProgress) {
  switch (p.phase) {
    case "loading":
      return tr("载入索引");
    case "preparing":
      return tr("准备中");
    case "indexing":
      return tr("索引中") + " " + p.completed + " / " + p.total;
    case "failed":
      return tr("失败");
    case "cancelled":
      return tr("已取消");
    case "ready":
      return tr("就绪");
    default:
      return tr("仅当前文件");
  }
}
export function IndexBar({
  repo,
  status,
  refresh,
}: {
  repo: string;
  status: string;
  refresh: () => void;
}) {
  const pending = status === "clangd …";
  const index = useIndex(repo, !pending);
  const { data: d, refetch } = index;
  useEffect(() => {
    if (!pending) void refetch();
  }, [refetch, status, pending]);
  // Swap generations in place without recreating Monaco or losing dirty buffers.
  const previous = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    if (!d) return;
    const changed =
      previous.current !== undefined && previous.current !== d.current;
    previous.current = d.current;
    if (changed && d.current && d.current !== d.mounted) refresh();
  }, [d, refresh]);
  if (pending && !d?.running)
    return (
      <div
        className="h-8 shrink-0 flex items-center gap-2 border-t border-black/5 px-3 text-xs text-slate-600"
        role="status"
      >
        <LoaderCircle className="animate-spin" size={13} />
        clangd · {tr("准备中")}
      </div>
    );
  const p = d?.running ? d.publisher : d?.service;
  return (
    <div className="h-8 flex items-center border-t border-black/5 px-1 shrink-0 text-xs text-slate-600 gap-2">
      <Menu
        label={"clangd · " + tr("共享索引")}
        position="bottom-full left-0 mb-1"
        trigger={
          <>
            {busy(p) ? (
              <LoaderCircle className="animate-spin" size={13} />
            ) : (
              <Database
                size={13}
                className={d?.mounted ? "text-emerald-600" : ""}
              />
            )}
            <span className="whitespace-nowrap tabular-nums">
              clangd · {p ? phase(p) : "…"}
              {d?.mounted ? " · " + d.mounted.slice(0, 8) : ""}
            </span>
            <ChevronUp size={12} />
          </>
        }
      >
        {() => <IndexPanel index={index} refresh={refresh} />}
      </Menu>
      <span className="truncate">
        {d?.service.file_status} {status.replace(/^clangd · /, "")}
      </span>
    </div>
  );
}

export function IndexPanel({
  index,
  refresh,
}: {
  index: ReturnType<typeof useIndex>;
  refresh?: () => void;
}) {
  const { data: d, error, mutation: m } = index;
  if (!d) return <p className="p-3">{error?.message ?? "…"}</p>;
  const p = d.running || !refresh ? d.publisher : d.service;
  const logs = [...d.publisher.logs, ...(refresh ? d.service.logs : [])];
  function action(a: IndexAction, text: string) {
    return (
      <button
        type="button"
        disabled={m.isPending}
        className="px-2 py-1 rounded-md border bg-white hover:bg-slate-50 disabled:opacity-50"
        onClick={() => {
          if ((a === "prune" || a === "rebuild") && !window.confirm(text + "?"))
            return;
          m.mutate(a, {
            onSuccess: () => {
              if (a === "restart") refresh?.();
            },
          });
        }}
      >
        {text}
      </button>
    );
  }
  return (
    <div className="p-3 text-xs space-y-3 text-slate-600 tabular-nums">
      {(refresh || p.phase) && (
        <div className="flex justify-between gap-2">
          {refresh && <strong className="text-slate-900">{tr("共享索引")}</strong>}
          {p.phase && <span>{phase(p)}</span>}
        </div>
      )}
      {busy(p) && (
        <progress
          className="block w-full h-1 accent-blue-600"
          value={p.total ? p.completed : undefined}
          max={p.total || 1}
        />
      )}
      {!!p.queued && (
        <p>
          {tr("编译命令")} {p.queued} · {tr("重新索引")} {p.indexed} ·{" "}
          {tr("失败")} {p.failed}
        </p>
      )}
      {d.snapshots
        .filter((s) => !refresh || s.key === d.current || s.key === d.mounted)
        .map((s) => (
          <div key={s.key} className="border-t pt-2 space-y-1 first:border-0 first:pt-0">
            <div className="flex justify-between">
              <span className="font-mono text-slate-900">
                {s.key.slice(0, 8)}{" "}
                {s.key === d.mounted
                  ? tr("已挂载")
                  : s.key === d.current
                    ? tr("当前")
                    : ""}
              </span>
              {formatSize(s.bytes)}
            </div>
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <span>main · {s.revision.slice(0, 10)} · {s.shards} {tr("分片")}</span>
              <time dateTime={new Date(s.published * 1000).toISOString()}>
                {new Date(s.published * 1000).toLocaleString(currentLocale())}
              </time>
              {!refresh && <span>{s.version}</span>}
            </div>
            {!!s.failed && (
              <div className="text-amber-700">
                {tr("索引可能不完整")} · {s.failed}
              </div>
            )}
          </div>
        ))}
      {d.publisher.phase === "failed" && (
        <p role="alert" className="break-words text-red-700">
          {d.publisher.logs.at(-1)}
        </p>
      )}
      {error && <p role="alert">{error.message}</p>}
      <div className="flex flex-wrap gap-2">
        {d.running ? (
          action("cancel", tr("取消"))
        ) : (
          <>
            {action("check", tr("检查更新"))}
            {action("rebuild", tr("全量重建"))}
          </>
        )}
        {refresh
          ? action("restart", tr("重启服务"))
          : !d.running &&
            d.snapshots.length > 1 &&
            action("prune", tr("清除历史索引"))}
      </div>
      {!!logs.length && (
        <details>
          <summary className="cursor-pointer">{tr("索引日志")}</summary>
          <pre className="mt-2 whitespace-pre-wrap break-all max-h-40 overflow-auto">
            {logs.join("\n")}
          </pre>
        </details>
      )}
    </div>
  );
}
