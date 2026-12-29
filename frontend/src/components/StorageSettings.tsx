import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Archive, GitBranch, LoaderCircle, RefreshCw } from "lucide-react";
import { apiClient } from "../api/client";
import type { RepositoryDto, StorageAction, StorageDetailsDto, CompilationStatsDto } from "../generated";
import { useUiStore } from "../store/uiStore";
import { formatSize } from "./StorageBar";

const card = "rounded-xl border border-black/10 bg-white/80 p-4";
const button = "shrink-0 rounded-lg border border-black/10 bg-white px-3 py-1.5 text-ui-sm font-medium enabled:hover:bg-slate-50 disabled:opacity-45";
const muted = "text-ui-sm text-slate-500";
const date = (seconds: number) => new Date(seconds * 1000).toLocaleString("zh-CN", {dateStyle:"short",timeStyle:"short"});
type Operation = StorageAction | {action: "remove"; id: string};

export function StorageSettings({repos}: {repos: readonly RepositoryDto[]}) {
  const selected = useUiStore(s => s.selectedRepoId);
  const [choice, setChoice] = useState(selected);
  const repo = repos.find(r => r.id === choice) ?? repos[0];
  if (!repo) return <p>接入仓库后可管理存储。</p>;
  return <div className="mx-auto max-w-[920px] space-y-4 text-ui text-slate-900">
    <label className="flex items-center gap-3 font-medium">当前仓库
      <select className={button + " max-w-[75%]"} value={repo.id} onChange={e => setChoice(e.target.value)}>
        {repos.map(r => <option key={r.id} value={r.id}>{r.slug}</option>)}
      </select>
    </label>
    <Project key={repo.id} id={repo.id} llvm={repo.slug.toLowerCase()==="llvm/llvm-project"}/>
  </div>;
}

function Project({id,llvm}: {id:string;llvm:boolean}) {
  const [outputInput,setOutputInput]=useState<string>();
  const [probe,setProbe]=useState<CompilationStatsDto[]>([]);
  const [sample,setSample]=useState("");
  const [treeId,setTreeId]=useState("");
  const client = useQueryClient();
  const [input, setInput] = useState<string>();
  const [confirm, setConfirm] = useState<string>();
  const [expanded, setExpanded] = useState(false);
  const query = useQuery({
    queryKey: ["storage-details",id],
    queryFn: ({signal}) => apiClient.storageDetails(id, signal),
    retry:false,
    refetchOnWindowFocus:false,
  });
  const mutation = useMutation({
    mutationFn: async (op: Operation) => {
      if (op.action==="remove") { await apiClient.deleteWorktree(op.id); return []; }
      return apiClient.changeStorage(id,op);
    },
    onSettled: async (stats, error, op) => {
      setConfirm(undefined);
      if (op.action==="probe") {
        setProbe(stats ?? []);
        setSample(op.key.split("/")[1]?.slice(0,12) ?? "");
        return;
      }
      if (!error && op.action === "pin") {
        // A pin changes only the protection flag. Avoid a full LLVM checkout scan.
        client.setQueryData<StorageDetailsDto>(["storage-details", id], current => current && ({
          ...current, trees: current.trees.map(t => t.id === op.id ? {...t, pinned:op.pinned} : t),
        }));
        return;
      }
      const keys = op.action === "remove" ? ["project-storage","storage-details","worktrees"] : ["project-storage","storage-details"];
      await Promise.all(keys.map(key => client.invalidateQueries({queryKey:[key], refetchType: key === "project-storage" ? "all" : "active"})));
      if (!error && op.action === "limit") setInput(undefined);
      if (!error && op.action === "artifacts") setOutputInput(undefined);
      setProbe([]);
    },
  });
  const data = query.data;
  const pending = mutation.isPending || query.isFetching;
  if (!data) return query.isError ? <button className={button} onClick={() => void query.refetch()}>读取失败，重试</button> : <p className={muted}>正在统计工作树并检查本地修改…</p>;
  const probing=mutation.isPending && mutation.variables.action==="probe";
  const outputMb=Number(outputInput ?? data.artifact_limit_mb);
  const validOutput=outputInput!=="" && Number.isInteger(outputMb) && outputMb>=0 && outputMb<=1000000;
  const outputs=data.trees.filter(t=>t.artifact_bytes>0);
  const eligible=outputs.filter(t=>!t.pinned && !t.active && t.artifact_snapshot).sort((a,b)=>a.last_used_at-b.last_used_at || a.id.localeCompare(b.id));
  let remaining=eligible.reduce((sum,t)=>sum+t.artifact_bytes,0);
  const planned=eligible.filter(t=>{
    if(!validOutput || !outputMb || remaining<=outputMb*1000000)return false;
    remaining-=t.artifact_bytes;
    return true;
  });
  const tree=data.trees.find(t=>t.id===treeId)??data.trees[0];
  const mb = Number(input ?? data.limit_mb);
  const valid = input !== "" && Number.isInteger(mb) && mb >= 0 && mb <= 1000000;
  const total = data.caches.reduce((n,e) => n + e.bytes,0);
  let removed = 0, count = 0;
  for (const entry of data.caches) {
    if (!valid || mb === 0 || total - removed <= mb * 1000000) break;
    removed += entry.bytes;
    count++;
  }
  function action(key:string, label:string, op:Operation, disabled:boolean, message:string) {
    if (op.action==="probe" && probing && mutation.variables.action==="probe" && mutation.variables.key===op.key) {
      return <span role="status" className="flex items-center gap-2 text-blue-700"><LoaderCircle size={14} className="animate-spin"/>正在试编 LLVMDemangle…</span>;
    }
    return confirm === key ? <div className="flex flex-wrap items-center justify-end gap-2 text-ui-sm">
      <span>{message}</span>
      <button className={button} disabled={pending} onClick={() => setConfirm(undefined)}>取消</button>
      <button className={button+(op.action==="probe"?" text-blue-700":" text-red-700")} disabled={disabled || pending} onClick={() => mutation.mutate(op)}>确认{label}</button>
    </div> : <button className={button} disabled={disabled || pending} onClick={() => setConfirm(key)}>{label}</button>;
  }
  return <>
    <div className="flex items-center justify-between gap-2">
      <div role="status" className={muted}>{mutation.isError ? <span className="text-red-700">{mutation.error.message}</span>
        : pending ? mutation.variables?.action==="probe" ? "正在沙箱内配置 LLVM 并试编 LLVMDemangle…" : "正在更新存储信息…" : query.isError ? "刷新失败，请重试" : mutation.isSuccess ? mutation.variables.action==="probe"?"试编完成，结果见共享缓存":"存储设置已更新" : "移除工作树、清理构建产物和回收共享缓存相互独立。"}</div>
      <button className={button+" flex items-center gap-1"} disabled={pending} onClick={() => {setConfirm(undefined);setProbe([]);mutation.reset();void query.refetch();}}><RefreshCw size={14}/>刷新</button>
    </div>
    <section className={card}>
      <h3 className="flex items-center gap-2 font-semibold"><GitBranch size={16} className="text-teal-600"/>工作树源码 · {data.trees.length}</h3>
      {!data.trees.length && <p className={"mt-3 "+muted}>暂无本地工作树</p>}
      {data.trees.map(t => <div key={t.id} className="mt-3 flex flex-wrap items-center gap-3 border-t border-black/[.07] pt-3">
        <div className="min-w-0 flex-[1_1_280px]">
          <div className="truncate font-medium" title={t.title}>{t.title}</div>
          <div className={muted+" mt-1"}><code>{t.revision.slice(0,10)}</code> · 上次使用 {date(t.last_used_at)}</div>
          {(t.pinned || t.protection) && <p className="mt-1 text-ui-sm text-amber-800">{[t.pinned && "已固定",t.protection].filter(Boolean).join(" · ")}</p>}
        </div>
        <span className="font-medium tabular-nums">{formatSize(t.bytes)}</span>
        <button className={button} disabled={pending || t.active} onClick={() => mutation.mutate({action:"pin",id:t.id,pinned:!t.pinned})}>{t.pinned?"取消固定":"固定"}</button>
        {action(t.id,"移除",{action:"remove",id:t.id},t.pinned || !!t.protection || !data.managed,"将删除此本地检出，保留评审记录。")}
      </div>)}
    </section>
    {data.managed && <section className={card+" space-y-3"}>
      <h3 className="flex items-center gap-2 font-semibold"><Archive size={16} className="text-violet-600"/>构建产物
        <span className="ml-auto tabular-nums">{formatSize(outputs.reduce((n,t)=>n+t.artifact_bytes,0))}</span>
      </h3>
      <div className="flex flex-wrap items-center gap-2">
        <label>产物上限 <input type="number" className={button+" mx-1 w-28"} min={0} max={1000000} disabled={pending} value={outputInput??data.artifact_limit_mb} onChange={e=>{setOutputInput(e.target.value);setConfirm(undefined);}}/> MB</label>
        {action("outputs","应用上限",{action:"artifacts",limit_mb:outputMb,snapshots:outputMb?eligible.map(t=>t.artifact_snapshot):[]},
          !validOutput || (outputMb===data.artifact_limit_mb && (!outputMb || !eligible.some(t=>!t.approved))),
          outputMb?"授权回收以下 "+eligible.length+" 个可清理目录，立即执行并每 5 分钟复查。":"关闭产物自动回收？")}
      </div>
      <p className={muted}>{!validOutput?"请输入 0 至 1000000 的整数。":"设为 0 关闭自动回收。按上次使用时间从早到晚清理，新增或变化的目录需重新确认。"}</p>
      {planned.length>0 && <p className="rounded-lg bg-amber-50 px-3 py-2 text-ui-sm text-amber-900">确认应用后预计清理 {planned.length} 个目录，共 {formatSize(planned.reduce((n,t)=>n+t.artifact_bytes,0))}。目录内所有文件都会删除。</p>}
      {!outputs.length && <p className={muted}>暂无识别到的构建产物</p>}
      {outputs.map(t=><div className="flex flex-wrap items-center gap-3 border-t border-black/[.07] pt-3" key={t.id}>
        <div className="min-w-0 flex-[1_1_230px]"><div className="truncate" title={t.title}>{t.title}</div>
          <p className={muted}><code>build-review/</code> · {t.pinned?"已固定":t.active?"正在使用":!t.artifact_snapshot?"来源未确认，仅统计":data.artifact_limit_mb>0 && !t.approved && confirm!=="outputs"?"需重新确认":planned.includes(t)?"确认后清理":t.approved?"已授权":"可清理"}</p>
        </div>
        <span className="font-medium tabular-nums">{formatSize(t.artifact_bytes)}</span>
        {action("output-"+t.id,"清理产物",{action:"clean_output",id:t.id,snapshot:t.artifact_snapshot},!eligible.includes(t),"删除整个 build-review/ 目录，保留源码和共享缓存。")}
      </div>)}
    </section>}
    {data.managed ? <section className={card+" space-y-3"}>
      <h3 className="flex items-center gap-2 font-semibold"><Archive size={16} className="text-amber-600"/>共享缓存
        <span className="ml-auto tabular-nums">{formatSize(total)}{data.limit_mb > 0 && " / "+formatSize(data.limit_mb*1000000)}</span>
      </h3>
      {data.limit_mb > 0 && <div className="h-1.5 overflow-hidden rounded-full bg-slate-100"><div className="h-full rounded-full bg-amber-500" style={{width:Math.min(100,total/data.limit_mb/10000)+"%"}}/></div>}
      <div className="flex flex-wrap items-center gap-2">
        <label>缓存上限 <input className={button+" mx-1 w-28"} type="number" min={0} max={1000000} value={input ?? data.limit_mb} disabled={pending} onChange={e => {setInput(e.target.value);setConfirm(undefined);}}/> MB</label>
        {action("budget","保存",{action:"limit",limit_mb:mb},!valid || mb===data.limit_mb || data.busy,
          !mb ? "关闭自动回收？" : "启用后立即按此上限回收，之后每 5 分钟检查一次。")}
      </div>
      <p className={muted}>{data.busy ? "正在使用缓存，请稍后刷新。" : !valid ? "请输入 0 至 1000000 的整数。" : mb === 0 ? "设为 0 关闭自动回收。" : "优先回收最早发布的缓存。"} 不含临时目录与工作树内的构建产物。</p>
      {count>0 && <p className="rounded-lg bg-amber-50 px-3 py-2 text-ui-sm text-amber-900">预计回收最早的 {count} 项，共 {formatSize(removed)}。下次构建时可能需要重新编译。</p>}
      {!data.caches.length && <p className={muted}>暂无已发布的缓存</p>}
      {llvm && tree && data.caches.some(e=>e.key.startsWith("cmake/")) && <div className={muted}>
        <p>验证复用会在断网沙箱内用选定工作树试编 LLVMDemangle 并检查热缓存和跨代复用，不写入共享缓存。</p>
        {data.trees.length>1 && <select className={button+" max-w-full"} disabled={pending} aria-label="验证工作树" value={tree.id} onChange={e=>{setTreeId(e.target.value);setProbe([]);setConfirm(undefined);}}>
          {data.trees.map(t=><option key={t.id} value={t.id}>{t.title}</option>)}
        </select>}
      </div>}
      {data.caches.slice(0,expanded?undefined:8).map(e => <div className="flex flex-wrap items-center gap-3 border-t border-black/[.07] pt-3" key={e.key}>
        <span>{e.key.startsWith("cmake/")?"CMake":"Python"}</span>
        <code className={muted} title={e.key}>{e.key.split("/")[1]?.slice(0,12)}</code>
        <span className={muted}>{date(e.modified_at)}</span>
        <span className="ml-auto font-medium tabular-nums">{formatSize(e.bytes)}</span>
        {tree && llvm && e.key.startsWith("cmake/") && action("probe-"+e.key,"验证复用",{action:"probe",id:tree.id,key:e.key},tree.active,"使用 "+tree.title.split(" · ")[0]+" 运行本地试编？")}
        {action(e.key,"回收",{action:"evict",key:e.key},data.busy,"下次构建可能需要重新编译。")}
      </div>)}
      {mutation.isError && mutation.variables.action==="probe" && <p className="text-red-700">{mutation.error.message}</p>}
      {!probing && probe.length>0 && <Stats title={"本次试编 · LLVMDemangle · "+tree?.title.split(" · ")[0]+" · "+sample} rows={probe}/>}
      {data.compilations.length>0 && <Stats title="最近评审 · 各阶段最后一次记录" rows={data.compilations}/>}
      {data.caches.length > 8 && <button className={button} onClick={() => setExpanded(!expanded)}>{expanded ? "收起" : "展开全部 "+data.caches.length+" 项"}</button>}
    </section> : <p className={muted}>只有托管仓库支持缓存管理与工作树移除。</p>}
  </>;
}

function Stats({title,rows}:{title:string;rows:CompilationStatsDto[]}) {
  return <div className="rounded-lg bg-slate-50 p-3 text-ui-sm">
    <h4 className="mb-2 font-medium">{title}</h4>
    {rows.map(r=><div key={r.label} className="flex flex-wrap items-center gap-x-4 py-1 tabular-nums">
      <span title={date(r.measured_at)}>{r.label}</span>
      <span className="ml-auto">命中 {r.hits} / {r.hits+r.misses}</span>
      <span className="w-16 text-right font-medium">{r.hits+r.misses?(100*r.hits/(r.hits+r.misses)).toFixed(1)+"%":"无样本"}</span>
      <span className="w-32 text-right text-slate-600">共享读取 {r.reads} 次</span>
    </div>)}
  </div>;
}
