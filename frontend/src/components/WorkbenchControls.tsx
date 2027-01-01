import { FileIcon } from "./FileIcon";
import { useEffect, useRef, useState, type ReactNode } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  GitBranch,
  GitCompareArrows,
  GitMerge,
  Minus,
  Plus,
  Search,
} from "lucide-react";
import { tr } from "../i18n";
import { useWorkbenchLayout } from "../store/workbenchLayout";
import type { DiffFileDto, LocalScope, WorkbenchResponse } from "../generated";

const row =
  "flex items-center w-full text-left gap-2 rounded-md px-2 py-1.5 hover:bg-black/5 disabled:opacity-40";
const field =
  "w-full rounded-md border border-black/10 bg-slate-50 px-2 py-1.5";
export function Menu({
  trigger,
  label,
  children,
  position = "left-0 top-full mt-1",
  disabled = false,
  className = "",
}: {
  trigger: ReactNode;
  label: string;
  children: (close: () => void) => ReactNode;
  position?: string;
  disabled?: boolean;
  className?: string;
}) {
  const [open, set] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    function outside(e: PointerEvent) {
      if (e.target instanceof Node && !root.current?.contains(e.target))
        set(false);
    }
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);
  return (
    <div
      ref={root}
      className={"relative min-w-0 " + className}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          set(false);
          root.current?.querySelector("button")?.focus();
        }
      }}
      onBlur={(e) => {
        if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget))
          set(false);
      }}
    >
      <button
        title={label}
        aria-label={label}
        aria-expanded={open}
        disabled={disabled}
        onClick={() => set(!open)}
        className="flex gap-1.5 w-full items-center hover:bg-black/5 aria-expanded:bg-black/5 rounded-md px-2 py-1.5 disabled:opacity-40"
      >
        {trigger}
      </button>
      {open && (
        <div
          role="dialog"
          aria-label={label}
          className={
            "absolute z-50 bg-white rounded-xl shadow-xl ring-1 ring-black/10 w-[300px] max-h-[70vh] overflow-auto p-1.5 text-ui-sm font-normal text-slate-800 " +
            position
          }
        >
          {children(() => set(false))}
        </div>
      )}
    </div>
  );
}

export function BranchMenu({
  data,
  choose,
  compare,
  create,
  busy,
  openBranch,
}: {
  openBranch: (name: string) => void;
  data?: WorkbenchResponse;
  choose: (path: string) => void;
  compare: (scope: "branch" | "merge") => void;
  create: (name: string, start: string) => void;
  busy: boolean;
}) {
  const [filter, setFilter] = useState("");
  const [name, setName] = useState<string | null>(null);
  const [start, setStart] = useState("HEAD");
  const [pending, setPending] = useState("");
  const branches =
    data?.local_branches.filter(
      (b) =>
        !data.checkouts.some((w) => w.branch === b) &&
        b.toLowerCase().includes(filter.toLowerCase()),
    ) ?? [];
  const active = data?.checkouts.find((c) => c.path === data.checkout);
  return (
    <Menu
      label={tr("工作区")}
      disabled={busy}
      className="flex-1"
      position="left-0 bottom-full mb-1"
      trigger={
        <>
          <GitBranch size={15} />
          <span className="truncate font-medium">
            {active?.branch === "HEAD"
              ? "HEAD · " + data?.head.slice(0, 8)
              : (active?.branch ?? tr("工作区"))}
          </span>
          <ChevronDown size={13} />
        </>
      }
    >
      {(close) => (
        <>
          <label className="flex items-center gap-2 border-b border-black/10 p-2 mb-1">
            <Search size={14} />
            <input
              autoFocus
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              className="flex-1 outline-none"
              placeholder={tr("搜索分支或工作区")}
            />
          </label>
          {data?.checkouts
            .filter((w) =>
              (w.branch + " " + w.path)
                .toLowerCase()
                .includes(filter.toLowerCase()),
            )
            .map((w) => (
              <button
                className={row}
                title={w.path}
                key={w.path}
                onClick={() => {
                  choose(w.path);
                  close();
                  setFilter("");
                }}
              >
                <GitBranch size={15} />
                <span className="flex-1 min-w-0 truncate">
                  {w.branch}
                  <span className="block text-xs truncate text-slate-500">
                    {w.path}
                  </span>
                </span>
                {active === w && <Check size={14} />}
              </button>
            ))}
          {!!branches.length && (
            <div className="border-t border-black/10 mt-1 pt-1">
              <div className="px-2 py-1 text-xs text-slate-500">
                {tr("本地分支")}
              </div>
              <div className="max-h-44 overflow-y-auto">
                {branches.map((b) => (
                  <div key={b}>
                    <button
                      className={row}
                      onClick={() => setPending(pending === b ? "" : b)}
                    >
                      <GitBranch size={14} />
                      <span className="flex-1 truncate">{b}</span>
                      <ChevronRight size={13} />
                    </button>
                    {pending === b && (
                      <button
                        className={row + " text-blue-700 pl-7"}
                        onClick={() => {
                          openBranch(b);
                          close();
                        }}
                      >
                        {tr("在新工作区打开")}
                      </button>
                    )}
                  </div>
                ))}
              </div>
            </div>
          )}
          <div className="mt-1 pt-1 border-t border-black/10">
            <button
              className={row}
              onClick={() => setName(name === null ? "" : null)}
            >
              <Plus size={15} />
              {tr("新建工作区")}
            </button>
            {name !== null && (
              <form
                className="p-2 space-y-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  create(name, start);
                  setName(null);
                  close();
                }}
              >
                <input
                  autoFocus
                  className={field}
                  required
                  placeholder={tr("新分支名称")}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
                <select
                  className={field}
                  aria-label={tr("起始分支")}
                  value={start}
                  onChange={(e) => setStart(e.target.value)}
                >
                  <option>HEAD</option>
                  {data?.branches.map((b) => <option key={b}>{b}</option>)}
                </select>
                <button className="bg-slate-900 text-white w-full p-1.5 rounded-md">
                  {tr("创建")}
                </button>
              </form>
            )}
            <button
              className={row}
              onClick={() => {
                compare("branch");
                close();
              }}
            >
              <GitCompareArrows size={15} />
              {tr("分支对比")}
            </button>
            <button
              className={row}
              onClick={() => {
                compare("merge");
                close();
              }}
            >
              <GitMerge size={15} />
              {tr("合并预览")}
            </button>
          </div>
        </>
      )}
    </Menu>
  );
}

export function FileGroup({
  scope,
  label,
  files,
  selected,
  filter,
  select,
  stage,
  busy,
}: {
  scope: LocalScope;
  label: string;
  files: DiffFileDto[];
  selected?: DiffFileDto;
  filter: string;
  select: (f: DiffFileDto) => void;
  stage?: (file: DiffFileDto) => void;
  busy: boolean;
}) {
  const [closed, setClosed] = useState(false);
  const staged = scope === "staged";
  const Action = staged ? Minus : Plus;
  const Icon = closed ? ChevronRight : ChevronDown;
  const visible = files.filter((f) =>
    f.display_path.toLowerCase().includes(filter.toLowerCase()),
  );
  return (
    <section className="mb-2">
      <button
        className="flex items-center gap-1.5 w-full px-1.5 py-2 text-xs text-slate-600 font-semibold hover:text-slate-900"
        aria-expanded={!closed}
        onClick={() => setClosed(!closed)}
      >
        <Icon size={13} />
        <span>{label}</span>
        <span className="text-[11px] font-medium px-1.5 rounded-full bg-black/5">
          {visible.length}
        </span>
      </button>
      {!closed &&
        visible.map((f) => {
          const path = f.display_path;
          const status = {
            added: "A",
            modified: "M",
            deleted: "D",
            binary: "B",
            renamed: "R",
          }[f.status];
          return (
            <div
              key={path}
              className={
                "group flex items-center rounded-lg px-1 " +
                (selected === f
                  ? "bg-white shadow-sm ring-1 ring-black/[.035]"
                  : "hover:bg-white/55")
              }
            >
              <button
                title={path}
                aria-pressed={selected === f}
                className="flex flex-1 min-w-0 items-center gap-2 text-left py-2 pl-1.5"
                onClick={() => select(f)}
              >
                <span
                  className={
                    "font-mono-code text-xs w-3 font-semibold " +
                    (status === "A"
                      ? "text-emerald-700"
                      : status === "D"
                        ? "text-red-600"
                        : "text-blue-600")
                  }
                >
                  {status}
                </span>
                <FileIcon path={path} />
                <span className="truncate font-medium">
                  {path.split("/").pop()}
                </span>
                <span className="text-slate-500 text-xs truncate [direction:rtl]">
                  {path.slice(0, Math.max(0, path.lastIndexOf("/")))}
                </span>
              </button>
              {stage && (
                <button
                  className="opacity-0 group-hover:opacity-100 focus:opacity-100 hover:bg-black/5 rounded-md p-1 disabled:text-slate-400 [@media(hover:none)]:opacity-100"
                  disabled={busy}
                  aria-label={
                    (staged ? tr("取消暂存") : tr("暂存")) + " " + path
                  }
                  onClick={() => stage(f)}
                >
                  <Action size={15} />
                </button>
              )}
            </div>
          );
        })}
    </section>
  );
}

export function Resize({ side }: { side: "left" | "right" }) {
  const width = useWorkbenchLayout((s) => s[side]);
  const drag = useRef({ x: 0, width });
  const left = side === "left",
    min = left ? 230 : 360,
    max = left ? 540 : 850;
  function adjust(n: number) {
    const value = Math.max(min, Math.min(max, n));
    useWorkbenchLayout.setState(left ? { left: value } : { right: value });
  }
  return (
    <div
      role="separator"
      aria-label={left ? tr("改动文件树") : tr("自我评审")}
      aria-orientation="vertical"
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={width}
      tabIndex={0}
      className={
        "absolute top-0 bottom-0 z-20 w-1.5 touch-none cursor-col-resize hover:bg-blue-400/40 active:bg-blue-400/50 " +
        (left ? "-right-0.5" : "-left-0.5")
      }
      onPointerDown={(e) => {
        if (e.button === 0) {
          drag.current = { x: e.clientX, width };
          e.currentTarget.setPointerCapture(e.pointerId);
        }
      }}
      onPointerMove={(e) => {
        if (e.currentTarget.hasPointerCapture(e.pointerId))
          adjust(
            drag.current.width + (e.clientX - drag.current.x) * (left ? 1 : -1),
          );
      }}
      onDoubleClick={() => adjust(left ? 310 : 448)}
      onKeyDown={(e) => {
        if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
          e.preventDefault();
          adjust(width + ((e.key === "ArrowRight") === left ? 16 : -16));
        }
      }}
    />
  );
}
