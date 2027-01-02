import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { decodeUsageReport } from "../api/decoders";
import { refreshQuota, seedQuota } from "../api/quota";
import { UsageButton, UsageSettings } from "../components/UsageSettings";
import { estimate, groupUsage, summarize, trend } from "../utils/usage";

const now = 1800000000;
const samples = [
  ["A", 1000, 600, 100, 40, 200],
  ["B", 500, 300, 50, 20, 100],
  ["B", 200, 100, 0, 10, 50],
].map(([model, input, read, write, reasoning, output]) => ({
  session: "sample",
  provider: "codex",
  reported_usd: null,
  sample: {
    at: now,
    model,
    counts: {
      totalTokens: Number(input) + Number(output),
      inputTokens: input,
      outputTokens: output,
      cachedReadTokens: read,
      cachedWriteTokens: write,
      thoughtTokens: reasoning,
    },
  },
}));
const report = decodeUsageReport({ partial: false, checked_at: now, windows: [], records: samples });
afterEach(() => vi.restoreAllMocks());

it("counts each disjoint category once and keeps unavailable prices unknown", () => {
  expect(summarize(report.records)).toMatchObject({
    total: 2050,
    read: 1000,
    write: 150,
    uncached: 550,
    thought: 70,
    other: 280,
  });
  const models = groupUsage(report.records, (r) => r.sample.model ?? "");
  expect(models.map((m) => m.total)).toEqual([1200, 850]);
  expect(estimate(models[0]!.records, ["3", "1", "", ""])).toMatchObject({ priced: 0, savings: 0.0012 });
  expect(estimate(report.records, ["", "", "", ""]).known).toBe(0);
  const partial = decodeUsageReport({
    partial: true,
    windows: [],
    records: [{ ...samples[0], sample: { at: now, counts: { totalTokens: 100 } } }],
  });
  expect(summarize(partial.records)).toMatchObject({ total: 100, read: null, other: null });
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

it("seeds without probing and revalidates only the expanded chat provider", async () => {
  const client = new QueryClient();
  const at = Math.floor(Date.now() / 1000);
  const request = vi.spyOn(apiClient, "agentUsage").mockImplementation(async (_, __, mode) => ({
    ...report, records: [], checked_at: at,
    windows: [{ label: "weekly", remaining: mode === "cached" ? 42 : 31, resets_at: null }],
  }));
  await seedQuota(client, "codex");
  const tree = (active: boolean) => (
    <QueryClientProvider client={client}><UsageButton provider="codex" active={active} /></QueryClientProvider>
  );
  const view = render(tree(false));
  expect(screen.getByText("42%")).toBeVisible();
  expect(request.mock.calls).toEqual([["codex", "limits", "cached"]]);
  view.rerender(tree(true));
  expect(await screen.findByText("31%")).toBeVisible();
  expect(request).toHaveBeenLastCalledWith("codex", "limits", "auto");
  await act(async () => refreshQuota(client, "codex", at));
  await refreshQuota(client, "omp", at);
  expect(request).toHaveBeenCalledTimes(3);
  expect(request).toHaveBeenLastCalledWith("codex", "limits", { completed: at });
});

it("updates the visible quota at reset and polls periodically in the background", async () => {
  vi.useFakeTimers();
  try {
    vi.setSystemTime(now * 1000);
    const client = new QueryClient();
    const data = {
      ...report, records: [], checked_at: now,
      windows: [{ label: "weekly", remaining: 55, resets_at: now + 10 }],
    };
    client.setQueryData(["agent-usage", "codex", "limits"], data);
    const request = vi.spyOn(apiClient, "agentUsage").mockResolvedValue(data);
    const view = render(
      <QueryClientProvider client={client}><UsageButton provider="codex" active /></QueryClientProvider>,
    );
    await act(() => vi.advanceTimersByTimeAsync(9999));
    expect(request).toHaveBeenCalledTimes(1);
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(request).toHaveBeenCalledTimes(2);
    await act(() => vi.advanceTimersByTimeAsync(300000));
    expect(request).toHaveBeenCalledTimes(3);
    view.unmount();
    client.clear();
  } finally {
    vi.useRealTimers();
  }
});

it("shows saved limits during automatic refresh and separates unsupported providers", async () => {
  const user = userEvent.setup();
  let resolve!: () => void;
  const pending = new Promise<void>((done) => { resolve = done; });
  const request = vi.spyOn(apiClient, "agentUsage").mockImplementation(async (id, scope, mode) => {
    const at = Math.floor(Date.now() / 1000);
    if (scope === "tokens") return {
      ...report,
      checked_at: at,
      records: report.records.map((r) => ({ ...r, sample: { ...r.sample, at } })),
    };
    if (mode === "auto") await pending;
    return {
      ...report, records: [], partial: mode === "cached", checked_at: at,
      windows: [{ label: "weekly", remaining: id === "agy" ? 10 : mode === "cached" ? 32 : 29, resets_at: null }],
    };
  });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <UsageSettings />
    </QueryClientProvider>,
  );
  expect(await screen.findByText("32%")).toBeVisible();
  expect(request).toHaveBeenCalledWith("agy", "limits", "auto");
  expect(request).toHaveBeenCalledWith("codex", "limits", "auto");
  await user.selectOptions(screen.getByLabelText("用量来源"), "codex");

  expect(await screen.findByText(/上次读数已过期/)).toBeVisible();
  resolve();
  expect(await screen.findByText("29%")).toBeVisible();
  await user.click(screen.getByText("刷新"));
  await waitFor(() => expect(request).toHaveBeenLastCalledWith("codex", "limits", "manual"));
  await user.selectOptions(screen.getByLabelText("用量来源"), "pi");
  expect(screen.getByText(/此工具未提供订阅额度/)).toBeVisible();
  await user.click(screen.getByText("Tokens"));
  expect(screen.queryByLabelText("用量来源")).toBeNull();
  expect(request).toHaveBeenLastCalledWith("coranto", "tokens");
  expect(await screen.findByText("2,050", { selector: "output" })).toBeVisible();
  expect(screen.queryByText(/上次读数已过期/)).toBeNull();
  await user.click(screen.getByText("codex · A"));
  expect(screen.getByRole("dialog", { name: "A" })).toBeVisible();
  expect(screen.getByText("每百万 Token 费用")).toBeVisible();
  expect(screen.getByText("60.0%")).toBeVisible();
  expect(screen.queryByText("sample")).toBeNull();
  await user.click(screen.getByRole("button", { name: /会话 · 1/ }));
  await user.click(screen.getByText("sample"));
  expect(screen.getByText(/缓存读取 600 · 缓存写入 100/)).toBeVisible();
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByRole("button", { name: /codex · A/ })).toHaveFocus();
});

it("shares Coranto usage across cost and token filters without counting ACP twice", async () => {
  const user = userEvent.setup();
  const at = Math.floor(Date.now() / 1000);
  const request = vi.spyOn(apiClient, "agentUsage").mockImplementation(async (provider) => ({
    ...report,
    checked_at: at,
    records:
      provider === "coranto"
        ? report.records.map((r, i) => ({
            ...r,
            reported_usd: i === 0 ? 2.5 : null,
            sample: { ...r.sample, at },
          }))
        : [],
  }));
  render(
    <QueryClientProvider client={new QueryClient()}>
      <UsageSettings />
    </QueryClientProvider>,
  );
  await user.click(screen.getByRole("button", { name: "费用" }));

  expect(await screen.findByText("$2.50", { selector: "output" })).toBeVisible();
  expect(screen.getByText(/费用未计入的记录/)).toHaveTextContent("2 / 3");
  const slider = screen.getByRole("slider", { name: "用量趋势" });
  fireEvent.change(slider, { target: { value: "6" } });
  expect(slider).toHaveAttribute("aria-valuetext", expect.stringContaining("$2.50"));
  await user.click(screen.getByText("日期"));
  await user.click(screen.getByRole("button", { name: "Tokens" }));
  await user.click(screen.getByText("24 小时"));
  expect(screen.getByText("2,050", { selector: "output" })).toBeVisible();
  expect(request.mock.calls.filter((c) => c[1] === "tokens").map((c) => c[0])).toEqual(["coranto"]);
});

it("ignores legacy native caches and refreshes only the Coranto ledger", async () => {
  const user = userEvent.setup();
  const client = new QueryClient();
  client.setQueryData(["agent-usage", "codex", "tokens"], report);
  client.setQueryData(["usage-snapshot", "codex"], report);
  const scan = vi.spyOn(apiClient, "agentUsage").mockResolvedValue({ ...report, records: [] });
  render(
    <QueryClientProvider client={client}>
      <UsageSettings />
    </QueryClientProvider>,
  );
  await user.click(screen.getByText("Tokens"));
  expect(await screen.findByText("此时段没有用量记录。")).toBeVisible();
  await user.click(screen.getByText("刷新"));
  expect(scan.mock.calls.filter((c) => c[1] === "tokens")).toEqual([
    ["coranto", "tokens"],
    ["coranto", "tokens"],
  ]);
});
