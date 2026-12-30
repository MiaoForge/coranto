import type { SessionUsage, TokenCounts } from "../generated";

export function summarize(rows: SessionUsage[]) {
  const sum = (key: keyof TokenCounts): number | null => {
    let value = 0;
    for (const row of rows) {
      const n = row.sample.counts[key];
      if (n == null) return null;
      value += n;
    }
    return value;
  };
  const input = sum("inputTokens"),
    output = sum("outputTokens");
  const read = sum("cachedReadTokens"),
    write = sum("cachedWriteTokens");
  const thought = sum("thoughtTokens");
  const total = rows.reduce((n, r) => n + r.sample.counts.totalTokens, 0);
  return {
    total,
    input,
    output,
    read,
    write,
    thought,
    uncached: input == null || read == null || write == null ? null : input - read - write,
    other: output == null || thought == null ? null : output - thought,
  };
}

export function groupUsage(rows: SessionUsage[], key: (r: SessionUsage) => string) {
  const map = new Map<string, SessionUsage[]>();
  for (const row of rows) {
    const id = key(row);
    const group = map.get(id);
    if (group) group.push(row);
    else map.set(id, [row]);
  }
  return [...map]
    .map(([name, records]) => ({ name, records, ...summarize(records) }))
    .sort((a, b) => b.total - a.total);
}

// UTC timestamps advance by elapsed hours. Calendar dates advance in local time
// so a daylight-saving transition never moves a daily bucket into the wrong day.
export function trend(
  rows: SessionUsage[],
  now: number,
  days: number,
  value = (row: SessionUsage) => row.sample.counts.totalTokens,
) {
  const hourly = days === 1;
  const start = new Date(now * 1000);
  if (hourly) start.setTime(start.getTime() - 86400000);
  else {
    start.setHours(0, 0, 0, 0);
    start.setDate(start.getDate() - days + 1);
  }
  const buckets = Array.from({ length: hourly ? 24 : days }, () => {
    const at = start.getTime() / 1000;
    if (hourly) start.setTime(start.getTime() + 3600000);
    else start.setDate(start.getDate() + 1);
    return { at, total: 0 };
  });
  const selected: SessionUsage[] = [];
  const newestFirst = [...buckets].reverse();
  for (const r of rows) {
    if (r.sample.at > now) continue;
    const bucket = newestFirst.find((b) => b.at <= r.sample.at);
    if (!bucket) continue;
    bucket.total += value(r);
    selected.push(r);
  }
  return { buckets, selected };
}

export function estimate(rows: SessionUsage[], rates: string[]) {
  const [regular, cached, write, output] = rates.map((x) =>
    x.trim() && Number.isFinite(Number(x)) && Number(x) >= 0 ? Number(x) : null,
  );
  const categories = [0, 0, 0, 0, 0];
  let savings = 0,
    cost = 0,
    priced = 0,
    known = 0;
  for (const row of rows) {
    const s = summarize([row]);
    if (s.read != null && (s.read === 0 || (regular != null && cached != null))) {
      savings += (s.read * ((regular ?? 0) - (cached ?? 0))) / 1e6;
      known++;
    }
    if (
      regular != null &&
      output != null &&
      s.uncached != null &&
      s.output != null &&
      s.read != null &&
      s.write != null &&
      (!s.read || cached != null) &&
      (!s.write || write != null)
    ) {
      [s.uncached * regular, s.read * (cached ?? 0), s.write * (write ?? 0), s.output * output].forEach(
        (value, index) => {
          categories[index] = categories[index]! + value / 1e6;
          cost += value / 1e6;
        },
      );
      priced++;
    } else if (row.reported_usd != null) {
      cost += row.reported_usd;
      categories[4] = categories[4]! + row.reported_usd;
      priced++;
    }
  }
  return { cost, savings, priced, known, categories };
}

// Standard USD per million tokens from the T3 Code LiteLLM snapshot (2026-12-30).
// Exact model matches only. Speed, TTL and context tiers are not in ACP counts.
const standard = new Map<string, string[]>([
  ["gemini-4-argon", ["4", "0.2", "", "20"]],
  ["gemini-4-carbon", ["4", "0.2", "", "20"]],
  ["gemini-4-hydrogen", ["1.5", "0.075", "", "7.5"]],
  ["gemini-4-live", ["0.75", "", "", "4.5"]],
  ["gemini-4-neon", ["3", "0.15", "", "15"]],
  ["gpt-5.1", ["1.25", "0.125", "", "10"]],
  ["gpt-5.1-codex", ["1.25", "0.125", "", "10"]],
  ["gpt-5.1-codex-max", ["1.25", "0.125", "", "10"]],
  ["gpt-5.1-codex-mini", ["0.25", "0.025", "", "2"]],
  ["gpt-5.2", ["1.75", "0.175", "", "14"]],
  ["gpt-5.2-codex", ["1.75", "0.175", "", "14"]],
  ["gpt-5.3-codex", ["1.75", "0.175", "", "14"]],
  ["gpt-5.4", ["2.5", "0.25", "", "15"]],
  ["gpt-5.4-mini", ["0.75", "0.075", "", "4.5"]],
  ["gpt-5.4-nano", ["0.2", "0.02", "", "1.25"]],
  ["gpt-5.5", ["5", "0.5", "", "30"]],
  ["gpt-5.6", ["5", "0.5", "6.25", "30"]],
  ["gpt-5.6-luna", ["0.2", "0.02", "0.25", "1.2"]],
  ["gpt-5.6-sol", ["5", "0.5", "6.25", "30"]],
  ["gpt-5.6-terra", ["2", "0.2", "2.5", "12"]],
  ["gpt-6-astra", ["10", "1", "12.5", "50"]],
  ["gpt-6-astra-healthcare", ["10", "1", "", "50"]],
  ["gpt-6-luna", ["0.1", "0.01", "0.125", "0.5"]],
  ["gpt-6-luna-healthcare", ["0.1", "0.01", "0.125", "0.5"]],
  ["gpt-6-rosalind", ["10", "1", "12.5", "50"]],
  ["gpt-6-sol", ["2", "0.2", "2.5", "10"]],
  ["gpt-6.1-sol", ["2", "0.1", "2.5", "10"]],
  ["gpt-6.1-sol-healthcare", ["2", "0.1", "", "10"]],
  ["gpt-6.1-terra", ["1", "0.05", "1.25", "5"]],
  ["gpt-6.1-terra-healthcare", ["1", "0.05", "1.25", "5"]],
  ["gpt-6.2-astra", ["8", "0.4", "10", "40"]],
  ["gpt-6.2-astra-healthcare", ["8", "0.4", "10", "40"]],
  ["gpt-6.2-sol", ["2", "0.1", "2.5", "10"]],
  ["gpt-6.2-sol-healthcare", ["2", "0.1", "2.5", "10"]],
  ["gpt-6.3-astra", ["8", "0.4", "10", "40"]],
  ["gpt-6.3-astra-healthcare", ["8", "0.4", "10", "40"]],
]);

export function defaultRates(model: string | null) {
  return standard.get(model ?? "") ?? ["", "", "", ""];
}
