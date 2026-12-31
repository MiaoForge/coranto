import { useQuery } from "@tanstack/react-query";
import { queryKeys } from "../api/ws";
import { apiClient } from "../api/client";
import { tr, currentLocale } from "../i18n";
import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  Layers,
  Play,
  RotateCcw,
  ShieldAlert,
  Sparkles,
  Square,
  X,
} from "lucide-react";
import type {
  ProviderKind,
  EnsembleClusterDecisionKind,
  EnsembleClusterDto,
  EnsembleFindingCategory,
  EnsembleFindingSeverity,
  EnsembleProviderOutcomeDto,
  EnsembleProviderStatus,
  EnsembleRunRecordDto,
  EnsembleRunStatus,
  EnsembleStance,
  EnsembleStanceGroupDto,
} from "../generated";
import type { CodeAnchor } from "../store/uiStore";
import { useMarginStore } from "../store/marginStore";
import {
  marginScopeKey,
  type AiSuggestionFixture,
  type MarginCommentDraft,
} from "../utils/marginLayout";
import { ensembleSuggestionId } from "../utils/ensemble";

const EMPTY_DRAFTS: MarginCommentDraft[] = [];

const KNOWN_PROVIDERS: ReadonlyArray<{ id: ProviderKind; label: string }> = [
  { id: "codex", label: "Codex" },
  { id: "omp", label: "OMP" },
  { id: "generic_acp", label: "Generic ACP" },
  { id: "agy", label: "AGY" },
];

export interface EnsembleAdoptionEvent {
  runId: string;
  clusterId: string;
  decision: EnsembleClusterDecisionKind;
  stance?: EnsembleStance;
  filePath: string;
  startLine: number;
  endLine: number;
}

export interface EnsemblePanelProps {
  itemId: string;
  revision: string;
  runs: ReadonlyArray<EnsembleRunRecordDto>;
  isLoading?: boolean;
  isRunning?: boolean;
  errorMessage?: string | null;
  onStartRun?: (providers: string[]) => void;
  onCancelRun?: (runId: string) => void;
  onJumpToAnchor?: (anchor: CodeAnchor) => void;
  onClusterDecision?: (event: EnsembleAdoptionEvent) => Promise<void> | void;
  onDismissCluster?: (clusterId: string) => void;
}

function providerDisplayName(name: string): string {
  switch (name.trim().toLowerCase()) {
    case "codex":
      return "Codex";
    case "omp":
      return "OMP";
    case "agy":
      return "AGY";
    case "generic_acp":
      return "Generic ACP";
    default:
      return name;
  }
}

function runStatusMeta(status: EnsembleRunStatus): {
  label: string;
  className: string;
} {
  switch (status) {
    case "running":
      return {
        label: tr("运行中"),
        className: "bg-[#0071E3]/10 text-[#0058B3] border-[#0071E3]/25",
      };
    case "completed":
      return {
        label: tr("已完成"),
        className: "bg-[#34C759]/12 text-[#1A7F37] border-[#34C759]/25",
      };
    case "partial":
      return {
        label: tr("部分完成"),
        className: "bg-[#FF9500]/12 text-[#8A4B00] border-[#FF9500]/30",
      };
    case "failed":
      return {
        label: tr("失败"),
        className: "bg-[#FFF3F2] text-[#CF222E] border-[#CF222E]/25",
      };
    case "cancelled":
      return {
        label: tr("已取消"),
        className: "bg-black/[0.05] text-[#6E6E73] border-black/[0.10]",
      };
  }
}

function providerStatusMeta(status: EnsembleProviderStatus): {
  label: string;
  className: string;
} {
  switch (status) {
    case "completed":
      return {
        label: tr("已完成"),
        className: "bg-[#F1FBF4] text-[#1A7F37] border-[#34C759]/25",
      };
    case "timed_out":
      return {
        label: tr("超时"),
        className: "bg-[#FFF8EB] text-[#8A4B00] border-[#FF9500]/30",
      };
    case "failed":
      return {
        label: tr("失败"),
        className: "bg-[#FFF3F2] text-[#CF222E] border-[#CF222E]/25",
      };
    case "cancelled":
      return {
        label: tr("已取消"),
        className: "bg-[#F5F5F7] text-[#6E6E73] border-black/[0.10]",
      };
  }
}

function stanceMeta(stance: EnsembleStance): {
  label: string;
  className: string;
} {
  switch (stance) {
    case "defect":
      return {
        label: tr("存在缺陷 (Defect)"),
        className: "bg-[#FFF3F2] text-[#9A1B24] border-[#CF222E]/25",
      };
    case "intentional":
      return {
        label: tr("有意设计 (Intentional)"),
        className: "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/25",
      };
    case "safe":
      return {
        label: tr("安全无害 (Safe)"),
        className: "bg-[#F1FBF4] text-[#1A7F37] border-[#34C759]/25",
      };
    case "needs_human_verification":
      return {
        label: tr("需人工核实"),
        className: "bg-[#FFF8EB] text-[#8A4B00] border-[#FF9500]/30",
      };
    case "style_suggestion":
      return {
        label: tr("风格建议"),
        className: "bg-[#F5F5F7] text-[#6E6E73] border-black/[0.10]",
      };
  }
}

function severityMeta(severity: EnsembleFindingSeverity): {
  label: string;
  className: string;
} {
  switch (severity) {
    case "critical":
      return { label: "Critical", className: "bg-[#CF222E]/12 text-[#9A1B24]" };
    case "high":
      return { label: "High", className: "bg-[#FF9500]/15 text-[#8A4B00]" };
    case "medium":
      return { label: "Medium", className: "bg-[#0071E3]/10 text-[#0058B3]" };
    case "low":
      return { label: "Low", className: "bg-black/[0.06] text-[#4E5969]" };
    case "info":
      return { label: "Info", className: "bg-black/[0.04] text-[#6E6E73]" };
  }
}

function categoryLabel(category: EnsembleFindingCategory): string {
  switch (category) {
    case "security":
      return "Security";
    case "correctness":
      return "Correctness";
    case "concurrency":
      return "Concurrency";
    case "performance":
      return "Performance";
    case "error_handling":
      return "Error Handling";
    case "api_contract":
      return "API Contract";
    case "maintainability":
      return "Maintainability";
    case "style":
      return "Style";
  }
}

function formatAnchor(cluster: EnsembleClusterDto): string {
  return cluster.end_line !== cluster.start_line
    ? `${cluster.file_path}:${cluster.start_line}-${cluster.end_line}`
    : `${cluster.file_path}:${cluster.start_line}`;
}

function adoptionKey(clusterId: string, stance?: EnsembleStance): string {
  return stance ? `${clusterId}:${stance}` : clusterId;
}

function buildMarginSuggestion(
  itemId: string,
  revision: string,
  runId: string,
  cluster: EnsembleClusterDto,
  stance?: EnsembleStance,
): AiSuggestionFixture {
  const suggestionId = ensembleSuggestionId(runId, cluster.cluster_id, stance);
  const matchingGroup = stance
    ? cluster.opposing_stances.find((g) => g.stance === stance)
    : undefined;
  const attrs = matchingGroup ? matchingGroup.attributions : cluster.attributions;
  const providerList = matchingGroup
    ? matchingGroup.providers.map(providerDisplayName).join(" + ")
    : cluster.agreeing_providers.length > 0
      ? cluster.agreeing_providers.map(providerDisplayName).join(" + ")
      : attrs.map((a) => providerDisplayName(a.provider)).join(" + ");
  const sourceLabel = stance
    ? `Ensemble · ${stanceMeta(stance).label} (${providerList})`
    : providerList
      ? `Ensemble · ${providerList}`
      : "Ensemble";
  const detailLines = attrs.map(
    (a) => `${providerDisplayName(a.provider)}: ${a.rationale}`,
  );
  const evidence =
    attrs.find((a) => a.evidence_snippet)?.evidence_snippet ??
    attrs.find((a) => a.evidence_symbol)?.evidence_symbol ??
    "";
  const title = stance
    ? `[${categoryLabel(cluster.category)}] ${stanceMeta(stance).label}`
    : cluster.adjudication_summary;
  const detail =
    detailLines.length > 0 ? detailLines.join("\n") : cluster.adjudication_summary;

  return {
    id: suggestionId,
    itemId,
    revision,
    filePath: cluster.file_path,
    side: "new",
    startLine: cluster.start_line,
    endLine: cluster.end_line,
    severity:
      cluster.severity === "critical" || cluster.severity === "high"
        ? "high"
        : "note",
    sourceLabel,
    title,
    evidence,
    detail,
  };
}

function ProviderOutcomeChip({
  outcome,
}: {
  outcome: EnsembleProviderOutcomeDto;
}) {
  const meta = providerStatusMeta(outcome.status);
  return (
    <span
      title={outcome.error ?? undefined}
      className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-[6px] border text-[11px] font-medium ${meta.className}`}
    >
      <span className="font-semibold">{providerDisplayName(outcome.provider)}</span>
      <span>{meta.label}</span>
      <span className="font-mono-code opacity-75 tabular-nums">
        {outcome.duration_ms}ms
      </span>
      {outcome.status === "completed" && (
        <span className="font-mono-code opacity-75 tabular-nums">
          · {outcome.finding_count} {tr("条")}
        </span>
      )}
    </span>
  );
}

export function EnsemblePanel({
  itemId,
  revision,
  runs,
  isLoading = false,
  isRunning = false,
  errorMessage = null,
  onStartRun,
  onCancelRun,
  onJumpToAnchor,
  onClusterDecision,
  onDismissCluster,
}: EnsemblePanelProps) {
  const [selectedProviders, setSelectedProviders] = useState<string[]>([
    "codex",
    "omp",
    "agy",
  ]);
  const directory = useQuery({queryKey: queryKeys.agentProviders, queryFn: () => apiClient.listAgentProviders(), staleTime: 30_000, retry: false});
  const enabledProviders = KNOWN_PROVIDERS.filter(({id}) => !directory.data?.preferences?.disabled.includes(id)
    && (directory.data?.providers.find(p => p.kind === id)?.acp_capable ?? id !== "generic_acp"));
  const participating = selectedProviders.filter(id => enabledProviders.some(p => p.id === id));
  const [dismissedIds, setDismissedIds] = useState<Set<string>>(() => new Set());
  const [expandedDisagreements, setExpandedDisagreements] = useState<Set<string>>(
    () => new Set(),
  );
  const [pendingDecisionKeys, setPendingDecisionKeys] = useState<Set<string>>(
    () => new Set(),
  );
  const [localDecisionError, setLocalDecisionError] = useState<string | null>(
    null,
  );
  const [showNoise, setShowNoise] = useState(false);

  const marginKey = marginScopeKey(itemId, revision);
  const marginDrafts = useMarginStore(
    (s) => s.draftsByScope[marginKey] ?? EMPTY_DRAFTS,
  );
  const adoptedSuggestionIds = useMemo(() => {
    const out = new Set<string>();
    for (const draft of marginDrafts) {
      if (draft.sourceSuggestionId) {
        out.add(draft.sourceSuggestionId);
      }
    }
    return out;
  }, [marginDrafts]);

  const latestRun = runs[0] ?? null;
  const runningRun = latestRun?.status === "running" ? latestRun : null;
  const activeRunning = isRunning || runningRun !== null;
  const scopeKey = `${itemId}:${revision}:${latestRun?.id ?? ""}`;

  useEffect(() => {
    setDismissedIds(new Set());
    setExpandedDisagreements(new Set());
    setPendingDecisionKeys(new Set());
    setLocalDecisionError(null);
    setShowNoise(false);
  }, [scopeKey]);

  const result = latestRun?.result ?? null;
  const participatingCount = useMemo(() => {
    if (result && result.provider_outcomes.length > 0) {
      return result.provider_outcomes.length;
    }
    return latestRun?.providers.length ?? 0;
  }, [latestRun, result]);

  const { consensusClusters, disagreementClusters, singleClusters, noiseClusters } =
    useMemo(() => {
      const consensus: EnsembleClusterDto[] = [];
      const disagreement: EnsembleClusterDto[] = [];
      const single: EnsembleClusterDto[] = [];
      const noise: EnsembleClusterDto[] = [];
      for (const cluster of result?.clusters ?? []) {
        if (cluster.is_low_signal_noise) {
          noise.push(cluster);
        } else if (cluster.kind === "consensus") {
          consensus.push(cluster);
        } else if (cluster.kind === "disagreement") {
          disagreement.push(cluster);
        } else {
          single.push(cluster);
        }
      }
      return {
        consensusClusters: consensus,
        disagreementClusters: disagreement,
        singleClusters: single,
        noiseClusters: noise,
      };
    }, [result]);

  const toggleProvider = (id: string) => {
    setSelectedProviders((prev) => {
      if (prev.includes(id)) {
        return prev.length > 1 ? prev.filter((p) => p !== id) : prev;
      }
      return [...prev, id];
    });
  };

  const toggleAdopt = async (
    cluster: EnsembleClusterDto,
    stance?: EnsembleStance,
  ) => {
    if (!latestRun) {
      return;
    }
    const suggestionId = ensembleSuggestionId(
      latestRun.id,
      cluster.cluster_id,
      stance,
    );
    if (pendingDecisionKeys.has(suggestionId)) {
      return;
    }
    const wasAdopted = adoptedSuggestionIds.has(suggestionId);
    const decision: EnsembleClusterDecisionKind = wasAdopted
      ? "return"
      : "adopt";

    setLocalDecisionError(null);
    setPendingDecisionKeys((prev) => {
      const next = new Set(prev);
      next.add(suggestionId);
      return next;
    });

    try {
      await onClusterDecision?.({
        runId: latestRun.id,
        clusterId: cluster.cluster_id,
        decision,
        stance,
        filePath: cluster.file_path,
        startLine: cluster.start_line,
        endLine: cluster.end_line,
      });

      const marginState = useMarginStore.getState();
      if (decision === "adopt") {
        marginState.adoptSuggestion(
          buildMarginSuggestion(
            itemId,
            revision,
            latestRun.id,
            cluster,
            stance,
          ),
        );
        if (dismissedIds.has(cluster.cluster_id)) {
          setDismissedIds((prev) => {
            const next = new Set(prev);
            next.delete(cluster.cluster_id);
            return next;
          });
        }
      } else {
        const existingDraft = (marginState.draftsByScope[marginKey] ?? []).find(
          (d) => d.sourceSuggestionId === suggestionId,
        );
        if (existingDraft) {
          marginState.returnDraftToMargin(marginKey, existingDraft.id);
        }
      }
    } catch (err) {
      setLocalDecisionError(
        err instanceof Error ? err.message : tr("记录采纳/退回决策失败"),
      );
    } finally {
      setPendingDecisionKeys((prev) => {
        const next = new Set(prev);
        next.delete(suggestionId);
        return next;
      });
    }
  };

  const toggleDismiss = (clusterId: string) => {
    const wasDismissed = dismissedIds.has(clusterId);
    setDismissedIds((prev) => {
      const next = new Set(prev);
      if (wasDismissed) {
        next.delete(clusterId);
      } else {
        next.add(clusterId);
      }
      return next;
    });
    if (!wasDismissed) {
      onDismissCluster?.(clusterId);
    }
  };

  const toggleDisagreementExpanded = (clusterId: string) => {
    setExpandedDisagreements((prev) => {
      const next = new Set(prev);
      if (next.has(clusterId)) {
        next.delete(clusterId);
      } else {
        next.add(clusterId);
      }
      return next;
    });
  };

  const jumpToCluster = (cluster: EnsembleClusterDto) => {
    onJumpToAnchor?.({
      itemId,
      revision,
      filePath: cluster.file_path,
      startLine: cluster.start_line,
      endLine: cluster.end_line,
    });
  };

  const renderStanceGroup = (
    cluster: EnsembleClusterDto,
    group: EnsembleStanceGroupDto,
  ) => {
    const meta = stanceMeta(group.stance);
    const suggestionId = latestRun
      ? ensembleSuggestionId(latestRun.id, cluster.cluster_id, group.stance)
      : adoptionKey(cluster.cluster_id, group.stance);
    const isAdopted = adoptedSuggestionIds.has(suggestionId);
    const isPending = pendingDecisionKeys.has(suggestionId);

    return (
      <div
        key={`${cluster.cluster_id}-${group.stance}`}
        data-stance-group={group.stance}
        className="rounded-[8px] border border-black/[0.08] bg-white p-3 space-y-2"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span
              className={`inline-flex items-center px-2 py-0.5 rounded-[5px] border text-[11px] font-semibold ${meta.className}`}
            >
              {meta.label}
            </span>
            {group.providers.map((provider) => (
              <span
                key={provider}
                className="px-1.5 py-0.5 rounded-[5px] bg-[#F5F5F7] border border-black/[0.06] text-[11px] font-medium text-[#1D1D1F]"
              >
                {providerDisplayName(provider)}
              </span>
            ))}
          </div>

          <button
            type="button"
            disabled={isPending}
            onClick={() => void toggleAdopt(cluster, group.stance)}
            className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium transition-colors cursor-pointer disabled:opacity-60 ${
              isAdopted
                ? "bg-[#34C759]/14 text-[#1A7F37] hover:bg-[#34C759]/20"
                : "bg-[#F5F5F7] text-[#1D1D1F] hover:bg-[#E8E8ED]"
            }`}
          >
            {isAdopted ? (
              <>
                <RotateCcw className="w-3 h-3" />
                {tr("撤回采纳")}
              </>
            ) : (
              <>
                <Check className="w-3 h-3" />
                {tr("采纳此立场")}
              </>
            )}
          </button>
        </div>

        <ul className="space-y-1.5">
          {group.attributions.map((attr) => (
            <li
              key={attr.finding_id}
              className="text-[12px] text-[#3A3A3C] leading-[1.55] border-l-2 border-black/[0.08] pl-2.5"
            >
              <span className="font-semibold text-[#1D1D1F] mr-1.5">
                {providerDisplayName(attr.provider)}:
              </span>
              <span>{attr.rationale}</span>
              {attr.evidence_snippet && (
                <pre className="mt-1 px-2 py-1 rounded-[5px] bg-[#F7F7F9] font-mono-code text-[11px] text-[#24292F] overflow-x-auto">
                  {attr.evidence_snippet}
                </pre>
              )}
            </li>
          ))}
        </ul>
      </div>
    );
  };

  return (
    <section
      aria-label={tr("多 Agent 聚合评审")}
      className="border-t border-black/[0.07] bg-[#FAFAFC]"
    >
      <div className="px-4 py-3 hairline-b bg-white flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <Layers className="w-4 h-4 text-[#0071E3]" />
          <h3 className="text-[13px] font-semibold text-[#1D1D1F]">
            {tr("多 Agent 聚合评审 (Ensemble)")}
          </h3>
          {latestRun && (
            <span
              className={`inline-flex items-center px-2 py-0.5 rounded-[5px] border text-[11px] font-medium ${runStatusMeta(latestRun.status).className}`}
            >
              {runStatusMeta(latestRun.status).label}
            </span>
          )}
          {result && (
            <span className="text-[11.5px] text-[#6E6E73]">
              {tr("共识")} {result.consensus_count} {tr("· 分歧")} {result.disagreement_count} {tr("· 单方")} {result.single_provider_count}
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <div className="flex items-center gap-1" role="group" aria-label={tr("选择聚合 Agent")}>
            {enabledProviders.map((provider) => {
              const active = selectedProviders.includes(provider.id);
              return (
                <button
                  key={provider.id}
                  type="button"
                  aria-pressed={active}
                  disabled={activeRunning}
                  onClick={() => toggleProvider(provider.id)}
                  className={`px-2 py-1 rounded-[6px] text-[11.5px] font-medium border transition-colors cursor-pointer disabled:opacity-60 ${
                    active
                      ? "bg-[#0071E3]/10 border-[#0071E3]/30 text-[#0058B3]"
                      : "bg-white border-black/[0.08] text-[#6E6E73] hover:text-[#1D1D1F]"
                  }`}
                >
                  {provider.label}
                </button>
              );
            })}
          </div>

          {runningRun && onCancelRun ? (
            <button
              type="button"
              onClick={() => onCancelRun(runningRun.id)}
              className="inline-flex items-center gap-1.5 px-3 py-1 rounded-[7px] text-[12px] font-medium bg-[#FFF3F2] text-[#CF222E] border border-[#CF222E]/25 hover:bg-[#FFE5E3] cursor-pointer"
            >
              <Square className="w-3 h-3" />
              {tr("取消运行")}
            </button>
          ) : (
            onStartRun && (
              <button
                type="button"
                disabled={activeRunning || participating.length === 0}
                onClick={() => onStartRun(participating)}
                className="inline-flex items-center gap-1.5 px-3 py-1 rounded-[7px] text-[12px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] cursor-pointer disabled:opacity-50"
              >
                <Play className="w-3 h-3" />
                {tr("运行聚合评审")}
              </button>
            )
          )}
        </div>
      </div>

      <div className="p-4 space-y-4">
        {(errorMessage || localDecisionError) && (
          <div
            role="alert"
            className="px-3.5 py-2.5 rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
          >
            {localDecisionError ?? errorMessage}
          </div>
        )}

        {isLoading && (
          <div className="py-6 text-center text-[12.5px] text-[#86868B]">
            {tr("正在加载聚合评审记录…")}
          </div>
        )}

        {!isLoading && !latestRun && !errorMessage && (
          <div className="py-6 text-center text-[12.5px] text-[#6E6E73]">
            {tr("暂无评审记录")}
          </div>
        )}

        {latestRun && result && (
          <>
            {result.diff_truncation?.truncated && (
              <div
                role="status"
                aria-label={tr("部分 Diff 提示")}
                className="px-3.5 py-2.5 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/35 text-[12px] text-[#8A4B00] flex items-start gap-2"
              >
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
                <div className="space-y-1">
                  <div>
                    <span className="font-semibold">{tr("部分 Diff 审查（未覆盖全部改动）：")}</span>
                    {tr("本次提示仅包含")}{" "}
                    <span className="font-mono-code tabular-nums">
                      {result.diff_truncation.included_bytes.toLocaleString(currentLocale())}
                    </span>{" "}
                    /{" "}
                    <span className="font-mono-code tabular-nums">
                      {result.diff_truncation.total_bytes.toLocaleString(currentLocale())}
                    </span>{" "}
                    {tr("字节，已省略")}{" "}
                    <span className="font-mono-code tabular-nums">
                      {result.diff_truncation.omitted_file_count}
                    </span>{" "}
                    {tr("个文件或其中的部分 hunk；未包含的改动未经本次聚合评审检查。")}
                  </div>
                  {(result.diff_truncation.omitted_files?.length ?? 0) > 0 && (
                    <div className="text-[11.5px] font-mono-code break-all opacity-90">
                      {tr("省略文件：")}{(result.diff_truncation.omitted_files ?? []).join(", ")}
                      {result.diff_truncation.omitted_file_count >
                        (result.diff_truncation.omitted_files?.length ?? 0) && (
                        <span>
                          {" "}
                          (+
                          {result.diff_truncation.omitted_file_count -
                            (result.diff_truncation.omitted_files?.length ?? 0)}{" "}
                          more)
                        </span>
                      )}
                    </div>
                  )}
                </div>
              </div>
            )}

            {result.partial_degradation && (
              <div
                role="status"
                aria-label={tr("部分降级提示")}
                className="px-3.5 py-2.5 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/30 text-[12px] text-[#8A4B00] flex items-start gap-2"
              >
                <Clock className="w-4 h-4 shrink-0 mt-0.5" />
                <div>
                  <span className="font-semibold">{tr("部分 Provider 降级：")}</span>
                  {latestRun.error_message ??
                    tr("部分 Agent 超时、失败或被取消；已保留其余完成 Provider 的聚类结果。")}
                </div>
              </div>
            )}

            <div
              aria-label={tr("Provider 执行状态")}
              className="flex flex-wrap items-center gap-2"
            >
              {result.provider_outcomes.map((outcome) => (
                <ProviderOutcomeChip key={outcome.provider} outcome={outcome} />
              ))}
            </div>

            {consensusClusters.length > 0 && (
              <div className="space-y-2.5">
                <h4 className="text-[11.5px] font-semibold text-[#6E6E73] uppercase tracking-[0.03em]">
                  {tr("高置信共识 (")}{consensusClusters.length})
                </h4>
                {consensusClusters.map((cluster) => {
                  const suggestionId = ensembleSuggestionId(
                    latestRun.id,
                    cluster.cluster_id,
                  );
                  const isAdopted = adoptedSuggestionIds.has(suggestionId);
                  const isPending = pendingDecisionKeys.has(suggestionId);
                  const isDismissed = dismissedIds.has(cluster.cluster_id);
                  const sev = severityMeta(cluster.severity);
                  const ratio =
                    participatingCount > 0
                      ? `${cluster.agreeing_providers.length}/${participatingCount}`
                      : `${cluster.agreeing_providers.length}`;

                  return (
                    <article
                      key={cluster.cluster_id}
                      data-cluster-kind="consensus"
                      className={`rounded-[10px] border p-3.5 space-y-2.5 transition-opacity ${
                        isDismissed
                          ? "bg-[#F7F7F9] border-black/[0.06] opacity-60"
                          : isAdopted
                            ? "bg-[#F4FCF6] border-[#34C759]/35"
                            : "bg-white border-black/[0.08]"
                      }`}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[5px] bg-[#0071E3]/10 text-[#0058B3] border border-[#0071E3]/25 text-[11px] font-semibold">
                            <Sparkles className="w-3 h-3" />
                            Consensus {ratio}
                          </span>
                          <span
                            className={`px-1.5 py-0.5 rounded-[4px] text-[10.5px] font-semibold ${sev.className}`}
                          >
                            {sev.label}
                          </span>
                          <span className="px-1.5 py-0.5 rounded-[4px] bg-black/[0.04] text-[#4E5969] text-[10.5px] font-medium">
                            {categoryLabel(cluster.category)}
                          </span>
                          {cluster.agreeing_providers.map((provider) => (
                            <span
                              key={provider}
                              className="px-1.5 py-0.5 rounded-[5px] bg-[#F5F5F7] border border-black/[0.06] text-[11px] font-medium text-[#1D1D1F]"
                            >
                              {providerDisplayName(provider)}
                            </span>
                          ))}
                          <span className="text-[11px] text-[#86868B] font-mono-code">
                            {Math.round(cluster.confidence_bps / 100)}%
                          </span>
                        </div>

                        <button
                          type="button"
                          onClick={() => jumpToCluster(cluster)}
                          className="font-mono-code text-[11.5px] text-[#0071E3] hover:underline cursor-pointer"
                        >
                          {formatAnchor(cluster)}
                        </button>
                      </div>

                      <p className="text-[12.5px] text-[#1D1D1F] leading-[1.55]">
                        {cluster.adjudication_summary}
                      </p>

                      {cluster.attributions.length > 0 && (
                        <ul className="space-y-1">
                          {cluster.attributions.map((attr) => (
                            <li
                              key={attr.finding_id}
                              className="text-[12px] text-[#6E6E73] leading-[1.5]"
                            >
                              <span className="font-medium text-[#1D1D1F]">
                                {providerDisplayName(attr.provider)}:
                              </span>{" "}
                              {attr.rationale}
                            </li>
                          ))}
                        </ul>
                      )}

                      <div className="flex items-center gap-2 pt-0.5">
                        <button
                          type="button"
                          disabled={isPending}
                          onClick={() => void toggleAdopt(cluster)}
                          className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium cursor-pointer transition-colors disabled:opacity-60 ${
                            isAdopted
                              ? "bg-[#34C759]/16 text-[#1A7F37] hover:bg-[#34C759]/24"
                              : "bg-[#0071E3] text-white hover:bg-[#0062C4]"
                          }`}
                        >
                          {isAdopted ? (
                            <>
                              <RotateCcw className="w-3 h-3" />
                              {tr("撤回采纳")}
                            </>
                          ) : (
                            <>
                              <Check className="w-3 h-3" />
                              {tr("采纳到草稿")}
                            </>
                          )}
                        </button>
                        <button
                          type="button"
                          onClick={() => toggleDismiss(cluster.cluster_id)}
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium bg-[#F5F5F7] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-[#E8E8ED] cursor-pointer"
                        >
                          {isDismissed ? (
                            <>
                              <RotateCcw className="w-3 h-3" />
                              {tr("恢复显示")}
                            </>
                          ) : (
                            <>
                              <X className="w-3 h-3" />
                              {tr("忽略")}
                            </>
                          )}
                        </button>
                      </div>
                    </article>
                  );
                })}
              </div>
            )}

            {disagreementClusters.length > 0 && (
              <div className="space-y-2.5">
                <h4 className="text-[11.5px] font-semibold text-[#8A4B00] uppercase tracking-[0.03em]">
                  {tr("有效分歧 (")}{disagreementClusters.length})
                </h4>
                {disagreementClusters.map((cluster) => {
                  const isExpanded = expandedDisagreements.has(cluster.cluster_id);
                  const sev = severityMeta(cluster.severity);
                  const splitLabel = cluster.opposing_stances
                    .map((g) => g.providers.length)
                    .join(" vs ");

                  return (
                    <article
                      key={cluster.cluster_id}
                      data-cluster-kind="disagreement"
                      className="rounded-[10px] border border-[#FF9500]/35 bg-[#FFFBF2] p-3.5 space-y-2.5"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[5px] bg-[#FF9500]/16 text-[#8A4B00] border border-[#FF9500]/30 text-[11px] font-semibold">
                            <AlertTriangle className="w-3 h-3" />
                            Divergence {splitLabel}
                          </span>
                          <span
                            className={`px-1.5 py-0.5 rounded-[4px] text-[10.5px] font-semibold ${sev.className}`}
                          >
                            {sev.label}
                          </span>
                          <span className="px-1.5 py-0.5 rounded-[4px] bg-white/80 text-[#4E5969] text-[10.5px] font-medium border border-black/[0.06]">
                            {categoryLabel(cluster.category)}
                          </span>
                        </div>

                        <button
                          type="button"
                          onClick={() => jumpToCluster(cluster)}
                          className="font-mono-code text-[11.5px] text-[#0071E3] hover:underline cursor-pointer"
                        >
                          {formatAnchor(cluster)}
                        </button>
                      </div>

                      <p className="text-[12.5px] text-[#1D1D1F] leading-[1.55]">
                        {cluster.adjudication_summary}
                      </p>

                      <button
                        type="button"
                        aria-expanded={isExpanded}
                        onClick={() => toggleDisagreementExpanded(cluster.cluster_id)}
                        className="inline-flex items-center gap-1 text-[12px] font-medium text-[#8A4B00] hover:text-[#6B3A00] cursor-pointer"
                      >
                        {isExpanded ? (
                          <ChevronDown className="w-3.5 h-3.5" />
                        ) : (
                          <ChevronRight className="w-3.5 h-3.5" />
                        )}
                        {isExpanded
                          ? tr("收起立场对比")
                          : tr("展开 {0} 组立场对比", cluster.opposing_stances.length)}
                      </button>

                      {isExpanded && (
                        <div className="grid grid-cols-1 md:grid-cols-2 gap-2.5 pt-1">
                          {cluster.opposing_stances.map((group) =>
                            renderStanceGroup(cluster, group),
                          )}
                        </div>
                      )}
                    </article>
                  );
                })}
              </div>
            )}

            {singleClusters.length > 0 && (
              <div className="space-y-2">
                <h4 className="text-[11.5px] font-semibold text-[#6E6E73] uppercase tracking-[0.03em]">
                  {tr("单方建议 (")}{singleClusters.length})
                </h4>
                {singleClusters.map((cluster) => {
                  const suggestionId = ensembleSuggestionId(
                    latestRun.id,
                    cluster.cluster_id,
                  );
                  const isAdopted = adoptedSuggestionIds.has(suggestionId);
                  const isPending = pendingDecisionKeys.has(suggestionId);
                  const isDismissed = dismissedIds.has(cluster.cluster_id);
                  const sev = severityMeta(cluster.severity);
                  return (
                    <article
                      key={cluster.cluster_id}
                      data-cluster-kind="single_provider"
                      className={`rounded-[9px] border p-3 space-y-2 ${
                        isDismissed
                          ? "bg-[#F7F7F9] border-black/[0.06] opacity-60"
                          : "bg-white border-black/[0.07]"
                      }`}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-[4px] bg-black/[0.05] text-[#4E5969] text-[10.5px] font-medium">
                            <ShieldAlert className="w-3 h-3" />
                            {tr("单方建议")}
                          </span>
                          <span
                            className={`px-1.5 py-0.5 rounded-[4px] text-[10.5px] font-semibold ${sev.className}`}
                          >
                            {sev.label}
                          </span>
                          {cluster.agreeing_providers.map((p) => (
                            <span
                              key={p}
                              className="text-[11px] font-medium text-[#1D1D1F]"
                            >
                              {providerDisplayName(p)}
                            </span>
                          ))}
                        </div>
                        <button
                          type="button"
                          onClick={() => jumpToCluster(cluster)}
                          className="font-mono-code text-[11px] text-[#0071E3] hover:underline cursor-pointer"
                        >
                          {formatAnchor(cluster)}
                        </button>
                      </div>
                      <p className="text-[12px] text-[#3A3A3C] leading-[1.5]">
                        {cluster.adjudication_summary}
                      </p>
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          disabled={isPending}
                          onClick={() => void toggleAdopt(cluster)}
                          className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-[5px] text-[11px] font-medium cursor-pointer disabled:opacity-60 ${
                            isAdopted
                              ? "bg-[#34C759]/15 text-[#1A7F37]"
                              : "bg-[#F5F5F7] text-[#1D1D1F] hover:bg-[#E8E8ED]"
                          }`}
                        >
                          {isAdopted ? tr("撤回采纳") : tr("采纳")}
                        </button>
                        <button
                          type="button"
                          onClick={() => toggleDismiss(cluster.cluster_id)}
                          className="text-[11px] text-[#86868B] hover:text-[#1D1D1F] cursor-pointer"
                        >
                          {isDismissed ? tr("恢复") : tr("忽略")}
                        </button>
                      </div>
                    </article>
                  );
                })}
              </div>
            )}

            {noiseClusters.length > 0 && (
              <div className="rounded-[9px] border border-dashed border-black/[0.12] bg-[#F5F5F7]/70 p-3">
                <button
                  type="button"
                  aria-expanded={showNoise}
                  onClick={() => setShowNoise((prev) => !prev)}
                  className="w-full flex items-center justify-between text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] cursor-pointer"
                >
                  <span className="inline-flex items-center gap-1.5 font-medium">
                    {showNoise ? (
                      <ChevronDown className="w-3.5 h-3.5" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5" />
                    )}
                    {tr("已降权低信噪风格建议（")}{noiseClusters.length} {tr("条，默认折叠）")}
                  </span>
                  <span className="px-1.5 py-0.5 rounded-[4px] bg-black/[0.06] text-[10.5px]">
                    Low-signal
                  </span>
                </button>

                {showNoise && (
                  <ul className="mt-2.5 space-y-2">
                    {noiseClusters.map((cluster) => (
                      <li
                        key={cluster.cluster_id}
                        data-cluster-kind="noise"
                        className="rounded-[7px] bg-white border border-black/[0.06] px-3 py-2 text-[11.5px] text-[#6E6E73]"
                      >
                        <div className="flex items-center justify-between gap-2 mb-1">
                          <span className="font-medium text-[#4E5969]">
                            {cluster.attributions
                              .map((a) => providerDisplayName(a.provider))
                              .join(", ")}
                          </span>
                          <span className="font-mono-code text-[11px] text-[#86868B]">
                            {formatAnchor(cluster)}
                          </span>
                        </div>
                        <p>{cluster.adjudication_summary}</p>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}

            {result.clusters.length === 0 && (
              <div className="py-4 text-center text-[12.5px] text-[#6E6E73]">
                {tr("本次聚合评审未发现需关注的问题聚类。")}
              </div>
            )}
          </>
        )}
      </div>
    </section>
  );
}
