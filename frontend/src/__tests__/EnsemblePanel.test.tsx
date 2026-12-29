import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { EnsembleRunRecordDto } from "../generated";
import { EnsemblePanel } from "../components/EnsemblePanel";
import { useMarginStore } from "../store/marginStore";
import { ensembleSuggestionId } from "../utils/ensemble";
import { marginScopeKey } from "../utils/marginLayout";

function makePartialRunFixture(): EnsembleRunRecordDto {
  return {
    id: "ens-run-1",
    item_id: "item-1",
    revision: "v2",
    status: "partial",
    providers: ["codex", "omp", "agy"],
    error_message: "agy: provider timed out after 80ms",
    created_at: 1_700_000_000,
    completed_at: 1_700_000_002,
    result: {
      run_id: "ens-run-1",
      item_id: "item-1",
      revision: "v2",
      partial_degradation: true,
      provider_outcomes: [
        {
          provider: "codex",
          status: "completed",
          duration_ms: 14,
          finding_count: 3,
        },
        {
          provider: "omp",
          status: "completed",
          duration_ms: 18,
          finding_count: 2,
        },
        {
          provider: "agy",
          status: "timed_out",
          duration_ms: 80,
          finding_count: 0,
          error: "provider timed out after 80ms",
        },
      ],
      clusters: [
        {
          cluster_id: "cl-consensus",
          file_path: "mm/tlb.c",
          hunk_index: 0,
          start_line: 42,
          end_line: 43,
          kind: "consensus",
          category: "correctness",
          severity: "high",
          dominant_stance: "defect",
          agreeing_providers: ["codex", "omp"],
          opposing_stances: [],
          attributions: [
            {
              provider: "codex",
              finding_id: "f-1",
              category: "correctness",
              severity: "high",
              stance: "defect",
              rationale: "end <= start causes unsigned underflow before PAGE_SHIFT.",
              evidence_snippet: "nr_pages = (end - start) >> PAGE_SHIFT;",
              has_evidence: true,
            },
            {
              provider: "omp",
              finding_id: "f-2",
              category: "correctness",
              severity: "high",
              stance: "defect",
              rationale: "Missing range guard triggers huge page count on inverted bounds.",
              has_evidence: true,
            },
          ],
          findings: [],
          priority_rank: 1350,
          confidence_bps: 9200,
          is_low_signal_noise: false,
          adjudication_summary: "2 providers agree on defect (codex, omp).",
          adjudicator: "rule_based_v1",
        },
        {
          cluster_id: "cl-disagree",
          file_path: "kernel/sched.c",
          hunk_index: 1,
          start_line: 120,
          end_line: 121,
          kind: "disagreement",
          category: "concurrency",
          severity: "medium",
          agreeing_providers: [],
          opposing_stances: [
            {
              stance: "defect",
              providers: ["codex"],
              attributions: [
                {
                  provider: "codex",
                  finding_id: "f-3",
                  category: "concurrency",
                  severity: "medium",
                  stance: "defect",
                  rationale: "Reading rq->curr without rq->lock may observe stale pointer.",
                  has_evidence: true,
                },
              ],
            },
            {
              stance: "safe",
              providers: ["omp"],
              attributions: [
                {
                  provider: "omp",
                  finding_id: "f-4",
                  category: "concurrency",
                  severity: "low",
                  stance: "safe",
                  rationale: "Caller holds RCU read lock and task struct uses call_rcu.",
                  has_evidence: true,
                },
              ],
            },
          ],
          findings: [],
          attributions: [],
          priority_rank: 835,
          confidence_bps: 5000,
          is_low_signal_noise: false,
          adjudication_summary:
            "Providers disagree (defect (codex) vs safe (omp)); all opposing stances preserved for human review.",
          adjudicator: "rule_based_v1",
        },
        {
          cluster_id: "cl-noise",
          file_path: "mm/tlb.c",
          hunk_index: 2,
          start_line: 200,
          end_line: 200,
          kind: "single_provider",
          category: "style",
          severity: "info",
          dominant_stance: "style_suggestion",
          agreeing_providers: [],
          opposing_stances: [],
          attributions: [
            {
              provider: "codex",
              finding_id: "f-5",
              category: "style",
              severity: "info",
              stance: "style_suggestion",
              rationale: "Consider shorter variable name.",
              has_evidence: false,
            },
          ],
          findings: [],
          priority_rank: 0,
          confidence_bps: 1500,
          is_low_signal_noise: true,
          adjudication_summary:
            "Down-ranked evidence-free style suggestion; not promoted to consensus.",
          adjudicator: "rule_based_v1",
        },
      ],
      consensus_count: 1,
      disagreement_count: 1,
      single_provider_count: 1,
      low_signal_noise_count: 1,
      raw_finding_count: 5,
    },
  };
}

function renderPanel(props: Parameters<typeof EnsemblePanel>[0]) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <EnsemblePanel {...props} />
    </QueryClientProvider>,
  );
}

describe("EnsemblePanel", () => {
  beforeEach(() => {
    useMarginStore.getState().resetAll();
  });

  it("renders partial timeout banner and provider status chips", () => {
    renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [makePartialRunFixture()],
    });

    const banner = screen.getByRole("status", { name: "部分降级提示" });
    expect(banner).toHaveTextContent("agy: provider timed out after 80ms");

    const outcomes = screen.getByLabelText("Provider 执行状态");
    expect(within(outcomes).getByText("Codex")).toBeInTheDocument();
    expect(within(outcomes).getByText("OMP")).toBeInTheDocument();
    expect(within(outcomes).getByText("AGY")).toBeInTheDocument();
    expect(within(outcomes).getByText("超时")).toBeInTheDocument();
  });

  it("renders Consensus badge with provider votes and reversible adoption", async () => {
    const user = userEvent.setup();
    const onClusterDecision = vi.fn();
    const onDismissCluster = vi.fn();
    const onJumpToAnchor = vi.fn();

    renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [makePartialRunFixture()],
      onClusterDecision,
      onDismissCluster,
      onJumpToAnchor,
    });

    const consensusCard = document.querySelector<HTMLElement>(
      '[data-cluster-kind="consensus"]',
    );
    expect(consensusCard).not.toBeNull();
    expect(consensusCard).toHaveTextContent("Consensus 2/3");
    expect(consensusCard).toHaveTextContent("Codex");
    expect(consensusCard).toHaveTextContent("OMP");
    expect(consensusCard).toHaveTextContent("High");
    expect(consensusCard).toHaveTextContent("Correctness");

    // Reversible Adopt -> Undo (Return)
    await user.click(
      within(consensusCard!).getByRole("button", { name: "采纳到草稿" }),
    );
    expect(onClusterDecision).toHaveBeenCalledWith({
      runId: "ens-run-1",
      clusterId: "cl-consensus",
      decision: "adopt",
      stance: undefined,
      filePath: "mm/tlb.c",
      startLine: 42,
      endLine: 43,
    });
    const undoBtn = within(consensusCard!).getByRole("button", {
      name: "撤回采纳",
    });
    await user.click(undoBtn);
    expect(onClusterDecision).toHaveBeenLastCalledWith({
      runId: "ens-run-1",
      clusterId: "cl-consensus",
      decision: "return",
      stance: undefined,
      filePath: "mm/tlb.c",
      startLine: 42,
      endLine: 43,
    });
    expect(
      within(consensusCard!).getByRole("button", { name: "采纳到草稿" }),
    ).toBeInTheDocument();

    // Reversible Dismiss -> Restore
    await user.click(
      within(consensusCard!).getByRole("button", { name: "忽略" }),
    );
    expect(onDismissCluster).toHaveBeenCalledWith("cl-consensus");
    await user.click(
      within(consensusCard!).getByRole("button", { name: "恢复显示" }),
    );
    expect(
      within(consensusCard!).getByRole("button", { name: "忽略" }),
    ).toBeInTheDocument();

    // Anchor jump omits hardcoded side so deleted lines resolve cleanly too
    await user.click(
      within(consensusCard!).getByRole("button", { name: "mm/tlb.c:42-43" }),
    );
    expect(onJumpToAnchor).toHaveBeenCalledWith({
      itemId: "item-1",
      revision: "v2",
      filePath: "mm/tlb.c",
      startLine: 42,
      endLine: 43,
    });
  });

  it("persists adopted draft in useMarginStore across unmount and reverts only on API success", async () => {
    const user = userEvent.setup();
    const onClusterDecision = vi.fn().mockResolvedValue(undefined);
    const run = makePartialRunFixture();
    const scope = marginScopeKey("item-1", "v2");
    const expectedSuggestionId = ensembleSuggestionId(run.id, "cl-consensus");

    const firstRender = renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [run],
      onClusterDecision,
    });

    const consensusCard = document.querySelector<HTMLElement>(
      '[data-cluster-kind="consensus"]',
    );
    await user.click(
      within(consensusCard!).getByRole("button", { name: "采纳到草稿" }),
    );

    const draftsAfterAdopt = useMarginStore.getState().draftsByScope[scope] ?? [];
    expect(draftsAfterAdopt).toHaveLength(1);
    expect(draftsAfterAdopt[0]?.sourceSuggestionId).toBe(expectedSuggestionId);
    expect(draftsAfterAdopt[0]?.origin).toBe("ai");
    expect(draftsAfterAdopt[0]?.filePath).toBe("mm/tlb.c");
    expect(draftsAfterAdopt[0]?.startLine).toBe(42);

    // Simulate closing and reopening the Ensemble panel.
    firstRender.unmount();
    renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [run],
      onClusterDecision,
    });

    const reopenedCard = document.querySelector<HTMLElement>(
      '[data-cluster-kind="consensus"]',
    );
    const undoBtn = within(reopenedCard!).getByRole("button", {
      name: "撤回采纳",
    });
    expect(undoBtn).toBeInTheDocument();

    // Failing API return must NOT remove the draft or flip button state.
    onClusterDecision.mockRejectedValueOnce(new Error("audit write failed"));
    await user.click(undoBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "audit write failed",
    );
    expect(useMarginStore.getState().draftsByScope[scope] ?? []).toHaveLength(1);
    expect(
      within(reopenedCard!).getByRole("button", { name: "撤回采纳" }),
    ).toBeInTheDocument();

    // Successful API return removes the draft from useMarginStore.
    onClusterDecision.mockResolvedValueOnce(undefined);
    await user.click(
      within(reopenedCard!).getByRole("button", { name: "撤回采纳" }),
    );
    expect(useMarginStore.getState().draftsByScope[scope] ?? []).toHaveLength(0);
    expect(
      within(reopenedCard!).getByRole("button", { name: "采纳到草稿" }),
    ).toBeInTheDocument();
  });

  it("expands stance-grouped Divergence comparison with per-stance Adopt", async () => {
    const user = userEvent.setup();
    const onClusterDecision = vi.fn();

    renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [makePartialRunFixture()],
      onClusterDecision,
    });

    const disagreementCard = document.querySelector<HTMLElement>(
      '[data-cluster-kind="disagreement"]',
    );
    expect(disagreementCard).not.toBeNull();
    expect(disagreementCard).toHaveTextContent("Divergence 1 vs 1");

    const toggle = within(disagreementCard!).getByRole("button", {
      name: /展开 2 组立场对比/,
    });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    const defectGroup = disagreementCard!.querySelector<HTMLElement>(
      '[data-stance-group="defect"]',
    );
    const safeGroup = disagreementCard!.querySelector<HTMLElement>(
      '[data-stance-group="safe"]',
    );
    expect(defectGroup).not.toBeNull();
    expect(safeGroup).not.toBeNull();
    expect(defectGroup).toHaveTextContent("Reading rq->curr without rq->lock");
    expect(safeGroup).toHaveTextContent("Caller holds RCU read lock");

    await user.click(
      within(safeGroup!).getByRole("button", { name: "采纳此立场" }),
    );
    expect(onClusterDecision).toHaveBeenCalledWith({
      runId: "ens-run-1",
      clusterId: "cl-disagree",
      decision: "adopt",
      stance: "safe",
      filePath: "kernel/sched.c",
      startLine: 120,
      endLine: 121,
    });
    expect(
      within(safeGroup!).getByRole("button", { name: "撤回采纳" }),
    ).toBeInTheDocument();
  });

  it("only enables Cancel against an actual running run ID", async () => {
    const user = userEvent.setup();
    const onCancelRun = vi.fn();

    // Completed run while a new start mutation is pending must NOT show Cancel
    // for the old run ID.
    const { rerender } = renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [makePartialRunFixture()],
      isRunning: true,
      onCancelRun,
    });
    expect(
      screen.queryByRole("button", { name: "取消运行" }),
    ).not.toBeInTheDocument();

    const runningRun: EnsembleRunRecordDto = {
      id: "ens-run-new",
      item_id: "item-1",
      revision: "v2",
      status: "running",
      providers: ["codex", "omp"],
      created_at: 1_700_000_010,
    };
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    rerender(
      <QueryClientProvider client={client}>
        <EnsemblePanel
          itemId="item-1"
          revision="v2"
          runs={[runningRun, makePartialRunFixture()]}
          onCancelRun={onCancelRun}
        />
      </QueryClientProvider>,
    );
    await user.click(screen.getByRole("button", { name: "取消运行" }));
    expect(onCancelRun).toHaveBeenCalledWith("ens-run-new");
  });

  it("collapses low-signal style noise by default and expands on click", async () => {
    const user = userEvent.setup();
    renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [makePartialRunFixture()],
    });

    expect(
      document.querySelector('[data-cluster-kind="noise"]'),
    ).toBeNull();

    const noiseToggle = screen.getByRole("button", {
      name: /已降权低信噪风格建议（1 条，默认折叠）/,
    });
    expect(noiseToggle).toHaveAttribute("aria-expanded", "false");
    await user.click(noiseToggle);
    expect(noiseToggle).toHaveAttribute("aria-expanded", "true");
    expect(
      document.querySelector('[data-cluster-kind="noise"]'),
    ).toBeInTheDocument();
  });

  it("displays a partial-diff notice with byte counts and omitted files when truncated", () => {
    const base = makePartialRunFixture();
    const truncatedRun: EnsembleRunRecordDto = {
      ...base,
      result: {
        ...base.result!,
        diff_truncation: {
          truncated: true,
          included_bytes: 60_000,
          total_bytes: 120_000,
          omitted_file_count: 2,
          omitted_files: ["mm/big_file.c", "kernel/sched/core.c"],
        },
      },
    };

    renderPanel({
      itemId: "item-1",
      revision: "v2",
      runs: [truncatedRun],
    });

    const notice = screen.getByRole("status", { name: "部分 Diff 提示" });
    expect(notice).toBeInTheDocument();
    expect(notice.textContent).toContain("60,000");
    expect(notice.textContent).toContain("120,000");
    expect(notice.textContent).toContain("mm/big_file.c");
    expect(notice.textContent).toContain("kernel/sched/core.c");
    expect(notice.textContent).toContain("未覆盖全部改动");
  });
});
