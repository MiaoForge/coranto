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
  const input = sum("inputTokens"), output = sum("outputTokens");
  const read = sum("cachedReadTokens"), write = sum("cachedWriteTokens");
  const thought = sum("thoughtTokens");
  const total = rows.reduce((n, r) => n + r.sample.counts.totalTokens, 0);
  return {
    total, input, output, read, write, thought,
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
  return [...map].map(([name, records]) => ({ name, records, ...summarize(records) }))
    .sort((a, b) => b.total - a.total);
}

// UTC timestamps advance by elapsed hours. Calendar dates advance in local time
// so a daylight-saving transition never moves a daily bucket into the wrong day.
export function trend(rows: SessionUsage[], now: number, days: number) {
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
    const bucket = newestFirst.find(b => b.at <= r.sample.at);
    if (!bucket) continue;
    bucket.total += r.sample.counts.totalTokens;
    selected.push(r);
  }
  return { buckets, selected };
}

export function estimate(rows: SessionUsage[], rates: string[]) {
  const [regular, cached, write, output] = rates.map(x =>
    x.trim() && Number.isFinite(Number(x)) && Number(x) >= 0 ? Number(x) : null);
  let savings = 0, cost = 0, priced = 0, known = 0;
  for (const row of rows) {
    const s = summarize([row]);
    if (s.read != null && (s.read === 0 || (regular != null && cached != null))) {
      savings += s.read * ((regular ?? 0) - (cached ?? 0)) / 1e6;
      known++;
    }
    if (regular != null && output != null && s.uncached != null && s.output != null &&
        s.read != null && s.write != null && (!s.read || cached != null) && (!s.write || write != null)) {
      cost += (s.uncached * regular + s.read * (cached ?? 0) + s.write * (write ?? 0) + s.output * output) / 1e6;
      priced++;
    } else if (row.reported_usd != null) {
      cost += row.reported_usd;
      priced++;
    }
  }
  return { cost, savings, priced, known };
}
