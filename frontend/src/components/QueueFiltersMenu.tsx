import { LabelDot } from "./PrLabel";
import { tr } from "../i18n";
import type { PrLabelDto } from "../generated";
import { queryKeys } from "../api/ws";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  BellDot, Check, ChevronRight, CircleCheck, FilePenLine, GitMerge, List, MessageSquare,
  Search, Tags, X, type LucideIcon,
} from "lucide-react";
import { useRef, useState } from "react";
import { apiClient } from "../api/client";
import { useUiStore } from "../store/uiStore";
import { countActiveFilters } from "../utils/inboxFilter";

const row = "flex h-9 w-full items-center gap-2 rounded-lg px-2 text-ui-sm text-[#27364D] hover:bg-slate-100 focus-within:bg-slate-100";
const surface = "rounded-xl border border-black/[0.08] bg-white p-1.5 shadow-[0_8px_32px_#23345425,0_0_0_1px_#2334540d]";

function Choice<T extends string>({ icon: Icon, name, value, options, change }: {
  icon: LucideIcon;
  name: string;
  value: T;
  options: Record<T, string>;
  change: (value: T) => void;
}) {
  return (
    <label className={row + " relative"}>
      <Icon size={15} className="text-slate-500" />
      {name}
      <span className={`ml-auto text-xs ${value === "any" ? "text-slate-500" : "text-[#0058B3]"}`}>{options[value]}</span>
      <ChevronRight size={14} className="text-slate-400" />
      <select aria-label={name} value={value} className="absolute inset-0 size-full cursor-pointer opacity-0"
        onChange={event => {
          const key = event.target.value;
          for (const option in options) {
            if (option === key) change(option);
          }
        }}>
        {Object.entries<string>(options).map(([id, text]) => <option key={id} value={id}>{text}</option>)}
      </select>
    </label>
  );
}

export function QueueFiltersMenu({ repoId, localLabels, pageSize, onPageSizeChange }: {
  localLabels?: PrLabelDto[];
  repoId?: string;
  pageSize?: number;
  onPageSizeChange?: (size: number) => void;
}) {
  const filters = useUiStore(s => s.queueFilters);
  const set = useUiStore(s => s.setQueueFilters);
  const clear = useUiStore(s => s.clearQueueFilters);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const trigger = useRef<HTMLButtonElement>(null);
  const client = useQueryClient();
  const catalog = useQuery({
    queryKey: ["pr-labels", repoId],
    enabled: !!repoId && open,
    queryFn: async ({ signal }) => {
      const id = repoId ?? "";
      const rows = await apiClient.prLabels(id, "", signal);
      if (!signal.aborted) {
        const queryKey = queryKeys.localLabels(id);
        await client.cancelQueries({ queryKey });
        client.setQueryData(queryKey, rows);
      }
      return rows;
    },
    staleTime: 5 * 60_000,
    gcTime: 24 * 60 * 60_000,
    retry: false,
  });
  const selected = filters.labels;
  const options = [...(localLabels ?? catalog.data ?? [])];
  for (const name of selected) {
    if (!options.some(l => l.name === name)) options.unshift({ name, color: "94a3b8", local_count: 0 });
  }
  const term = search.trim();
  const matches = options.filter(l => l.name.toLowerCase().includes(term.toLowerCase()));
  function toggle(name: string) {
    set({ labels: selected.includes(name) ? selected.filter(v => v !== name) : [...selected, name] });
  }
  function closeLabels() {
    setOpen(false);
    setSearch("");
    trigger.current?.focus();
  }

  return (
    <div role="dialog" aria-label={tr("筛选条件")}
      className={surface + " absolute left-0 top-full z-30 mt-1 w-[min(100%,260px)]"}
      onKeyDown={event => {
        if (event.key === "Escape" && open) {
          event.stopPropagation();
          closeLabels();
        }
      }}>
      <div className="flex items-center justify-between px-2 py-1.5 text-xs font-semibold text-slate-600">
        {tr("筛选条件")}
        {countActiveFilters(filters) > 0 && (
          <button className="cursor-pointer font-medium text-[#0058B3]" onClick={clear}>{tr("清空筛选")}</button>
        )}
      </div>
      <button ref={trigger} type="button" aria-label={tr("标签筛选")} aria-expanded={open} aria-haspopup="dialog"
        className={row + " cursor-pointer aria-expanded:bg-blue-50 aria-expanded:text-[#0058B3]"}
        onClick={() => open ? closeLabels() : setOpen(true)}>
        <Tags size={15} className="text-slate-500" />
        {tr("标签")}
        <span className="ml-auto flex max-w-[55%] items-center gap-1.5 text-xs text-slate-600">
          {selected.slice(0, 3).map(name => (
            <LabelDot key={name} color={options.find(label => label.name === name)?.color} />
          ))}
          <span className="truncate">{selected.length > 1 ? tr("已选 {0} 个", selected.length) : selected[0] ?? tr("全部")}</span>
        </span>
        <ChevronRight size={14} className="text-slate-400" />
      </button>
      {open && (
        <div role="dialog" aria-label={tr("选择标签")}
          className={surface + " absolute -top-px left-[calc(100%+6px)] flex max-h-[min(72vh,calc(100dvh-180px))] w-[300px] flex-col max-[700px]:left-0 max-[700px]:z-10 max-[700px]:w-full"}>
          <div className="flex shrink-0 items-center gap-2 border-b border-slate-200 px-2 text-slate-500 focus-within:border-blue-500">
            <Search size={15} />
            <input autoFocus type="search" value={search} aria-label={tr("搜索标签")} placeholder={tr("搜索标签")}
              className="h-10 min-w-0 flex-1 text-ui-sm text-slate-900 outline-none"
              onChange={event => setSearch(event.target.value)} />
            <button aria-label={tr("关闭标签列表")} className="cursor-pointer rounded p-1 hover:bg-slate-100" onClick={closeLabels}><X size={14} /></button>
          </div>
          <div className="flex items-center justify-between px-2 py-1.5 text-ui-meta text-slate-500">
            {selected.length ? <button className="cursor-pointer text-[#0058B3]" onClick={() => set({ labels: [] })}>{tr("清空已选 (")}{selected.length})</button> : <span>{tr("可多选")}</span>}
            {repoId && <span title={tr("当前仓库已缓存的开放 PR，包含草稿")}>{tr("本地开放 PR 数")}</span>}
          </div>
          <div className="min-h-0 overflow-y-auto overscroll-contain text-ui-sm">
            {catalog.isLoading && !options.length && <p className="p-2 text-slate-500">{tr("正在同步标签…")}</p>}
            {catalog.isError && <button className="p-2 text-[#0058B3]" onClick={() => void catalog.refetch()}>{tr("标签同步失败，点击重试")}</button>}
            {matches.map(label => (
              <button key={label.name} type="button" aria-pressed={selected.includes(label.name)}
                disabled={selected.length >= 10 && !selected.includes(label.name)}
                onClick={() => toggle(label.name)}
                className="flex min-h-8 w-full cursor-pointer items-center gap-2 rounded-md px-2 py-1 text-left hover:bg-slate-100 aria-pressed:bg-blue-50 aria-pressed:font-medium text-slate-800 disabled:opacity-50">
                <Check size={14} className={selected.includes(label.name) ? "shrink-0" : "invisible shrink-0"} />
                <LabelDot color={label.color} />
                <span className="min-w-0 flex-1 break-words">{label.name}</span>
                {repoId && <span className="text-xs tabular-nums text-slate-500">{label.local_count}</span>}
              </button>
            ))}
            {!matches.length && !catalog.isLoading && (
              term ? <button className="w-full break-all p-2 text-left text-[#0058B3]" disabled={selected.length >= 10} onClick={() => toggle(term)}>{tr("使用「{0}」", term)}</button>
                : <p className="p-2 text-slate-500">{repoId ? tr("暂无标签") : tr("输入完整标签名，或选择单个仓库浏览标签")}</p>
            )}
          </div>
        </div>
      )}
      <Choice icon={BellDot} name={tr("未读动态")} value={filters.unread} change={unread => set({ unread })}
        options={{ any: tr("全部"), unread: tr("仅看有新动态") }} />
      <Choice icon={FilePenLine} name={tr("草稿状态")} value={filters.draft} change={draft => set({ draft })}
        options={{ any: tr("全部"), draft: tr("草稿"), ready: tr("就绪") }} />
      <Choice icon={GitMerge} name={tr("合并冲突")} value={filters.conflict} change={conflict => set({ conflict })}
        options={{ any: tr("全部"), conflict: tr("有冲突"), clean: tr("无冲突") }} />
      <Choice icon={MessageSquare} name={tr("评审状态")} value={filters.review} change={review => set({ review })}
        options={{ any: tr("全部"), review_required: tr("待评审"), changes_requested: tr("需要修改"), approved: tr("已批准") }} />
      <Choice icon={CircleCheck} name={tr("CI 检查")} value={filters.checks} change={checks => set({ checks })}
        options={{ any: tr("全部"), passing: tr("通过"), failing: tr("失败"), running: tr("运行中") }} />
      {onPageSizeChange && pageSize !== undefined && (
        <div className="mt-1 border-t border-slate-200 pt-1">
          <Choice icon={List} name={tr("每页条数")} value={String(pageSize)} change={value => onPageSizeChange(Number(value))}
            options={{ 5: tr("5 条"), 25: tr("25 条"), 50: tr("50 条"), 100: tr("100 条") }} />
        </div>
      )}
    </div>
  );
}
