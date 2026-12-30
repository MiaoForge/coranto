import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { decodeUsageReport } from "../api/decoders";
import { UsageSettings } from "../components/UsageSettings";
import { estimate, groupUsage, summarize, trend } from "../utils/usage";

const now = 1800000000;
const samples = [
  ["A", 1000, 600, 100, 40, 200],
  ["B", 500, 300, 50, 20, 100],
  ["B", 200, 100, 0, 10, 50],
].map(([model, input, read, write, reasoning, output]) => ({
  session: "sample", provider: "codex", reported_usd: null,
  sample: { at: now, model, counts: {
    totalTokens: Number(input) + Number(output), inputTokens: input, outputTokens: output,
    cachedReadTokens: read, cachedWriteTokens: write, thoughtTokens: reasoning,
  } },
}));
const report = decodeUsageReport({ partial: false, checked_at: now, windows: [], records: samples });
afterEach(() => vi.restoreAllMocks());

it("counts each disjoint category once and keeps unavailable prices unknown", () => {
  expect(summarize(report.records)).toMatchObject({
    total: 2050, read: 1000, write: 150, uncached: 550, thought: 70, other: 280,
  });
  const models = groupUsage(report.records, r => r.sample.model ?? "");
  expect(models.map(m => m.total)).toEqual([1200, 850]);
  expect(estimate(models[0]!.records, ["3", "1", "", ""])).toMatchObject({ priced: 0, savings: 0.0012 });
  expect(estimate(report.records, ["", "", "", ""]).known).toBe(0);
  const partial = decodeUsageReport({partial: true, windows: [], records: [
    {...samples[0], sample: { at: now, counts: { totalTokens: 100 } }},
  ]});
  expect(summarize(partial.records)).toMatchObject({total: 100, read: null, other: null});
});

it("filters rolling hours and calendar periods before grouping models", () => {
  expect(trend(report.records, now + 86401, 1).selected).toHaveLength(0);
  for (const days of [7, 30, 90]) {
    const result = trend(report.records, now + 86401, days);
    expect(result.buckets).toHaveLength(days);
    expect(result.selected).toHaveLength(3);
    expect(result.buckets.reduce((sum, b) => sum + b.total, 0)).toBe(2050);
  }
});

it("requires explicit reads, labels old quota and separates usage from unsupported limits", async () => {
  const user = userEvent.setup();
  const request = vi.spyOn(apiClient, "agentUsage").mockResolvedValueOnce({
    ...report, records: [], partial: true, windows: [{label: "weekly", remaining: 32, resets_at: null}],
  }).mockResolvedValueOnce({...report, checked_at: Math.floor(Date.now()/1000),
    records: report.records.map(r => ({...r, sample: {...r.sample, at: Math.floor(Date.now()/1000)}}))});
  render(<QueryClientProvider client={new QueryClient()}><UsageSettings/></QueryClientProvider>);
  expect(request).not.toHaveBeenCalled();
  await user.click(screen.getByText("查询额度"));
  expect(await screen.findByText(/上次读数已过期/)).toBeVisible();
  await user.selectOptions(screen.getByLabelText("用量来源"), "pi");
  expect(screen.getByText(/此工具未提供订阅额度/)).toBeVisible();
  await user.click(screen.getByText("Token 统计"));
  await user.selectOptions(screen.getByLabelText("用量来源"), "pi");
  expect(request).toHaveBeenCalledTimes(1);
  await user.click(screen.getByText("读取本地历史"));
  expect(request).toHaveBeenLastCalledWith("pi", "tokens");
  expect(await screen.findByText("2,050")).toBeVisible();
  expect(screen.queryByText(/上次读数已过期/)).toBeNull();
  await user.click(screen.getByText("codex · A"));
  await user.click(screen.getAllByText("sample")[0]!);
  expect(screen.getByText(/读取缓存 600 · 写入缓存 100/)).toBeVisible();
});
