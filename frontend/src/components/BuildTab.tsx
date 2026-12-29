import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cpu,
  FolderGit2,
  MessageSquarePlus,
  Play,
  Plus,
  Settings2,
  ShieldAlert,
  ShieldCheck,
  Square,
  Trash2,
  XCircle,
} from "lucide-react";
import type {
  BuildRecipeDto,
  BuildRecipeKind,
  CreateBuildRecipeRequest,
  VerificationRunDto,
  VerificationRunStepDto,
  VerificationStepStatus,
  WorktreeDto,
} from "../generated";
import type { PendingBuildStepJump } from "../store/uiStore";

interface BuildTabProps {
  itemId: string;
  repoId: string;
  recipes: ReadonlyArray<BuildRecipeDto>;
  runs: ReadonlyArray<VerificationRunDto>;
  worktree: WorktreeDto | null;
  pendingJump: PendingBuildStepJump | null;
  isLoading: boolean;
  isStarting: boolean;
  isCancelling: boolean;
  isPreparingWorktree: boolean;
  isAttachingToReplyDraft?: boolean;
  errorMessage: string | null;
  onClearPendingJump: () => void;
  onPrepareWorktree: () => void;
  onStartBuild: (recipeId: string) => void;
  onCancelBuild: (runId: string) => void;
  onCreateRecipe: (payload: CreateBuildRecipeRequest) => Promise<void>;
  onDeleteRecipe: (recipeId: string) => Promise<void>;
  onAttachToReplyDraft: (text: string, label: string) => Promise<void> | void;
}

const RECIPE_KINDS: ReadonlyArray<{ value: BuildRecipeKind; label: string }> = [
  { value: "build", label: "编译 (build)" },
  { value: "test", label: "测试 (test)" },
  { value: "qemu", label: "QEMU (qemu)" },
  { value: "lit", label: "LLVM Lit (lit)" },
  { value: "twister", label: "Twister (twister)" },
  { value: "custom", label: "自定义 (custom)" },
];

function isBuildRecipeKind(value: string): value is BuildRecipeKind {
  return (
    value === "build" ||
    value === "test" ||
    value === "qemu" ||
    value === "lit" ||
    value === "twister" ||
    value === "custom"
  );
}

function isStepExpandedByDefault(status: VerificationStepStatus): boolean {
  return status === "failed" || status === "error";
}

function stepBadge(status: VerificationStepStatus): {
  label: string;
  dot: string;
  text: string;
  bg: string;
} {
  switch (status) {
    case "passed":
      return {
        label: "通过",
        dot: "bg-[#34C759]",
        text: "text-[#1A7F37]",
        bg: "bg-[#F2FBF5] border-[#34C759]/25",
      };
    case "running":
      return {
        label: "运行中",
        dot: "bg-[#0071E3] animate-pulse",
        text: "text-[#0058B3]",
        bg: "bg-[#EFF6FF] border-[#0071E3]/25",
      };
    case "failed":
      return {
        label: "失败",
        dot: "bg-[#FF3B30]",
        text: "text-[#C5221F]",
        bg: "bg-[#FFF4F4] border-[#FF3B30]/25",
      };
    case "error":
      return {
        label: "异常",
        dot: "bg-[#FF3B30]",
        text: "text-[#C5221F]",
        bg: "bg-[#FFF4F4] border-[#FF3B30]/25",
      };
    case "cancelled":
      return {
        label: "已取消",
        dot: "bg-[#FF9500]",
        text: "text-[#B25E00]",
        bg: "bg-[#FFF9F0] border-[#FF9500]/25",
      };
    case "skipped":
      return {
        label: "已跳过",
        dot: "bg-[#C7C7CC]",
        text: "text-[#86868B]",
        bg: "bg-[#F5F5F7] border-black/[0.08]",
      };
    case "pending":
      return {
        label: "等待中",
        dot: "bg-[#C7C7CC]",
        text: "text-[#86868B]",
        bg: "bg-[#F5F5F7] border-black/[0.08]",
      };
  }
}

function invalidationLabel(reason?: string): string {
  switch (reason) {
    case "worktree_modified_during_run":
      return "工作树在运行期间发生修改或 HEAD 变动，需重新验证";
    case "worktree_modified_after_run":
      return "工作树在运行完成后发生修改，需重新验证";
    case "untrusted_verification_source":
      return "来源不是守护进程实测执行（不可用于 Tested-by:）";
    case "worktree_unavailable":
      return "隔离工作树目录不可用或已清理";
    case "run_in_progress":
      return "构建仍在执行中";
    case "run_cancelled":
      return "构建已取消";
    case "missing_worktree_digest":
      return "缺少工作树摘要指纹";
    case "run_did_not_pass":
      return "构建未全部通过";
    default:
      return reason ?? "当前不可用于 Tested-by:";
  }
}

function formatDuration(ms: number): string {
  if (ms < 1000) {
    return `${ms} ms`;
  }
  return `${(ms / 1000).toFixed(2)} s`;
}

function formatSummaryAttachment(run: VerificationRunDto): string {
  const stepLines = run.steps
    .map((s) => `- ${s.name}: ${s.status} (${formatDuration(s.duration_ms)})`)
    .join("\n");
  const digestShort = run.worktree_tree_digest.slice(0, 12);
  const eligibilityNote = run.tested_by_eligible
    ? "Tested-by eligibility: valid (daemon_recipe_runner)"
    : `Tested-by eligibility: invalidated (${run.invalidation_reason ?? "ineligible"})`;
  return [
    `Local verification (${run.recipe_name} on ${run.revision}): ${run.summary_text}`,
    `Tree digest: ${digestShort}`,
    eligibilityNote,
    stepLines,
  ]
    .filter((line) => line.length > 0)
    .join("\n");
}

function formatFailureAttachment(run: VerificationRunDto): string {
  const failedSteps = run.steps.filter(
    (s) => s.status === "failed" || s.status === "error",
  );
  const details = failedSteps
    .map((step) => {
      const logTail = (step.stderr || step.stdout)
        .trim()
        .split("\n")
        .slice(-5)
        .join("\n");
      return logTail
        ? `- ${step.name} (exit ${step.exit_code ?? "?"}):\n${logTail}`
        : `- ${step.name} (exit ${step.exit_code ?? "?"})`;
    })
    .join("\n");
  return [
    `Local build/test failure (${run.recipe_name} on ${run.revision}):`,
    run.failure_attribution ?? run.summary_text,
    details,
  ]
    .filter((line) => line.length > 0)
    .join("\n");
}

function stepNodeKey(runId: string, stepIndex: number): string {
  return `${runId}:${stepIndex}`;
}

export function BuildTab({
  itemId,
  recipes,
  runs,
  worktree,
  pendingJump,
  isLoading,
  isStarting,
  isCancelling,
  isPreparingWorktree,
  isAttachingToReplyDraft = false,
  errorMessage,
  onClearPendingJump,
  onPrepareWorktree,
  onStartBuild,
  onCancelBuild,
  onCreateRecipe,
  onDeleteRecipe,
  onAttachToReplyDraft,
}: BuildTabProps) {
  const enabledRecipes = useMemo(
    () => recipes.filter((r) => r.enabled),
    [recipes],
  );
  const [selectedRecipeId, setSelectedRecipeId] = useState<string>("");
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [expandedOverrides, setExpandedOverrides] = useState<
    Record<string, boolean>
  >({});
  const [recipeDrawerOpen, setRecipeDrawerOpen] = useState(false);

  // Recipe creation form state
  const [recipeName, setRecipeName] = useState("");
  const [recipeKind, setRecipeKind] = useState<BuildRecipeKind>("build");
  const [stepName, setStepName] = useState("Build");
  const [stepProgram, setStepProgram] = useState("");
  const [stepArgs, setStepArgs] = useState("");
  const [stepTimeout, setStepTimeout] = useState("300");
  const [recipeFormError, setRecipeFormError] = useState<string | null>(null);
  const [isSavingRecipe, setIsSavingRecipe] = useState(false);

  const stepRefs = useRef<Map<string, HTMLDivElement>>(new Map());

  const effectiveRecipeId = useMemo(() => {
    if (
      selectedRecipeId &&
      enabledRecipes.some((r) => r.id === selectedRecipeId)
    ) {
      return selectedRecipeId;
    }
    return enabledRecipes[0]?.id ?? "";
  }, [enabledRecipes, selectedRecipeId]);

  const activeRun = useMemo(() => {
    if (runs.length === 0) {
      return null;
    }
    if (pendingJump && runs.some((r) => r.id === pendingJump.runId)) {
      return runs.find((r) => r.id === pendingJump.runId) ?? runs[0] ?? null;
    }
    if (selectedRunId && runs.some((r) => r.id === selectedRunId)) {
      return runs.find((r) => r.id === selectedRunId) ?? runs[0] ?? null;
    }
    return runs[0] ?? null;
  }, [pendingJump, runs, selectedRunId]);

  // Reset per-item local selection when switching items.
  useEffect(() => {
    setSelectedRunId(null);
    setExpandedOverrides({});
  }, [itemId]);

  // Auto-expand and scroll to the requested step when jumping from inline strip.
  useEffect(() => {
    if (!pendingJump) {
      return;
    }
    const targetRun = runs.find((r) => r.id === pendingJump.runId);
    if (!targetRun) {
      return;
    }
    const key = stepNodeKey(pendingJump.runId, pendingJump.stepIndex);
    setSelectedRunId(pendingJump.runId);
    setExpandedOverrides((prev) => ({ ...prev, [key]: true }));
    const node = stepRefs.current.get(key);
    if (node && typeof node.scrollIntoView === "function") {
      node.scrollIntoView({ block: "center" });
    }
  }, [pendingJump, runs]);

  const isStepExpanded = (step: VerificationRunStepDto): boolean => {
    const key = stepNodeKey(step.run_id, step.step_index);
    if (Object.prototype.hasOwnProperty.call(expandedOverrides, key)) {
      return Boolean(expandedOverrides[key]);
    }
    return isStepExpandedByDefault(step.status);
  };

  const toggleStep = (step: VerificationRunStepDto) => {
    const key = stepNodeKey(step.run_id, step.step_index);
    const current = isStepExpanded(step);
    setExpandedOverrides((prev) => ({ ...prev, [key]: !current }));
    if (
      pendingJump &&
      pendingJump.runId === step.run_id &&
      pendingJump.stepIndex === step.step_index
    ) {
      onClearPendingJump();
    }
  };

  const handleCreateRecipeSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmedName = recipeName.trim();
    const trimmedProgram = stepProgram.trim();
    const trimmedStepName = stepName.trim() || "Step 1";
    const timeoutNum = Number(stepTimeout);

    if (!trimmedName) {
      setRecipeFormError("请填写配方名称");
      return;
    }
    if (!trimmedProgram) {
      setRecipeFormError("请填写可执行程序路径或命令名");
      return;
    }
    if (!Number.isFinite(timeoutNum) || timeoutNum < 1 || timeoutNum > 7200) {
      setRecipeFormError("超时时间需在 1–7200 秒之间");
      return;
    }

    const args = stepArgs
      .trim()
      .split(/\s+/)
      .filter((tok) => tok.length > 0);

    setRecipeFormError(null);
    setIsSavingRecipe(true);
    try {
      await onCreateRecipe({
        name: trimmedName,
        kind: recipeKind,
        steps: [
          {
            id: "step-1",
            name: trimmedStepName,
            program: trimmedProgram,
            args,
            env: {},
            timeout_secs: Math.floor(timeoutNum),
            continue_on_error: false,
          },
        ],
        enabled: true,
      });
      setRecipeName("");
      setStepProgram("");
      setStepArgs("");
      setRecipeDrawerOpen(false);
    } catch (err) {
      setRecipeFormError(err instanceof Error ? err.message : "保存配方失败");
    } finally {
      setIsSavingRecipe(false);
    }
  };

  const isRunning = activeRun?.status === "running";
  const worktreeReady = worktree?.status === "ready";

  return (
    <div className="space-y-5">
      {/* Control bar: recipe selector, run/cancel, worktree status, recipe config */}
      <section className="rounded-[12px] border border-black/[0.08] bg-white p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2 min-w-0">
            <Cpu className="w-4 h-4 text-[#1D1D1F] shrink-0" />
            <h2 className="text-[14px] font-semibold text-[#1D1D1F]">
              构建与验证流水线
            </h2>
            {worktree && (
              <span className="text-[11.5px] font-mono-code text-[#86868B] truncate max-w-[300px]">
                {worktree.path}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {!worktreeReady && (
              <button
                type="button"
                disabled={isPreparingWorktree}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12.5px] font-medium text-[#1D1D1F] bg-[#F5F5F7] hover:bg-[#EAEAEF] transition-colors cursor-pointer disabled:opacity-60"
                onClick={onPrepareWorktree}
              >
                <FolderGit2 className="w-3.5 h-3.5" />
                <span>{isPreparingWorktree ? "准备中…" : "准备工作树"}</span>
              </button>
            )}

            <select
              aria-label="选择构建配方"
              value={effectiveRecipeId}
              onChange={(e) => setSelectedRecipeId(e.target.value)}
              className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-[#F7F7F9] text-[12.5px] text-[#1D1D1F] outline-none"
            >
              {enabledRecipes.length === 0 ? (
                <option value="">暂无可用配方</option>
              ) : (
                enabledRecipes.map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.name} ({r.kind})
                  </option>
                ))
              )}
            </select>

            <button
              type="button"
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12.5px] font-medium text-[#6E6E73] hover:text-[#1D1D1F] bg-[#F5F5F7] hover:bg-[#EAEAEF] transition-colors cursor-pointer"
              onClick={() => setRecipeDrawerOpen((v) => !v)}
            >
              <Settings2 className="w-3.5 h-3.5" />
              <span>配置配方</span>
            </button>

            {isRunning && activeRun ? (
              <button
                type="button"
                disabled={isCancelling}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12.5px] font-medium text-white bg-[#CF222E] hover:bg-[#A40E26] transition-colors cursor-pointer disabled:opacity-60"
                onClick={() => onCancelBuild(activeRun.id)}
              >
                <Square className="w-3 h-3 fill-current" />
                <span>{isCancelling ? "取消中…" : "取消构建"}</span>
              </button>
            ) : (
              <button
                type="button"
                disabled={
                  isStarting || !worktreeReady || effectiveRecipeId.length === 0
                }
                className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-[7px] text-[12.5px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] transition-colors cursor-pointer disabled:opacity-50"
                title={
                  !worktreeReady
                    ? "请先准备隔离 Worktree"
                    : effectiveRecipeId.length === 0
                      ? "请先添加构建配方"
                      : "在隔离 Worktree 中执行配方"
                }
                onClick={() => {
                  if (effectiveRecipeId) {
                    onStartBuild(effectiveRecipeId);
                  }
                }}
              >
                <Play className="w-3 h-3 fill-current" />
                <span>{isStarting ? "启动中…" : "运行构建"}</span>
              </button>
            )}
          </div>
        </div>

        {errorMessage && (
          <div
            role="alert"
            className="px-3.5 py-2.5 rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
          >
            {errorMessage}
          </div>
        )}

        {/* Inline recipe configuration drawer */}
        {recipeDrawerOpen && (
          <div className="pt-3 border-t border-black/[0.06] space-y-4">
            <div className="space-y-2">
              <div className="text-[12px] font-semibold text-[#1D1D1F]">
                已配置的仓库配方（{recipes.length}）
              </div>
              {recipes.length === 0 ? (
                <p className="text-[12px] text-[#86868B]">
                  暂无配方，可在下方添加结构化 argv 命令配方。
                </p>
              ) : (
                <ul className="divide-y divide-black/[0.06] rounded-[8px] border border-black/[0.07] bg-[#FAFAFC]">
                  {recipes.map((recipe) => (
                    <li
                      key={recipe.id}
                      className="px-3 py-2 flex items-center justify-between gap-2 text-[12px]"
                    >
                      <div className="min-w-0">
                        <span className="font-medium text-[#1D1D1F]">
                          {recipe.name}
                        </span>
                        <span className="ml-2 text-[#86868B]">
                          [{recipe.kind}] · {recipe.steps.length} 步
                        </span>
                      </div>
                      <button
                        type="button"
                        aria-label={`删除配方 ${recipe.name}`}
                        className="p-1 rounded-[6px] text-[#86868B] hover:text-[#CF222E] hover:bg-[#FFF3F2] cursor-pointer"
                        onClick={() => void onDeleteRecipe(recipe.id)}
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>

            <form
              onSubmit={(e) => void handleCreateRecipeSubmit(e)}
              className="rounded-[9px] bg-[#F7F7F9] border border-black/[0.06] p-4 space-y-3"
            >
              <div className="text-[12px] font-semibold text-[#1D1D1F] flex items-center gap-1.5">
                <Plus className="w-3.5 h-3.5" />
                <span>新增构建配方</span>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <input
                  type="text"
                  placeholder="配方名称（如 QEMU smoke）"
                  value={recipeName}
                  onChange={(e) => setRecipeName(e.target.value)}
                  className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-white text-[12.5px] outline-none"
                />
                <select
                  aria-label="配方类型"
                  value={recipeKind}
                  onChange={(e) => {
                    const next = e.target.value;
                    if (isBuildRecipeKind(next)) {
                      setRecipeKind(next);
                    }
                  }}
                  className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-white text-[12.5px] outline-none"
                >
                  {RECIPE_KINDS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
                <input
                  type="text"
                  placeholder="步骤名称（如 Compile）"
                  value={stepName}
                  onChange={(e) => setStepName(e.target.value)}
                  className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-white text-[12.5px] outline-none"
                />
                <input
                  type="number"
                  min={1}
                  max={7200}
                  placeholder="超时（秒）"
                  value={stepTimeout}
                  onChange={(e) => setStepTimeout(e.target.value)}
                  className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-white text-[12.5px] outline-none"
                />
                <input
                  type="text"
                  placeholder="程序（如 make / ninja / llvm-lit）"
                  value={stepProgram}
                  onChange={(e) => setStepProgram(e.target.value)}
                  className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-white text-[12.5px] font-mono-code outline-none"
                />
                <input
                  type="text"
                  placeholder="参数（空格分隔，直接传 argv）"
                  value={stepArgs}
                  onChange={(e) => setStepArgs(e.target.value)}
                  className="h-[32px] px-2.5 rounded-[7px] border border-black/[0.1] bg-white text-[12.5px] font-mono-code outline-none"
                />
              </div>
              {recipeFormError && (
                <p role="alert" className="text-[12px] text-[#CF222E]">
                  {recipeFormError}
                </p>
              )}
              <div className="flex justify-end">
                <button
                  type="submit"
                  disabled={isSavingRecipe}
                  className="px-3.5 py-1.5 rounded-[7px] text-[12px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] cursor-pointer disabled:opacity-60"
                >
                  {isSavingRecipe ? "保存中…" : "保存配方"}
                </button>
              </div>
            </form>
          </div>
        )}
      </section>

      {isLoading && (
        <div className="rounded-[12px] border border-black/[0.06] bg-[#F7F7F9] px-5 py-10 text-center text-[12.5px] text-[#86868B]">
          正在加载构建记录…
        </div>
      )}

      {!isLoading && !activeRun && (
        <div className="rounded-[12px] border border-dashed border-black/[0.12] bg-[#FAFAFB] px-6 py-12 text-center space-y-2.5">
          <div className="w-10 h-10 rounded-full bg-white border border-black/[0.08] mx-auto flex items-center justify-center text-[#1D1D1F]">
            <Cpu className="w-4 h-4" />
          </div>
          <div className="text-[14px] font-semibold text-[#1D1D1F]">
            尚未运行构建与实机验证
          </div>
          <p className="text-[12.5px] text-[#6E6E73] max-w-[440px] mx-auto leading-[1.6]">
            选择仓库配方并点击「运行构建」，守护进程将在隔离 Worktree 中执行编译、Lit/Twister 或 QEMU 验证并实时回传日志。
          </p>
        </div>
      )}

      {!isLoading && activeRun && (
        <section className="rounded-[12px] border border-black/[0.08] bg-white p-5 space-y-4">
          {/* Run selector if multiple runs exist */}
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="space-y-1.5 min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-[14px] font-semibold text-[#1D1D1F]">
                  {activeRun.recipe_name}
                </span>
                <span className="font-mono-code text-[11.5px] text-[#86868B]">
                  {activeRun.revision.slice(0, 12)}
                </span>
                <span className="text-[11.5px] px-2 py-0.5 rounded-full bg-[#F5F5F7] text-[#6E6E73]">
                  {activeRun.source === "daemon_recipe_runner"
                    ? "守护进程执行"
                    : "Agent 备注（非可信）"}
                </span>
              </div>
              <p className="text-[12.5px] text-[#6E6E73]">
                {activeRun.summary_text}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              {runs.length > 1 && (
                <select
                  aria-label="选择历史运行记录"
                  value={activeRun.id}
                  onChange={(e) => setSelectedRunId(e.target.value)}
                  className="h-[30px] px-2 rounded-[7px] border border-black/[0.1] bg-[#F7F7F9] text-[12px] text-[#1D1D1F]"
                >
                  {runs.map((r) => (
                    <option key={r.id} value={r.id}>
                      {r.recipe_name} · {r.status}
                    </option>
                  ))}
                </select>
              )}

              {activeRun.status === "passed" ? (
                <button
                  type="button"
                  disabled={isAttachingToReplyDraft}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                  onClick={() =>
                    void onAttachToReplyDraft(
                      formatSummaryAttachment(activeRun),
                      "已将验证结论附加到回信草稿（未自动发送）",
                    )
                  }
                >
                  <MessageSquarePlus className="w-3.5 h-3.5" />
                  <span>
                    {isAttachingToReplyDraft
                      ? "附加中…"
                      : "附加验证结论到回信草稿"}
                  </span>
                </button>
              ) : activeRun.status === "failed" ||
                activeRun.status === "error" ? (
                <button
                  type="button"
                  disabled={isAttachingToReplyDraft}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                  onClick={() =>
                    void onAttachToReplyDraft(
                      formatFailureAttachment(activeRun),
                      "已将失败归因附加到回信草稿（未自动发送）",
                    )
                  }
                >
                  <MessageSquarePlus className="w-3.5 h-3.5" />
                  <span>
                    {isAttachingToReplyDraft
                      ? "附加中…"
                      : "附加失败归因到回信草稿"}
                  </span>
                </button>
              ) : (
                <button
                  type="button"
                  disabled
                  title="仅支持在构建通过或失败后附加到回信草稿"
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12px] font-medium text-[#6E6E73] bg-[#F2F2F7] border border-black/[0.06] opacity-70 cursor-not-allowed"
                >
                  <MessageSquarePlus className="w-3.5 h-3.5" />
                  <span>
                    {activeRun.status === "cancelled"
                      ? "已取消，不可附加到回信草稿"
                      : "构建完成后可附加到回信草稿"}
                  </span>
                </button>
              )}
            </div>
          </div>

          {/* Tested-by eligibility banner */}
          <div
            data-testid="tested-by-indicator"
            className={`rounded-[9px] border px-3.5 py-2.5 flex items-start gap-2.5 text-[12.5px] ${
              activeRun.tested_by_eligible
                ? "bg-[#F2FBF5] border-[#34C759]/25 text-[#1A7F37]"
                : "bg-[#FFF9F0] border-[#FF9500]/30 text-[#8A4B00]"
            }`}
          >
            {activeRun.tested_by_eligible ? (
              <ShieldCheck className="w-4 h-4 shrink-0 mt-[1px]" />
            ) : (
              <ShieldAlert className="w-4 h-4 shrink-0 mt-[1px]" />
            )}
            <div className="leading-[1.5]">
              {activeRun.tested_by_eligible ? (
                <span>
                  <strong>Tested-by: 可用</strong> — 守护进程实测记录与当前工作树摘要一致（
                  <code className="font-mono-code text-[11.5px]">
                    {activeRun.worktree_tree_digest.slice(0, 12)}
                  </code>
                  ）。
                </span>
              ) : (
                <span>
                  <strong>Tested-by: 不可用 / 已失效</strong> —{" "}
                  {invalidationLabel(activeRun.invalidation_reason)}
                </span>
              )}
            </div>
          </div>

          {activeRun.failure_attribution && (
            <div className="rounded-[9px] bg-[#FFF4F4] border border-[#FF3B30]/20 px-3.5 py-2.5 text-[12.5px] text-[#7C1D24] flex items-start gap-2">
              <AlertTriangle className="w-4 h-4 shrink-0 mt-[1px]" />
              <span className="leading-[1.5]">
                失败归因：{activeRun.failure_attribution}
              </span>
            </div>
          )}

          {/* Step accordion: passed collapsed by default, failed auto-expanded */}
          <div className="space-y-2">
            {activeRun.steps.map((step) => {
              const key = stepNodeKey(activeRun.id, step.step_index);
              const expanded = isStepExpanded(step);
              const badge = stepBadge(step.status);
              const isHighlighted =
                pendingJump?.runId === activeRun.id &&
                pendingJump.stepIndex === step.step_index;
              const cmdLine =
                step.args.length > 0
                  ? `${step.program} ${step.args.join(" ")}`
                  : step.program;
              return (
                <div
                  key={step.id}
                  ref={(node) => {
                    if (node) {
                      stepRefs.current.set(key, node);
                    } else {
                      stepRefs.current.delete(key);
                    }
                  }}
                  data-testid={`build-step-node-${step.step_index}`}
                  data-expanded={expanded ? "true" : "false"}
                  data-highlighted={isHighlighted ? "true" : undefined}
                  className={`rounded-[9px] border overflow-hidden transition-colors ${
                    isHighlighted
                      ? "border-[#0071E3] ring-2 ring-[#0071E3]/20"
                      : badge.bg
                  }`}
                >
                  <button
                    type="button"
                    aria-expanded={expanded}
                    className="w-full px-3.5 py-2.5 flex items-center justify-between gap-3 text-left cursor-pointer hover:bg-black/[0.02]"
                    onClick={() => toggleStep(step)}
                  >
                    <div className="flex items-center gap-2 min-w-0">
                      {expanded ? (
                        <ChevronDown className="w-3.5 h-3.5 text-[#6E6E73] shrink-0" />
                      ) : (
                        <ChevronRight className="w-3.5 h-3.5 text-[#6E6E73] shrink-0" />
                      )}
                      {step.status === "passed" ? (
                        <CheckCircle2 className="w-3.5 h-3.5 text-[#34C759] shrink-0" />
                      ) : step.status === "failed" || step.status === "error" ? (
                        <XCircle className="w-3.5 h-3.5 text-[#FF3B30] shrink-0" />
                      ) : (
                        <span
                          className={`w-2 h-2 rounded-full shrink-0 ${badge.dot}`}
                        />
                      )}
                      <span className="text-[13px] font-medium text-[#1D1D1F] truncate">
                        {step.name}
                      </span>
                      <span className={`text-[11.5px] font-medium ${badge.text}`}>
                        {badge.label}
                      </span>
                    </div>
                    <div className="flex items-center gap-3 text-[11.5px] font-mono-code text-[#86868B] shrink-0">
                      {step.exit_code !== undefined && (
                        <span>exit {step.exit_code}</span>
                      )}
                      <span>{formatDuration(step.duration_ms)}</span>
                    </div>
                  </button>

                  {expanded && (
                    <div
                      data-testid={`build-step-logs-${step.step_index}`}
                      className="border-t border-black/[0.06] bg-[#1D1D1F] text-[#F5F5F7] px-4 py-3 font-mono-code text-[12px] leading-[1.55] space-y-2"
                    >
                      <div className="text-[#A1A1AA] text-[11px] break-all">
                        $ {cmdLine}
                      </div>
                      {step.stdout && (
                        <pre className="whitespace-pre-wrap break-words text-[#E5E5EA]">
                          {step.stdout}
                        </pre>
                      )}
                      {step.stderr && (
                        <pre className="whitespace-pre-wrap break-words text-[#FF8A80]">
                          {step.stderr}
                        </pre>
                      )}
                      {!step.stdout && !step.stderr && (
                        <div className="text-[#86868B] text-[11.5px]">
                          （暂无输出日志）
                        </div>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </section>
      )}
    </div>
  );
}
