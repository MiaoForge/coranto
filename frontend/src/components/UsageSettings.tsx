import { HelpTip } from "./HelpTip";
import { type ReactNode, useLayoutEffect, useEffect, useState, useRef } from "react";
import { quotaProviders, quotaQuery, refreshQuota } from "../api/quota";
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ChartNoAxesCombined,
  RefreshCw,
  ChevronDown,
  Clock3,
  Terminal,
  Monitor,
  CircleAlert,
  X,
  CalendarDays,
} from "lucide-react";
import { PROVIDER_OPTIONS } from "../utils/agentProviders";
import { apiClient } from "../api/client";
import type { SessionUsage, UsageReport } from "../generated";
import { currentLocale, tr } from "../i18n";
import { useUiStore } from "../store/uiStore";
import { defaultRates, estimate, groupUsage, summarize, trend } from "../utils/usage";

const tools = ["codex", "agy", "omp", "pi"];
const names = new Map([
  ["codex", "Codex"],
  ["agy", "Antigravity"],
  ["omp", "OMP"],
  ["pi", "Pi"],
  ["openai", "OpenAI"],
  ["gemini", "Google Gemini"],
  ["deepseek", "DeepSeek"],
  ["openrouter", "OpenRouter"],
  ["ollama", "Ollama"],
  ["custom_openai", "Custom API"],
]);
const colors = ["#7996c6", "#5970ce", "#b6c3dd", "#25a28f", "#95a3b6"];
function providerColor(name: string) {
  return name === "Codex"
    ? "#5368d9"
    : name === "Antigravity"
      ? "#9364cc"
      : name === "OMP"
        ? "#109886"
        : name === "OpenAI"
          ? "#10a37f"
          : name === "Google Gemini"
            ? "#4285f4"
            : name === "DeepSeek"
              ? "#4d6bfe"
              : "#cb823d";
}
function ProviderMark({ id }: { id: string }) {
  const Icon = PROVIDER_OPTIONS.find((p) => p.id === id)?.icon ?? Terminal;
  const name = names.get(id) ?? id;
  return (
    <span className="inline-flex items-center gap-2 font-medium">
      <Icon size={16} color={providerColor(name)} />
      {name}
    </span>
  );
}
function compact(n: number | null) {
  if (n == null || n < 10000) return number(n);
  return new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 2 }).format(n);
}
const card = "rounded-2xl bg-white ring-1 ring-black/[.075] shadow-sm p-6 space-y-5";
const button = "rounded-lg border border-black/10 bg-white px-3 py-1.5 hover:bg-slate-50 disabled:opacity-50";
const number = (n: number | null) => (n == null ? "—" : n.toLocaleString(currentLocale()));
const money = (n: number) =>
  n.toLocaleString("en-US", {
    style: "currency",
    currency: "USD",
    maximumFractionDigits: n && n < 0.01 ? 6 : 2,
  });
const date = (n: number) =>
  new Date(n * 1000).toLocaleString(currentLocale(), { dateStyle: "short", timeStyle: "short" });
const modelKey = (r: SessionUsage) => r.provider + " · " + (r.sample.model || tr("未知模型"));
const clock = () => Math.floor(Date.now() / 1000);
function useClock() {
  const [now, setNow] = useState(clock);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(clock()), 30000);
    return () => window.clearInterval(timer);
  }, []);
  return now;
}

function useReset(provider: string | undefined, data?: UsageReport) {
  const client = useQueryClient();
  useEffect(() => {
    if (!provider || !data) return;
    // Opening the view already revalidates past resets. Only schedule future ones.
    const now = clock();
    const reset = Math.min(...data.windows.flatMap((w) =>
      w.resets_at != null && w.resets_at > now ? [w.resets_at] : []
    ));
    if (!Number.isFinite(reset)) return;
    let timer: number;
    const schedule = () => {
      const delay = reset * 1000 - Date.now();
      if (delay > 0) {
        // Monthly windows may exceed the browser's signed 32-bit timer range.
        timer = window.setTimeout(schedule, Math.min(2147483647, delay));
      } else {
        void client.prefetchQuery(quotaQuery(client, provider));
      }
    };
    schedule();
    return () => window.clearTimeout(timer);
  }, [client, provider, data]);
}

export function UsageButton({ provider, active }: { provider: string; active: boolean }) {
  const client = useQueryClient();
  const enabled = active && quotaProviders.includes(provider);
  const { data, isError } = useQuery({ ...quotaQuery(client, provider), enabled });
  useReset(enabled ? provider : undefined, data);
  const now = useClock();
  const windows = data?.windows.filter((w) => w.resets_at == null || w.resets_at > now) ?? [];
  // Allow a small buffer beyond the 300s background refresh cadence so the percentage does not flicker.
  const fresh = !isError && !data?.partial && data?.checked_at && now - data.checked_at < 360;
  return (
    <button
      type="button"
      className="flex shrink-0 items-center gap-1 rounded-full p-2 text-xs text-slate-500 hover:bg-black/5"
      aria-label={tr("AI 用量")}
      title={tr("AI 用量")}
      onClick={() => useUiStore.getState().openSettings("usage")}
    >
      <ChartNoAxesCombined size={15} />
      {fresh && windows.length > 0 ? Math.floor(Math.min(...windows.map((w) => w.remaining))) + "%" : null}
    </button>
  );
}

/** Keeps all quota-capable providers warm and periodically refreshed in the background. */
export function QuotaBackgroundSync() {
  const client = useQueryClient();
  useQueries({
    queries: quotaProviders.map((id) => quotaQuery(client, id)),
  });
  return null;
}

function Segments<T extends string | number>({
  choices,
  value,
  change,
}: {
  choices: [T, string][];
  value: T;
  change: (v: T) => void;
}) {
  return (
    <div className="seg-track">
      {choices.map(([key, label]) => (
        <button
          type="button"
          key={key}
          aria-pressed={value === key}
          className={value === key ? "seg-btn active" : "seg-btn"}
          onClick={() => change(key)}
        >
          {label}
        </button>
      ))}
    </div>
  );
}

function windowLabel(label: string) {
  return label
    .replace(/^codex · /i, "")
    .split(" · ")
    .map((part) =>
      part === "weekly"
        ? tr("每周额度")
        : part === "monthly"
          ? tr("每月额度")
          : part === "5h"
            ? tr("5 小时")
            : part,
    )
    .join(" · ");
}

function Limits({ provider, report, now, failed }: {
  provider: string;
  report: UsageReport;
  now: number;
  failed: boolean;
}) {
  useReset(provider, report);
  const stale = failed || report.partial || report.checked_at == null || now - report.checked_at >= 300;
  if (!report.windows.length) return <p className="text-slate-500">{tr("额度不可用，请检查登录状态。")}</p>;
  return (
    <>
      {report.account && <code className="ml-2 text-xs text-slate-400">{report.account.slice(0, 8)}</code>}
      {stale && <p className="text-amber-800">{tr("上次读数已过期")}</p>}
      {report.windows.map((w, i) => {
        const minutes = w.resets_at == null ? null : Math.ceil((w.resets_at - now) / 60);
        const expired = minutes != null && minutes <= 0;
        return (
          <div
            key={i}
            className="grid items-center gap-4 border-t border-black/5 pt-5 sm:grid-cols-[28%_1fr]"
          >
            <div>
              {windowLabel(w.label)}
              <div>
                <strong className="mr-1 text-[28px] tracking-tight">
                  {expired ? "—" : +w.remaining.toFixed(1) + "%"}
                </strong>{" "}
                {tr("剩余")}
              </div>
            </div>
            <div>
              {!expired && (
                <div
                  role="progressbar"
                  aria-label={windowLabel(w.label)}
                  aria-valuenow={w.remaining}
                  className="h-3 overflow-hidden rounded-full bg-[repeating-linear-gradient(120deg,#e8edf5_0px,#e8edf5_3px,#f6f8fc_3px,#f6f8fc_6px)]"
                >
                  <div
                    className="h-full rounded-md"
                    style={{
                      width: w.remaining + "%",
                      background: stale
                        ? colors[4]
                        : w.remaining < 15
                          ? "#d97835"
                          : w.label.startsWith("codex")
                            ? providerColor("Codex")
                            : providerColor("Antigravity"),
                    }}
                  />
                </div>
              )}
              {minutes != null && w.resets_at != null && (
                <p className="mt-2 flex items-center gap-1 text-xs text-slate-500">
                  <Clock3 size={12} />
                  {expired
                    ? tr("请刷新")
                    : tr("重置") +
                      " · " +
                      date(w.resets_at) +
                      " · " +
                      [
                        minutes >= 1440 && Math.floor(minutes / 1440) + "d",
                        minutes >= 60 && Math.floor((minutes % 1440) / 60) + "h",
                        (minutes % 60) + "m",
                      ]
                        .filter(Boolean)
                        .join(" ")}
                </p>
              )}
            </div>
          </div>
        );
      })}
    </>
  );
}

function Chart({
  series,
  format,
}: {
  series: { name: string; buckets: { at: number; total: number }[] }[];
  format: (value: number) => string;
}) {
  const [hover, setHover] = useState<number | null>(null);
  const buckets = series[0]!.buckets;
  const max = Math.max(...series.flatMap((s) => s.buckets.map((b) => b.total))) || 1;
  const unit = 10 ** Math.floor(Math.log10(max / 4));
  const peak = Math.ceil(max / 4 / unit) * unit * 4;
  const x = (i: number) => (600 * i) / (buckets.length - 1);
  const y = (v: number) => 176 * (1 - v / peak);
  const active = hover != null && buckets[hover] ? hover : null;
  const tick = new Intl.DateTimeFormat(
    currentLocale(),
    buckets.length === 24
      ? { hour: "2-digit", minute: "2-digit", hour12: false }
      : { month: "short", day: "numeric" },
  );
  return (
    <div className="min-w-0">
      <div className="mb-5 font-medium">{tr("用量趋势")}</div>
      <div className="relative ml-16 h-44 text-[11px] text-slate-500">
        {[0, 1, 2, 3, 4].map((i) => (
          <div
            key={i}
            className="absolute inset-x-0 border-t border-slate-200/80"
            style={{ bottom: i * 25 + "%" }}
          >
            <span className="absolute right-full -translate-y-1/2 pr-2">{format((peak * i) / 4)}</span>
          </div>
        ))}
        <svg
          viewBox="0 0 600 176"
          preserveAspectRatio="none"
          className="absolute inset-0 h-full w-full overflow-visible"
          aria-label={tr("用量趋势")}
        >
          {series.map(({ name, buckets }) => {
            const color = providerColor(name);
            const id = "usage-fill-" + color.slice(1);
            // Horizontal tangents keep each curve inside the adjacent samples' range.
            const path = buckets
              .map((b, i) => {
                if (!i) return "M0 " + y(b.total);
                const mid = x(i - 0.5);
                return (
                  "C" +
                  mid +
                  " " +
                  y(buckets[i - 1]!.total) +
                  " " +
                  mid +
                  " " +
                  y(b.total) +
                  " " +
                  x(i) +
                  " " +
                  y(b.total)
                );
              })
              .join(" ");
            return (
              <g key={name}>
                <defs>
                  <linearGradient id={id} x1="0" y1="0" x2="0" y2="1">
                    <stop stopColor={color} stopOpacity=".18" />
                    <stop offset="1" stopColor={color} stopOpacity=".015" />
                  </linearGradient>
                </defs>
                <path d={path + " L600 176 H0 Z"} fill={"url(#" + id + ")"} />
                <path d={path} fill="none" stroke={color} strokeWidth="2" vectorEffect="non-scaling-stroke" />
                {buckets.length <= 7 &&
                  buckets.map((b, i) => (
                    <circle
                      key={b.at}
                      cx={x(i)}
                      cy={y(b.total)}
                      r="3"
                      fill="white"
                      stroke={color}
                      strokeWidth="1.6"
                    />
                  ))}
              </g>
            );
          })}
        </svg>
        <input
          type="range"
          min={0}
          max={buckets.length - 1}
          value={active ?? 0}
          aria-label={tr("用量趋势")}
          aria-valuetext={
            date(buckets[active ?? 0]!.at) +
            " " +
            series.map((s) => s.name + " " + format(s.buckets[active ?? 0]!.total)).join(", ")
          }
          onFocus={() => setHover(0)}
          onBlur={() => setHover(null)}
          onChange={(e) => setHover(e.currentTarget.valueAsNumber)}
          onPointerMove={(e) => {
            const box = e.currentTarget.getBoundingClientRect();
            setHover(Math.round(((e.clientX - box.left) / box.width) * (buckets.length - 1)));
          }}
          onPointerLeave={() => setHover(null)}
          className="absolute inset-0 h-full w-full cursor-crosshair opacity-0"
        />
        {active !== null && (
          <div
            className="pointer-events-none absolute inset-y-0 border-l border-dashed border-slate-400"
            style={{ left: x(active) / 6 + "%" }}
          >
            <div
              className={
                "absolute top-2 z-10 min-w-40 whitespace-nowrap rounded-lg border border-black/10 bg-white px-3 py-2 shadow-lg " +
                (x(active) > 300 ? "right-2" : "left-2")
              }
            >
              {date(buckets[active]!.at)}
              {series.map((s) => (
                <div key={s.name} className="mt-1 flex justify-between gap-4 text-xs text-slate-800">
                  <span style={{ color: providerColor(s.name) }}>{s.name}</span>
                  {format(s.buckets[active]!.total)}
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
      <div className="relative ml-16 mt-3 h-4 text-[11px] text-slate-500">
        {[0, 0.25, 0.5, 0.75, 1].map((fraction, i) => {
          const index = Math.round(fraction * (buckets.length - 1));
          return (
            <span
              key={i}
              style={{ left: x(index) / 6 + "%" }}
              className={
                "absolute whitespace-nowrap " +
                (i % 2 ? "hidden lg:block " : "") +
                (i === 4 ? "-translate-x-full" : i === 0 ? "" : "-translate-x-1/2")
              }
            >
              {tick.format(buckets[index]!.at * 1000)}
            </span>
          );
        })}
      </div>
    </div>
  );
}
type Rates = Record<string, string[]>;
function readRates(): Rates {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem("coranto.usage.rates") ?? "{}");
    if (
      stored &&
      typeof stored === "object" &&
      Object.values(stored).every(
        (v) => Array.isArray(v) && v.length === 4 && v.every((x) => typeof x === "string"),
      )
    )
      return Object.fromEntries(Object.entries(stored));
  } catch {
    /* Storage can be disabled. */
  }
  return {};
}

type Prices = Map<SessionUsage, ReturnType<typeof estimate>>;
type Parts = [string, number | null][];
function usageParts(
  cost: boolean,
  totals: ReturnType<typeof summarize>,
  priced: SessionUsage[],
  prices: Prices,
): Parts {
  return cost
    ? [tr("普通输入"), tr("缓存读取"), tr("缓存写入"), tr("输出"), tr("工具上报")].map((label, i) => [
        label,
        priced.length ? priced.reduce((n, r) => n + prices.get(r)!.categories[i]!, 0) : null,
      ])
    : [
        [tr("普通输入"), totals.uncached],
        [tr("缓存读取"), totals.read],
        [tr("缓存写入"), totals.write],
        [tr("推理"), totals.thought],
        [tr("其他输出"), totals.other],
      ];
}
function Composition({
  parts,
  total,
  format,
}: {
  parts: Parts;
  total: number;
  format: (n: number) => string;
}) {
  return (
    <div className="space-y-3">
      <div className="flex h-2 gap-px overflow-hidden rounded-full bg-slate-100">
        {parts.map(([label, n], i) => (
          <div
            key={label}
            className="h-full"
            style={{ background: colors[i], width: (100 * (n ?? 0)) / (total || 1) + "%" }}
          />
        ))}
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-2 text-xs text-slate-600">
        {parts.map(([label, n], i) => (
          <span key={label} className="whitespace-nowrap">
            <span className="mr-1 inline-block size-2 rounded-sm" style={{ background: colors[i] }} /> {label}{" "}
            {n == null ? "—" : format(n)}
          </span>
        ))}
      </div>
    </div>
  );
}

function UsageDetail({
  group,
  prices,
  share,
  byDay,
  cost,
  now,
  days,
  close,
  children,
}: {
  group: ReturnType<typeof groupUsage>[number];
  prices: Prices;
  share: number | null;
  byDay: boolean;
  cost: boolean;
  now: number;
  days: number;
  close: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [tab, setTab] = useState(0);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const trigger = document.activeElement;
    if (typeof el.showModal === "function") el.showModal();
    else el.open = true;
    return () => {
      el.close?.();
      if (trigger instanceof HTMLElement) trigger.focus({ preventScroll: true });
    };
  }, []);
  const first = group.records[0]!;
  const provider = names.get(first.provider) ?? first.provider;
  const Icon = byDay
    ? CalendarDays
    : (PROVIDER_OPTIONS.find((p) => p.id === first.provider)?.icon ?? Terminal);
  const title = byDay ? group.name : first.sample.model || tr("未知模型");
  const priced = group.records.filter((r) => prices.get(r)!.priced);
  const amount = (r: SessionUsage) => prices.get(r)!.cost;
  const price = priced.reduce((n, r) => n + amount(r), 0);
  const partial = priced.length !== group.records.length;
  const sessions = groupUsage(group.records, (r) => r.provider + ":" + r.session);
  const series = groupUsage(group.records, (r) => names.get(r.provider) ?? r.provider).map((g) => ({
    name: g.name,
    buckets: trend(g.records, now, days, cost ? amount : undefined).buckets,
  }));
  return (
    <dialog
      ref={ref}
      aria-label={title}
      aria-modal="true"
      onCancel={close}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          e.preventDefault();
          close();
        }
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) close();
      }}
      className="m-auto w-[min(768px,94vw)] max-h-[90vh] overflow-y-auto overscroll-contain rounded-2xl border border-black/10 bg-white p-0 text-slate-800 shadow-2xl backdrop:bg-slate-900/25 backdrop:backdrop-blur-sm"
    >
      <div className="space-y-6 p-6">
        <header className="flex items-start justify-between gap-3">
          <div>
            <h2 className="flex items-center gap-2 break-all text-xl font-semibold tracking-tight">
              <Icon size={20} className="shrink-0" />
              {title}
            </h2>
            <p className="mt-1 text-slate-500">
              {byDay ? tr("日期") : provider} · {cost ? tr("费用") : "Tokens"} {tr("占比")}{" "}
              {share == null ? "—" : (100 * share).toFixed(1) + "%"}
            </p>
          </div>
          <button
            type="button"
            aria-label={tr("关闭")}
            onClick={close}
            className="rounded-lg p-1.5 text-slate-500 hover:bg-black/5"
          >
            <X size={18} />
          </button>
        </header>
        <dl className="grid grid-cols-2 gap-4 sm:grid-cols-4">
          {[
            [tr("费用"), priced.length ? money(price) + (partial ? "*" : "") : tr("未定价")],
            ["Tokens", compact(group.total)],
            [tr("每百万 Token 费用"), partial || !group.total ? "—" : money((1e6 * price) / group.total)],
            [
              tr("缓存读取占比"),
              group.input && group.read != null ? ((100 * group.read) / group.input).toFixed(1) + "%" : "—",
            ],
          ].map(([label, value]) => (
            <div key={label}>
              <dt className="text-xs text-slate-500">{label}</dt>
              <dd className="mt-1 text-xl font-semibold tracking-tight sm:text-2xl">{value}</dd>
            </div>
          ))}
        </dl>
        {partial && (
          <p className="text-xs text-amber-800">
            {tr("费用未计入的记录")} · {group.records.length - priced.length} / {group.records.length}
          </p>
        )}
        {!byDay && (!cost || priced.length > 0) && <Chart series={series} format={cost ? money : compact} />}
        <div className="grid gap-6 sm:grid-cols-2">
          {[true, false].map((isCost) => (
            <div key={String(isCost)} className="space-y-3">
              <h3 className="font-medium">{isCost ? tr("费用构成") : tr("Token 构成")}</h3>
              <Composition
                parts={usageParts(isCost, group, priced, prices).filter(([, n]) => n !== 0)}
                total={isCost ? price : group.total}
                format={isCost ? money : compact}
              />
            </div>
          ))}
        </div>
        <div className="border-t border-black/10 pt-4">
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              className={button + " aria-pressed:bg-slate-100"}
              aria-pressed={tab === 1}
              onClick={() => setTab(tab === 1 ? 0 : 1)}
            >
              {tr("会话")} · {sessions.length}
            </button>
            {!byDay && (
              <button
                type="button"
                className={button + " aria-pressed:bg-slate-100"}
                aria-pressed={tab === 2}
                onClick={() => setTab(tab === 2 ? 0 : 2)}
              >
                {tr("每百万 Token 单价")}
              </button>
            )}
          </div>
          {tab === 2 && children}
          {tab === 1 && (
            <div className="mt-3 max-h-52 overflow-auto">
              {sessions.map((s) => (
                <details key={s.name} className="border-t border-black/5 py-2">
                  <summary className="cursor-pointer">
                    <span className="float-right">{number(s.total)} Tokens</span>
                    <code>{s.records[0]!.session}</code>
                  </summary>
                  <p className="mt-2 text-slate-500">
                    {tr("输入")} {number(s.input)} · {tr("缓存读取")} {number(s.read)} · {tr("缓存写入")}{" "}
                    {number(s.write)} · {tr("输出")} {number(s.output)} · {tr("推理")} {number(s.thought)}
                  </p>
                </details>
              ))}
            </div>
          )}
        </div>
      </div>
    </dialog>
  );
}
function Statistics({
  records,
  now,
  days,
  cost,
}: {
  records: SessionUsage[];
  now: number;
  days: number;
  cost: boolean;
}) {
  const [byDay, setByDay] = useState(false);
  const [rates, setRates] = useState(readRates);

  const { selected } = trend(records, now, days);
  const totals = summarize(selected);
  const prices = new Map(
    selected.map((row) => {
      const manual = rates[modelKey(row)];
      const price = estimate([row], manual ?? defaultRates(row.sample.model));
      if (!manual && row.reported_usd != null)
        return [
          row,
          { ...price, cost: row.reported_usd, priced: 1, categories: Array.of(0, 0, 0, 0, row.reported_usd) },
        ] as const;
      return [row, price] as const;
    }),
  );
  const amount = (row: SessionUsage) => prices.get(row)!.cost;
  const sum = (rows: SessionUsage[]) => rows.reduce((n, row) => n + amount(row), 0);
  const priced = selected.filter((r) => prices.get(r)!.priced);
  const savings = [...prices.values()].filter((p) => p.known);
  const groups = groupUsage(selected, (r) => names.get(r.provider) ?? r.provider);
  const total = cost ? sum(priced) : totals.total;
  const format = cost ? money : compact;
  const sessionCount = (rows: SessionUsage[]) => new Set(rows.map((r) => r.provider + ":" + r.session)).size;
  const localDay = new Intl.DateTimeFormat(currentLocale());
  const breakdown = groupUsage(selected, (r) => (byDay ? localDay.format(r.sample.at * 1000) : modelKey(r)));
  if (byDay) breakdown.sort((a, b) => b.records[0]!.sample.at - a.records[0]!.sample.at);
  else if (cost) breakdown.sort((a, b) => sum(b.records) - sum(a.records));
  const parts = usageParts(cost, totals, priced, prices);
  const [detail, setDetail] = useState<string | null>(null);
  return (
    <>
      {!selected.length ? (
        <p>{tr("此时段没有用量记录。")}</p>
      ) : (
        <>
          <section className={card}>
            <div className="grid gap-8 lg:grid-cols-[minmax(210px,29%)_1fr]">
              <div className="space-y-5">
                <div>
                  <output
                    title={cost ? undefined : number(total)}
                    className="text-[36px] leading-tight font-semibold tracking-[-0.035em]"
                  >
                    {cost && !priced.length ? tr("未定价") : format(total)}
                  </output>
                  <p className="text-slate-500">
                    {sessionCount(selected)} {tr("会话")} · {cost ? tr("API 估算") : "Tokens"}
                  </p>
                </div>
                {groups.map((g) => {
                  const value = cost ? sum(g.records) : g.total;
                  const known = g.records.some((r) => prices.get(r)!.priced);
                  return (
                    <div key={g.name}>
                      <div className="flex justify-between gap-2">
                        <ProviderMark id={g.records[0]!.provider} />
                        <strong className="font-semibold">{cost && !known ? "—" : format(value)}</strong>
                      </div>
                      <div className="mt-1 pl-6 text-xs text-slate-500">
                        {sessionCount(g.records)} {tr("会话")} ·{" "}
                        {total && (!cost || known) ? ((100 * value) / total).toFixed(1) + "%" : "—"} ·{" "}
                        {cost ? compact(g.total) + " Tokens" : known ? money(sum(g.records)) : tr("未定价")}
                      </div>
                    </div>
                  );
                })}
              </div>
              {cost && !priced.length ? (
                <p className="self-center text-slate-500">{tr("点击模型设置单价。")}</p>
              ) : (
                <Chart
                  series={groups.map((g) => ({
                    name: g.name,
                    buckets: trend(g.records, now, days, cost ? amount : undefined).buckets,
                  }))}
                  format={format}
                />
              )}
            </div>
            {priced.length < selected.length && (
              <p className="text-amber-800">
                {tr("费用未计入的记录")} · {selected.length - priced.length} / {selected.length}
              </p>
            )}
            <dl className="grid grid-cols-2 gap-3 border-t border-black/[.07] pt-5 lg:grid-cols-5 sm:grid-cols-3">
              {[
                [tr("输入"), compact(totals.input)],
                [tr("缓存读取"), compact(totals.read)],
                [
                  tr("缓存读取占比"),
                  totals.input && totals.read != null
                    ? ((100 * totals.read) / totals.input).toFixed(1) + "%"
                    : "—",
                ],
                [tr("输出"), compact(totals.output)],
                [
                  tr("缓存节省"),
                  savings.length
                    ? money(savings.reduce((n, p) => n + p.savings, 0)) +
                      (savings.length < selected.length ? "*" : "")
                    : "—",
                ],
              ].map(([label, value]) => (
                <div key={label}>
                  <dt className="text-slate-500">{label}</dt>
                  <dd className="mt-1 text-lg font-semibold tracking-tight">{value}</dd>
                </div>
              ))}
            </dl>
            <Composition parts={parts} total={total} format={format} />
          </section>
          <section className={card}>
            <div className="flex items-center justify-between">
              <strong className="text-[15px]">{tr("用量明细")}</strong>
              <Segments
                choices={[
                  [0, tr("模型")],
                  [1, tr("日期")],
                ]}
                value={Number(byDay)}
                change={(v) => setByDay(Boolean(v))}
              />
            </div>
            {cost && <p className="text-slate-500">{tr("按工具报告或标准单价估算，不代表订阅账单。")}</p>}
            <div className="grid grid-cols-[1fr_21%_15%_22%] pb-2 text-xs text-right text-slate-500">
              <span className="text-left">{byDay ? tr("日期") : tr("模型")}</span>
              <span>{tr("费用")}</span>
              <span>{tr("占比")}</span>
              <span>Tokens</span>
            </div>
            {breakdown.map((g) => {
              const known = g.records.filter((r) => prices.get(r)!.priced).length;
              const price = sum(g.records);
              const share = total && (!cost || known) ? (cost ? price : g.total) / total : null;
              const RowIcon = byDay
                ? CalendarDays
                : (PROVIDER_OPTIONS.find((p) => p.id === g.records[0]!.provider)?.icon ?? Terminal);
              const values = rates[g.name] ?? defaultRates(g.records[0]!.sample.model);
              return (
                <div key={g.name} className="!my-0 border-t border-black/[.065]">
                  <button
                    type="button"
                    aria-haspopup="dialog"
                    onClick={() => setDetail(g.name)}
                    className="group grid w-full cursor-pointer grid-cols-[1fr_21%_15%_22%] items-center rounded-lg py-3 text-right hover:bg-slate-50"
                  >
                    <span className="flex items-center gap-2 text-left">
                      <RowIcon size={15} className="shrink-0 text-slate-500" />
                      <span className="break-all">{g.name}</span>
                    </span>
                    <span>{known ? money(price) + (known < g.records.length ? "*" : "") : tr("未定价")}</span>
                    <span className="flex items-center justify-end gap-2">
                      <span className="hidden h-1.5 w-14 overflow-hidden rounded-full bg-slate-100 lg:block">
                        <span
                          className="block h-full rounded-full"
                          style={{
                            width: 100 * (share ?? 0) + "%",
                            background: byDay
                              ? colors[1]
                              : providerColor(names.get(g.records[0]!.provider) ?? ""),
                          }}
                        />
                      </span>
                      {share == null ? "—" : (100 * share).toFixed(1) + "%"}
                    </span>
                    <span title={number(g.total)}>{compact(g.total)}</span>
                  </button>
                  {detail === g.name && (
                    <UsageDetail
                      group={g}
                      prices={prices}
                      share={share}
                      byDay={byDay}
                      cost={cost}
                      now={now}
                      days={days}
                      close={() => setDetail(null)}
                    >
                      <div className="my-2 space-y-2 rounded-lg bg-slate-50 p-3">
                        <span>{tr("每百万 Token 单价")} · USD</span>
                        <button
                          type="button"
                          className="float-right text-blue-700"
                          onClick={() => {
                            const next = { ...rates };
                            delete next[g.name];
                            save(next);
                          }}
                        >
                          {tr("重置")}
                        </button>
                        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                          {[tr("普通输入"), tr("缓存读取"), tr("缓存写入"), tr("输出")].map((label, i) => (
                            <label key={label}>
                              {label}
                              <input
                                className={button + " w-full"}
                                type="number"
                                min="0"
                                step="any"
                                value={values[i]}
                                onChange={(e) =>
                                  save({
                                    ...rates,
                                    [g.name]: values.map((x, j) => (j === i ? e.target.value : x)),
                                  })
                                }
                              />
                            </label>
                          ))}
                        </div>
                      </div>
                    </UsageDetail>
                  )}
                </div>
              );
            })}
          </section>
        </>
      )}
    </>
  );
  function save(next: Rates) {
    setRates(next);
    try {
      localStorage.setItem("coranto.usage.rates", JSON.stringify(next));
    } catch {
      /* Session only. */
    }
  }
}

export function UsageSettings() {
  const [view, setView] = useState("limits");
  const [limitSource, setLimitSource] = useState("all");
  const [days, setDays] = useState(7);
  const now = useClock();
  const limits = view === "limits";
  const source = limits ? limitSource : "coranto";
  const unsupported = limits && ["pi", "omp"].includes(source);
  const client = useQueryClient();
  const sources = source === "all" ? quotaProviders : unsupported ? [] : [source];
  const queries = useQueries({
    queries: sources.map((id) => limits ? quotaQuery(client, id) : {
      queryKey: ["agent-usage", "coranto", "tokens"],
      queryFn: () => apiClient.agentUsage("coranto", "tokens"),
      retry: false,
      staleTime: 30000,
      refetchInterval: 60_000,
      refetchIntervalInBackground: false,
      gcTime: 1800000,
    }),
  });
  const loading = queries.some((q) => q.isFetching);
  const reports = queries.flatMap((q) => (q.data ? [q.data] : []));
  const records = reports.flatMap((r) => r.records);
  const [provider, setProvider] = useState("");
  const providers = [...new Set(records.map((r) => r.provider))];
  const checked = reports.flatMap((r) => (r.checked_at == null ? [] : [r.checked_at]));
  return (
    <div className="space-y-4 text-ui-sm tabular-nums text-slate-800">
      <header className="flex flex-wrap items-center gap-3 border-b border-black/[.08] pb-3">
        <div className="flex items-center gap-1">
          <h1 className="text-xl font-semibold tracking-tight">{tr("AI 用量")}</h1>
          <HelpTip label={tr("AI 用量")}>{limits ? tr("额度通过本机 CLI 自动更新，5 分钟内复用缓存。切换账号后请手动刷新。") : tr("仅统计已结束且上报用量的单 Agent 会话。")}</HelpTip>
        </div>
        <Segments
          choices={[
            ["limits", tr("额度")],
            ["tokens", "Tokens"],
            ["cost", tr("费用")],
          ]}
          value={view}
          change={setView}
        />
        <div className="flex-1" />
        {checked.length > 0 && (
          <span className="hidden items-center gap-1.5 text-xs text-slate-500 sm:flex">
            <Clock3 size={13} />
            {date(Math.min(...checked))}
          </span>
        )}
        {!unsupported && (
          <button
            type="button"
            className={button + " flex items-center gap-1"}
            disabled={loading}
            onClick={() => {
              if (limits) sources.forEach((id) => void refreshQuota(client, id));
              else queries.forEach((q) => void q.refetch());
            }}
          >
            <RefreshCw size={14} className={loading ? "animate-spin" : ""} />
            {loading ? tr("读取中…") : tr("刷新")}
          </button>
        )}
      </header>
      <div className="flex flex-wrap items-center gap-2">
        {limits ? (
          <div className="relative flex items-center">
            <Monitor size={14} className="pointer-events-none absolute left-2 text-slate-500" />
            <select
              className="cursor-pointer appearance-none rounded-lg py-1.5 pl-7 pr-6 font-medium hover:bg-black/5"
              aria-label={tr("用量来源")}
              value={source}
              onChange={(e) => {
                setLimitSource(e.target.value);
                setProvider("");
              }}
            >
              <option value="all">{tr("全部本机工具")}</option>

              {tools.map((id) => (
                <option key={id} value={id}>
                  {names.get(id)}
                </option>
              ))}
            </select>

            <ChevronDown size={13} className="pointer-events-none absolute right-1 text-slate-500" />
          </div>
        ) : (
          <span className="flex items-center gap-2 font-medium">
            <Monitor size={14} />
            Coranto
          </span>
        )}
        {source === "coranto" && providers.length > 1 && (
          <select
            className={button}
            aria-label={tr("筛选提供方")}
            value={provider}
            onChange={(e) => setProvider(e.target.value)}
          >
            <option value="">{tr("全部提供方")}</option>
            {providers.map((p) => (
              <option key={p} value={p}>
                {names.get(p) ?? p}
              </option>
            ))}
          </select>
        )}

        <div className="flex-1" />
        {!limits && (
          <Segments
            choices={[
              [1, tr("24 小时")],
              [7, tr("7 天")],
              [30, tr("30 天")],
              [90, tr("90 天")],
            ]}
            value={days}
            change={setDays}
          />
        )}
      </div>
      {unsupported && <p>{tr("此工具未提供订阅额度。")}</p>}
      {queries.some((q) => q.isError) && <p role="alert">{tr("无法读取用量，请重试。")}</p>}
      {limits ? (
        queries.map((q, i) => (
          <section key={sources[i]} className={card}>
            <ProviderMark id={sources[i]!} />
            {q.data ? (
              <Limits provider={sources[i]!} report={q.data} now={now} failed={q.isError} />
            ) : (
              <p className="text-slate-500">{loading ? tr("读取中…") : tr("尚未查询")}</p>
            )}
          </section>
        ))
      ) : (
        <>
          {reports.length > 0 && (
            <>
              {!loading && queries.some((q) => q.data?.partial || !q.data || q.isError) && (
                <p className="flex items-center gap-2 text-xs text-amber-800">
                  <CircleAlert className="shrink-0" size={13} />
                  {tr("部分来源未读取或记录不完整，可能包含旧数据。")}{" "}
                  {sources
                    .filter((_, i) => queries[i]?.data?.partial || !queries[i]?.data || queries[i]?.isError)
                    .map((id) => names.get(id) ?? id)
                    .join(", ")}
                </p>
              )}
              <Statistics
                key={source}
                records={
                  source === "coranto" && providers.includes(provider)
                    ? records.filter((r) => r.provider === provider)
                    : records
                }
                now={Math.max(now, ...checked)}
                days={days}
                cost={view === "cost"}
              />
            </>
          )}
          {!reports.length && <div className={card}>{loading ? tr("读取中…") : tr("尚未查询")}</div>}
        </>
      )}
    </div>
  );
}
