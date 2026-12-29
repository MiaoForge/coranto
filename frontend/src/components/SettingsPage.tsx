import { useState, type FormEvent } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  Check,
  Database,
  Download,
  FolderGit2,
  GitFork,
  Keyboard,
  Loader2,
  Lock,
  Mail,
  Pencil,
  Plus,
  Radio,
  RefreshCw,
  ScrollText,
  Search,
  Server,
  Star,
  Trash2,
  X,
} from "lucide-react";
import type {
  CreateRepositoryRequest,
  CreateSubscriptionRequest,
  DiscoveredMailingListDto,
  GithubRepoSearchItemDto,
  InspectLocalRepoResponse,
  LogLevel,
  ProtocolKind,
  RepositoryDto,
  SubscriptionDto,
  SubscriptionKind,
  UpdateRepositoryRequest,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { type SettingsSection, useUiStore } from "../store/uiStore";
import { logger } from "../utils/logger";
import { KEYBOARD_SHORTCUTS } from "../utils/shortcuts";

function formatMailingListSource(source: string): string {
  switch (source) {
    case "catalog":
      return "内置目录";
    case "git_config":
      return "git config";
    case "b4_config":
      return ".b4-config";
    case "maintainers":
      return "MAINTAINERS";
    default:
      return source;
  }
}

interface SettingsPageProps {
  repos: ReadonlyArray<RepositoryDto>;
  subscriptions: ReadonlyArray<SubscriptionDto>;
  onCreateRepo: (payload: CreateRepositoryRequest) => Promise<void>;
  onUpdateRepo?: (
    repoId: string,
    payload: UpdateRepositoryRequest,
  ) => Promise<void>;
  onDeleteRepo: (repoId: string) => Promise<void>;
  onSyncRepo: (repoId: string) => Promise<void>;
  onCreateSubscription: (payload: CreateSubscriptionRequest) => Promise<void>;
  onToggleSubscription: (sub: SubscriptionDto) => Promise<void>;
  onDeleteSubscription: (subId: string) => Promise<void>;
  onExportJson: () => Promise<void>;
}

const SUB_KINDS: ReadonlyArray<{ value: SubscriptionKind; label: string }> = [
  { value: "lei_query", label: "lei 查询" },
  { value: "b4_mbox", label: "b4 mbox" },
  { value: "github_pr_query", label: "GitHub PR 查询" },
  { value: "github_pr_number", label: "GitHub PR 编号" },
];

const SETTINGS_NAV_ITEMS: ReadonlyArray<{
  id: SettingsSection;
  label: string;
  description: string;
  Icon: typeof FolderGit2;
}> = [
  {
    id: "repositories",
    label: "仓库接入",
    description: "管理 GitHub PR 与邮件列表仓库、本地路径及固定槽位。",
    Icon: FolderGit2,
  },
  {
    id: "subscriptions",
    label: "订阅规则",
    description: "配置 lei 查询、b4 mbox 与 GitHub PR 同步订阅。",
    Icon: Radio,
  },
  {
    id: "data",
    label: "数据与备份",
    description: "导出 Coranto 本地配置、草稿、已阅状态与状态覆盖记录。",
    Icon: Database,
  },
  {
    id: "system",
    label: "守护进程与环境",
    description: "只读查看当前 corantod 连接状态、版本与运行时信息。",
    Icon: Server,
  },
  {
    id: "logs",
    label: "运行日志与诊断",
    description: "检索脱敏后的守护进程与前端运行日志，并一键导出诊断包。",
    Icon: ScrollText,
  },
  {
    id: "shortcuts",
    label: "快捷键",
    description: "查看工作台与设置页面的键盘操作速查表。",
    Icon: Keyboard,
  },
];

export function SettingsPage({
  repos,
  subscriptions,
  onCreateRepo,
  onUpdateRepo,
  onDeleteRepo,
  onSyncRepo,
  onCreateSubscription,
  onToggleSubscription,
  onDeleteSubscription,
  onExportJson,
}: SettingsPageProps) {
  const section = useUiStore((s) => s.settingsSection);
  const setSettingsSection = useUiStore((s) => s.setSettingsSection);
  const setSettingsOpen = useUiStore((s) => s.setSettingsOpen);
  const notifyError = useUiStore((s) => s.notifyError);
  const authenticated = useUiStore((s) => s.authenticated);
  const wsConnected = useUiStore((s) => s.wsConnected);
  const queryClient = useQueryClient();

  const [repoSlug, setRepoSlug] = useState("");
  const [repoName, setRepoName] = useState("");
  const [repoProtocol, setRepoProtocol] = useState<ProtocolKind>("github_pr");
  const [repoLocalPath, setRepoLocalPath] = useState("");
  const [repoSlot, setRepoSlot] = useState<string>("");

  const [editingRepoId, setEditingRepoId] = useState<string | null>(null);
  const [editRepoName, setEditRepoName] = useState("");
  const [editRepoLocalPath, setEditRepoLocalPath] = useState("");
  const [editRepoSlot, setEditRepoSlot] = useState<string>("");
  const [isSavingRepoEdit, setIsSavingRepoEdit] = useState(false);

  const [ghSearchQuery, setGhSearchQuery] = useState("");
  const [ghSearching, setGhSearching] = useState(false);
  const [ghSearchError, setGhSearchError] = useState<string | null>(null);
  const [ghSearchResults, setGhSearchResults] = useState<
    GithubRepoSearchItemDto[] | null
  >(null);

  const [inspectingLocal, setInspectingLocal] = useState(false);
  const [inspectError, setInspectError] = useState<string | null>(null);
  const [inspectedRepo, setInspectedRepo] =
    useState<InspectLocalRepoResponse | null>(null);

  const [subRepoId, setSubRepoId] = useState("");
  const [subKind, setSubKind] = useState<SubscriptionKind>("github_pr_query");
  const [subQuery, setSubQuery] = useState("");
  const [togglingMlId, setTogglingMlId] = useState<string | null>(null);

  const [logLevelFilter, setLogLevelFilter] = useState<"all" | LogLevel>("all");
  const [logSearchQuery, setLogSearchQuery] = useState("");
  const [isExportingDiagnostics, setIsExportingDiagnostics] = useState(false);

  const infoQuery = useQuery({
    queryKey: queryKeys.info,
    queryFn: () => apiClient.getInfo(),
    enabled: authenticated && section === "system",
  });

  const logsQuery = useQuery({
    queryKey: queryKeys.logs({
      level: logLevelFilter,
      q: logSearchQuery.trim(),
    }),
    queryFn: () =>
      apiClient.listLogs({
        level: logLevelFilter,
        q: logSearchQuery.trim() || undefined,
        limit: 200,
      }),
    enabled: authenticated && section === "logs",
  });

  const handleExportDiagnostics = async () => {
    setIsExportingDiagnostics(true);
    try {
      const bundle = await apiClient.exportDiagnosticLogs();
      const stamp = new Date(bundle.exported_at)
        .toISOString()
        .replace(/[:.]/g, "-");
      const blob = new Blob([JSON.stringify(bundle, null, 2)], {
        type: "application/json",
      });
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = `coranto-diagnostics-${stamp}.json`;
      document.body.appendChild(link);
      link.click();
      link.remove();
      URL.revokeObjectURL(url);
      logger.info("settings", "exported redacted diagnostic log bundle", {
        entries: bundle.entries.length,
      });
    } catch (err) {
      notifyError(err instanceof Error ? err.message : "导出脱敏诊断包失败");
    } finally {
      setIsExportingDiagnostics(false);
    }
  };

  const activeNav =
    SETTINGS_NAV_ITEMS.find((item) => item.id === section) ??
    SETTINGS_NAV_ITEMS[0]!;
  const effectiveSubRepoId = subRepoId || repos[0]?.id || "";
  const selectedSubRepo = repos.find((r) => r.id === effectiveSubRepoId);

  const mailingListsQuery = useQuery({
    queryKey: queryKeys.discoveredMailingLists(effectiveSubRepoId),
    queryFn: () => apiClient.listRepoMailingLists(effectiveSubRepoId),
    enabled:
      authenticated &&
      section === "subscriptions" &&
      effectiveSubRepoId.length > 0,
  });

  const runAction = async (
    action: () => Promise<void>,
    fallbackMessage: string,
  ): Promise<void> => {
    try {
      await action();
    } catch (err) {
      notifyError(err instanceof Error ? err.message : fallbackMessage);
    }
  };

  const handleSearchGithub = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const trimmed = ghSearchQuery.trim();
    if (!trimmed) {
      setGhSearchError("请输入 GitHub 仓库搜索关键词");
      return;
    }
    setGhSearching(true);
    setGhSearchError(null);
    try {
      const resp = await apiClient.searchGithubRepos(trimmed);
      setGhSearchResults(resp.items);
    } catch (err) {
      setGhSearchResults(null);
      const message =
        err instanceof Error ? err.message : "搜索 GitHub 仓库失败";
      setGhSearchError(message);
    } finally {
      setGhSearching(false);
    }
  };

  const handleSelectGithubRepo = (item: GithubRepoSearchItemDto) => {
    setRepoSlug(item.full_name);
    setRepoName(item.name);
    setRepoProtocol("github_pr");
    setGhSearchResults(null);
    setGhSearchError(null);
  };

  const handleInspectLocalRepo = async () => {
    const trimmed = repoLocalPath.trim();
    if (!trimmed) {
      setInspectError("请先填写本地 Git 仓库路径");
      return;
    }
    setInspectingLocal(true);
    setInspectError(null);
    try {
      const result = await apiClient.inspectLocalRepo({
        local_git_path: trimmed,
      });
      setInspectedRepo(result);
    } catch (err) {
      setInspectedRepo(null);
      const message =
        err instanceof Error ? err.message : "检测本地仓库上游失败";
      setInspectError(message);
    } finally {
      setInspectingLocal(false);
    }
  };

  const handleApplyInspectedRepo = () => {
    if (!inspectedRepo) {
      return;
    }
    const targetSlug =
      inspectedRepo.upstream_slug ?? inspectedRepo.detected_slug ?? "";
    if (targetSlug) {
      setRepoSlug(targetSlug);
    }
    if (inspectedRepo.suggested_display_name) {
      setRepoName(inspectedRepo.suggested_display_name);
    }
    setRepoProtocol(inspectedRepo.suggested_protocol);
    setRepoLocalPath(inspectedRepo.local_path);
  };

  const handleAddRepo = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const slug = repoSlug.trim();
    const displayName = repoName.trim();
    if (!slug || !displayName) {
      notifyError("请填写仓库 slug 与显示名称");
      return;
    }
    const parsedSlot =
      repoSlot === "" ? undefined : Number.parseInt(repoSlot, 10);
    await runAction(async () => {
      await onCreateRepo({
        slug,
        display_name: displayName,
        protocol: repoProtocol,
        local_git_path: repoLocalPath.trim() || undefined,
        pinned_slot: Number.isNaN(parsedSlot) ? undefined : parsedSlot,
      });
      setRepoSlug("");
      setRepoName("");
      setRepoLocalPath("");
      setRepoSlot("");
      setInspectedRepo(null);
      setInspectError(null);
    }, "添加仓库失败");
  };

  const handleStartEditRepo = (repo: RepositoryDto) => {
    setEditingRepoId(repo.id);
    setEditRepoName(repo.display_name);
    setEditRepoLocalPath(repo.local_git_path ?? "");
    setEditRepoSlot(
      repo.pinned_slot !== undefined ? String(repo.pinned_slot) : "",
    );
  };

  const handleCancelEditRepo = () => {
    setEditingRepoId(null);
    setEditRepoName("");
    setEditRepoLocalPath("");
    setEditRepoSlot("");
  };

  const handleSaveEditRepo = async (
    e: FormEvent<HTMLFormElement>,
    repo: RepositoryDto,
  ) => {
    e.preventDefault();
    if (!onUpdateRepo) {
      return;
    }
    const trimmedName = editRepoName.trim();
    if (!trimmedName) {
      notifyError("显示名称不能为空");
      return;
    }
    const trimmedPath = editRepoLocalPath.trim();
    const clearLocalGitPath =
      trimmedPath.length === 0 && Boolean(repo.local_git_path);
    const parsedSlot =
      editRepoSlot === "" ? undefined : Number.parseInt(editRepoSlot, 10);
    const clearPinnedSlot =
      editRepoSlot === "" && repo.pinned_slot !== undefined;

    setIsSavingRepoEdit(true);
    try {
      await onUpdateRepo(repo.id, {
        display_name: trimmedName,
        local_git_path: trimmedPath.length > 0 ? trimmedPath : undefined,
        clear_local_git_path: clearLocalGitPath,
        pinned_slot:
          parsedSlot !== undefined && !Number.isNaN(parsedSlot)
            ? parsedSlot
            : undefined,
        clear_pinned_slot: clearPinnedSlot,
      });
      handleCancelEditRepo();
    } catch (err) {
      notifyError(err instanceof Error ? err.message : "更新仓库失败");
    } finally {
      setIsSavingRepoEdit(false);
    }
  };

  const handleToggleDiscoveredList = async (
    item: DiscoveredMailingListDto,
    checked: boolean,
  ) => {
    if (!effectiveSubRepoId) {
      return;
    }
    setTogglingMlId(item.id);
    try {
      const existingSub = item.subscription_id
        ? subscriptions.find((s) => s.id === item.subscription_id)
        : undefined;
      if (checked) {
        if (existingSub && !existingSub.enabled) {
          await onToggleSubscription(existingSub);
        } else if (!existingSub) {
          await onCreateSubscription({
            repo_id: effectiveSubRepoId,
            kind: item.kind,
            query: item.query_expr,
            enabled: true,
          });
        }
      } else if (existingSub && existingSub.enabled) {
        await onToggleSubscription(existingSub);
      } else if (item.subscription_id) {
        await onDeleteSubscription(item.subscription_id);
      }
      await queryClient.invalidateQueries({
        queryKey: queryKeys.discoveredMailingLists(effectiveSubRepoId),
      });
    } catch (err) {
      notifyError(err instanceof Error ? err.message : "更新邮件列表订阅失败");
    } finally {
      setTogglingMlId(null);
    }
  };

  const handleAddSub = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!effectiveSubRepoId || !subQuery.trim()) {
      notifyError("请选择仓库并填写订阅查询规则");
      return;
    }
    await runAction(async () => {
      await onCreateSubscription({
        repo_id: effectiveSubRepoId,
        kind: subKind,
        query: subQuery.trim(),
        enabled: true,
      });
      setSubQuery("");
      await queryClient.invalidateQueries({
        queryKey: queryKeys.discoveredMailingLists(effectiveSubRepoId),
      });
    }, "添加订阅失败");
  };

  return (
    <main
      aria-label="设置页面"
      className="canvas-sheet relative flex-1 flex flex-col h-full min-w-0 overflow-hidden"
    >
      <header className="h-[52px] px-5 hairline-b flex items-center justify-between gap-3 shrink-0 bg-white/95 backdrop-blur-md">
        <div className="flex items-center gap-3 min-w-0">
          <button
            type="button"
            className="flex items-center gap-1.5 px-2.5 py-1.5 -ml-1.5 rounded-[7px] text-[12.5px] font-medium text-[#1D1D1F] bg-black/[0.045] hover:bg-black/[0.08] transition-colors cursor-pointer shrink-0"
            onClick={() => setSettingsOpen(false)}
          >
            <ArrowLeft className="w-3.5 h-3.5" />
            返回工作台
          </button>
          <span className="text-[#C7C7CC]">/</span>
          <span className="text-[13.5px] font-semibold text-[#1D1D1F] truncate">
            设置
          </span>
          <span className="text-[#C7C7CC]">/</span>
          <span className="text-[13px] text-[#6E6E73] truncate">
            {activeNav.label}
          </span>
        </div>

        <div className="flex items-center gap-2 shrink-0 text-[11.5px] text-[#86868B]">
          <span>
            <kbd className="kbd-hint">Esc</kbd> 返回
          </span>
          <span>
            <kbd className="kbd-hint">⌘,</kbd> 切换
          </span>
        </div>
      </header>

      <div className="flex-1 flex min-h-0 overflow-hidden">
        <nav
          aria-label="设置导航"
          className="w-[220px] shrink-0 hairline-r bg-[#FAFAFC] p-3 flex flex-col gap-1 overflow-y-auto"
        >
          {SETTINGS_NAV_ITEMS.map(({ id, label, Icon }) => {
            const active = section === id;
            return (
              <button
                key={id}
                type="button"
                aria-current={active ? "page" : undefined}
                className={`w-full px-3 py-2 rounded-[8px] flex items-center gap-2.5 text-[13px] text-left transition-colors cursor-pointer ${
                  active
                    ? "bg-white text-[#1D1D1F] font-medium shadow-[0_1px_3px_rgba(15,23,42,0.08),0_0_0_0.5px_rgba(15,23,42,0.05)]"
                    : "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.035]"
                }`}
                onClick={() => setSettingsSection(id)}
              >
                <Icon className="w-4 h-4 shrink-0" />
                <span className="truncate">{label}</span>
              </button>
            );
          })}
        </nav>

        <div className="flex-1 overflow-y-auto px-6 py-6 lg:px-10 lg:py-8 bg-white">
          <div className="w-full max-w-[1160px] 2xl:max-w-[1320px] mx-auto space-y-6">
            <div className="pb-4 hairline-b">
              <h1 className="text-[19px] font-semibold tracking-[-0.02em] text-[#1D1D1F]">
                {activeNav.label}
              </h1>
              <p className="mt-1 text-[12.5px] text-[#6E6E73]">
                {activeNav.description}
              </p>
            </div>

            {section === "repositories" && (
              <section className="space-y-4">
                <h2 className="text-[12px] font-semibold text-[#6E6E73] uppercase tracking-[0.04em]">
                  已接入仓库 ({repos.length})
                </h2>

                <div className="space-y-2">
                  {repos.length === 0 && (
                    <p className="text-[12.5px] text-[#86868B] py-4 px-4 rounded-[10px] bg-black/[0.02] border border-dashed border-black/[0.08]">
                      暂无仓库配置，请在下方表单添加 GitHub PR 或邮件列表仓库。
                    </p>
                  )}
                  {repos.map((repo) => {
                    const isEditing = editingRepoId === repo.id;
                    if (isEditing) {
                      return (
                        <form
                          key={repo.id}
                          aria-label={`编辑仓库 ${repo.display_name}`}
                          onSubmit={(e) => void handleSaveEditRepo(e, repo)}
                          className="px-4 py-3 rounded-[10px] bg-[#FAFAFC] border border-[#0071E3]/35 shadow-[0_1px_2px_rgba(15,23,42,0.04)] space-y-2.5 text-[12.5px]"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="font-mono-code text-[11.5px] text-[#6E6E73] truncate">
                              {repo.slug}
                            </span>
                            <span className="text-[11px] text-[#86868B] shrink-0">
                              {repo.protocol === "github_pr"
                                ? "GitHub PR"
                                : "Mailing List"}
                            </span>
                          </div>
                          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                            <input
                              type="text"
                              aria-label="编辑显示名称"
                              placeholder="显示名称"
                              value={editRepoName}
                              onChange={(e) => setEditRepoName(e.target.value)}
                              className="h-[32px] px-2.5 rounded-[6px] bg-white border border-black/[0.12] text-[12.5px] outline-none focus:border-[#0071E3]"
                            />
                            <select
                              aria-label="编辑固定槽位"
                              value={editRepoSlot}
                              onChange={(e) => setEditRepoSlot(e.target.value)}
                              className="h-[32px] px-2 rounded-[6px] bg-white border border-black/[0.12] text-[12.5px] outline-none"
                            >
                              <option value="">不固定</option>
                              <option value="0">槽位 1</option>
                              <option value="1">槽位 2</option>
                              <option value="2">槽位 3</option>
                              <option value="3">槽位 4</option>
                            </select>
                            <input
                              type="text"
                              aria-label="编辑本地 Git 路径"
                              placeholder="可选本地 Git 路径（留空则清除）"
                              value={editRepoLocalPath}
                              onChange={(e) =>
                                setEditRepoLocalPath(e.target.value)
                              }
                              className="sm:col-span-2 h-[32px] px-2.5 rounded-[6px] bg-white border border-black/[0.12] text-[12px] font-mono-code outline-none focus:border-[#0071E3]"
                            />
                          </div>
                          <div className="flex items-center justify-end gap-2">
                            <button
                              type="button"
                              disabled={isSavingRepoEdit}
                              onClick={handleCancelEditRepo}
                              className="h-[28px] px-3 rounded-[6px] bg-white border border-black/[0.1] text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] cursor-pointer"
                            >
                              取消
                            </button>
                            <button
                              type="submit"
                              disabled={isSavingRepoEdit}
                              className="h-[28px] px-3 rounded-[6px] bg-[#1D1D1F] hover:bg-[#0071E3] text-white text-[12px] font-medium cursor-pointer disabled:opacity-60"
                            >
                              {isSavingRepoEdit ? "保存中…" : "保存修改"}
                            </button>
                          </div>
                        </form>
                      );
                    }
                    return (
                      <div
                        key={repo.id}
                        className="px-4 py-3 rounded-[10px] bg-white border border-black/[0.075] shadow-[0_1px_2px_rgba(15,23,42,0.03)] flex items-center justify-between gap-3 text-[12.5px]"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="flex items-center gap-2 min-w-0">
                            <span className="font-medium text-[#1D1D1F] truncate">
                              {repo.display_name}
                            </span>
                            <span className="font-mono-code text-[11.5px] text-[#6E6E73] truncate">
                              {repo.slug}
                            </span>
                          </div>
                          <div className="text-[11.5px] text-[#86868B] flex flex-wrap items-center gap-x-2">
                            <span>
                              {repo.protocol === "github_pr"
                                ? "GitHub PR"
                                : "Mailing List"}
                            </span>
                            {repo.pinned_slot !== undefined && (
                              <span>· 固定槽位 {repo.pinned_slot + 1}</span>
                            )}
                            {repo.local_git_path && (
                              <span className="font-mono-code truncate">
                                · {repo.local_git_path}
                              </span>
                            )}
                          </div>
                        </div>
                        <div className="flex items-center gap-1.5 shrink-0">
                          {onUpdateRepo && (
                            <button
                              type="button"
                              className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
                              title="编辑仓库"
                              aria-label={`编辑 ${repo.display_name}`}
                              onClick={() => handleStartEditRepo(repo)}
                            >
                              <Pencil className="w-3.5 h-3.5" />
                            </button>
                          )}
                          <button
                            type="button"
                            className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
                            title="手动只读同步"
                            aria-label={`同步 ${repo.display_name}`}
                            onClick={() =>
                              void runAction(() => onSyncRepo(repo.id), "同步仓库失败")
                            }
                          >
                            <RefreshCw className="w-3.5 h-3.5" />
                          </button>
                          <button
                            type="button"
                            className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#CF222E] hover:bg-[#FFF3F2] cursor-pointer"
                            title="删除仓库"
                            aria-label={`删除 ${repo.display_name}`}
                            onClick={() =>
                              void runAction(() => onDeleteRepo(repo.id), "删除仓库失败")
                            }
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>

                <div className="p-4 rounded-[10px] bg-[#FAFAFC] border border-black/[0.06] space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="text-[12.5px] font-semibold text-[#1D1D1F]">
                      从 GitHub 搜索并预填
                    </h3>
                    <span className="text-[11px] text-[#86868B]">
                      通过本机只读 `gh search repos` 查询
                    </span>
                  </div>
                  <form
                    onSubmit={(e) => void handleSearchGithub(e)}
                    className="flex gap-2"
                  >
                    <div className="relative flex-1 min-w-0">
                      <Search className="w-3.5 h-3.5 text-[#86868B] absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                      <input
                        type="text"
                        aria-label="搜索 GitHub 仓库"
                        placeholder="搜索 GitHub 仓库（如 torvalds/linux）"
                        value={ghSearchQuery}
                        onChange={(e) => setGhSearchQuery(e.target.value)}
                        className="w-full h-[34px] pl-8 pr-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none focus:border-[#0071E3]"
                      />
                    </div>
                    <button
                      type="submit"
                      disabled={ghSearching}
                      className="h-[34px] px-3 rounded-[7px] bg-white hover:bg-black/[0.04] border border-black/[0.10] text-[12.5px] font-medium text-[#1D1D1F] inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-60 shrink-0"
                    >
                      {ghSearching ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      ) : (
                        <Search className="w-3.5 h-3.5" />
                      )}
                      搜索 GitHub
                    </button>
                  </form>

                  {ghSearchError && (
                    <p
                      role="alert"
                      className="text-[12px] text-[#CF222E] bg-[#FFF3F2] border border-[#CF222E]/20 rounded-[7px] px-3 py-2"
                    >
                      {ghSearchError}
                    </p>
                  )}

                  {ghSearchResults !== null && (
                    <div
                      aria-label="GitHub 搜索结果"
                      className="rounded-[8px] border border-black/[0.08] bg-white divide-y divide-black/[0.05] max-h-[260px] overflow-y-auto"
                    >
                      {ghSearchResults.length === 0 ? (
                        <p className="px-3 py-3 text-[12px] text-[#86868B]">
                          未找到匹配的 GitHub 仓库。
                        </p>
                      ) : (
                        ghSearchResults.map((item) => (
                          <button
                            key={item.full_name}
                            type="button"
                            className="w-full px-3 py-2.5 text-left hover:bg-[#0071E3]/[0.05] transition-colors flex items-start justify-between gap-3 cursor-pointer"
                            onClick={() => handleSelectGithubRepo(item)}
                          >
                            <div className="min-w-0 space-y-0.5">
                              <div className="flex items-center gap-1.5 min-w-0">
                                <span className="font-mono-code text-[12.5px] font-medium text-[#1D1D1F] truncate">
                                  {item.full_name}
                                </span>
                                {item.is_private && (
                                  <span className="inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded bg-black/[0.05] text-[10.5px] text-[#6E6E73] shrink-0">
                                    <Lock className="w-2.5 h-2.5" />
                                    私有
                                  </span>
                                )}
                              </div>
                              {item.description && (
                                <p className="text-[11.5px] text-[#6E6E73] line-clamp-1">
                                  {item.description}
                                </p>
                              )}
                            </div>
                            <div className="flex items-center gap-2 shrink-0 text-[11.5px] text-[#86868B]">
                              <span className="inline-flex items-center gap-1">
                                <Star className="w-3 h-3" />
                                {item.stargazers_count.toLocaleString()}
                              </span>
                              <span className="text-[#0071E3] font-medium">
                                选择
                              </span>
                            </div>
                          </button>
                        ))
                      )}
                    </div>
                  )}
                </div>

                <form
                  onSubmit={(e) => void handleAddRepo(e)}
                  className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 p-4 rounded-[10px] bg-black/[0.02] border border-black/[0.06]"
                >
                  <input
                    type="text"
                    placeholder="Slug（如 torvalds/linux）"
                    value={repoSlug}
                    onChange={(e) => setRepoSlug(e.target.value)}
                    className="h-[34px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none focus:border-[#0071E3]"
                  />
                  <input
                    type="text"
                    placeholder="显示名（如 Linux）"
                    value={repoName}
                    onChange={(e) => setRepoName(e.target.value)}
                    className="h-[34px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none focus:border-[#0071E3]"
                  />
                  <select
                    value={repoProtocol}
                    onChange={(e) =>
                      setRepoProtocol(
                        e.target.value === "mailing_list"
                          ? "mailing_list"
                          : "github_pr",
                      )
                    }
                    aria-label="仓库协议"
                    className="h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none"
                  >
                    <option value="github_pr">GitHub PR</option>
                    <option value="mailing_list">Mailing List</option>
                  </select>
                  <select
                    value={repoSlot}
                    onChange={(e) => setRepoSlot(e.target.value)}
                    aria-label="固定槽位"
                    className="h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none"
                  >
                    <option value="">不固定</option>
                    <option value="0">槽位 1</option>
                    <option value="1">槽位 2</option>
                    <option value="2">槽位 3</option>
                    <option value="3">槽位 4</option>
                  </select>
                  <div className="sm:col-span-2 flex gap-2">
                    <input
                      type="text"
                      placeholder="可选本地 Git 路径"
                      value={repoLocalPath}
                      onChange={(e) => setRepoLocalPath(e.target.value)}
                      className="flex-1 min-w-0 h-[34px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] font-mono-code outline-none focus:border-[#0071E3]"
                    />
                    <button
                      type="button"
                      disabled={inspectingLocal || !repoLocalPath.trim()}
                      onClick={() => void handleInspectLocalRepo()}
                      className="h-[34px] px-3 rounded-[7px] bg-white hover:bg-black/[0.04] border border-black/[0.10] text-[12.5px] font-medium text-[#1D1D1F] inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50 shrink-0"
                    >
                      {inspectingLocal ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      ) : (
                        <GitFork className="w-3.5 h-3.5" />
                      )}
                      检测上游
                    </button>
                  </div>

                  {inspectError && (
                    <p
                      role="alert"
                      className="sm:col-span-2 text-[12px] text-[#CF222E] bg-[#FFF3F2] border border-[#CF222E]/20 rounded-[7px] px-3 py-2"
                    >
                      {inspectError}
                    </p>
                  )}

                  {inspectedRepo && (
                    <div
                      aria-label="本地仓库检测结果"
                      className="sm:col-span-2 p-3.5 rounded-[8px] bg-white border border-[#0071E3]/25 space-y-2.5 text-[12px]"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0 space-y-0.5">
                          <div className="flex items-center gap-1.5 flex-wrap font-medium text-[#1D1D1F]">
                            {inspectedRepo.is_fork &&
                            inspectedRepo.upstream_slug ? (
                              <>
                                <GitFork className="w-3.5 h-3.5 text-[#0071E3] shrink-0" />
                                <span>检测到 Fork 上游：</span>
                                {inspectedRepo.detected_slug && (
                                  <span className="font-mono-code text-[#6E6E73]">
                                    {inspectedRepo.detected_slug}
                                  </span>
                                )}
                                <span className="text-[#86868B]">→</span>
                                <span className="font-mono-code text-[#0071E3]">
                                  {inspectedRepo.upstream_slug}
                                </span>
                              </>
                            ) : inspectedRepo.detected_slug ? (
                              <>
                                <FolderGit2 className="w-3.5 h-3.5 text-[#1A7F37] shrink-0" />
                                <span>检测到仓库：</span>
                                <span className="font-mono-code text-[#1D1D1F]">
                                  {inspectedRepo.detected_slug}
                                </span>
                              </>
                            ) : (
                              <>
                                <Mail className="w-3.5 h-3.5 text-[#6E6E73] shrink-0" />
                                <span>
                                  未检测到 GitHub 远端
                                  {inspectedRepo.discovered_mailing_lists
                                    .length > 0
                                    ? `（发现 ${inspectedRepo.discovered_mailing_lists.length} 个邮件列表）`
                                    : ""}
                                </span>
                              </>
                            )}
                          </div>
                          <div className="font-mono-code text-[11px] text-[#86868B] truncate">
                            {inspectedRepo.local_path}
                          </div>
                        </div>
                        <button
                          type="button"
                          aria-label="关闭检测结果"
                          onClick={() => setInspectedRepo(null)}
                          className="p-1 rounded text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer shrink-0"
                        >
                          <X className="w-3.5 h-3.5" />
                        </button>
                      </div>

                      {inspectedRepo.remotes.length > 0 && (
                        <ul className="space-y-1 border-t border-black/[0.06] pt-2">
                          {inspectedRepo.remotes.map((remote) => (
                            <li
                              key={remote.name}
                              className="flex items-center justify-between gap-2 text-[11.5px]"
                            >
                              <span className="font-mono-code font-medium text-[#1D1D1F] shrink-0">
                                {remote.name}
                              </span>
                              <span className="font-mono-code text-[#6E6E73] truncate">
                                {remote.fetch_url}
                              </span>
                            </li>
                          ))}
                        </ul>
                      )}

                      {inspectedRepo.gh_lookup_note && (
                        <p className="text-[11.5px] text-[#9A6700] bg-[#FFF8E6] border border-[#9A6700]/20 rounded-[6px] px-2.5 py-1.5">
                          {inspectedRepo.gh_lookup_note}
                        </p>
                      )}

                      {inspectedRepo.discovered_mailing_lists.length > 0 && (
                        <div className="text-[11.5px] text-[#6E6E73] border-t border-black/[0.06] pt-2">
                          已发现邮件列表：{" "}
                          <span className="font-mono-code text-[#1D1D1F]">
                            {inspectedRepo.discovered_mailing_lists
                              .slice(0, 4)
                              .map((ml) => ml.list_address)
                              .join("、")}
                            {inspectedRepo.discovered_mailing_lists.length > 4
                              ? ` 等 ${inspectedRepo.discovered_mailing_lists.length} 个`
                              : ""}
                          </span>
                        </div>
                      )}

                      <div className="flex items-center justify-end gap-2 pt-1">
                        <button
                          type="button"
                          onClick={handleApplyInspectedRepo}
                          className="h-[30px] px-3 rounded-[6px] bg-[#0071E3] hover:bg-[#0062C4] text-white text-[12px] font-medium inline-flex items-center gap-1 cursor-pointer"
                        >
                          <Check className="w-3.5 h-3.5" />
                          应用推荐配置
                        </button>
                      </div>
                    </div>
                  )}

                  <div className="sm:col-span-2 flex justify-end">
                    <button
                      type="submit"
                      className="h-[34px] px-4 rounded-[7px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium inline-flex items-center justify-center gap-1.5 cursor-pointer"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      添加仓库
                    </button>
                  </div>
                </form>
              </section>
            )}

            {section === "subscriptions" && (
              <section className="space-y-4">
                <h2 className="text-[12px] font-semibold text-[#6E6E73] uppercase tracking-[0.04em]">
                  订阅规则 ({subscriptions.length})
                </h2>

                <div className="space-y-2">
                  {subscriptions.length === 0 && (
                    <p className="text-[12.5px] text-[#86868B] py-4 px-4 rounded-[10px] bg-black/[0.02] border border-dashed border-black/[0.08]">
                      暂无订阅规则。
                    </p>
                  )}
                  {subscriptions.map((sub) => {
                    const owner = repos.find((r) => r.id === sub.repo_id);
                    return (
                      <div
                        key={sub.id}
                        className="px-4 py-3 rounded-[10px] bg-white border border-black/[0.075] shadow-[0_1px_2px_rgba(15,23,42,0.03)] flex items-center justify-between gap-3 text-[12.5px]"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="font-mono-code text-[#1D1D1F] truncate">
                            {sub.query}
                          </div>
                          <div className="text-[11.5px] text-[#86868B]">
                            {owner?.display_name ?? sub.repo_id} · {sub.kind}
                          </div>
                        </div>
                        <div className="flex items-center gap-2 shrink-0">
                          <button
                            type="button"
                            className={`px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium cursor-pointer ${
                              sub.enabled
                                ? "bg-[#34C759]/12 text-[#1A7F37]"
                                : "bg-black/[0.05] text-[#6E6E73]"
                            }`}
                            onClick={() =>
                              void runAction(async () => {
                                await onToggleSubscription(sub);
                                await queryClient.invalidateQueries({
                                  queryKey: queryKeys.discoveredMailingLists(
                                    sub.repo_id,
                                  ),
                                });
                              }, "更新订阅状态失败")
                            }
                          >
                            {sub.enabled ? "已启用" : "已停用"}
                          </button>
                          <button
                            type="button"
                            aria-label={`删除订阅 ${sub.query}`}
                            className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#CF222E] hover:bg-[#FFF3F2] cursor-pointer"
                            onClick={() =>
                              void runAction(async () => {
                                await onDeleteSubscription(sub.id);
                                await queryClient.invalidateQueries({
                                  queryKey: queryKeys.discoveredMailingLists(
                                    sub.repo_id,
                                  ),
                                });
                              }, "删除订阅失败")
                            }
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>

                {repos.length > 0 ? (
                  <div className="space-y-4">
                    <div className="p-4 rounded-[10px] bg-[#FAFAFC] border border-black/[0.06] space-y-3">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="min-w-0">
                          <h3 className="text-[12.5px] font-semibold text-[#1D1D1F] flex items-center gap-1.5">
                            <Mail className="w-3.5 h-3.5 text-[#6E6E73]" />
                            发现的邮件列表（可选订阅）
                          </h3>
                          <p className="mt-0.5 text-[11.5px] text-[#6E6E73]">
                            仅根据目录与本地仓库配置给出候选，勾选后才会创建订阅，不会自动订阅。
                          </p>
                        </div>
                        <select
                          value={effectiveSubRepoId}
                          onChange={(e) => setSubRepoId(e.target.value)}
                          aria-label="选择要查看邮件列表的仓库"
                          className="h-[30px] px-2.5 rounded-[6px] bg-white border border-black/[0.10] text-[12px] outline-none shrink-0"
                        >
                          {repos.map((r) => (
                            <option key={r.id} value={r.id}>
                              {r.display_name}（
                              {r.protocol === "mailing_list"
                                ? "Mailing List"
                                : "GitHub PR"}
                              ）
                            </option>
                          ))}
                        </select>
                      </div>

                      {selectedSubRepo?.protocol === "github_pr" && (
                        <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 rounded-[7px] bg-[#FFF8E6] border border-[#9A6700]/20 text-[11.5px] text-[#9A6700]">
                          <span>
                            当前仓库为 GitHub PR 协议；订阅 `lei` 邮件列表需要以 Mailing List 协议接入对应仓库。
                          </span>
                          <button
                            type="button"
                            className="px-2.5 py-1 rounded-[6px] bg-white border border-[#9A6700]/30 text-[#9A6700] hover:bg-[#FFF3D1] font-medium cursor-pointer shrink-0"
                            onClick={() => {
                              setRepoSlug(selectedSubRepo.slug);
                              setRepoName(selectedSubRepo.display_name);
                              setRepoProtocol("mailing_list");
                              setRepoLocalPath(
                                selectedSubRepo.local_git_path ?? "",
                              );
                              setSettingsSection("repositories");
                            }}
                          >
                            以 Mailing List 协议接入
                          </button>
                        </div>
                      )}

                      {mailingListsQuery.isLoading ? (
                        <div className="flex items-center gap-2 text-[12px] text-[#86868B] py-2">
                          <Loader2 className="w-3.5 h-3.5 animate-spin" />
                          正在检测邮件列表…
                        </div>
                      ) : mailingListsQuery.isError ? (
                        <p className="text-[12px] text-[#CF222E]">
                          {mailingListsQuery.error instanceof Error
                            ? mailingListsQuery.error.message
                            : "加载邮件列表候选失败"}
                        </p>
                      ) : (mailingListsQuery.data?.items.length ?? 0) === 0 ? (
                        <p className="text-[12px] text-[#86868B] py-1">
                          未发现匹配的邮件列表，可在下方手动添加自定义订阅规则。
                        </p>
                      ) : (
                        <ul className="divide-y divide-black/[0.06] rounded-[8px] border border-black/[0.08] bg-white">
                          {mailingListsQuery.data?.items.map((item) => {
                            const isGithubRepo =
                              selectedSubRepo?.protocol === "github_pr";
                            const isBusy = togglingMlId === item.id;
                            return (
                              <li
                                key={item.id}
                                className="px-3 py-2.5 flex items-start gap-3 text-[12.5px]"
                              >
                                <input
                                  type="checkbox"
                                  checked={item.subscribed}
                                  disabled={isGithubRepo || isBusy}
                                  aria-label={`订阅邮件列表 ${item.list_address}`}
                                  onChange={(e) =>
                                    void handleToggleDiscoveredList(
                                      item,
                                      e.target.checked,
                                    )
                                  }
                                  className="mt-1 h-4 w-4 rounded border-black/[0.2] accent-[#0071E3] cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
                                />
                                <div className="min-w-0 flex-1 space-y-0.5">
                                  <div className="flex flex-wrap items-center gap-2">
                                    <span className="font-medium text-[#1D1D1F]">
                                      {item.name}
                                    </span>
                                    <span className="font-mono-code text-[11.5px] text-[#6E6E73]">
                                      {item.list_address}
                                    </span>
                                    <span className="px-1.5 py-0.5 rounded bg-black/[0.05] text-[10.5px] text-[#6E6E73]">
                                      {formatMailingListSource(item.source)}
                                    </span>
                                    {item.subscribed && (
                                      <span className="px-1.5 py-0.5 rounded bg-[#34C759]/12 text-[10.5px] font-medium text-[#1A7F37]">
                                        已订阅
                                      </span>
                                    )}
                                  </div>
                                  <p className="text-[11.5px] text-[#6E6E73]">
                                    {item.description}
                                  </p>
                                  <div className="font-mono-code text-[11px] text-[#86868B]">
                                    {item.query_expr}
                                  </div>
                                </div>
                              </li>
                            );
                          })}
                        </ul>
                      )}
                    </div>

                    <div className="space-y-2">
                      <h3 className="text-[12px] font-semibold text-[#6E6E73] uppercase tracking-[0.04em]">
                        手动添加自定义订阅规则
                      </h3>
                      <form
                        onSubmit={(e) => void handleAddSub(e)}
                        className="grid grid-cols-1 sm:grid-cols-4 gap-2.5 p-4 rounded-[10px] bg-black/[0.02] border border-black/[0.06]"
                      >
                        <select
                          value={effectiveSubRepoId}
                          onChange={(e) => setSubRepoId(e.target.value)}
                          aria-label="订阅所属仓库"
                          className="h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none"
                        >
                          {repos.map((r) => (
                            <option key={r.id} value={r.id}>
                              {r.display_name}
                            </option>
                          ))}
                        </select>
                        <select
                          value={subKind}
                          onChange={(e) => {
                            const matched = SUB_KINDS.find(
                              (k) => k.value === e.target.value,
                            );
                            if (matched) {
                              setSubKind(matched.value);
                            }
                          }}
                          aria-label="订阅类型"
                          className="h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none"
                        >
                          {SUB_KINDS.map((k) => (
                            <option key={k.value} value={k.value}>
                              {k.label}
                            </option>
                          ))}
                        </select>
                        <input
                          type="text"
                          placeholder="查询表达式或 PR 号"
                          value={subQuery}
                          onChange={(e) => setSubQuery(e.target.value)}
                          className="h-[34px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none focus:border-[#0071E3]"
                        />
                        <button
                          type="submit"
                          className="h-[34px] px-3 rounded-[7px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium flex items-center justify-center gap-1.5 cursor-pointer"
                        >
                          <Plus className="w-3.5 h-3.5" />
                          添加订阅
                        </button>
                      </form>
                    </div>
                  </div>
                ) : (
                  <div className="p-4 rounded-[10px] bg-black/[0.02] border border-black/[0.06] flex items-center justify-between gap-3 text-[12.5px] text-[#6E6E73]">
                    <span>添加订阅规则前请先接入至少一个仓库。</span>
                    <button
                      type="button"
                      className="px-3 py-1.5 rounded-[7px] bg-[#1D1D1F] text-white text-[12px] font-medium cursor-pointer shrink-0"
                      onClick={() => setSettingsSection("repositories")}
                    >
                      前往仓库接入
                    </button>
                  </div>
                )}
              </section>
            )}

            {section === "data" && (
              <section className="p-5 rounded-[12px] bg-[#FAFAFC] border border-black/[0.06] space-y-4">
                <div>
                  <h2 className="text-[14px] font-semibold text-[#1D1D1F]">
                    导出本地状态备份（JSON）
                  </h2>
                  <p className="mt-1.5 text-[12.5px] text-[#6E6E73] leading-[1.6]">
                    导出内容包含已接入仓库、订阅规则、本地回信草稿、逐文件已阅状态、分诊与角色覆盖记录及构建配方；不包含会话 Cookie、CSRF 令牌或审批密钥。
                  </p>
                </div>
                <button
                  type="button"
                  className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-[8px] text-[12.5px] font-medium bg-[#1D1D1F] hover:bg-[#323236] text-white transition-colors cursor-pointer"
                  onClick={() => void runAction(onExportJson, "导出备份失败")}
                >
                  <Download className="w-4 h-4" />
                  导出 JSON 备份
                </button>
              </section>
            )}

            {section === "system" && (
              <section className="space-y-4">
                <div className="rounded-[12px] border border-black/[0.075] overflow-hidden divide-y divide-black/[0.06]">
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]">
                    <span className="text-[#6E6E73]">WebSocket 实时连接</span>
                    <span
                      className={`inline-flex items-center gap-1.5 font-medium ${
                        wsConnected ? "text-[#1A7F37]" : "text-[#86868B]"
                      }`}
                    >
                      <span
                        className={`w-2 h-2 rounded-full ${
                          wsConnected ? "bg-[#34C759]" : "bg-[#C7C7CC]"
                        }`}
                      />
                      {wsConnected ? "已连接" : "未连接"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]">
                    <span className="text-[#6E6E73]">守护进程版本</span>
                    <span className="font-mono-code text-[#1D1D1F]">
                      {infoQuery.isLoading
                        ? "读取中…"
                        : infoQuery.isError
                          ? "无法读取"
                          : infoQuery.data
                            ? `${infoQuery.data.name} ${infoQuery.data.version}`
                            : "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]">
                    <span className="text-[#6E6E73]">API 版本</span>
                    <span className="font-mono-code text-[#1D1D1F]">
                      {infoQuery.data?.api_version ?? "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]">
                    <span className="text-[#6E6E73]">监听地址</span>
                    <span className="font-mono-code text-[#1D1D1F]">
                      {infoQuery.data?.bind_addr ?? "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]">
                    <span className="text-[#6E6E73]">托管静态资源</span>
                    <span className="text-[#1D1D1F]">
                      {infoQuery.data
                        ? infoQuery.data.static_assets_available
                          ? "可用"
                          : "未构建"
                        : "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]">
                    <span className="text-[#6E6E73]">访问模式</span>
                    <span className="text-[#1D1D1F]">
                      同源相对路径 `/api/v1`（本机浏览器 / SSH 转发 / Tauri 共用）
                    </span>
                  </div>
                </div>

                <div className="p-4 rounded-[12px] bg-[#FAFAFC] border border-black/[0.06] space-y-1.5">
                  <h2 className="text-[12.5px] font-semibold text-[#1D1D1F]">
                    后续扩展区域（只读说明）
                  </h2>
                  <p className="text-[12px] text-[#6E6E73] leading-[1.6]">
                    本页已为 CLI / Provider 配置、身份与 Trailer 策略及沙箱护栏预留分类结构；在后端对应接口就绪前，暂不提供无效开关或占位表单。
                  </p>
                </div>
              </section>
            )}

            {section === "logs" && (
              <section className="space-y-4">
                <div className="flex flex-wrap items-center gap-2">
                  <select
                    aria-label="日志级别筛选"
                    value={logLevelFilter}
                    onChange={(e) => {
                      const val = e.target.value;
                      if (
                        val === "all" ||
                        val === "error" ||
                        val === "warn" ||
                        val === "info" ||
                        val === "debug" ||
                        val === "trace"
                      ) {
                        setLogLevelFilter(val);
                      }
                    }}
                    className="h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none"
                  >
                    <option value="all">全部级别</option>
                    <option value="error">Error</option>
                    <option value="warn">Warn+</option>
                    <option value="info">Info+</option>
                    <option value="debug">Debug+</option>
                  </select>

                  <div className="relative flex-1 min-w-[180px]">
                    <Search className="w-3.5 h-3.5 text-[#86868B] absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                    <input
                      type="text"
                      aria-label="搜索日志"
                      placeholder="搜索组件、消息或字段…"
                      value={logSearchQuery}
                      onChange={(e) => setLogSearchQuery(e.target.value)}
                      className="w-full h-[34px] pl-8 pr-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none focus:border-[#0071E3]"
                    />
                  </div>

                  <button
                    type="button"
                    disabled={logsQuery.isFetching}
                    onClick={() => void logsQuery.refetch()}
                    className="h-[34px] px-3 rounded-[7px] bg-white hover:bg-black/[0.04] border border-black/[0.10] text-[12.5px] font-medium text-[#1D1D1F] inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-60 shrink-0"
                  >
                    <RefreshCw
                      className={`w-3.5 h-3.5 ${
                        logsQuery.isFetching ? "animate-spin" : ""
                      }`}
                    />
                    刷新日志
                  </button>

                  <button
                    type="button"
                    disabled={isExportingDiagnostics}
                    onClick={() => void handleExportDiagnostics()}
                    className="h-[34px] px-3.5 rounded-[7px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-60 shrink-0"
                  >
                    <Download className="w-3.5 h-3.5" />
                    {isExportingDiagnostics ? "导出中…" : "导出脱敏诊断包"}
                  </button>
                </div>

                {logsQuery.data && (
                  <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11.5px] text-[#6E6E73]">
                    <span>已保留 {logsQuery.data.total_retained} 条</span>
                    <span>当前级别：{logsQuery.data.log_level}</span>
                    <span>格式：{logsQuery.data.log_format}</span>
                    <span className="font-mono-code truncate">
                      目录：{logsQuery.data.log_dir}
                    </span>
                  </div>
                )}

                {logsQuery.isLoading ? (
                  <div className="flex items-center gap-2 text-[12.5px] text-[#86868B] py-6">
                    <Loader2 className="w-4 h-4 animate-spin" />
                    正在读取运行日志…
                  </div>
                ) : logsQuery.isError ? (
                  <p
                    role="alert"
                    className="text-[12.5px] text-[#CF222E] bg-[#FFF3F2] border border-[#CF222E]/20 rounded-[8px] px-3.5 py-2.5"
                  >
                    {logsQuery.error instanceof Error
                      ? logsQuery.error.message
                      : "加载运行日志失败"}
                  </p>
                ) : (logsQuery.data?.entries.length ?? 0) === 0 ? (
                  <p className="text-[12.5px] text-[#86868B] py-6 px-4 rounded-[10px] bg-black/[0.02] border border-dashed border-black/[0.08]">
                    当前筛选条件下暂无日志记录。
                  </p>
                ) : (
                  <div className="rounded-[12px] border border-black/[0.075] overflow-x-auto bg-white">
                    <table
                      aria-label="运行日志列表"
                      className="w-full text-left border-collapse text-[12px]"
                    >
                      <thead className="bg-[#FAFAFC] border-b border-black/[0.06] text-[11px] text-[#6E6E73] uppercase tracking-[0.03em]">
                        <tr>
                          <th className="py-2 px-3 font-medium whitespace-nowrap">
                            时间
                          </th>
                          <th className="py-2 px-2.5 font-medium whitespace-nowrap">
                            级别
                          </th>
                          <th className="py-2 px-2.5 font-medium whitespace-nowrap">
                            来源
                          </th>
                          <th className="py-2 px-2.5 font-medium whitespace-nowrap">
                            组件
                          </th>
                          <th className="py-2 px-3 font-medium">消息与脱敏字段</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-black/[0.05]">
                        {logsQuery.data?.entries.map((entry, idx) => {
                          const badgeClass =
                            entry.level === "error"
                              ? "bg-[#FFF3F2] text-[#CF222E]"
                              : entry.level === "warn"
                                ? "bg-[#FFF8E6] text-[#9A6700]"
                                : entry.level === "info"
                                  ? "bg-[#0071E3]/10 text-[#0058B0]"
                                  : "bg-black/[0.05] text-[#6E6E73]";
                          const fieldPairs = entry.fields
                            ? Object.entries(entry.fields)
                            : [];
                          const timeLabel = new Date(
                            entry.timestamp_unix_ms,
                          ).toLocaleTimeString();
                          return (
                            <tr
                              key={`${entry.timestamp_unix_ms}-${entry.source}-${entry.component}-${idx}`}
                              className="align-top hover:bg-black/[0.015]"
                            >
                              <td className="py-2 px-3 font-mono-code text-[11px] text-[#86868B] whitespace-nowrap">
                                {timeLabel}
                              </td>
                              <td className="py-2 px-2.5 whitespace-nowrap">
                                <span
                                  className={`inline-block px-1.5 py-0.5 rounded font-mono-code text-[10.5px] font-medium ${badgeClass}`}
                                >
                                  {entry.level}
                                </span>
                              </td>
                              <td className="py-2 px-2.5 whitespace-nowrap">
                                <span className="inline-block px-1.5 py-0.5 rounded bg-black/[0.045] font-mono-code text-[10.5px] text-[#1D1D1F]">
                                  {entry.source}
                                </span>
                              </td>
                              <td className="py-2 px-2.5 font-mono-code text-[11.5px] text-[#1D1D1F] whitespace-nowrap">
                                {entry.component}
                              </td>
                              <td className="py-2 px-3 min-w-[240px] space-y-1">
                                <div className="text-[#1D1D1F] break-words">
                                  {entry.message}
                                </div>
                                {fieldPairs.length > 0 && (
                                  <div className="flex flex-wrap gap-1.5">
                                    {fieldPairs.map(([k, v]) => (
                                      <span
                                        key={k}
                                        className="font-mono-code text-[10.5px] px-1.5 py-0.5 rounded bg-black/[0.035] text-[#6E6E73] break-all"
                                      >
                                        {k}={v}
                                      </span>
                                    ))}
                                  </div>
                                )}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </section>
            )}

            {section === "shortcuts" && (
              <section className="rounded-[12px] border border-black/[0.075] overflow-hidden">
                <ul className="divide-y divide-black/[0.05]">
                  {KEYBOARD_SHORTCUTS.map((entry) => (
                    <li
                      key={entry.keys}
                      className="px-4 py-3 flex items-center justify-between gap-4 text-[12.5px]"
                    >
                      <span className="text-[#1D1D1F]">{entry.desc}</span>
                      <kbd className="kbd-hint shrink-0">{entry.keys}</kbd>
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </div>
        </div>
      </div>
    </main>
  );
}
