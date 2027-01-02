import { WorkspaceAttachments, type LiveWorkspace } from "./WorkspaceAttachments";
import { useAgentCommands } from "./useAgentCommands";
import { useAgentDraft } from "../store/useAgentDraft";
import { useProviderCatalog } from "../api/providerCatalog";
import { UsageButton } from "./UsageSettings";
import { AgentProviderPicker } from "./AgentProviderPicker";
import { CONTEXT_OPTIONS, providerDisplayName, providerStatusBadge } from "../utils/agentProviders";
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
import { useImperativeHandle, useRef, useEffect, useLayoutEffect, useMemo, useState, type ReactNode, type Ref } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowUp,
  History,
  PlusCircle,
  Sparkles,
  GitBranch,
  ShieldCheck,
  ChevronDown,
  Languages,
  Loader2,
  Plus,
  RotateCcw,
  ShieldAlert,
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
  workspace?: LiveWorkspace;
  onDockClose?: () => void;
  onLocalFinding?: (comment: AgentReviewCommentDto) => void;
  itemId: string;
  revision: string;
  protocol: ProtocolKind;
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

export function AgentBar({ ref, buildRuns = [], itemId, revision, protocol, minimized = false, modeSwitch, onLocalFinding, onDockClose, workspace }: AgentBarProps) {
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
  const { prompt, setPrompt, clearSent, chosenProvider, setProvider, chosenContexts, setContexts,
    chosenModel, setModel } = useAgentDraft(itemId, revision);
  const picker = useRef<HTMLButtonElement>(null);
  const [ctxMenuOpen, setCtxMenuOpen] = useState(false);
  const expanded = !minimized && !collapsed;
  useEffect(() => {
    if (!expanded) return;
    const store = useUiStore.getState();
    store.registerVisibleAgent(itemId);
    return () => store.unregisterVisibleAgent(itemId);
  }, [expanded, itemId]);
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
  const prefs = providersQuery.data?.preferences;
  const primary = prefs?.primary ?? "codex";
  const available = chosenProvider && (chosenProvider === "ensemble" || !prefs?.disabled.includes(chosenProvider));
  const provider = leaf?.provider ?? (available ? chosenProvider : primary);
  const disabled = provider !== "ensemble" && prefs?.disabled.includes(provider);
  const catalog = useProviderCatalog(provider, !!providerStatusById.get(provider)?.acp_capable && !disabled);
  const modelSelection = provider === "ensemble" ? undefined : chosenModel === undefined || (chosenProvider !== undefined && !available && !leaf)
    ? (leaf ? leaf.model_selection : prefs?.models[provider]) : chosenModel ?? undefined;
  const contexts: AgentContextAttachment[] = chosenContexts ?? leaf?.contexts ?? ["current_diff"];
  const selectedProviderStatus = providerStatusById.get(provider);
  const selectedStatusBadge = providerStatusBadge(selectedProviderStatus);

  const parent = [...turns].reverse().find(r => r.status === "completed");
  const parents = new Set(runs.map(r => r.parent_run_id));
  const sessions = runs.filter(r => !parents.has(r.run_id));

  function focusPrompt() {
    shell.current?.querySelector<HTMLTextAreaElement>("[data-agent-prompt] textarea")?.focus({preventScroll:true});
  }

  function switchSession(run?: AgentRunDto) {
    const { pendingCodeJump, clearPendingCodeJump } = useUiStore.getState();
    const anchor = pendingCodeJump?.anchor;
    if (anchor?.suggestionId && anchor.itemId === itemId && anchor.revision === revision &&
        run?.run_id !== leaf?.run_id) {
      clearPendingCodeJump();
    }
    selectRun(run?.run_id ?? null);
    setProvider(run?.provider ?? primary);
    setModel(undefined);
    setContexts(run?.contexts ?? ["current_diff"]);
    setPanel("chat");
    setCtxMenuOpen(false);
    setTranslateOpen(false);
    setCollapsed(false);
    setErrorMessage(null);
    focusPrompt();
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
  }, [leaf?.run_id, expanded, panel]);
  useLayoutEffect(() => {
    const el = sheet.current;
    if (el && followOutput.current) el.scrollTop = panel === "chat" && !translateOpen ? el.scrollHeight : 0;
  }, [leaf?.run_id, leaf?.response, leaf?.timeline, leaf?.activity, leaf?.status, expanded, panel, translateOpen]);
  const currentProgress = runs.some(r => r.run_id === liveProgress?.runId && !isRunActive(r))
    ? null : liveProgress;

  const editingRepo = workspace?.repo;
  useEffect(() => {
    if (!editingRepo || !leaf?.run_id || leaf.status === "running" || leaf.status === "pending") return;
    for (const key of ["local-changes", "source-content", "source-list", "source-find"]) {
      void queryClient.invalidateQueries({ queryKey: [key, editingRepo] });
    }
  }, [editingRepo, leaf?.run_id, leaf?.status, queryClient]);

  const startRunMutation = useMutation({
    mutationFn: (trimmedPrompt: string) => {
      const run = {
        prompt: trimmedPrompt,
        parent_run_id: parent?.run_id,
        model_selection: modelSelection,
        provider,
        contexts: workspace ? [] : contexts,
        revision,
      };
      return workspace ? apiClient.startWorkspaceRun(workspace.repo, {workspace: workspace.chat, run})
        : apiClient.startAgentRun(itemId, run);
    },
    onSuccess: (run) => {
      setErrorMessage(null);
      selectRun(run.run_id);
      setPanel("chat");
      clearSent(run.prompt);
      setCtxMenuOpen(false);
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

  function localCommand(cmd: string) {
    setPrompt("");
    setCtxMenuOpen(cmd === "/context");
    if (cmd === "/context" || cmd === "/model") setPanel("chat");
    setTranslateOpen(false);
    if (cmd === "/usage") return useUiStore.getState().openSettings("usage");
    if (cmd === "/new") switchSession();
    else if (cmd === "/model") picker.current?.click();
    else if (cmd !== "/context") setPanel(cmd === "/help" ? "help" : "history");
    if (cmd !== "/model") focusPrompt();
  }
  const commands = useAgentCommands(prompt, cmd => {
    // Selecting a review fills the composer. Only an explicit send starts a build.
    if (cmd === "/review" || cmd === "/review --quick") {
      setPrompt(cmd);
      focusPrompt();
    } else localCommand(cmd);
  }, Boolean(activeRun || startRunMutation.isPending), !!workspace);
  const trimmed = prompt.trim();
  const canSubmit = trimmed.length > 0 && trimmed !== "/" && (commands.isLocal(trimmed)
    ? trimmed !== "/new" || !(activeRun || startRunMutation.isPending)
    : !workspace?.blocked && !startRunMutation.isPending && !activeRun && !suggestionsQuery.isPending);
  const handleSubmit = () => {
    if (!canSubmit) return;
    if (commands.isLocal(trimmed)) {
      localCommand(trimmed);
      return;
    }
    if (disabled || (provider !== "codex" && selectedProviderStatus && !selectedProviderStatus.acp_capable)) {
      setErrorMessage(tr("请在 AI 提供商中检查配置"));
      return;
    }
    if (provider === "codex" && selectedProviderStatus && !selectedProviderStatus.acp_capable) {
      setErrorMessage(tr("Codex 需要可用的 codex 和 codex-acp。请检查 PATH 并安装 @agentclientprotocol/codex-acp。"));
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
    commands.reset(true);
    setCtxMenuOpen(false);
    setTranslateOpen(false);
    setPanel("chat");
    if (onDockClose) onDockClose();
    else setCollapsed(true);
  }
  function expand() {
    setCollapsed(false);
    setPanel("chat");
    focusPrompt();
  }
  useImperativeHandle(ref, () => ({ expand, collapse }));

  if (minimized && !runningBanner) return null;
  const controls = (
    <>
      <button
        type="button"
        aria-label={tr("附加上下文")}
        aria-expanded={ctxMenuOpen}
        className="w-8 h-8 rounded-full flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors shrink-0 cursor-pointer"
        title={workspace ? tr("附加上下文") : tr("附加 Diff / Worktree 上下文")}
        onClick={() => { commands.reset(true); setCtxMenuOpen(prev => !prev); focusPrompt(); }}
      >
        <Plus className="w-4 h-4" />
      </button>

      <UsageButton provider={provider} active={expanded} />
      <AgentProviderPicker
        live={!!workspace}
        triggerRef={picker}
        focusPrompt={focusPrompt}
        provider={provider}
        statuses={providerStatusById}
        disabled={prefs?.disabled}
        models={provider === "codex" ? providersQuery.data?.codex_models ?? [] : catalog.data?.models ?? []}
        modelsLoading={provider !== "ensemble" && provider !== "codex" && catalog.isFetching && !catalog.data}
        selection={modelSelection}
        onModel={setModel}
        contexts={contexts}
        onToggleContext={handleToggleContext}
        onOpen={() => { commands.reset(true); setCtxMenuOpen(false); }}
        onSelect={next => {
          if (next === provider) return;
          selectRun(null);
          setContexts(contexts);
          setModel(undefined);
          setProvider(next);
        }}
      />

      <button
        type="button"
        aria-label={tr("发送给 Coding Agent")}
        disabled={!canSubmit}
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
      className={onDockClose ? "flex flex-col h-full min-h-0 [&>section:first-child]:flex-1" : `pointer-events-none flex min-h-0 max-h-[62vh] flex-col items-center [&>*]:pointer-events-auto [&>div]:shrink-0 ${expanded ? "raycast-glass discussion-composer rounded-[18px]" : ""}`}
    >
      {expanded && (
        <section
          ref={sheet}
          onScroll={e => {
            const el = e.currentTarget;
            followTail(el.scrollHeight - el.clientHeight - el.scrollTop < 40);
          }}
          aria-label={tr("Coding Agent 建议与构建观察")}
          className="agent-transcript w-full rounded-t-[18px] min-h-0 overflow-y-auto overscroll-contain"
        >
          {workspace ? <div className="sticky top-0 z-10 flex items-center px-3 h-11 gap-2 border-b border-black/[0.07] bg-white/95 backdrop-blur">
            <Sparkles size={15} className="text-blue-600 shrink-0"/>
            <strong className="text-ui-sm">Agent</strong>
            <span className="flex items-center gap-1 min-w-0 mr-auto text-xs text-slate-500"><GitBranch size={13} className="shrink-0"/><span className="truncate">{workspace.branch}</span></span>
            {reading && <button type="button" className="text-xs text-blue-700" onClick={()=>{followTail(true);if(sheet.current)sheet.current.scrollTop=sheet.current.scrollHeight;}}>{tr("跳至最新")}</button>}
            <button type="button" className="p-1.5 rounded-lg hover:bg-slate-100 aria-pressed:bg-blue-50 aria-pressed:text-blue-700" title={panel==="history"?tr("返回会话"):tr("历史会话")} aria-pressed={panel==="history"} onClick={()=>setPanel(panel==="history"?"chat":"history")}><History size={16}/></button>
            <button type="button" className="p-1.5 rounded-lg hover:bg-slate-100 disabled:opacity-40" title={tr("新会话")} disabled={!!activeRun||startRunMutation.isPending} onClick={()=>switchSession()}><PlusCircle size={16}/></button>
            <button type="button" className="p-1.5 rounded-lg hover:bg-slate-100" title={tr("关闭")} onClick={collapse}><X size={16}/></button>
          </div> : (          <div className="sticky top-0 z-10 px-4 py-2.5 hairline-b flex items-center justify-between gap-2 text-[12px] bg-white">
            <div className="flex items-center gap-2 min-w-0">
              <span
                className={`w-[6px] h-[6px] rounded-full shrink-0 ${
                  runningBanner
                    ? "bg-[#0071E3] animate-pulse"
                    : (selectedStatusBadge?.dotClass ?? "bg-[#34C759]")
                }`}
              />
              <span className="font-medium text-[#1D1D1F] truncate">
                {panel === "history" ? tr("历史会话") : panel === "help" ? tr("可用指令") : turns[0]?.prompt || providerDisplayName(provider)}
              </span>
              {!leaf && selectedStatusBadge && (
                <span
                  title={selectedStatusBadge.title}
                  className="text-[11px] text-[#6E6E73] bg-black/[0.05] px-1.5 py-0.5 rounded-full truncate max-w-[200px]"
                >
                  {selectedStatusBadge.label}
                </span>
              )}
              {panel === "chat" && leaf && <span className="shrink-0 text-[#62626B] text-ui-sm" title={tr("优先恢复原生会话，无法恢复时带入最近八轮公开问答")}>{turns.length} {tr("轮")}</span>}
              {panel === "chat" && totalItems > 0 && (
                <span className="text-[11px] text-[#6E6E73] bg-black/[0.05] px-1.5 py-0.5 rounded-full truncate">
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
                focusPrompt();
              }}>{tr("跳至最新")}</button>}
              <button type="button" className="text-ui-sm text-[#0062C4] px-1" onClick={() => { setPanel(panel === "chat" ? "history" : "chat"); setTranslateOpen(false); focusPrompt(); }}>{panel === "chat" ? tr("历史会话") : tr("返回会话")}</button>
              <button type="button" className="text-ui-sm text-[#0062C4] px-1 disabled:opacity-40" disabled={Boolean(activeRun || startRunMutation.isPending)} onClick={() => switchSession()}>{tr("新会话")}</button>
              <button
                type="button"
                aria-label={tr("打开翻译辅助")}
                title={tr("翻译辅助")}
                className={`flex items-center gap-1 px-2 py-0.5 rounded-[6px] text-[11.5px] font-medium transition-colors cursor-pointer ${
                  translateOpen
                    ? "bg-[#0071E3]/10 text-[#0058B3]"
                    : "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04]"
                }`}
                onClick={() => { followTail(true); setTranslateOpen(prev => !prev); }}
              >
                <Languages className="w-3 h-3" />
              </button>
              <button
                type="button"
                aria-label={tr("收起 Agent 面板")}
                className="text-[#86868B] hover:text-[#1D1D1F] p-1 rounded-[5px] hover:bg-black/[0.04] transition-colors cursor-pointer"
                onClick={collapse}
              >
                <ChevronDown className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>

)}
          <div className="px-4 py-2 space-y-2.5 text-[12.5px] empty:hidden">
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

            {panel === "help" && commands.help}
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
                      {run.model_selection?.model ?? providerDisplayName(run.provider)} · {chain.length} {tr("轮")}
                      <time className="mt-1 block text-xs">{new Date(run.started_at * 1000).toLocaleString(currentLocale())}</time>
                    </span>
                  </button>
                );
              })}
            </div>}
            {workspace && !leaf && panel === "chat" && !suggestionsQuery.isPending && (
              <div className="px-4 py-12 flex flex-col items-center gap-3 text-slate-500 text-ui-sm">
                <Sparkles size={23} className="text-slate-400"/>
                <span>{tr("询问代码、查找定义或解释改动")}</span>
              </div>
            )}
            {panel === "chat" && leaf && (
              <AgentHistory reading={reading} pause={() => followTail(false)} builds={buildRuns} openLog={(id) => {
                  collapse();
                  useUiStore.getState().jumpToBuildStep(id, 0);
                }} comments={comments} runs={turns} follow={switchSession} disabled={Boolean(prompt || activeRun || startRunMutation.isPending)}
                restore={(run) => {
                  selectRun(run.parent_run_id ?? null);
                  setPrompt(run.prompt);
                  setProvider(run.provider);
                  setModel(run.model_selection ?? null);
                  setContexts(run.contexts);
                  setCollapsed(false);
                  setErrorMessage(null);
                }} />
            )}
            {panel === "chat" && (comments.length > 0 || buildNotes.length > 0) && (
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
                            if (onLocalFinding) return onLocalFinding(comment);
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
                      onLocalFinding ? <ReviewText text={comment.body} /> : <SuggestionText impact={comment.body} draft={comment.suggested_comment || comment.body} />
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
                            {onLocalFinding && comment.side==="new" && comment.suggested_comment.includes("```suggestion") && (
                              <button type="button" className="text-blue-700 text-xs hover:underline" onClick={() => onLocalFinding(comment)}>{tr("预览修改")}</button>
                            )}
                            {!onLocalFinding && <AdoptSuggestionButton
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
                            />}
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
            )}
          </div>
        </section>
      )}

      {!minimized && ctxMenuOpen && (
        <div
          role="region"
          aria-label={tr("附加给 Agent 的上下文")}
          className="w-full border-t border-black/[0.06] px-3 py-2 flex flex-wrap items-center gap-1.5 text-[12px]"
        >
          {workspace ? <WorkspaceAttachments workspace={workspace} append={text => {
            setPrompt([prompt, text].filter(Boolean).join("\n"));
            setCtxMenuOpen(false);
            focusPrompt();
          }} /> : CONTEXT_OPTIONS.map((option) => {
            const selected = contexts.includes(option.id);
            return (
              <button
                key={option.id}
                type="button"
                aria-pressed={selected}
                onClick={() => { handleToggleContext(option.id); focusPrompt(); }}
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
              {agentPhase(runningBanner, !!workspace)}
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

      {!minimized && (
        <section data-agent-prompt aria-label={tr("Agent 指令")} className={`relative shrink-0 px-3 py-2 ${workspace ? "mx-3 mb-3 border border-slate-200 rounded-2xl shadow-sm focus-within:border-blue-300" : collapsed ? "w-full raycast-glass discussion-composer rounded-[18px]" : "w-full border-t border-black/[0.08] rounded-b-[18px] bg-white"}`}>
          {workspace && <div className="flex items-center gap-2 text-xs mb-2 text-slate-500">
            {workspace.file && <button className="truncate text-left hover:text-blue-600" title={workspace.file} onClick={()=>{setPrompt([prompt,"@"+workspace.file+" "].filter(Boolean).join(" "));focusPrompt();}}>{workspace.file.split("/").pop()}</button>}
            <span className="ml-auto flex items-center gap-1 whitespace-nowrap" title={workspace.fullAccess?tr("可访问仓库外文件和本机登录的工具"):workspace.chat.checkout}><ShieldCheck size={13}/>{workspace.fullAccess?tr("完全访问"):tr("工作区")}</span>
          </div>}
          {workspace?.blocked && <p className="text-xs text-amber-700">{tr("请先保存修改")}</p>}
          {!collapsed && commands.menu}
          {collapsed ? (
            <div className="flex items-center gap-3 text-ui-sm">
              {modeSwitch}
              <button type="button" aria-label={tr("继续输入 Agent 指令")}
                className="min-w-0 flex-1 truncate border-l border-black/10 pl-3 py-1.5 text-left text-ui text-[#62626B] hover:text-[#0071E3] cursor-text"
                onClick={expand}>
                {prompt || tr("输入 Coding Agent 指令…")}
              </button>
            </div>
          ) : (
            <ReviewEditor
              label={tr("Coding Agent 指令输入")}
              placeholder={tr("输入消息，或键入 / 查看指令…")}
              autoFocus
              value={prompt}
              onChange={value => { commands.reset(); setPrompt(value); if (value.startsWith("/")) setCtxMenuOpen(false); }}
              floating={{ modes: modeSwitch, actions: controls, commands, onSubmit: handleSubmit }}
            />
          )}
        </section>
      )}
    </div>
  );
}
