import { refreshFields } from "../utils/prRefresh";
import { refreshStatusKey } from "../hooks/usePrRefresh";
import type { PrRefreshStatus } from "../generated";
import { StorageSettings } from "./StorageSettings";
import { HardDrive } from "lucide-react";
import { useRepoSync } from "../store/repoSync";
import { useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  Check,
  CheckCircle2,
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
  RotateCcw,
  ScrollText,
  Search,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  Star,
  Trash2,
  UserCheck,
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
import {
  type CodeFontFamilyPreset,
  type SettingsSection,
  type UiFontFamilyPreset,
  useUiStore,
} from "../store/uiStore";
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

type SettingsNavGroupId = "general" | "workspace" | "utility";

interface SettingsNavItem {
  id: SettingsSection;
  group: SettingsNavGroupId;
  groupLabel: string;
  label: string;
  description: string;
  keywords: ReadonlyArray<string>;
  Icon: typeof FolderGit2;
}

const SETTINGS_NAV_ITEMS: ReadonlyArray<SettingsNavItem> = [
  {
    id: "general",
    group: "general",
    groupLabel: "通用",
    label: "常规",
    description: "配置界面与代码排版字体、字号及默认工作台偏好。",
    keywords: ["自动刷新", "周期", "同步", "refresh", "appearance", "font", "typography", "diff", "字体", "字号", "外观", "常规", "偏好"],
    Icon: SlidersHorizontal,
  },
  {
    id: "accounts",
    group: "general",
    groupLabel: "通用",
    label: "账号与认证",
    description: "查看当前本机 GitHub CLI (`gh`) 登录账号并快速切换默认访问身份。",
    keywords: ["github", "gh", "account", "auth", "login", "账号", "认证", "切换", "身份"],
    Icon: ShieldCheck,
  },
  {
    id: "shortcuts",
    group: "general",
    groupLabel: "通用",
    label: "快捷键",
    description: "查看工作台与设置页面的键盘操作速查表。",
    keywords: ["keyboard", "hotkey", "shortcut", "键盘", "快捷键"],
    Icon: Keyboard,
  },
  {
    id: "repositories",
    group: "workspace",
    groupLabel: "工作区与同步",
    label: "仓库接入",
    description: "连接 GitHub 或邮件列表，管理评审来源和同步状态。",
    keywords: ["repo", "github", "git", "slot", "仓库", "接入", "槽位"],
    Icon: FolderGit2,
  },
  {
    id: "subscriptions",
    group: "workspace",
    groupLabel: "工作区与同步",
    label: "订阅规则",
    description: "配置 lei 查询、b4 mbox 与 GitHub PR 同步订阅。",
    keywords: ["subscription", "lei", "b4", "mbox", "pr", "订阅", "邮件列表"],
    Icon: Radio,
  },
  {
    id: "storage", group: "workspace", groupLabel: "工作区与同步", label: "存储管理",
    description: "查看项目工作树，管理构建缓存与自动回收。",
    keywords: ["storage", "worktree", "缓存", "空间", "工作树"], Icon: HardDrive,
  },
  {
    id: "data",
    group: "workspace",
    groupLabel: "工作区与同步",
    label: "数据与备份",
    description: "导出 Coranto 本地配置、草稿、已阅状态与状态覆盖记录。",
    keywords: ["export", "backup", "json", "数据", "备份", "导出"],
    Icon: Database,
  },
  {
    id: "system",
    group: "utility",
    groupLabel: "维护与诊断",
    label: "守护进程与环境",
    description: "只读查看当前 corantod 连接状态、版本与运行时信息。",
    keywords: ["daemon", "corantod", "version", "env", "守护进程", "环境", "版本"],
    Icon: Server,
  },
  {
    id: "logs",
    group: "utility",
    groupLabel: "维护与诊断",
    label: "运行日志与诊断",
    description: "检索脱敏后的守护进程与前端运行日志，并一键导出诊断包。",
    keywords: ["log", "diagnostic", "debug", "日志", "诊断", "导出"],
    Icon: ScrollText,
  },
];

function SettingCard({
  title,
  description,
  children,
}: {
  title: string;
  description?: string;
  children: ReactNode;
}) {
  return (
    <div className="rounded-[11px] bg-white border border-black/[0.075] shadow-[0_1px_2px_rgba(15,23,42,0.03)] overflow-hidden">
      <div className="px-4 py-3 bg-[#FAFAFC]/80 border-b border-black/[0.06]">
        <h2 className="text-[12.5px] font-semibold text-[#1D1D1F]">{title}</h2>
        {description && (
          <p className="mt-0.5 text-[11.5px] text-[#6E6E73]">{description}</p>
        )}
      </div>
      <div className="divide-y divide-black/[0.055]">{children}</div>
    </div>
  );
}

function SettingRow({
  title,
  description,
  control,
}: {
  title: string;
  description: string;
  control: ReactNode;
}) {
  return (
    <div className="px-4 py-3.5 flex flex-wrap sm:flex-nowrap items-center justify-between gap-4">
      <div className="min-w-0 space-y-0.5">
        <div className="text-ui font-medium text-[#1D1D1F]">{title}</div>
        <p className="text-ui-sm text-[#6E6E73] leading-[1.45]">
          {description}
        </p>
      </div>
      <div className="shrink-0 flex items-center gap-2">{control}</div>
    </div>
  );
}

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
  const preferences = useUiStore((s) => s.preferences);
  const refreshStatus = useQuery<Record<string, PrRefreshStatus>>({
    queryKey: refreshStatusKey, queryFn: skipToken,
  });
  const statuses = repos.flatMap(({ id }) => refreshStatus.data?.[id] ?? [])
    .sort((a, b) => (b.last_success ?? 0) - (a.last_success ?? 0));
  const latest = Math.max(0, ...statuses.map((s) => s.last_success ?? 0));
  const quota = statuses.find((s) => s.remaining !== null);
  const paused = Math.max(0, ...statuses.map((s) => s.paused_until ?? 0));
  const updatePreferences = useUiStore((s) => s.updatePreferences);
  const resetPreferences = useUiStore((s) => s.resetPreferences);
  const notifySuccess = useUiStore((s) => s.notifySuccess);
  const notifyError = useUiStore((s) => s.notifyError);
  const authenticated = useUiStore((s) => s.authenticated);
  const wsConnected = useUiStore((s) => s.wsConnected);
  const queryClient = useQueryClient();

  const [navSearch, setNavSearch] = useState("");
  const [switchingGhUser, setSwitchingGhUser] = useState<string | null>(null);
  const navSearchInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey) {
        return;
      }
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      e.preventDefault();
      navSearchInputRef.current?.focus();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const { recent, pending, progress, summary } = useRepoSync();
  const [adding, setAdding] = useState(false);
  const [repoSlug, setRepoSlug] = useState("");
  const [repoName, setRepoName] = useState("");
  const [repoProtocol, setRepoProtocol] = useState<ProtocolKind>("github_pr");
  const [repoLocalPath, setRepoLocalPath] = useState("");
  const [autoClone, setAutoClone] = useState(true);
  const github = repoProtocol === "github_pr";
  const repoIdentifier = github
    ? repoSlug.trim().replace(/^https:\/\/github\.com\//i, "").replace(/\/$/, "").replace(/\.git$/, "")
    : repoSlug.trim();
  const defaultName = github ? repoIdentifier.split("/")[1] ?? "" : "";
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

  const githubAuthQuery = useQuery({
    queryKey: queryKeys.githubAuth,
    queryFn: () => apiClient.getGithubAuthStatus(),
    enabled: authenticated && section === "accounts",
    retry: false,
  });

  const handleSwitchGithubAccount = async (username: string, host: string) => {
    setSwitchingGhUser(username);
    try {
      const updated = await apiClient.switchGithubAccount({ username, host });
      queryClient.setQueryData(queryKeys.githubAuth, updated);
      notifySuccess(`已切换 GitHub CLI 活跃账号为 ${username}`);
    } catch (err) {
      notifyError(err instanceof Error ? err.message : "切换 GitHub 账号失败");
    } finally {
      setSwitchingGhUser(null);
    }
  };

  const handleRestoreDefaults = () => {
    resetPreferences();
    notifySuccess("已恢复常规偏好设置为默认值");
  };

  const filteredNavItems = useMemo(() => {
    const q = navSearch.trim().toLowerCase();
    if (!q) {
      return SETTINGS_NAV_ITEMS;
    }
    return SETTINGS_NAV_ITEMS.filter(
      (item) =>
        item.label.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q) ||
        item.groupLabel.toLowerCase().includes(q) ||
        item.keywords.some((kw) => kw.toLowerCase().includes(q)),
    );
  }, [navSearch]);

  const generalNavItems = filteredNavItems.filter((i) => i.group === "general");
  const workspaceNavItems = filteredNavItems.filter((i) => i.group === "workspace");
  const utilityNavItems = filteredNavItems.filter((i) => i.group === "utility");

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
  const selectedSubRepo = repos.find((r) => r.id === subRepoId) ?? repos[0];
  const effectiveSubRepoId = selectedSubRepo?.id ?? "";
  const isMail = selectedSubRepo?.protocol === "mailing_list";
  const kinds = SUB_KINDS.filter((kind) => kind.value.startsWith("github_") !== isMail);
  const effectiveKind = kinds.find((kind) => kind.value === subKind)?.value ??
    (isMail ? "lei_query" : "github_pr_query");

  const mailingListsQuery = useQuery({
    queryKey: queryKeys.discoveredMailingLists(effectiveSubRepoId),
    queryFn: () => apiClient.listRepoMailingLists(effectiveSubRepoId),
    enabled:
      authenticated &&
      section === "subscriptions" &&
      isMail && effectiveSubRepoId.length > 0,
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
    if (adding || ghSearching || inspectingLocal) return;
    const slug = repoIdentifier;
    const displayName = repoName.trim() || defaultName;
    if (!slug || !displayName) {
      notifyError("请填写仓库标识和显示名称");
      return;
    }
    const parsedSlot =
      repoSlot === "" ? undefined : Number.parseInt(repoSlot, 10);
    setAdding(true);
    await runAction(async () => {
      await onCreateRepo({
        slug,
        display_name: displayName,
        protocol: repoProtocol,
        local_git_path: repoLocalPath.trim() || undefined,
        managed: github && !repoLocalPath.trim() && autoClone ? true : undefined,
        pinned_slot: Number.isNaN(parsedSlot) ? undefined : parsedSlot,
      });
      setGhSearchQuery("");
      setGhSearchResults(null);
      setGhSearchError(null);
      setRepoProtocol("github_pr");
      setRepoSlug("");
      setRepoName("");
      setRepoLocalPath("");
      setAutoClone(true);
      setRepoSlot("");
      setInspectedRepo(null);
      setInspectError(null);
    }, "添加仓库失败");
    setAdding(false);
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
        kind: effectiveKind,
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
        <div className="flex items-center gap-2.5 min-w-0">
          <button
            type="button"
            className="flex items-center gap-1.5 px-2.5 py-1.5 -ml-1.5 rounded-[7px] text-[12.5px] font-medium text-[#1D1D1F] bg-black/[0.045] hover:bg-black/[0.08] transition-colors cursor-pointer shrink-0"
            onClick={() => setSettingsOpen(false)}
          >
            <ArrowLeft className="w-3.5 h-3.5" />
            返回工作台
          </button>
          <span className="text-[#C7C7CC]">/</span>
          <span className="text-[13px] font-medium text-[#6E6E73] shrink-0">
            设置
          </span>
          <span className="text-[#C7C7CC]">/</span>
          <span className="text-[12.5px] text-[#86868B] hidden sm:inline shrink-0">
            {activeNav.groupLabel}
          </span>
          <span className="text-[#C7C7CC] hidden sm:inline">/</span>
          <span className="text-[13.5px] font-semibold text-[#1D1D1F] truncate">
            {activeNav.label}
          </span>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={handleRestoreDefaults}
            title="恢复默认常规偏好设置"
            className="inline-flex items-center gap-1.5 h-[28px] px-2.5 rounded-[7px] border border-black/[0.08] bg-white hover:bg-[#F5F5F7] text-[12px] font-medium text-[#424245] hover:text-[#1D1D1F] transition-colors cursor-pointer"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            <span>恢复默认</span>
          </button>
          <div className="hidden md:flex items-center gap-2 text-[11.5px] text-[#86868B] px-1">
            <span>
              <kbd className="kbd-hint">Esc</kbd> 返回
            </span>
            <span>
              <kbd className="kbd-hint">⌘,</kbd> 切换
            </span>
          </div>
          <button
            type="button"
            aria-label="关闭设置"
            title="关闭设置 (Esc)"
            onClick={() => setSettingsOpen(false)}
            className="w-[28px] h-[28px] rounded-[7px] flex items-center justify-center text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.06] transition-colors cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
      </header>

      <div className="flex-1 flex min-h-0 overflow-hidden">
        <nav
          aria-label="设置导航"
          className="w-[244px] shrink-0 hairline-r bg-[#FAFAFC] p-3 flex flex-col gap-3 overflow-y-auto"
        >
          <div className="relative flex items-center">
            <Search className="w-3.5 h-3.5 text-[#86868B] absolute left-2.5 pointer-events-none" />
            <input
              ref={navSearchInputRef}
              type="search"
              aria-label="搜索设置"
              value={navSearch}
              onChange={(e) => setNavSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && filteredNavItems.length > 0) {
                  setSettingsSection(filteredNavItems[0]!.id);
                }
              }}
              placeholder="搜索设置…"
              className="w-full h-[30px] pl-8 pr-8 rounded-[8px] bg-white border border-black/[0.08] text-[12px] text-[#1D1D1F] placeholder:text-[#86868B] outline-none focus:border-[#0071E3]/50 focus:ring-2 focus:ring-[#0071E3]/12 transition-all"
            />
            {navSearch.length > 0 ? (
              <button
                type="button"
                aria-label="清空设置搜索"
                onClick={() => setNavSearch("")}
                className="absolute right-2 text-[#86868B] hover:text-[#1D1D1F] cursor-pointer"
              >
                <X className="w-3 h-3" />
              </button>
            ) : (
              <kbd className="kbd-hint absolute right-2 pointer-events-none text-[10px]">
                /
              </kbd>
            )}
          </div>

          {filteredNavItems.length === 0 ? (
            <p className="px-2 py-4 text-[12px] text-[#86868B] text-center">
              未找到匹配的设置项
            </p>
          ) : (
            <>
              {generalNavItems.length > 0 && (
                <div className="space-y-1">
                  <div className="px-2.5 pb-0.5 text-ui-meta font-semibold uppercase tracking-[0.05em] text-[#606067]">
                    通用
                  </div>
                  {generalNavItems.map(({ id, label, Icon }) => {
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
                </div>
              )}

              {workspaceNavItems.length > 0 && (
                <div className="space-y-1">
                  <div className="px-2.5 pb-0.5 text-ui-meta font-semibold uppercase tracking-[0.05em] text-[#606067]">
                    工作区与同步
                  </div>
                  {workspaceNavItems.map(({ id, label, Icon }) => {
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
                </div>
              )}

              <div className="mt-auto pt-3 border-t border-black/[0.06] space-y-2">
                {utilityNavItems.length > 0 && (
                  <div className="space-y-1">
                    <div className="px-2.5 pb-0.5 text-ui-meta font-semibold uppercase tracking-[0.05em] text-[#606067]">
                      维护与诊断
                    </div>
                    {utilityNavItems.map(({ id, label, Icon }) => {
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
                  </div>
                )}

                <div className="px-2.5 pt-1 flex items-center justify-between text-[11px] text-[#86868B]">
                  <span>Coranto</span>
                  <span className="font-mono-code">v0.1.0</span>
                </div>
              </div>
            </>
          )}
        </nav>

        <div className="flex-1 overflow-y-auto px-6 py-6 lg:px-10 lg:py-8 bg-white">
          <div className={`w-full mx-auto space-y-6 ${section === "repositories" || section === "subscriptions" ? "max-w-[960px]" : "max-w-[1160px] 2xl:max-w-[1320px]"}`}>
            <div className="pb-4 hairline-b">
              <h1 className="text-[19px] font-semibold tracking-[-0.02em] text-[#1D1D1F]">
                {activeNav.label}
              </h1>
              <p className="mt-1 text-[12.5px] text-[#6E6E73]">
                {activeNav.description}
              </p>
            </div>

            {section === "general" && (
              <section aria-label="常规设置" className="space-y-5">
                <SettingCard
                  title="外观与排版"
                  description="字体和字号会保存在本机。未安装所选字体时，自动使用本机可用的替代字体。"
                >
                  <SettingRow
                    title="界面字体"
                    description="用于导航、队列列表、讨论正文与设置页面的主要字体。"
                    control={
                      <select
                        aria-label="界面字体"
                        value={preferences.uiFontFamily}
                        onChange={(e) =>
                          updatePreferences({
                            uiFontFamily: e.target.value as UiFontFamilyPreset,
                          })
                        }
                        className="h-[32px] min-w-[180px] px-2.5 rounded-[7px] bg-[#FAFAFC] border border-black/[0.10] text-[12.5px] text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]"
                      >
                        <option value="system">系统字体</option>
                        <option value="inter">Inter（默认）</option>
                        <option value="noto-sans">Noto Sans SC</option>
                      </select>
                    }
                  />
                  <SettingRow
                    title="界面字号"
                    description="控制应用全局基础排版缩放比例。"
                    control={
                      <select
                        aria-label="界面字号"
                        value={String(preferences.uiFontSize)}
                        onChange={(e) =>
                          updatePreferences({
                            uiFontSize: Number(e.target.value) as 12 | 13 | 14 | 15,
                          })
                        }
                        className="h-[32px] min-w-[120px] px-2.5 rounded-[7px] bg-[#FAFAFC] border border-black/[0.10] text-[12.5px] text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]"
                      >
                        <option value="12">12 px（紧凑）</option>
                        <option value="13">13 px</option>
                        <option value="14">14 px（默认）</option>
                        <option value="15">15 px（大号）</option>
                      </select>
                    }
                  />
                  <SettingRow
                    title="代码与 Diff 字体"
                    description="用于 Unified / Split Diff、补丁代码片段与终端预览的等宽字体。"
                    control={
                      <select
                        aria-label="代码与 Diff 字体"
                        value={preferences.codeFontFamily}
                        onChange={(e) =>
                          updatePreferences({
                            codeFontFamily: e.target.value as CodeFontFamilyPreset,
                          })
                        }
                        className="h-[32px] min-w-[180px] px-2.5 rounded-[7px] bg-[#FAFAFC] border border-black/[0.10] text-[12.5px] text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]"
                      >
                        <option value="sf-mono">SF Mono / JetBrains Mono</option>
                        <option value="jetbrains-mono">JetBrains Mono（默认）</option>
                        <option value="fira-code">Fira Code</option>
                        <option value="system-mono">系统等宽 (ui-monospace)</option>
                      </select>
                    }
                  />
                  <SettingRow
                    title="代码字号"
                    description="控制代码 Diff 行与邮件等宽预览的字号大小。"
                    control={
                      <select
                        aria-label="代码字号"
                        value={String(preferences.codeFontSize)}
                        onChange={(e) =>
                          updatePreferences({
                            codeFontSize: Number(e.target.value) as 11 | 12 | 13 | 14,
                          })
                        }
                        className="h-[32px] min-w-[120px] px-2.5 rounded-[7px] bg-[#FAFAFC] border border-black/[0.10] text-[12.5px] text-[#1D1D1F] outline-none focus:bg-white focus:border-[#0071E3]"
                      >
                        <option value="11">11 px</option>
                        <option value="12">12 px</option>
                        <option value="13">13 px（默认）</option>
                        <option value="14">14 px</option>
                      </select>
                    }
                  />
                  <div className="px-4 py-3 bg-[#FAFAFC]/70">
                    <div className="text-[11px] font-medium text-[#86868B] mb-1.5">
                      排版预览
                    </div>
                    <div className="rounded-[8px] bg-white border border-black/[0.06] px-3 py-2 space-y-1">
                      <div className="text-[#1D1D1F]">
                        评审摘要：保持邮件正文在 72 列内换行，确保引用与补丁上下文清晰可读。
                      </div>
                      <div
                        className="font-mono-code text-code text-[#24292F] break-all"
                      >
                        + fn verify_worktree_path(root: &amp;Path, leaf: &amp;Path) -&gt; Result&lt;PathBuf&gt;
                      </div>
                    </div>
                  </div>
                </SettingCard>

                <SettingCard
                  title="工作台偏好"
                  description="定制默认 Diff 展示方式与收件箱队列密度。"
                >
                  <SettingRow
                    title="默认 Diff 视图模式"
                    description="切换进入改动标签页时默认采用的对比模式。"
                    control={
                      <div className="seg-track">
                        <button
                          type="button"
                          aria-pressed={preferences.defaultDiffView === "unified"}
                          onClick={() => updatePreferences({ defaultDiffView: "unified" })}
                          className={`seg-btn text-[12px] py-1 px-3 ${
                            preferences.defaultDiffView === "unified" ? "active" : ""
                          }`}
                        >
                          Unified
                        </button>
                        <button
                          type="button"
                          aria-pressed={preferences.defaultDiffView === "split"}
                          onClick={() => updatePreferences({ defaultDiffView: "split" })}
                          className={`seg-btn text-[12px] py-1 px-3 ${
                            preferences.defaultDiffView === "split" ? "active" : ""
                          }`}
                        >
                          Split
                        </button>
                      </div>
                    }
                  />
                  <SettingRow
                    title="紧凑队列列表"
                    description="减小左侧收件箱条目的上下间距，在一屏内显示更多待评审 PR 与补丁。"
                    control={
                      <button
                        type="button"
                        role="switch"
                        aria-label="紧凑队列列表"
                        aria-checked={preferences.compactQueueRows}
                        onClick={() =>
                          updatePreferences({
                            compactQueueRows: !preferences.compactQueueRows,
                          })
                        }
                        className={`relative inline-flex h-[22px] w-[38px] items-center rounded-full transition-colors cursor-pointer ${
                          preferences.compactQueueRows
                            ? "bg-[#0071E3]"
                            : "bg-black/[0.14]"
                        }`}
                      >
                        <span
                          className={`inline-block h-[18px] w-[18px] transform rounded-full bg-white shadow transition-transform ${
                            preferences.compactQueueRows
                              ? "translate-x-[18px]"
                              : "translate-x-[2px]"
                          }`}
                        />
                      </button>
                    }
                  />
                </SettingCard>
                <SettingCard title="GitHub PR 自动刷新" description="周期保存在本机。页面隐藏或空闲 6 分钟后暂停，返回时检查到期项目。额度不足时自动降频。">
                  <SettingRow title="自动刷新" description="仅更新 GitHub 评审数据，不拉取 Git 主线。关闭后仍可手动刷新。"
                    control={<button type="button" role="switch" aria-label="自动刷新" aria-checked={preferences.autoRefresh}
                      onClick={() => updatePreferences({ autoRefresh: !preferences.autoRefresh })}
                      className={`relative w-9 h-5 rounded-full transition-colors ${preferences.autoRefresh ? "bg-[#34C759]" : "bg-black/20"}`}>
                      <span className={`absolute top-0.5 left-0.5 h-4 w-4 bg-white rounded-full shadow transition-transform ${preferences.autoRefresh ? "translate-x-4" : ""}`} />
                    </button>}
                  />
                  {preferences.autoRefresh && refreshFields.map(({ key, title, description, values }) => (
                    <SettingRow key={key} title={title} description={description} control={
                      <select aria-label={title} value={preferences.refreshIntervals[key]}
                        className="h-[32px] min-w-[120px] px-2.5 rounded-[7px] bg-[#FAFAFC] border border-black/10 text-ui-sm focus:bg-white focus:border-[#0071E3]"
                        onChange={(e) => updatePreferences({ refreshIntervals: { ...preferences.refreshIntervals, [key]: Number(e.target.value) } })}>
                        {values.map((n) => <option key={n} value={n}>{n < 60 ? `${n} 秒` : `${n / 60} 分钟`}</option>)}
                      </select>
                    } />
                  ))}
                  {preferences.autoRefresh && <div className="px-4 py-3 text-ui-sm text-[#6E6E73] space-y-1">
                    <p>{latest ? `最近自动刷新 · ${new Date(latest * 1000).toLocaleString()}` : "等待首次自动刷新"}</p>
                    {quota && <p>GraphQL 剩余 {quota.remaining} / {quota.limit} 点 · 自动刷新近一小时已用 {quota.spent} / 1000 点</p>}
                    {paused > 0 ? <p>受额度限制，暂停至 {new Date(paused * 1000).toLocaleTimeString()}</p>
                      : statuses.some((s) => s.failed) && <p>部分刷新未完成，将自动重试。</p>}
                  </div>}
                </SettingCard>
              </section>
            )}

            {section === "accounts" && (
              <section aria-label="账号与认证" className="space-y-5">
                <SettingCard
                  title="GitHub CLI (`gh`) 账号"
                  description="Coranto 通过本机系统 `gh` CLI 读取 GitHub PR 与提交批量评审。在此可查看当前活跃账号并一键切换。"
                >
                  <div className="px-4 py-3 flex items-center justify-between gap-3 bg-[#FAFAFC]/50">
                    <div className="text-[12.5px] text-[#424245]">
                      {githubAuthQuery.isLoading ? (
                        <span className="inline-flex items-center gap-1.5 text-[#6E6E73]">
                          <Loader2 className="w-3.5 h-3.5 animate-spin" />
                          正在检测 `gh auth status`…
                        </span>
                      ) : githubAuthQuery.data?.active_account ? (
                        <span className="inline-flex items-center gap-1.5">
                          <CheckCircle2 className="w-4 h-4 text-[#1A7F37]" />
                          当前活跃账号：
                          <strong className="font-mono-code text-[#1D1D1F]">
                            {githubAuthQuery.data.active_account}
                          </strong>
                        </span>
                      ) : (
                        <span className="text-[#86868B]">
                          未检测到活跃的 GitHub CLI 登录账号
                        </span>
                      )}
                    </div>
                    <button
                      type="button"
                      disabled={githubAuthQuery.isFetching}
                      onClick={() => void githubAuthQuery.refetch()}
                      className="inline-flex items-center gap-1.5 h-[28px] px-2.5 rounded-[7px] border border-black/[0.08] bg-white hover:bg-[#F5F5F7] text-[12px] font-medium text-[#1D1D1F] transition-colors cursor-pointer disabled:opacity-50"
                    >
                      <RefreshCw
                        className={`w-3.5 h-3.5 ${
                          githubAuthQuery.isFetching ? "animate-spin" : ""
                        }`}
                      />
                      刷新状态
                    </button>
                  </div>

                  {githubAuthQuery.data?.error && (
                    <div className="px-4 py-3 text-[12px] text-[#8A4B00] bg-[#FFF8EB]">
                      {githubAuthQuery.data.error}
                    </div>
                  )}

                  {githubAuthQuery.error && (
                    <div
                      role="alert"
                      className="px-4 py-3 text-[12px] text-[#CF222E] bg-[#FFF3F2]"
                    >
                      {githubAuthQuery.error instanceof Error
                        ? githubAuthQuery.error.message
                        : "读取 GitHub CLI 登录状态失败"}
                    </div>
                  )}

                  {!githubAuthQuery.isLoading &&
                    (githubAuthQuery.data?.accounts.length ?? 0) === 0 && (
                      <div className="px-4 py-5 text-[12.5px] text-[#6E6E73] space-y-1.5">
                        <p>尚未在本地 `gh` CLI 中检测到已登录的 GitHub 账号。</p>
                        <p className="text-[11.5px] text-[#86868B]">
                          请在终端运行{" "}
                          <code className="font-mono-code px-1.5 py-0.5 rounded bg-black/[0.05] text-[#1D1D1F]">
                            gh auth login
                          </code>{" "}
                          完成登录后点击右上角刷新状态。
                        </p>
                      </div>
                    )}

                  {(githubAuthQuery.data?.accounts ?? []).map((acct) => (
                    <SettingRow
                      key={`${acct.host}:${acct.username}`}
                      title={acct.username}
                      description={[
                        acct.host,
                        acct.protocol ? `协议: ${acct.protocol}` : null,
                        acct.scopes.length > 0
                          ? `权限: ${acct.scopes.join(", ")}`
                          : null,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                      control={
                        acct.active ? (
                          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full bg-[#34C759]/12 text-[#1A7F37] text-[11.5px] font-medium">
                            <UserCheck className="w-3.5 h-3.5" />
                            当前使用中
                          </span>
                        ) : (
                          <button
                            type="button"
                            disabled={switchingGhUser !== null}
                            onClick={() =>
                              void handleSwitchGithubAccount(
                                acct.username,
                                acct.host,
                              )
                            }
                            className="h-[30px] px-3 rounded-[7px] bg-[#1D1D1F] hover:bg-[#0071E3] text-white text-[12px] font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer disabled:opacity-50"
                          >
                            {switchingGhUser === acct.username && (
                              <Loader2 className="w-3.5 h-3.5 animate-spin" />
                            )}
                            设为当前账号
                          </button>
                        )
                      }
                    />
                  ))}
                </SettingCard>
              </section>
            )}

            {section === "repositories" && (
              <section className="space-y-4">
                {repos.length > 0 && <h2 className="text-[14px] font-semibold">
                  已接入仓库 ({repos.length})
                </h2>}
                <div className="space-y-2 empty:hidden">
                  {repos.map((repo) => {
                    const result = recent[repo.id];
                    const syncing = pending[repo.id] || Boolean(progress[repo.id]);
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
                              readOnly={repo.managed}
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
                        <div className="flex items-center gap-3 min-w-0 flex-1">
                          <div className="shrink-0 rounded-[10px] bg-[#F1F6FE] p-2.5 text-[#0071E3]">
                            {repo.protocol === "github_pr" ? <FolderGit2 size={19} /> : <Mail size={19} />}
                          </div>
                          <div className="min-w-0">
                            <div className="flex items-center gap-2">
                              <span className="font-semibold text-[14px] truncate" title={repo.display_name}>{repo.display_name}</span>
                              <span className="shrink-0 text-[11px] bg-[#F5F5F7] text-[#55555D] px-2 py-0.5 rounded-md">
                                {repo.protocol === "github_pr" ? "GitHub PR" : "Mailing List"}
                              </span>
                            </div>
                            <div className="text-[12px] text-[#6E6E73] flex gap-2 mt-1">
                              <span className="truncate" title={repo.slug}>{repo.slug}</span>
                            {repo.pinned_slot !== undefined && (
                              <span>· 固定槽位 {repo.pinned_slot + 1}</span>
                            )}
                            {repo.managed ? (
                              <span className="shrink-0" title={repo.local_git_path}>
                                · Coranto 托管 · {repo.mainline ? `主线 ${repo.mainline}` : "等待首次克隆"}
                              </span>
                            ) : repo.local_git_path && (
                              <span className="font-mono-code truncate" title={repo.local_git_path}>
                                · {repo.local_git_path}
                              </span>
                            )}
                          </div>
                        </div>
                        </div>
                        <div role="status" className="max-w-[250px] text-right text-[12px] text-[#6E6E73]">
                          {syncing ? progress[repo.id] || (repo.managed ? (repo.mainline ? "正在更新主线与 PR…" : "正在克隆并同步…") : "正在同步…") : result ? (
                            <>
                              <div className={result.status === "failed" ? "text-[#CF222E]" : "text-[#1A7F37]"}>
                                {result.status === "failed" ? "同步失败" : result.status === "cancelled" ? "已停止同步" : `同步成功 · 更新 ${result.items_touched} 条`}
                              </div>
                              {summary[repo.id] && <div>{summary[repo.id]}</div>}
                              <time title="此浏览器最近一次同步">{new Date(result.synced_at * 1000).toLocaleString("zh-CN", {hour12:false})}</time>
                            </>
                          ) : "暂无同步记录"}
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
                            disabled={syncing}
                            title="手动只读同步"
                            aria-label={`同步 ${repo.display_name}`}
                            onClick={() =>
                              void runAction(() => onSyncRepo(repo.id), "同步仓库失败")
                            }
                          >
                            <RefreshCw className={syncing ? "w-4 h-4 animate-spin" : "w-4 h-4"} />
                          </button>
                          <button
                            type="button"
                            className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#CF222E] hover:bg-[#FFF3F2] cursor-pointer"
                            disabled={syncing}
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

                <fieldset disabled={adding} className="min-w-0 rounded-xl border border-black/10 overflow-hidden shadow-[0_2px_6px_rgba(15,23,42,0.04)]">
                <div className="px-5 py-4 bg-[#F7F9FC] border-b border-black/[0.07] space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <h2 className="text-[15px] font-semibold">接入新仓库</h2>
                    <span className="text-[12px] text-[#62626B]">选择搜索结果可自动填表，也可直接手动填写</span>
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
                        placeholder="输入仓库名或组织名/仓库名"
                        disabled={ghSearching}
                        value={ghSearchQuery}
                        onChange={(e) => { setGhSearchQuery(e.target.value); setGhSearchResults(null); setGhSearchError(null); }}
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
                  className="grid grid-cols-1 sm:grid-cols-2 gap-x-5 gap-y-4 p-5 text-[13px] text-[#3A3A40]"
                >
                  <label className="grid gap-1.5 min-w-0">
                    <span className="font-medium">仓库标识</span>
                    <input
                      type="text"
                      placeholder={github ? "team/project 或 GitHub 仓库网址" : "例如 team/project"}
                      value={repoSlug}
                      onChange={(e) => setRepoSlug(e.target.value)}
                      className="h-[38px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[13px] outline-none focus:border-[#0071E3]"
                    />
                  </label>
                  <label className="grid gap-1.5 min-w-0">
                    <span className="font-medium">显示名称</span>
                    <input
                      type="text"
                      placeholder={defaultName || "例如 Project"}
                      value={repoName}
                      onChange={(e) => setRepoName(e.target.value)}
                      className="h-[38px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[13px] outline-none focus:border-[#0071E3]"
                    />
                  </label>
                  <label className="grid gap-1.5 min-w-0">
                    <span className="font-medium">仓库协议</span>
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
                      className="h-[38px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[13px] outline-none focus:border-[#0071E3]"
                    >
                      <option value="github_pr">GitHub PR</option>
                      <option value="mailing_list">Mailing List</option>
                    </select>
                  </label>
                  <label className="grid gap-1.5 min-w-0">
                    <span className="font-medium">固定槽位</span>
                    <select
                      value={repoSlot}
                      onChange={(e) => setRepoSlot(e.target.value)}
                      aria-label="固定槽位"
                      className="h-[38px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[13px] outline-none focus:border-[#0071E3]"
                    >
                      <option value="">不固定</option>
                      <option value="0">槽位 1</option>
                      <option value="1">槽位 2</option>
                      <option value="2">槽位 3</option>
                      <option value="3">槽位 4</option>
                    </select>
                  </label>
                  <div className="sm:col-span-2 space-y-1.5">
                  <label htmlFor="repo-local-path" className="font-medium">本地 Git 路径 <span className="font-normal text-[#6E6E73]">（可选）</span></label>
                  <div className="flex gap-2">
                    <input
                      type="text"
                      id="repo-local-path"
                      placeholder="例如 /home/user/workspace/project"
                      value={repoLocalPath}
                      onChange={(e) => setRepoLocalPath(e.target.value)}
                      className="flex-1 min-w-0 h-[38px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[13px] font-mono-code outline-none focus:border-[#0071E3]"
                    />
                    <button
                      type="button"
                      disabled={inspectingLocal || !repoLocalPath.trim()}
                      onClick={() => void handleInspectLocalRepo()}
                      className="h-[38px] px-3 rounded-[7px] bg-white hover:bg-black/[0.04] border border-black/[0.10] text-[13px] font-medium text-[#1D1D1F] inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50 shrink-0"
                    >
                      {inspectingLocal ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      ) : (
                        <GitFork className="w-3.5 h-3.5" />
                      )}
                      检测上游
                    </button>
                  </div>

                  {github && !repoLocalPath.trim() ? (
                    <div className="space-y-1 pt-1">
                      <label className="inline-flex cursor-pointer items-center gap-2 font-medium">
                        <input type="checkbox" checked={autoClone} onChange={e => setAutoClone(e.target.checked)} />
                        由 Coranto 自动克隆并同步主线
                      </label>
                      <p className="text-[12px] text-[#65656D]">
                        {autoClone
                          ? "共享一份默认分支的 Git 对象库。首次准备工作树时获取对应 PR 提交。"
                          : "仅同步 PR 元数据。以后可在仓库设置中添加本地路径。"}
                      </p>
                    </div>
                  ) : (
                    <p className="text-[12px] text-[#65656D]">使用已有的本地仓库创建隔离工作树，由你维护本地分支和提交。</p>
                  )}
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

                  <div className="sm:col-span-2 flex items-center justify-between gap-3 pt-4 border-t border-black/[0.07]">
                    <p className="text-[12px] text-[#62626B]">
                      {repoProtocol === "github_pr" ? "同步个人相关的开放 PR 及最近更新的首页，其余按需加载。" : "添加后，请前往订阅规则选择邮件列表。"}
                    </p>
                    <button type="submit" disabled={adding || ghSearching || inspectingLocal}
                      className="h-[38px] px-5 rounded-lg bg-[#0071E3] hover:bg-[#0062C4] text-white text-[13px] font-medium inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50">
                      <Plus size={16} />
                      {adding ? "添加中…" : "添加仓库"}
                    </button>
                  </div>
                </form>
                </fieldset>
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
                    {!isMail ? (
                      <div className="p-4 rounded-[10px] bg-[#F4F8FE] text-[13px]">
                        <h3 className="font-semibold">GitHub PR 同步范围</h3>
                        <p className="mt-1 text-[#55555D]">自动同步个人相关的开放 PR，其余按需加载。可在收件箱按作者、路径、标签和 CI 筛选，或在这里补充跟踪已关闭的 PR。</p>
                      </div>
                    ) : (
                    <div className="p-4 rounded-[10px] bg-[#FAFAFC] border border-black/[0.06] space-y-3">
                      <h3 className="text-[13px] font-semibold flex items-center gap-1.5">
                        <Mail size={15} />发现的邮件列表（可选订阅）
                      </h3>
                      <p className="text-[12px] text-[#6E6E73]">勾选后才会创建订阅。</p>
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
                            const isBusy = togglingMlId === item.id;
                            return (
                              <li
                                key={item.id}
                                className="px-3 py-2.5 flex items-start gap-3 text-[12.5px]"
                              >
                                <input
                                  type="checkbox"
                                  checked={item.subscribed}
                                  disabled={isBusy}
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
                    )}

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
                          onChange={(e) => { setSubRepoId(e.target.value); setSubQuery(""); }}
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
                          value={effectiveKind}
                          onChange={(e) => {
                            const matched = kinds.find(
                              (k) => k.value === e.target.value,
                            );
                            if (matched) {
                              setSubKind(matched.value);
                            }
                          }}
                          aria-label="订阅类型"
                          className="h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none"
                        >
                          {kinds.map((k) => (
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

            {section === "storage" && <StorageSettings repos={repos}/>}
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
