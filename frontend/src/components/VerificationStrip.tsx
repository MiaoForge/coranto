import { tr } from "../i18n";
import type { VerificationRunDto, VerificationStepStatus } from "../generated";

interface VerificationStripProps {
  latestRun: VerificationRunDto | null;
  onJumpToStep: (runId: string, stepIndex: number) => void;
  onOpenBuildTab: () => void;
}

function stepDotClass(status: VerificationStepStatus, invalidated: boolean): string {
  if (invalidated && status === "passed") {
    return "bg-[#FF9500]";
  }
  switch (status) {
    case "passed":
      return "bg-[#34C759]";
    case "running":
      return "bg-[#0071E3] animate-pulse";
    case "failed":
    case "error":
      return "bg-[#FF3B30]";
    case "cancelled":
      return "bg-[#FF9500]";
    case "pending":
    case "skipped":
      return "bg-[#C7C7CC]";
  }
}

function stepTextClass(status: VerificationStepStatus, invalidated: boolean): string {
  if (invalidated && status === "passed") {
    return "text-[#B25E00]";
  }
  switch (status) {
    case "passed":
      return "text-[#1D1D1F]";
    case "running":
      return "text-[#0058B3]";
    case "failed":
    case "error":
      return "text-[#C5221F]";
    case "cancelled":
      return "text-[#B25E00]";
    case "pending":
    case "skipped":
      return "text-[#86868B]";
  }
}

function stepStatusLabel(status: VerificationStepStatus, invalidated: boolean): string {
  if (invalidated && status === "passed") {
    return tr("已失效");
  }
  switch (status) {
    case "passed":
      return tr("通过");
    case "running":
      return tr("运行中");
    case "failed":
      return tr("失败");
    case "error":
      return tr("异常");
    case "cancelled":
      return tr("已取消");
    case "skipped":
      return tr("已跳过");
    case "pending":
      return tr("等待");
  }
}

export function VerificationStrip({
  latestRun,
  onJumpToStep,
  onOpenBuildTab,
}: VerificationStripProps) {
  if (!latestRun) {
    return (
      <button
        type="button"
        onClick={onOpenBuildTab}
        className="mt-1.5 text-[12px] font-medium text-[#0058B3] hover:underline cursor-pointer"
      >
        {tr("查看构建与验证 →")}
      </button>
    );
  }

  const agent = latestRun.source === "agent_mcp_note";
  const invalidated =
    !agent && latestRun.status === "passed" && !latestRun.tested_by_eligible;

  return (
    <div
      data-testid="inline-verify-strip"
      className="mt-3 flex flex-wrap items-center gap-2"
    >
      {latestRun.steps.map((step) => {
        const dotCls = stepDotClass(step.status, invalidated);
        const textCls = stepTextClass(step.status, invalidated);
        const label = agent && step.exit_code != null ? tr("退出码 {0}", step.exit_code) : stepStatusLabel(step.status, invalidated);
        return (
          <button
            key={step.id}
            type="button"
            data-testid={`verify-strip-node-${step.step_index}`}
            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-[7px] bg-[#F7F7F9] hover:bg-[#EFEFF2] border border-black/[0.06] text-[12px] transition-colors cursor-pointer"
            title={tr("点击跳转到构建节点「{0}」日志", step.name)}
            onClick={() => onJumpToStep(latestRun.id, step.step_index)}
          >
            <span className={`w-[6px] h-[6px] rounded-full shrink-0 ${dotCls}`} />
            <span className={`font-medium ${textCls}`}>{step.name}</span>
            <span className="text-[#86868B]">{label}</span>
          </button>
        );
      })}

      {invalidated && (
        <span className="text-[11.5px] text-[#B25E00] font-medium">
          {tr("工作树已变更，Tested-by 已失效")}
        </span>
      )}

      <button
        type="button"
        className="text-[12px] text-[#0071E3] hover:underline ml-1 cursor-pointer"
        onClick={onOpenBuildTab}
      >
        {tr("全量构建详情 →")}
      </button>
    </div>
  );
}
