import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowUp,
  ChevronDown,
  ChevronUp,
  Languages,
  Loader2,
  Plus,
  RotateCcw,
  ShieldAlert,
  Sparkles,
  Square,
  X,
} from "lucide-react";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import type {
  AgentBuildNoteDto,
  AgentContextAttachment,
  AgentProviderChoice,
  AgentReviewCommentDto,
  AgentRunDto,
  AgentSuggestionDecision,
  ProtocolKind,
  ProviderStatusDto,
  TranslateDraftResponse,
  TranslateTargetKind,
} from "../generated";
import { useMarginStore } from "../store/marginStore";
import { useUiStore } from "../store/uiStore";
import {
  agentCommentToMarginSuggestion,
  marginScopeKey,
} from "../utils/marginLayout";

interface AgentBarProps {
  itemId: string;
  revision: string;
  protocol: ProtocolKind;
}

const CONTEXT_OPTIONS: ReadonlyArray<{
  id: AgentContextAttachment;
  label: string;
}> = [
  { id: "current_diff", label: "Current Diff" },
  { id: "worktree_logs", label: "Worktree logs" },
  { id: "inter_version_diff", label: "v2→v3 diff" },
  { id: "repo_symbol_index", label: "Repo symbol index" },
];

const PROVIDER_OPTIONS: ReadonlyArray<{
  id: AgentProviderChoice;
  label: string;
}> = [
  { id: "codex", label: "Codex" },
  { id: "omp", label: "OMP" },
  { id: "agy", label: "AGY" },
  { id: "generic_acp", label: "Generic ACP" },
  { id: "ensemble", label: "Ensemble" },
];

function providerStatusBadge(status: ProviderStatusDto | undefined): {
  suffix: string;
  label: string;
  dotClass: string;
  title?: string;
} | null {
  if (!status) {
    return null;
  }
  const detail = status.detail ?? status.auth_hint ?? undefined;
  if (!status.installed) {
    const isUnconfigured =
      status.kind === "generic_acp" &&
      (status.executable.length === 0 ||
        (status.detail?.includes("not configured") ?? false));
    return {
      suffix: isUnconfigured ? " (未配置)" : " (未安装)",
      label: isUnconfigured ? "未配置" : "未安装",
      dotClass: "bg-[#86868B]",
      title: detail,
    };
  }
  if (!status.acp_capable) {
    return {
      suffix: " (不可用)",
      label: "ACP 不可用",
      dotClass: "bg-[#CF222E]",
      title: detail,
    };
  }
  if (status.auth_state === "unauthenticated") {
    return {
      suffix: " (未登录)",
      label: "未登录",
      dotClass: "bg-[#FF9500]",
      title: detail,
    };
  }
  return {
    suffix: "",
    label: status.version ? `就绪 · ${status.version}` : "就绪",
    dotClass: "bg-[#34C759]",
    title: detail,
  };
}

function providerDisplayName(provider: AgentProviderChoice): string {
  return (
    PROVIDER_OPTIONS.find((opt) => opt.id === provider)?.label ?? provider
  );
}

function severityLabel(severity: AgentReviewCommentDto["severity"]): string {
  switch (severity) {
    case "high":
      return "高";
    case "medium":
      return "中";
    case "note":
      return "提示";
  }
}

function severityBadgeClass(
  severity: AgentReviewCommentDto["severity"],
): string {
  switch (severity) {
    case "high":
      return "bg-[#FFF3F2] text-[#CF222E] border-[#CF222E]/20";
    case "medium":
      return "bg-[#FFF8EB] text-[#8A4B00] border-[#FF9500]/30";
    case "note":
      return "bg-[#0071E3]/[0.08] text-[#0058B3] border-[#0071E3]/20";
  }
}

function statusLabel(status: AgentReviewCommentDto["status"]): string {
  switch (status) {
    case "open":
      return "待处理";
    case "submitted":
      return "已发布";
    case "adopted":
      return "已采纳";
    case "dismissed":
      return "已忽略";
  }
}

function isRunActive(run: AgentRunDto): boolean {
  return run.status === "pending" || run.status === "running";
}

export function AgentBar({ itemId, revision, protocol }: AgentBarProps) {
  const queryClient = useQueryClient();
  const authenticated = useUiStore((s) => s.authenticated);
  const notifyInfo = useUiStore((s) => s.notifyInfo);
  const notifySuccess = useUiStore((s) => s.notifySuccess);
  const notifyError = useUiStore((s) => s.notifyError);
  const rawLiveProgress = useUiStore(
    (s) => s.agentLiveProgress[itemId] ?? null,
  );
  const liveProgress =
    rawLiveProgress && rawLiveProgress.revision === revision
      ? rawLiveProgress
      : null;
  const setAgentLiveProgress = useUiStore((s) => s.setAgentLiveProgress);
  const clearAgentLiveProgress = useUiStore((s) => s.clearAgentLiveProgress);

  const [prompt, setPrompt] = useState("");
  const [provider, setProvider] = useState<AgentProviderChoice>("codex");
  const [contexts, setContexts] = useState<AgentContextAttachment[]>([
    "current_diff",
  ]);
  const [ctxMenuOpen, setCtxMenuOpen] = useState(false);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [translateOpen, setTranslateOpen] = useState(false);
  const [translateSource, setTranslateSource] = useState("");
  const [translateTarget, setTranslateTarget] = useState<TranslateTargetKind>(
    protocol === "github_pr" ? "github_pr_summary" : "mailing_list72_col",
  );
  const [translationSuggestion, setTranslationSuggestion] =
    useState<TranslateDraftResponse | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const suggestionsKey = queryKeys.agentSuggestions(itemId, revision);

  const providersQuery = useQuery({
    queryKey: queryKeys.agentProviders,
    queryFn: () => apiClient.listAgentProviders(),
    enabled: authenticated,
    staleTime: 30_000,
    retry: false,
  });

  const providerStatusById = useMemo(() => {
    const map = new Map<AgentProviderChoice, ProviderStatusDto>();
    for (const status of providersQuery.data?.providers ?? []) {
      map.set(status.kind, status);
    }
    return map;
  }, [providersQuery.data?.providers]);

  const selectedProviderStatus = providerStatusById.get(provider);
  const selectedStatusBadge = providerStatusBadge(selectedProviderStatus);

  const suggestionsQuery = useQuery({
    queryKey: suggestionsKey,
    queryFn: () => apiClient.listAgentSuggestions(itemId, revision),
    enabled: authenticated && itemId.length > 0 && revision.length > 0,
  });

  const comments: AgentReviewCommentDto[] = useMemo(
    () => suggestionsQuery.data?.comments ?? [],
    [suggestionsQuery.data?.comments],
  );
  const buildNotes: AgentBuildNoteDto[] = useMemo(
    () => suggestionsQuery.data?.build_notes ?? [],
    [suggestionsQuery.data?.build_notes],
  );
  const activeRun = useMemo(
    () =>
      (suggestionsQuery.data?.active_runs ?? []).find((r) => isRunActive(r)) ??
      null,
    [suggestionsQuery.data?.active_runs],
  );

  const startRunMutation = useMutation({
    mutationFn: (trimmedPrompt: string) =>
      apiClient.startAgentRun(itemId, {
        prompt: trimmedPrompt,
        provider,
        contexts,
        revision,
      }),
    onSuccess: (run) => {
      setErrorMessage(null);
      setPrompt("");
      setCtxMenuOpen(false);
      setSheetOpen(true);
      setAgentLiveProgress(itemId, {
        runId: run.run_id,
        revision: run.revision,
        stage: run.stage,
        message: run.progress_message,
      });
      void queryClient.invalidateQueries({ queryKey: suggestionsKey });
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : "启动 Coding Agent 失败";
      setErrorMessage(msg);
      notifyError(msg);
    },
  });

  const stopRunMutation = useMutation({
    mutationFn: (runId: string) => apiClient.stopAgentRun(runId),
    onSuccess: (_data, stoppedRunId) => {
      clearAgentLiveProgress(itemId, stoppedRunId);
      notifyInfo("已停止 Coding Agent");
      void queryClient.invalidateQueries({ queryKey: suggestionsKey });
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : "停止 Coding Agent 失败";
      setErrorMessage(msg);
      notifyError(msg);
    },
  });

  const decisionMutation = useMutation({
    mutationFn: ({
      suggestionId,
      decision,
    }: {
      suggestionId: string;
      decision: AgentSuggestionDecision;
      comment: AgentReviewCommentDto;
    }) => apiClient.updateAgentSuggestionDecision(suggestionId, { decision }),
    onSuccess: (res, vars) => {
      setErrorMessage(null);
      const marginStore = useMarginStore.getState();
      const scope = marginScopeKey(vars.comment.item_id, vars.comment.revision);
      if (res.decision === "adopt") {
        marginStore.adoptSuggestion(agentCommentToMarginSuggestion(vars.comment));
      } else {
        const existingDraft = (marginStore.draftsByScope[scope] ?? []).find(
          (d) => d.sourceSuggestionId === vars.comment.suggestion_id,
        );
        if (existingDraft) {
          marginStore.returnDraftToMargin(scope, existingDraft.id);
        }
        if (res.decision === "dismiss") {
          marginStore.dismissSuggestion(scope, vars.comment.suggestion_id);
        } else if (res.decision === "restore") {
          marginStore.undismissSuggestion(scope, vars.comment.suggestion_id);
        }
      }
      queryClient.setQueryData(
        suggestionsKey,
        (old: typeof suggestionsQuery.data) => {
          if (!old) {
            return old;
          }
          return {
            ...old,
            comments: old.comments.map((c) =>
              c.suggestion_id === res.suggestion_id
                ? { ...c, status: res.status }
                : c,
            ),
          };
        },
      );
      void queryClient.invalidateQueries({ queryKey: suggestionsKey });
      const label =
        res.decision === "adopt"
          ? "已采纳建议到草稿"
          : res.decision === "dismiss"
            ? "已忽略该建议"
            : "已退回建议到待处理";
      notifySuccess(label);
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : "更新建议状态失败";
      setErrorMessage(msg);
      notifyError(msg);
    },
  });

  const translateMutation = useMutation({
    mutationFn: () =>
      apiClient.translateAgentDraft(itemId, {
        target: translateTarget,
        source_text: translateSource.trim(),
        provider,
      }),
    onSuccess: (res) => {
      setErrorMessage(null);
      setTranslationSuggestion(res);
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : "翻译建议生成失败";
      setErrorMessage(msg);
      notifyError(msg);
    },
  });

  const handleToggleContext = (ctx: AgentContextAttachment) => {
    setContexts((prev) =>
      prev.includes(ctx) ? prev.filter((item) => item !== ctx) : [...prev, ctx],
    );
  };

  const handleSubmit = () => {
    const trimmed = prompt.trim();
    if (!trimmed || startRunMutation.isPending || activeRun) {
      return;
    }
    startRunMutation.mutate(trimmed);
  };

  const matchedLiveProgress =
    activeRun && liveProgress && liveProgress.runId === activeRun.run_id
      ? liveProgress
      : null;

  const runningBanner = activeRun
    ? {
        runId: activeRun.run_id,
        stage: matchedLiveProgress?.stage ?? activeRun.stage,
        message: matchedLiveProgress?.message ?? activeRun.progress_message,
      }
    : liveProgress;

  const totalItems = comments.length + buildNotes.length;
  const openCount = comments.filter((c) => c.status === "open").length;

  return (
    <div
      data-testid="agent-bar"
      className="pointer-events-none absolute inset-x-0 bottom-5 z-30 flex flex-col items-center px-5"
    >
      {sheetOpen && (
        <section
          aria-label="Coding Agent 建议与构建观察"
          className="pointer-events-auto raycast-glass animate-pop w-full max-w-[680px] mb-2.5 rounded-[16px] overflow-hidden"
        >
          <div className="px-4 py-2.5 hairline-b flex items-center justify-between gap-2 text-[12px] bg-white/55">
            <div className="flex items-center gap-2 min-w-0">
              <span
                className={`w-[6px] h-[6px] rounded-full shrink-0 ${
                  runningBanner
                    ? "bg-[#0071E3] animate-pulse"
                    : (selectedStatusBadge?.dotClass ?? "bg-[#34C759]")
                }`}
              />
              <span className="font-medium text-[#1D1D1F] truncate">
                {providerDisplayName(provider)} · 本地 Coding Agent
              </span>
              {selectedStatusBadge && (
                <span
                  title={selectedStatusBadge.title}
                  className="text-[11px] text-[#6E6E73] bg-black/[0.05] px-1.5 py-0.5 rounded-full truncate max-w-[200px]"
                >
                  {selectedStatusBadge.label}
                </span>
              )}
              {totalItems > 0 && (
                <span className="text-[11px] text-[#6E6E73] bg-black/[0.05] px-1.5 py-0.5 rounded-full">
                  {openCount} 条待处理 / {totalItems} 项
                </span>
              )}
            </div>
            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                className={`flex items-center gap-1 px-2 py-0.5 rounded-[6px] text-[11.5px] font-medium transition-colors cursor-pointer ${
                  translateOpen
                    ? "bg-[#0071E3]/10 text-[#0058B3]"
                    : "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04]"
                }`}
                onClick={() => setTranslateOpen((prev) => !prev)}
              >
                <Languages className="w-3 h-3" />
                <span>翻译辅助</span>
              </button>
              <button
                type="button"
                aria-label="收起 Agent 面板"
                className="text-[#86868B] hover:text-[#1D1D1F] p-1 rounded-[5px] hover:bg-black/[0.04] transition-colors cursor-pointer"
                onClick={() => setSheetOpen(false)}
              >
                <ChevronDown className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>

          <div className="max-h-[300px] overflow-y-auto px-4 py-3 space-y-3 text-[12.5px]">
            {errorMessage && (
              <div
                role="alert"
                className="rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 px-3 py-2 text-[12px] text-[#7C1D24] flex items-center justify-between gap-2"
              >
                <span>{errorMessage}</span>
                <button
                  type="button"
                  aria-label="关闭错误提示"
                  className="text-[#7C1D24]/70 hover:text-[#7C1D24] cursor-pointer"
                  onClick={() => setErrorMessage(null)}
                >
                  <X className="w-3.5 h-3.5" />
                </button>
              </div>
            )}

            {translateOpen && (
              <div className="rounded-[10px] border border-black/[0.08] bg-white/90 p-3 space-y-2.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-medium text-[#1D1D1F]">
                    译文建议（不锁定手动编辑）
                  </span>
                  <select
                    aria-label="翻译目标格式"
                    value={translateTarget}
                    onChange={(e) => {
                      const next = e.target.value;
                      if (
                        next === "mailing_list72_col" ||
                        next === "github_pr_summary"
                      ) {
                        setTranslateTarget(next);
                      }
                    }}
                    className="text-[11.5px] bg-[#F5F5F7] rounded-[6px] px-2 py-1 text-[#1D1D1F] outline-none cursor-pointer"
                  >
                    <option value="mailing_list72_col">
                      Translate to 72-col English
                    </option>
                    <option value="github_pr_summary">PR Summary</option>
                  </select>
                </div>

                <textarea
                  aria-label="待翻译草稿"
                  rows={3}
                  value={translateSource}
                  onChange={(e) => setTranslateSource(e.target.value)}
                  placeholder="输入中文评审意见或回复草稿，可随时手动编辑…"
                  className="w-full rounded-[8px] border border-black/[0.1] bg-white px-2.5 py-2 text-[12px] text-[#1D1D1F] outline-none focus:border-[#0071E3] resize-y"
                />

                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={
                      !translateSource.trim() || translateMutation.isPending
                    }
                    className="px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium bg-[#1D1D1F] text-white hover:bg-[#0071E3] disabled:opacity-50 transition-colors cursor-pointer"
                    onClick={() => translateMutation.mutate()}
                  >
                    {translateMutation.isPending ? "生成中…" : "生成译文建议"}
                  </button>
                </div>

                {translationSuggestion && (
                  <div className="rounded-[8px] bg-[#F7F7F9] border border-black/[0.06] p-2.5 space-y-2">
                    <div className="flex items-center justify-between text-[11px] text-[#6E6E73]">
                      <span>
                        建议译文 · {translationSuggestion.provider}
                        {translationSuggestion.used_fallback ? " · 回退草稿" : ""}
                      </span>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          className="text-[#0071E3] font-medium hover:underline cursor-pointer"
                          onClick={() => {
                            setTranslateSource(
                              translationSuggestion.suggested_text,
                            );
                            setTranslationSuggestion(null);
                          }}
                        >
                          应用到编辑框
                        </button>
                        <button
                          type="button"
                          className="text-[#86868B] hover:text-[#1D1D1F] cursor-pointer"
                          onClick={() => setTranslationSuggestion(null)}
                        >
                          丢弃
                        </button>
                      </div>
                    </div>
                    <pre className="font-mono-code text-[11.5px] text-[#1D1D1F] whitespace-pre-wrap break-words leading-[1.55]">
                      {translationSuggestion.suggested_text}
                    </pre>
                    {translationSuggestion.warnings &&
                      translationSuggestion.warnings.length > 0 && (
                        <p className="text-[11px] text-[#8A4B00]">
                          {translationSuggestion.warnings.join(" ")}
                        </p>
                      )}
                  </div>
                )}
              </div>
            )}

            {comments.length === 0 && buildNotes.length === 0 ? (
              <p className="text-[12px] text-[#6E6E73] py-2 text-center">
                暂无 AI 评审建议或构建观察。输入指令即可在隔离 Worktree 中启动本地 Agent。
              </p>
            ) : (
              <div className="space-y-2.5">
                {comments.map((comment) => (
                  <article
                    key={comment.suggestion_id}
                    className="rounded-[10px] border border-black/[0.08] bg-white/95 p-3 space-y-1.5"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                        <span
                          className={`px-1.5 py-0.5 rounded-[4px] border text-[10.5px] font-medium ${severityBadgeClass(
                            comment.severity,
                          )}`}
                        >
                          {severityLabel(comment.severity)}
                        </span>
                        <span className="font-medium text-[#1D1D1F] truncate">
                          {comment.title}
                        </span>
                        <span className="font-mono-code text-[11px] text-[#6E6E73]">
                          {comment.file_path}:{comment.line_start}
                          {comment.line_end > comment.line_start
                            ? `-${comment.line_end}`
                            : ""}
                        </span>
                      </div>
                      <span className="text-[10.5px] text-[#86868B] shrink-0">
                        {comment.provider} · {statusLabel(comment.status)}
                      </span>
                    </div>

                    <p className="text-[12px] text-[#424245] leading-[1.5]">
                      {comment.body}
                    </p>
                    <pre className="rounded-[6px] bg-[#F7F7F9] px-2.5 py-1.5 font-mono-code text-[11px] text-[#1D1D1F] whitespace-pre-wrap break-words">
                      {comment.suggested_comment}
                    </pre>

                    <div className="flex items-center justify-end gap-1.5 pt-0.5">
                      {(() => {
                        if (comment.status === "submitted") return null;
                        const isMutatingThis =
                          decisionMutation.isPending &&
                          decisionMutation.variables?.suggestionId ===
                            comment.suggestion_id;
                        return comment.status === "open" ? (
                          <>
                            <button
                              type="button"
                              disabled={isMutatingThis}
                              className="px-2 py-0.5 rounded-[5px] text-[11.5px] font-medium bg-[#0071E3] text-white hover:bg-[#005BB5] disabled:opacity-50 cursor-pointer"
                              onClick={() =>
                                decisionMutation.mutate({
                                  suggestionId: comment.suggestion_id,
                                  decision: "adopt",
                                  comment,
                                })
                              }
                            >
                              采纳到草稿
                            </button>
                            <button
                              type="button"
                              disabled={isMutatingThis}
                              className="px-2 py-0.5 rounded-[5px] text-[11.5px] font-medium bg-black/[0.05] text-[#424245] hover:bg-black/[0.1] disabled:opacity-50 cursor-pointer"
                              onClick={() =>
                                decisionMutation.mutate({
                                  suggestionId: comment.suggestion_id,
                                  decision: "dismiss",
                                  comment,
                                })
                              }
                            >
                              忽略
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            disabled={isMutatingThis}
                            className="flex items-center gap-1 px-2 py-0.5 rounded-[5px] text-[11.5px] font-medium bg-black/[0.05] text-[#424245] hover:bg-black/[0.1] disabled:opacity-50 cursor-pointer"
                            onClick={() =>
                              decisionMutation.mutate({
                                suggestionId: comment.suggestion_id,
                                decision: "restore",
                                comment,
                              })
                            }
                          >
                            <RotateCcw className="w-3 h-3" />
                            <span>退回</span>
                          </button>
                        );
                      })()}
                    </div>
                  </article>
                ))}

                {buildNotes.map((note) => (
                  <article
                    key={note.note_id}
                    className="rounded-[10px] border border-[#FF9500]/30 bg-[#FFFBF2] p-3 space-y-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5 min-w-0">
                        <ShieldAlert className="w-3.5 h-3.5 text-[#8A4B00] shrink-0" />
                        <span className="font-medium text-[#1D1D1F] truncate">
                          {note.summary}
                        </span>
                      </div>
                      <span className="px-1.5 py-0.5 rounded-[4px] bg-[#FF9500]/15 text-[#8A4B00] text-[10.5px] font-medium shrink-0">
                        {note.source} · 未获 Tested-by 资格
                      </span>
                    </div>
                    <p className="font-mono-code text-[11px] text-[#424245]">
                      $ {note.command}
                      {note.exit_code !== undefined
                        ? ` (exit ${note.exit_code})`
                        : ""}
                    </p>
                    {note.notes && (
                      <p className="text-[11.5px] text-[#6E6E73]">
                        {note.notes}
                      </p>
                    )}
                  </article>
                ))}
              </div>
            )}
          </div>
        </section>
      )}

      {ctxMenuOpen && (
        <div
          role="region"
          aria-label="附加给 Agent 的上下文"
          className="pointer-events-auto raycast-glass animate-pop w-full max-w-[680px] mb-2 rounded-[12px] px-3 py-2 flex flex-wrap items-center gap-1.5 text-[12px]"
        >
          <span className="text-[#86868B] mr-1">附加给 Agent 的上下文：</span>
          {CONTEXT_OPTIONS.map((option) => {
            const selected = contexts.includes(option.id);
            return (
              <button
                key={option.id}
                type="button"
                aria-pressed={selected}
                onClick={() => handleToggleContext(option.id)}
                className={`px-2.5 py-1 rounded-full transition-colors cursor-pointer ${
                  selected
                    ? "bg-[#0071E3]/[0.12] text-[#0058B3] font-medium"
                    : "bg-black/[0.04] text-[#424245] hover:bg-black/[0.08]"
                }`}
              >
                {selected ? `✓ ${option.label}` : `+ ${option.label}`}
              </button>
            );
          })}
        </div>
      )}

      {runningBanner && (
        <div
          role="status"
          aria-live="polite"
          className="pointer-events-auto raycast-glass animate-pop w-full max-w-[680px] mb-2 rounded-[12px] px-4 py-2.5 flex items-center justify-between gap-3 text-[12.5px]"
        >
          <div className="flex items-center gap-2.5 min-w-0">
            <Loader2 className="w-3.5 h-3.5 text-[#0071E3] animate-spin shrink-0" />
            <span className="text-[#1D1D1F] font-medium truncate">
              {runningBanner.message || `${runningBanner.stage}…`}
            </span>
          </div>
          <div className="flex items-center gap-2.5 shrink-0">
            <span className="font-mono-code text-[11px] text-[#86868B]">
              {runningBanner.stage}
            </span>
            <button
              type="button"
              disabled={stopRunMutation.isPending}
              className="flex items-center gap-1 px-2 py-0.5 rounded-[5px] text-[11.5px] font-medium text-[#CF222E] bg-[#FFF3F2] hover:bg-[#FFE3E1] disabled:opacity-50 transition-colors cursor-pointer"
              onClick={() => stopRunMutation.mutate(runningBanner.runId)}
            >
              <Square className="w-2.5 h-2.5 fill-current" />
              <span>停止</span>
            </button>
          </div>
        </div>
      )}

      <div className="pointer-events-auto raycast-glass w-full max-w-[680px] rounded-full px-2.5 py-2 flex items-center gap-2">
        <button
          type="button"
          aria-label="附加上下文"
          aria-expanded={ctxMenuOpen}
          className="w-8 h-8 rounded-full flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors shrink-0 cursor-pointer"
          title="附加 Diff / Worktree 上下文"
          onClick={() => setCtxMenuOpen((prev) => !prev)}
        >
          <Plus className="w-4 h-4" />
        </button>

        <input
          type="text"
          aria-label="Coding Agent 指令输入"
          autoComplete="off"
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              handleSubmit();
            }
          }}
          placeholder="让 Coding Agent 检查补丁、复现测试或修改草稿…"
          className="flex-1 min-w-0 bg-transparent text-[13.5px] text-[#1D1D1F] placeholder-[#86868B] outline-none px-1"
        />

        <button
          type="button"
          aria-label="打开翻译辅助"
          className="w-7 h-7 rounded-full flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors shrink-0 cursor-pointer"
          title="Translate to 72-col English / PR Summary"
          onClick={() => {
            setSheetOpen(true);
            setTranslateOpen(true);
          }}
        >
          <Languages className="w-3.5 h-3.5" />
        </button>

        {totalItems > 0 && (
          <button
            type="button"
            aria-label={sheetOpen ? "收起 Agent 建议" : "展开 Agent 建议"}
            className="flex items-center gap-1 px-2 py-1 rounded-full text-[11.5px] font-medium text-[#0058B3] bg-[#0071E3]/[0.09] hover:bg-[#0071E3]/[0.15] shrink-0 transition-colors cursor-pointer"
            onClick={() => setSheetOpen((prev) => !prev)}
          >
            <Sparkles className="w-3 h-3" />
            <span>{totalItems}</span>
            {sheetOpen ? (
              <ChevronDown className="w-3 h-3" />
            ) : (
              <ChevronUp className="w-3 h-3" />
            )}
          </button>
        )}

        <div className="relative shrink-0">
          <select
            aria-label="选择 Coding Agent Provider"
            value={provider}
            onChange={(e) => {
              const val = e.target.value;
              if (
                val === "codex" ||
                val === "omp" ||
                val === "agy" ||
                val === "generic_acp" ||
                val === "ensemble"
              ) {
                setProvider(val);
              }
            }}
            className="text-[12.5px] font-medium text-[#424245] hover:text-[#1D1D1F] bg-transparent hover:bg-black/[0.04] rounded-full pl-2.5 pr-6 py-1.5 outline-none cursor-pointer transition-colors appearance-none"
          >
            {PROVIDER_OPTIONS.map((opt) => {
              const status = providerStatusById.get(opt.id);
              const badge = providerStatusBadge(status);
              return (
                <option
                  key={opt.id}
                  value={opt.id}
                  title={badge?.title ?? opt.label}
                >
                  {opt.label}
                  {badge?.suffix ?? ""}
                </option>
              );
            })}
          </select>
          <ChevronDown className="w-3.5 h-3.5 text-[#86868B] pointer-events-none absolute right-2 top-1/2 -translate-y-1/2" />
        </div>

        <button
          type="button"
          aria-label="发送给 Coding Agent"
          disabled={!prompt.trim() || startRunMutation.isPending || Boolean(activeRun)}
          className="w-8 h-8 rounded-full bg-[#1D1D1F] hover:bg-[#0071E3] disabled:opacity-45 text-white flex items-center justify-center transition-colors shrink-0 active:scale-95 cursor-pointer"
          title="发送给 Coding Agent"
          onClick={handleSubmit}
        >
          <ArrowUp className="w-4 h-4" />
        </button>
      </div>
    </div>
  );
}
