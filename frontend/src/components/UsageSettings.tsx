import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { RefreshCw } from "lucide-react";
import { apiClient } from "../api/client";
import type { SessionUsage, UsageReport } from "../generated";
import { estimate, groupUsage, summarize, trend } from "../utils/usage";

const sources = [["codex", "Codex"], ["agy", "Antigravity"], ["omp", "OMP"], ["pi", "Pi"]];
const card = "rounded-xl border border-black/10 bg-white p-4 space-y-3";
const button = "rounded-lg border border-black/10 bg-white px-3 py-1.5 hover:bg-slate-50 disabled:opacity-50";
const number = (n: number | null) => n == null ? "未提供" : n.toLocaleString("zh-CN");
const date = (n: number) => new Date(n * 1000).toLocaleString("zh-CN", {dateStyle: "short", timeStyle: "short"});

function Limits({report, now, failed}: {report: UsageReport; now: number; failed: boolean}) {
  const stale = failed || report.partial || report.checked_at == null || now - report.checked_at >= 300;
  if (!report.windows.length) return <p>订阅额度不可用，请检查工具版本和登录状态。仍可单独查看 Token。</p>;
  return <div className={card}>
    <p>{report.account ? `账号 · ${report.account.slice(0, 8)}` : "工具未提供账号标识"}
      {stale && <strong className="ml-2 text-amber-800">上次读数已过期，当前账号额度未知</strong>}</p>
    {report.windows.map((w, i) => {
      const expired = w.resets_at != null && w.resets_at <= now;
      return <div key={i}>
        <div className="flex justify-between gap-2">
          <strong>{w.label}</strong>
          <span>{expired ? "重置时间已过，请刷新" : `${stale ? "上次" : ""}剩余 ${+w.remaining.toFixed(1)}%`}</span>
        </div>
        {!expired && <progress className={`w-full h-2 ${stale ? "accent-slate-400" : "accent-blue-600"}`}
          aria-label={w.label} max={100} value={w.remaining}/>}
        <p className="text-slate-500">{w.resets_at ? `${date(w.resets_at)} 重置` : "重置时间未知"}</p>
      </div>;
    })}
  </div>;
}

function Pricing({rows}: {rows: SessionUsage[]}) {
  const [rates, setRates] = useState(["", "", "", ""]);
  const {cost, savings, priced, known} = estimate(rows, rates);
  const amount = (value: number, count: number) => !count ? "不可用" :
    `$${value.toLocaleString("en-US", {maximumFractionDigits: 8})}${count < rows.length ? "（部分）" : ""}`;
  return <details className="py-2">
    <summary className="cursor-pointer text-blue-700">费用估算 {amount(cost, priced)} · 缓存节省 {amount(savings, known)}</summary>
    <p className="my-2 text-slate-500">按每百万 Token 的美元单价估算。未填时采用工具报告的费用。缺少价格 {rows.length - priced} 条。仅供参考，不代表订阅账单。</p>
    <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
      {["普通输入", "缓存读取", "缓存写入", "输出"].map((label, i) =>
        <label key={label}>{label}<input type="number" min="0" step="any" className={button + " w-full"} value={rates[i]}
          onChange={e => setRates(rates.map((x, j) => i === j ? e.target.value : x))}/></label>)}
    </div>
  </details>;
}

function Tokens({records, now}: {records: SessionUsage[]; now: number}) {
  const [days, setDays] = useState(7);
  const [provider, setProvider] = useState("");
  const providers = [...new Set(records.map(r => r.provider))];
  const {selected, buckets} = trend(records.filter(r => !providers.includes(provider) || r.provider === provider), now, days);
  const totals = summarize(selected);
  const peak = Math.max(1, ...buckets.map(b => b.total));
  const models = groupUsage(selected, r => `${r.provider} · ${r.sample.model || "未归属模型"}`);
  return <>
    <div className="flex flex-wrap gap-2">
      {providers.length > 1 && <select aria-label="筛选提供方" className={button} value={provider} onChange={e => setProvider(e.target.value)}>
        <option value="">全部提供方</option>{providers.map(p => <option key={p}>{p}</option>)}
      </select>}
      {[1, 7, 30, 90].map(n => <button type="button" key={n} className={button + " aria-pressed:bg-blue-50 aria-pressed:text-blue-700"}
        aria-pressed={days === n} onClick={() => setDays(n)}>{n === 1 ? "24 小时" : `${n} 天`}</button>)}
    </div>
    {!selected.length ? <p>此时段没有可用的用量记录。</p> : <>
      <section className={card}>
        <p>已处理 Token <strong className="ml-2 text-xl tabular-nums">{number(totals.total)}</strong></p>
        <div className="flex h-20 items-end gap-px border-b border-black/10" aria-label="用量趋势">
          {buckets.map(b => <div key={b.at} className="min-w-0 flex-1 rounded-t-sm bg-blue-500 hover:bg-blue-700"
            title={`${date(b.at)} · ${number(b.total)}`} style={{height: `${b.total ? Math.max(2, 100*b.total/peak) : 0}%`}}/>)}
        </div>
        <div className="flex justify-between text-xs text-slate-500"><span>{date(buckets[0]!.at)}</span><span>{days === 1 ? "每小时" : "每日"}</span><span>{date(now)}</span></div>
        <details>
          <summary className="cursor-pointer text-blue-700">查看趋势明细</summary>
          <ol className="max-h-52 overflow-y-auto py-1 tabular-nums">
            {buckets.map(b => <li key={b.at} className="flex justify-between py-1">
              <time dateTime={new Date(b.at * 1000).toISOString()}>{date(b.at)}</time>
              <span>{number(b.total)} Token</span>
            </li>)}
          </ol>
        </details>
        <div className="flex flex-wrap gap-4 font-medium">
          <span>输入 {number(totals.input)}</span><span>输出 {number(totals.output)}</span>
        </div>
        <dl className="grid grid-cols-2 gap-3 sm:grid-cols-3">{Object.entries({
          "普通输入": totals.uncached, "缓存读取": totals.read, "缓存写入": totals.write,
          "推理": totals.thought, "其他输出": totals.other, "缓存读取占比 (%)": totals.read != null && totals.input ? +(totals.read * 100 / totals.input).toFixed(1) : null,
        }).map(([label, value]) => <div key={label}><dt className="text-slate-500">{label}</dt><dd className="font-medium">{number(value)}</dd></div>)}</dl>
        <p className="text-slate-500">输入包含缓存，输出包含推理。未完整报告的分项显示为未提供。</p>
      </section>
      <section className={card}>
        <h3 className="font-semibold">模型与会话</h3>
        {models.map(m => <details key={m.name} className="border-t border-black/5 pt-2">
          <summary className="cursor-pointer break-all"><strong className="float-right">{number(m.total)}</strong>{m.name}</summary>
          <Pricing rows={m.records}/>
          {groupUsage(m.records, r => r.session).map(s => <details className="border-t border-black/5 py-1.5" key={s.name}>
            <summary className="cursor-pointer">
              <span className="float-right tabular-nums">{number(s.total)}</span>
              <code>{s.name}</code> · {date(Math.max(...s.records.map(r => r.sample.at)))}
            </summary>
            <p className="pl-4 text-slate-600">输入 {number(s.input)} · 读取缓存 {number(s.read)} · 写入缓存 {number(s.write)} · 输出 {number(s.output)} · 推理 {number(s.thought)}</p>
          </details>)}
        </details>)}
      </section>
    </>}
  </>;
}

export function UsageSettings() {
  const [scope, setScope] = useState<"limits" | "tokens">("limits");
  const [source, setSource] = useState("codex");
  const [now, setNow] = useState(() => Math.floor(Date.now() / 1000));
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Math.floor(Date.now() / 1000)), 30000);
    return () => window.clearInterval(timer);
  }, []);
  const limits = scope === "limits";
  const unsupported = limits && (source === "pi" || source === "omp");
  const query = useQuery({
    queryKey: ["agent-usage", source, scope],
    queryFn: () => apiClient.agentUsage(source, scope),
    enabled: false, retry: false, gcTime: 300000,
  });
  const data = query.data;
  return <div className="mx-auto max-w-[920px] space-y-4 text-ui-sm text-slate-800">
    <div className="flex flex-wrap items-center gap-2">
      <button type="button" className={button + " aria-pressed:bg-blue-50"} aria-pressed={limits}
        onClick={() => {setScope("limits"); if (source === "coranto") setSource("codex");}}>订阅额度</button>
      <button type="button" className={button + " aria-pressed:bg-blue-50"} aria-pressed={!limits}
        onClick={() => {if (limits) {setScope("tokens"); setSource("coranto");}}}>Token 统计</button>
      <select aria-label="用量来源" className={button} value={source} onChange={e => setSource(e.target.value)}>
        {!limits && <option value="coranto">Coranto 会话</option>}
        {sources.map(([key, name]) => <option key={key} value={key}>{name}</option>)}
      </select>
      {!unsupported && <button type="button" disabled={query.isFetching} className={button + " flex items-center gap-1"}
        onClick={() => {setNow(Math.floor(Date.now()/1000)); void query.refetch();}}>
        <RefreshCw size={14} className={query.isFetching ? "animate-spin" : ""}/>
        {query.isFetching ? "读取中…" : data ? "刷新" : limits ? "查询额度" : source === "coranto" ? "读取会话" : "读取本地历史"}
      </button>}
    </div>
    <p className="text-slate-500">当前环境 · {window.location.host} · {limits ?
      "点击查询会使用守护进程所在机器的 CLI 登录状态联系提供方。" : source === "coranto" ?
      "仅显示已结束的单 Agent 任务中收到的 ACP 用量。未上报的调用不计入。" :
      "点击读取会扫描此工具的本机会话，包括 Coranto 以外的任务。仅缓存用量摘要，多个来源分开查看。"}</p>
    {unsupported && <p>此工具未提供订阅额度。可在 Token 统计中读取本地历史。</p>}
    {query.isError && <p role="alert">无法读取用量，请重试。</p>}
    {data && <>
      {data.checked_at != null && <p>读取于 {date(data.checked_at)}</p>}
      {limits ? <Limits report={data} now={now} failed={query.isError}/> : <>
        {(data.partial || query.isError) && <p className="text-amber-800">读取不完整或失败，可能包含上次的记录。</p>}
        <Tokens key={source} records={data.records} now={Math.max(now, data.checked_at ?? 0)}/>
      </>}
    </>}
  </div>;
}
