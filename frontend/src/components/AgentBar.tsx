import { tr, currentLocale } from "../i18n";
import { SubmittedComment } from "./SubmittedComment";
import { useAgentConversation } from "../store/useAgentConversation";
import { ExternalLink } from "lucide-react";
import { AdoptSuggestionButton } from "./AdoptSuggestionButton";
import { agentPhase, conversation } from "../utils/agentConversation";
import { AgentHistory } from "./AgentHistory";
import { SuggestionText } from "./SuggestionText";
import { ReviewText } from "./ReviewText";
import { ReviewEditor } from "./ReviewEditor";
import { useImperativeHandle, useRef, useLayoutEffect, useMemo, useState, type ReactNode, type Ref } from "react";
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
  VerificationRunDto,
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

export interface AgentBarHandle {
  expand: () => void;
  collapse: () => void;
}

interface AgentBarProps {
  ref?: Ref<AgentBarHandle>;
  buildRuns?: readonly VerificationRunDto[];
  minimized?: boolean;
  modeSwitch?: ReactNode;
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

const SESSION_COMMANDS = ["/new", "/resume", "/history", "/help"];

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
      suffix: isUnconfigured ? tr(" (未配置)") : tr(" (未安装)"),
      label: isUnconfigured ? tr("未配置") : tr("未安装"),
      dotClass: "bg-[#86868B]",
      title: detail,
    };
  }
  if (!status.acp_capable) {
    return {
      suffix: tr(" (不可用)"),
      label: tr("ACP 不可用"),
      dotClass: "bg-[#CF222E]",
      title: detail,
    };
  }
  if (status.kind === "omp" && status.auth_state === "unknown") {
    return {
      suffix: tr(" (登录状态未知)"),
      label: tr("登录状态未知"),
      dotClass: "bg-[#86868B]",
      title: detail,
    };
  }
  if (status.auth_state === "unauthenticated") {
    return {
      suffix: tr(" (未登录)"),
      label: tr("未登录"),
      dotClass: "bg-[#FF9500]",
      title: detail,
    };
  }
  return {
    suffix: "",
    label: status.kind === "codex" ? (status.auth_state === "authenticated" ? tr("CLI 已登录") : tr("登录状态未知")) : status.version ? tr("就绪 · {0}", status.version) : tr("就绪"),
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
      return tr("高");
    case "medium":
      return tr("中");
    case "note":
      return tr("提示");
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
      return tr("本地建议 · 未发布");
    case "submitted":
      return tr("已发布");
    case "adopted":
      return tr("已采纳到草稿 · 未发布");
    case "dismissed":
      return tr("已忽略");
  }
}

function isRunActive(run: AgentRunDto): boolean {
  return run.status === "pending" || run.status === "running";
}

export function AgentBar({ ref, buildRuns = [], itemId, revision, protocol, minimized = false, modeSwitch }: AgentBarProps) {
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

  const [collapsed, setCollapsed] = useState(Boolean(modeSwitch));
  const [prompt, setPrompt] = useState("");
  const [chosenProvider, setProvider] = useState<AgentProviderChoice>("codex");
  const [chosenContexts, setContexts] = useState<AgentContextAttachment[]>();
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

  const suggestionsQuery = useQuery({
    queryKey: suggestionsKey,
    queryFn: () => apiClient.listAgentSuggestions(itemId, revision),
    enabled: authenticated && itemId.length > 0 && revision.length > 0,
    refetchInterval: (query) => query.state.data?.active_runs.some(isRunActive) ? 2000 : false,
  });

  const allComments: AgentReviewCommentDto[] = useMemo(
    () => suggestionsQuery.data?.comments ?? [],
    [suggestionsQuery.data?.comments],
  );
  const allNotes: AgentBuildNoteDto[] = useMemo(
    () => [...(suggestionsQuery.data?.build_notes ?? [])].sort((a, b) => b.created_at - a.created_at),
    [suggestionsQuery.data?.build_notes],
  );
  const { runs, leaf, turns, inSession, selectRun } = useAgentConversation(
    itemId, revision, suggestionsQuery.data?.active_runs,
  );
  const activeRun = runs.find(isRunActive);
  // On reload the daemon can already be waiting for a long build. Restore
  // the task from the run snapshot without replacing a newer Ninja counter.
  useLayoutEffect(() => {
    if (!suggestionsQuery.isFetchedAfterMount) return;
    const live = useUiStore.getState().agentLiveProgress[itemId];
    if (live && runs.some(run => run.run_id === live.runId && !isRunActive(run))) {
      clearAgentLiveProgress(itemId, live.runId);
    }
    if (!activeRun || useUiStore.getState().agentLiveProgress[itemId]) return;
    const stage = activeRun.stage === "initializing" && activeRun.session_mode
      ? (activeRun.response ? "streaming" : "thinking") : activeRun.stage;
    setAgentLiveProgress(itemId, {
      runId: activeRun.run_id, revision, stage, message: activeRun.progress_message,
    });
  }, [activeRun, runs, itemId, revision, suggestionsQuery.isFetchedAfterMount, clearAgentLiveProgress, setAgentLiveProgress]);
  const [panel, setPanel] = useState<"chat" | "history" | "help">("chat");
  const sheet = useRef<HTMLElement>(null);
  const shell = useRef<HTMLDivElement>(null);
  const provider = leaf?.provider ?? chosenProvider;
  const contexts: AgentContextAttachment[] = chosenContexts ?? leaf?.contexts ?? ["current_diff"];
  const selectedProviderStatus = providerStatusById.get(provider);
  const selectedStatusBadge = providerStatusBadge(selectedProviderStatus);

  const parent = [...turns].reverse().find(r => r.status === "completed");
  const parents = new Set(runs.map(r => r.parent_run_id));
  const sessions = runs.filter(r => !parents.has(r.run_id));

  function switchSession(run?: AgentRunDto) {
    const { pendingCodeJump, clearPendingCodeJump } = useUiStore.getState();
    const anchor = pendingCodeJump?.anchor;
    if (anchor?.suggestionId && anchor.itemId === itemId && anchor.revision === revision &&
        run?.run_id !== leaf?.run_id) {
      clearPendingCodeJump();
    }
    selectRun(run?.run_id ?? null);
    setProvider(run?.provider ?? provider);
    setContexts(run?.contexts ?? ["current_diff"]);
    setSheetOpen(true);
    setPanel("chat");
    setCollapsed(false);
    setErrorMessage(null);
    requestAnimationFrame(() => shell.current?.querySelector<HTMLElement>("[data-agent-prompt] textarea")?.focus({preventScroll:true}));
  }
  // Limit scrolling to the conversation pane. Keep the disclosure in view
  // even if the evidence is longer than the available height.
  function revealEvidence(details: HTMLDetailsElement) {
    const pane = sheet.current;
    const card = details.closest("article");
    if (!pane || !card) return;
    const bounds = pane.getBoundingClientRect();
    const overflow = card.getBoundingClientRect().bottom - bounds.bottom + 8;
    const header = pane.firstElementChild?.getBoundingClientRect().bottom ?? bounds.top;
    const available = details.getBoundingClientRect().top - header - 8;
    if (overflow > 0 && available > 0) pane.scrollTop += Math.min(overflow, available);
  }
  const [reading, setReading] = useState(false);
  const followOutput = useRef(true);
  function followTail(follow: boolean) {
    followOutput.current = follow;
    setReading(!follow);
  }
  useLayoutEffect(() => {
    followTail(true);
  }, [leaf?.run_id, sheetOpen, panel]);
  useLayoutEffect(() => {
    const el = sheet.current;
    if (el && followOutput.current) el.scrollTop = panel === "chat" ? el.scrollHeight : 0;
  }, [leaf?.run_id, leaf?.response, leaf?.timeline, leaf?.activity, leaf?.status, sheetOpen, panel]);
  const currentProgress = runs.some(r => r.run_id === liveProgress?.runId && !isRunActive(r))
    ? null : liveProgress;

  const startRunMutation = useMutation({
    mutationFn: (trimmedPrompt: string) =>
      apiClient.startAgentRun(itemId, {
        prompt: trimmedPrompt,
        parent_run_id: parent?.run_id,
        provider,
        contexts,
        revision,
      }),
    onSuccess: (run) => {
      setErrorMessage(null);
      selectRun(run.run_id);
      setPanel("chat");
      setPrompt(value => value.trim() === run.prompt ? "" : value);
      setCtxMenuOpen(false);
      setSheetOpen(true);
      // The first WebSocket stage can arrive before the HTTP response.
      if (useUiStore.getState().agentLiveProgress[itemId]?.runId !== run.run_id) setAgentLiveProgress(itemId, {
        runId: run.run_id,
        revision: run.revision,
        stage: run.stage,
        message: run.progress_message,
      });
      void queryClient.invalidateQueries({ queryKey: suggestionsKey });
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : tr("启动 Coding Agent 失败");
      setErrorMessage(msg);
      setSheetOpen(true);
      notifyError(msg);
    },
  });

  const stopRunMutation = useMutation({
    mutationFn: (runId: string) => apiClient.stopAgentRun(runId),
    onSuccess: (_data, stoppedRunId) => {
      clearAgentLiveProgress(itemId, stoppedRunId);
      notifyInfo(tr("已停止 Coding Agent"));
      void queryClient.invalidateQueries({ queryKey: suggestionsKey });
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : tr("停止 Coding Agent 失败");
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
          ? tr("已采纳建议到草稿")
          : res.decision === "dismiss"
            ? tr("已忽略该建议")
            : tr("已退回建议到待处理");
      notifySuccess(label);
    },
    onError: (err) => {
      const msg = err instanceof Error ? err.message : tr("更新建议状态失败");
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
      const msg = err instanceof Error ? err.message : tr("翻译建议生成失败");
      setErrorMessage(msg);
      notifyError(msg);
    },
  });

  const handleToggleContext = (ctx: AgentContextAttachment) => {
    setContexts(contexts.includes(ctx) ? contexts.filter(item => item !== ctx) : [...contexts, ctx]);
  };

  const completions = prompt.startsWith("/") ? [...SESSION_COMMANDS, "/review", "/review --quick"].filter(cmd => cmd.startsWith(prompt)) : [];
  const handleSubmit = () => {
    const trimmed = prompt.trim();
    if (!trimmed || startRunMutation.isPending || activeRun || suggestionsQuery.isPending) {
      return;
    }
    if (SESSION_COMMANDS.includes(trimmed)) {
      setPrompt("");
      if (trimmed === "/new") switchSession();
      else {
        setSheetOpen(true);
        setPanel(trimmed === "/help" ? "help" : "history");
      }
      return;
    }
    if (provider === "codex" && selectedProviderStatus && !selectedProviderStatus.acp_capable) {
      setErrorMessage(tr("Codex 需要可用的 codex 和 codex-acp。请检查 PATH 并安装 @agentclientprotocol/codex-acp。"));
      setSheetOpen(true);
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
        stage: (matchedLiveProgress?.stage ?? activeRun.stage) === "initializing" && activeRun.session_mode
          ? (activeRun.response ? "streaming" : "thinking")
          : matchedLiveProgress?.stage ?? activeRun.stage,
        message: matchedLiveProgress?.message ?? activeRun.progress_message,
      }
    : currentProgress;

  const comments = allComments.filter(inSession);
  const buildNotes = allNotes.filter(inSession);
  const totalItems = comments.length + buildNotes.length;
  const publishedCount = comments.filter(c => c.status === "submitted").length;
  const draftCount = comments.filter(c => c.status === "adopted").length;
  const openCount = comments.filter(c => c.status === "open").length;

  function collapse() {
    setSheetOpen(false);
    setCtxMenuOpen(false);
    setCollapsed(true);
  }
  useImperativeHandle(ref, () => ({
    expand: () => setCollapsed(false),
    collapse,
  }));

  // Retain the prompt and live run controls when the PR editor owns the input area.
  if (minimized && !runningBanner) return null;
  const conversationToggle = (totalItems > 0 || runs.length > 0) && (
    <button
      type="button"
      aria-label={sheetOpen ? tr("收起 Agent 建议") : tr("展开 Agent 建议")}
      className="flex items-center gap-1 px-2 py-1 rounded-full text-[11.5px] font-medium text-[#0058B3] bg-[#0071E3]/[0.09] hover:bg-[#0071E3]/[0.15] shrink-0 transition-colors cursor-pointer"
      onClick={() => { setCollapsed(false); setSheetOpen((prev) => !prev); }}
    >
      <Sparkles className="w-3 h-3" />
      <span>{runs.length ? (parent ? tr("继续会话") : tr("会话")) : totalItems}</span>
      {sheetOpen ? (
        <ChevronDown className="w-3 h-3" />
      ) : (
        <ChevronUp className="w-3 h-3" />
      )}
    </button>
  );
  const controls = (
    <>
      <button
        type="button"
        aria-label={tr("附加上下文")}
        aria-expanded={ctxMenuOpen}
        className="w-8 h-8 rounded-full flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors shrink-0 cursor-pointer"
        title={tr("附加 Diff / Worktree 上下文")}
        onClick={() => setCtxMenuOpen((prev) => !prev)}
      >
        <Plus className="w-4 h-4" />
      </button>

      <button
        type="button"
        aria-label={tr("打开翻译辅助")}
        className="w-7 h-7 rounded-full flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors shrink-0 cursor-pointer"
        title="Translate to 72-col English / PR Summary"
        onClick={() => {
          setSheetOpen(true);
          setTranslateOpen(true);
        }}
      >
        <Languages className="w-3.5 h-3.5" />
      </button>

      {conversationToggle}

      <div className="relative shrink-0 ml-auto rounded-full bg-black/[0.045] [&>select]:[field-sizing:content]">
        <select
          aria-label={tr("选择 Coding Agent Provider")}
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
              selectRun(null);
              setContexts(contexts);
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

      <button type="button" aria-label={tr("收起")} title={tr("收起")}
        className="rounded-full p-1.5 text-[#62626B] hover:bg-black/5"
        onClick={collapse}>
        <ChevronDown size={16} />
      </button>
      <button
        type="button"
        aria-label={tr("发送给 Coding Agent")}
        disabled={!prompt.trim() || startRunMutation.isPending || Boolean(activeRun) || suggestionsQuery.isPending}
        className="w-8 h-8 rounded-full bg-[#1D1D1F] hover:bg-[#0071E3] disabled:opacity-45 text-white flex items-center justify-center transition-colors shrink-0 active:scale-95 cursor-pointer"
        title={tr("发送给 Coding Agent")}
        onClick={handleSubmit}
      >
        <ArrowUp className="w-4 h-4" />
      </button>
    </>
  );
  return (
    <div
      ref={shell}
      data-testid="agent-bar"
      className="pointer-events-none flex min-h-0 max-h-[62vh] flex-col items-center [&>*]:pointer-events-auto [&>div]:shrink-0"
    >
      {!minimized && sheetOpen && (
        <section
          ref={sheet}
          onScroll={e => {
            const el = e.currentTarget;
            followTail(el.scrollHeight - el.clientHeight - el.scrollTop < 40);
          }}
          aria-label={tr("Coding Agent 建议与构建观察")}
          className="agent-transcript raycast-glass discussion-composer animate-pop w-full max-w-[824px] mb-2.5 rounded-[16px] min-h-0 overflow-y-auto overscroll-contain"
        >
          <div className="sticky top-0 z-10 px-4 py-2.5 hairline-b flex items-center justify-between gap-2 text-[12px] bg-white">
            <div className="flex items-center gap-2 min-w-0">
              <span
                className={`w-[6px] h-[6px] rounded-full shrink-0 ${
                  runningBanner
                    ? "bg-[#0071E3] animate-pulse"
                    : (selectedStatusBadge?.dotClass ?? "bg-[#34C759]")
                }`}
              />
              <span className="font-medium text-[#1D1D1F] truncate">
                {providerDisplayName(provider)} {tr("· 本地 Coding Agent")}
              </span>
              {selectedStatusBadge && (
                <span
                  title={selectedStatusBadge.title}
                  className="text-[11px] text-[#6E6E73] bg-black/[0.05] px-1.5 py-0.5 rounded-full truncate max-w-[200px]"
                >
                  {selectedStatusBadge.label}
                </span>
              )}
              {panel === "chat" && leaf && <span className="shrink-0 text-[#62626B] text-ui-sm" title={tr("优先恢复原生会话，无法恢复时带入最近八轮公开问答")}>{turns.length} {tr("轮")}</span>}
              {panel === "chat" && totalItems > 0 && (
                <span className="text-[11px] text-[#6E6E73] bg-black/[0.05] px-1.5 py-0.5 rounded-full">
                  {[
                    openCount > 0 && tr("{0} 条待处理", openCount),
                    draftCount > 0 && tr("{0} 条草稿", draftCount),
                    comments.length > 0 && tr("已发布 {0} 条", publishedCount),
                    buildNotes.length > 0 && tr("{0} 条构建观察", buildNotes.length),
                  ].filter(Boolean).join(" · ")}
                </span>
              )}
            </div>
            <div className="flex items-center gap-1.5 shrink-0">
              {reading && panel === "chat" && <button type="button" className="text-ui-sm text-[#0062C4]" onClick={() => {
                followTail(true);
                if (sheet.current) sheet.current.scrollTop = sheet.current.scrollHeight;
              }}>{tr("跳至最新")}</button>}
              <button type="button" className="text-ui-sm text-[#0062C4] px-1" onClick={() => setPanel(panel === "chat" ? "history" : "chat")}>{panel === "chat" ? tr("历史会话") : tr("返回会话")}</button>
              <button type="button" className="text-ui-sm text-[#0062C4] px-1 disabled:opacity-40" disabled={Boolean(activeRun || startRunMutation.isPending)} onClick={() => switchSession()}>{tr("新会话")}</button>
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
                <span>{tr("翻译辅助")}</span>
              </button>
              <button
                type="button"
                aria-label={tr("收起 Agent 面板")}
                className="text-[#86868B] hover:text-[#1D1D1F] p-1 rounded-[5px] hover:bg-black/[0.04] transition-colors cursor-pointer"
                onClick={() => setSheetOpen(false)}
              >
                <ChevronDown className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>

          <div className="px-4 py-3 space-y-3 text-[12.5px]">
            {errorMessage && (
              <div
                role="alert"
                className="rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 px-3 py-2 text-[12px] text-[#7C1D24] flex items-center justify-between gap-2"
              >
                <span>{errorMessage}</span>
                <button
                  type="button"
                  aria-label={tr("关闭错误提示")}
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
                    {tr("译文建议（不锁定手动编辑）")}
                  </span>
                  <select
                    aria-label={tr("翻译目标格式")}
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
                  aria-label={tr("待翻译草稿")}
                  rows={3}
                  value={translateSource}
                  onChange={(e) => setTranslateSource(e.target.value)}
                  placeholder={tr("输入中文评审意见或回复草稿，可随时手动编辑…")}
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
                    {translateMutation.isPending ? tr("生成中…") : tr("生成译文建议")}
                  </button>
                </div>

                {translationSuggestion && (
                  <div className="rounded-[8px] bg-[#F7F7F9] border border-black/[0.06] p-2.5 space-y-2">
                    <div className="flex items-center justify-between text-[11px] text-[#6E6E73]">
                      <span>
                        {tr("建议译文 ·")} {translationSuggestion.provider}
                        {translationSuggestion.used_fallback ? tr(" · 回退草稿") : ""}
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
                          {tr("应用到编辑框")}
                        </button>
                        <button
                          type="button"
                          className="text-[#86868B] hover:text-[#1D1D1F] cursor-pointer"
                          onClick={() => setTranslationSuggestion(null)}
                        >
                          {tr("丢弃")}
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

            {panel === "help" && <div className="space-y-2 p-3 text-ui-sm"><p>{tr("/review 独立评审当前版本，自动准备工作树并运行验证")}</p><p>{tr("/review --quick 仅静态评审")}</p><p>{tr("/new 新建会话")}</p><p>{tr("/resume 或 /history 切换历史会话")}</p><p>{tr("/help 查看可用指令")}</p><p>{tr("追问优先恢复同一版本的原生会话。旧版记录、历史分支或缓存失效时，最多带入最近八轮公开问答。新会话不带入之前的问答。")}</p></div>}
            {panel === "history" && <div className="divide-y divide-black/5">
              {!sessions.length && <p>{tr("此版本暂无会话")}</p>}
              {sessions.map(run => {
                const chain = conversation(runs, run);
                const selected = run.run_id === leaf?.run_id;
                return (
                  <button key={run.run_id} type="button" onClick={() => switchSession(run)}
                    aria-current={selected ? "true" : undefined}
                    className="flex items-center gap-3 w-full rounded-lg text-left py-2.5 px-3 text-ui-sm hover:bg-blue-50 aria-current:bg-blue-50">
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium" title={chain[0]?.prompt}>{chain[0]?.prompt}</span>
                      {chain.length > 1 && (
                        <span className="mt-1 block truncate text-[#62626B]" title={run.prompt}>
                          {run.session_mode === "history" ? tr("回放追问") : tr("最近提问")} · {run.prompt}
                        </span>
                      )}
                    </span>
                    <span className="shrink-0 text-right text-[#666672]">
                      {selected && <span className="mr-2 text-[#0062C4]">{tr("当前")}</span>}
                      {providerDisplayName(run.provider)} · {chain.length} {tr("轮")}
                      <time className="mt-1 block text-xs">{new Date(run.started_at * 1000).toLocaleString(currentLocale())}</time>
                    </span>
                  </button>
                );
              })}
            </div>}
            {panel === "chat" && !leaf && !activeRun && !errorMessage && runs.length > 0 && <p className="p-3 text-ui-sm text-[#62626B]">{tr("新会话 · 输入 /help 查看指令")}</p>}
            {panel === "chat" && leaf && (
              <AgentHistory reading={reading} pause={() => followTail(false)} builds={buildRuns} openLog={(id) => {
                  collapse();
                  useUiStore.getState().jumpToBuildStep(id, 0);
                }} comments={comments} runs={turns} follow={switchSession} disabled={Boolean(prompt || activeRun || startRunMutation.isPending)}
                restore={(run) => {
                  selectRun(run.parent_run_id ?? null);
                  setPrompt(run.prompt);
                  setProvider(run.provider);
                  setContexts(run.contexts);
                  setCollapsed(false);
                  setErrorMessage(null);
                }} />
            )}
            {panel === "chat" && (comments.length === 0 && buildNotes.length === 0 ? (
              !runs.length && !errorMessage && !runningBanner &&
              <p className="text-[12px] text-[#6E6E73] py-2 text-center">
                {tr("暂无 AI 评审建议或构建观察。输入指令即可在隔离 Worktree 中启动本地 Agent。")}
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
                        <div className="font-semibold text-ui text-[#1D1D1F] [overflow-wrap:anywhere]">
                          <ReviewText text={comment.title} />
                        </div>
                        <button type="button" className="font-mono-code text-ui-sm text-[#0062C4] hover:underline"
                          aria-label={tr("定位到 {0}:{1}", comment.file_path, comment.line_start)}
                          onClick={() => {
                            collapse();
                            useUiStore.getState().jumpToCodeAnchor({
                              suggestionId: comment.status === "open" ? comment.suggestion_id : undefined,
                              itemId: comment.item_id, revision: comment.revision, filePath: comment.file_path,
                              side: comment.side, startLine: comment.line_start, endLine: comment.line_end,
                            });
                          }}>
                          {comment.file_path}:{comment.line_start}
                          {comment.line_end > comment.line_start
                            ? `-${comment.line_end}`
                            : ""}
                        </button>
                      </div>
                      <span className={comment.status === "submitted"
                        ? "shrink-0 rounded-md bg-emerald-50 px-2 py-0.5 text-ui-sm text-emerald-800"
                        : "text-[10.5px] text-[#86868B] shrink-0"}>
                        {comment.provider} · {statusLabel(comment.status)}
                      </span>
                    </div>

                    {comment.status === "submitted" ? <SubmittedComment comment={comment} onExpand={revealEvidence} /> : (
                      <SuggestionText impact={comment.body} draft={comment.suggested_comment || comment.body} />
                    )}

                    <div className="flex items-center justify-end gap-1.5 pt-0.5">
                      {(() => {
                        if (comment.status === "submitted") {
                          const url = comment.submitted_url;
                          if (!url || !/^https:\/\/github\.com\/[^/?#]+\/[^/?#]+\/pull\/\d+#(?:discussion_r|pullrequestreview-)\d+$/.test(url)) {
                            return <span className="text-ui-sm text-[#62626B]">{tr("评论链接尚未同步")}</span>;
                          }
                          return <a href={url} target="_blank" rel="noopener noreferrer"
                            className="inline-flex items-center gap-1 text-ui-sm text-[#0062C4] hover:underline">
                            {url.includes("#discussion_r") ? tr("在 GitHub 查看原评论") : tr("在 GitHub 查看评审")}
                            <ExternalLink size={13} aria-hidden="true" />
                          </a>;
                        }
                        const isMutatingThis =
                          decisionMutation.isPending &&
                          decisionMutation.variables?.suggestionId ===
                            comment.suggestion_id;
                        return comment.status === "open" ? (
                          <>
                            <AdoptSuggestionButton
                              suggestion={agentCommentToMarginSuggestion(comment)}
                              disabled={isMutatingThis}
                              className="px-2 py-0.5 rounded-[5px] text-[11.5px] font-medium bg-[#0071E3] text-white hover:bg-[#005BB5] disabled:opacity-50 cursor-pointer"
                              onAdopt={() =>
                                decisionMutation.mutate({
                                  suggestionId: comment.suggestion_id,
                                  decision: "adopt",
                                  comment,
                                })
                              }
                            />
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
                              {tr("忽略")}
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
                            <span>{tr("退回")}</span>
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
                        <span className="font-medium text-[#1D1D1F] [overflow-wrap:anywhere]">
                          {note.summary}
                        </span>
                      </div>
                      <span className="px-1.5 py-0.5 rounded-[4px] bg-[#FF9500]/15 text-[#8A4B00] text-[10.5px] font-medium shrink-0">
                        {tr("Agent 观察 · 未获 Tested-by 资格")}
                      </span>
                    </div>
                    <details className="text-ui-sm text-[#62626B]">
                      <summary className="cursor-pointer">
                        {tr("查看命令 ·")} {note.provider} · {new Date(note.created_at * 1000).toLocaleString(currentLocale())}
                        {note.exit_code != null && tr(" · 退出码 {0}", note.exit_code)}
                      </summary>
                      <pre className="mt-2 whitespace-pre-wrap [overflow-wrap:anywhere] font-mono-code text-[12px]">{note.command}</pre>
                      {note.notes && <p className="mt-1 [overflow-wrap:anywhere]">{note.notes}</p>}
                    </details>
                  </article>
                ))}
              </div>
            ))}
          </div>
        </section>
      )}

      {!minimized && ctxMenuOpen && (
        <div
          role="region"
          aria-label={tr("附加给 Agent 的上下文")}
          className="pointer-events-auto raycast-glass discussion-composer animate-pop w-full max-w-[680px] mb-2 rounded-[12px] px-3 py-2 flex flex-wrap items-center gap-1.5 text-[12px]"
        >
          <span className="text-[#86868B] mr-1">{tr("附加给 Agent 的上下文：")}</span>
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
          className="pointer-events-auto raycast-glass discussion-composer animate-pop w-full max-w-[680px] mb-2 rounded-[12px] px-4 py-2.5 flex items-center justify-between gap-3 text-[12.5px]"
        >
          <div className="flex items-center gap-2.5 min-w-0">
            <Loader2 className="w-3.5 h-3.5 text-[#0071E3] animate-spin shrink-0" />
            <span className="text-[#1D1D1F] font-medium truncate">
              {agentPhase(runningBanner)}
            </span>
          </div>
          <div className="flex items-center gap-2.5 shrink-0">
            <button
              type="button"
              disabled={stopRunMutation.isPending}
              className="flex items-center gap-1 px-2 py-0.5 rounded-[5px] text-[11.5px] font-medium text-[#CF222E] bg-[#FFF3F2] hover:bg-[#FFE3E1] disabled:opacity-50 transition-colors cursor-pointer"
              onClick={() => stopRunMutation.mutate(runningBanner.runId)}
            >
              <Square className="w-2.5 h-2.5 fill-current" />
              <span>{tr("停止")}</span>
            </button>
          </div>
        </div>
      )}

      {!minimized && !collapsed && completions.length > 0 && (
        <div className="raycast-glass discussion-composer mb-2 rounded-xl flex gap-2 p-2 text-ui-sm">
          {completions.map(cmd =>
            <button key={cmd} type="button" className="px-2 py-1 hover:bg-black/5 rounded-lg text-[#0062C4]" onClick={() => {
              setPrompt(cmd);
              shell.current?.querySelector<HTMLElement>("[data-agent-prompt] textarea")?.focus({preventScroll:true});
            }}>{cmd}</button>
          )}
        </div>
      )}
      {!minimized && (
        <section data-agent-prompt aria-label={tr("Agent 指令")} className="raycast-glass discussion-composer w-full shrink-0 rounded-[18px] px-3 py-2">
          {collapsed ? (
            <div className="flex items-center gap-3 text-ui-sm">
              {modeSwitch}
              <button type="button" aria-label={tr("继续输入 Agent 指令")}
                className="min-w-0 flex-1 truncate border-l border-black/10 pl-3 py-1.5 text-left text-ui text-[#62626B] hover:text-[#0071E3] cursor-text"
                onClick={() => setCollapsed(false)}>
                {prompt || tr("输入 Coding Agent 指令…")}
              </button>
              {conversationToggle}
            </div>
          ) : (
            <ReviewEditor
              label={tr("Coding Agent 指令输入")}
              placeholder={parent ? tr("继续追问，或输入 /new 新建会话…") : tr("让 Coding Agent 检查补丁、复现测试或修改草稿…")}
              autoFocus
              value={prompt}
              onChange={setPrompt}
              floating={{ modes: modeSwitch, actions: controls, onSubmit: handleSubmit }}
            />
          )}
        </section>
      )}
    </div>
  );
}
