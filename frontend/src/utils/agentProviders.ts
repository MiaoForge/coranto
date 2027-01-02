import { Cable, Layers } from "lucide-react";
import {
  AgyIcon,
  CodexIcon,
  OmpIcon,
  type ProviderIconComponent,
} from "../components/AgentProviderIcons";
import type { AgentContextAttachment, AgentProviderChoice, ProviderStatusDto } from "../generated";
import { tr } from "../i18n";

export const CONTEXT_OPTIONS: ReadonlyArray<{
  id: AgentContextAttachment;
  label: string;
}> = [
  { id: "current_diff", get label() { return tr("当前改动"); } },
  { id: "worktree_logs", get label() { return tr("工作树日志"); } },
  { id: "inter_version_diff", get label() { return tr("版本间差异"); } },
  { id: "repo_symbol_index", get label() { return tr("仓库符号索引"); } },
];

export const PROVIDER_OPTIONS: ReadonlyArray<{
  id: AgentProviderChoice;
  label: string;
  icon: ProviderIconComponent;
}> = [
  { id: "codex", label: "Codex", icon: CodexIcon },
  { id: "omp", label: "OMP", icon: OmpIcon },
  { id: "agy", label: "AGY", icon: AgyIcon },
  { id: "generic_acp", label: "Generic ACP", icon: Cable },
  { id: "ensemble", label: "Ensemble", icon: Layers },
];

export function providerStatusBadge(status: ProviderStatusDto | undefined, compact = false): {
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
      label: isUnconfigured ? tr("未配置") : tr("未安装"),
      dotClass: "bg-[#86868B]",
      title: detail,
    };
  }
  if (!status.acp_capable) {
    return {
      label: tr("ACP 不可用"),
      dotClass: "bg-[#CF222E]",
      title: detail,
    };
  }
  if (status.kind !== "generic_acp" && status.auth_state === "unknown") {
    return {
      label: tr("登录状态未知"),
      dotClass: "bg-[#86868B]",
      title: detail,
    };
  }
  if (status.auth_state === "unauthenticated") {
    return {
      label: tr("未登录"),
      dotClass: "bg-[#FF9500]",
      title: detail,
    };
  }
  return {
    label: status.kind === "generic_acp"
      ? (!compact && status.version ? tr("就绪 · {0}", status.version) : tr("就绪"))
      : tr("CLI 已登录"),
    dotClass: "bg-[#34C759]",
    title: detail,
  };
}

export function providerDisplayName(provider: AgentProviderChoice): string {
  return (
    PROVIDER_OPTIONS.find((opt) => opt.id === provider)?.label ?? provider
  );
}
