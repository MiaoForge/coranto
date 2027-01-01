import { FileIcon } from "./FileIcon";
import { UpdateNavBadge, UpdateSettings } from "./SoftwareUpdate";
import { HelpTip } from "./HelpTip";
import { FontSizeControl } from "./settings/FontSizeControl";
import { FontPicker, useDeviceFonts } from "./settings/FontPicker";
import { codeFontCss, uiFontCss } from "../utils/typography";
import { version as appVersion } from "../../package.json";
import { RepoIconPicker } from "./RepoIcon";
import { GithubAvatar } from "./GithubAvatar";
import { tr, currentLocale, useLocale, languages, setLocale, isLocale } from "../i18n";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  CircleArrowUp,
  Database,
  Download,
  FolderGit2,
  HardDrive,
  Blocks,
  ChartNoAxesCombined,
  Keyboard,
  Languages,
  Loader2,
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
  Trash2,
  UserCheck,
  X,
} from "lucide-react";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import type {
  CreateRepositoryRequest,
  CreateSubscriptionRequest,
  DiscoveredMailingListDto,
  LogLevel,
  PrRefreshStatus,
  RepositoryDto,
  SubscriptionDto,
  SubscriptionKind,
  UpdateRepositoryRequest,
} from "../generated";
import { refreshStatusKey } from "../hooks/usePrRefresh";
import { useRepoSync } from "../store/repoSync";
import {
  type CodeFontFamilyPreset,
  type SettingsSection,
  type UiFontFamilyPreset,
  readFileIconTheme,
  useUiStore,
} from "../store/uiStore";
import { logger } from "../utils/logger";
import { refreshFields } from "../utils/prRefresh";
import { KEYBOARD_SHORTCUTS } from "../utils/shortcuts";
import { ProviderSettings } from "./ProviderSettings";
import { TranslationSettings } from "./TranslationSettings";
import { UsageSettings } from "./UsageSettings";
import { StorageSettings } from "./StorageSettings";
import { ConnectRepoModal } from "./settings/ConnectRepoModal";
import {
  SETTING_BTN_GHOST,
  SETTING_BTN_PRIMARY,
  SETTING_BTN_SECONDARY,
  SETTING_INPUT_CLASS,
  SettingCard,
  SettingPageHeader,
  SettingRow,
  SettingSection,
  SettingSegmented,
  SettingSelect,
  SettingSwitch,
} from "./settings/SettingsPrimitives";

function formatMailingListSource(source: string): string {
  switch (source) {
    case "catalog":
      return tr("内置目录");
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
  { value: "lei_query", get label() { return tr("lei 查询"); } },
  { value: "b4_mbox", label: "b4 mbox" },
  { value: "github_pr_query", get label() { return tr("GitHub PR 查询"); } },
  { value: "github_pr_number", get label() { return tr("GitHub PR 编号"); } },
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
    get groupLabel() { return tr("偏好"); },
    get label() { return tr("常规"); },
    get description() { return tr("自定义界面排版、Diff 视图与后台刷新策略。"); },
    get keywords() { return [
      tr("语言"), "language", "locale",
      tr("自动刷新"),
      tr("周期"),
      tr("同步"),
      "refresh",
      "appearance",
      "font",
      "typography",
      "diff",
      tr("字体"),
      tr("字号"),
      tr("外观"),
      tr("常规"),
      tr("偏好"),
    ]; },
    Icon: SlidersHorizontal,
  },
  {
    id: "accounts",
    group: "general",
    get groupLabel() { return tr("偏好"); },
    get label() { return tr("账号与认证"); },
    get description() { return tr("查看当前本机 GitHub CLI (gh) 登录账号并快速切换默认访问身份。"); },
    get keywords() { return [
      "github",
      "gh",
      "account",
      "auth",
      "login",
      tr("账号"),
      tr("认证"),
      tr("切换"),
      tr("身份"),
    ]; },
    Icon: ShieldCheck,
  },
  {
    id: "shortcuts",
    group: "general",
    get groupLabel() { return tr("偏好"); },
    get label() { return tr("快捷键"); },
    get description() { return tr("查看工作台与设置页面的键盘操作速查表。"); },
    get keywords() { return ["keyboard", "hotkey", "shortcut", tr("键盘"), tr("快捷键")]; },
    Icon: Keyboard,
  },
  {
    id: "repositories",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("仓库接入"); },
    get description() { return tr("管理 GitHub PR 与邮件列表评审来源及同步状态。"); },
    get keywords() { return ["repo", "github", "git", "slot", tr("仓库"), tr("接入"), tr("槽位")]; },
    Icon: FolderGit2,
  },
  {
    id: "subscriptions",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("订阅规则"); },
    get description() { return tr("配置 lei 查询、b4 mbox 与 GitHub PR 同步订阅。"); },
    get keywords() { return ["subscription", "lei", "b4", "mbox", "pr", tr("订阅"), tr("邮件列表")]; },
    Icon: Radio,
  },
  {
    id: "providers",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("AI 提供商"); },
    get description() { return tr("默认模型"); },
    get keywords() { return ["provider", "codex", "omp", "agy", "antigravity", "acp", tr("模型"), tr("推理强度")]; },
    Icon: Blocks,
  },
  {
    id: "translation",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("翻译"); },
    get description() { return tr("配置原生翻译服务（OpenAI 兼容 API、Gemini API 或本地 Agent）。"); },
    get keywords() { return ["translate", "translation", "openai", "gemini", "deepseek", "ollama", "api key", tr("翻译"), tr("译文"), tr("语言")]; },
    Icon: Languages,
  },
  {
    id: "usage",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("AI 用量"); },
    get description() { return tr("查看订阅额度、Token 用量与费用估算。"); },
    get keywords() { return ["usage", "limits", "tokens", "cost", tr("额度"), tr("费用")]; },
    Icon: ChartNoAxesCombined,
  },
  {
    id: "storage",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("存储管理"); },
    get description() { return tr("查看项目工作树，管理构建缓存与自动回收。"); },
    get keywords() { return ["storage", "worktree", tr("缓存"), tr("空间"), tr("工作树")]; },
    Icon: HardDrive,
  },
  {
    id: "data",
    group: "workspace",
    get groupLabel() { return tr("工作区"); },
    get label() { return tr("数据与备份"); },
    get description() { return tr("导出 Coranto 本地配置、草稿、已阅状态与状态覆盖记录。"); },
    get keywords() { return ["export", "backup", "json", tr("数据"), tr("备份"), tr("导出")]; },
    Icon: Database,
  },
  {
    id: "system",
    group: "utility",
    get groupLabel() { return tr("系统"); },
    get label() { return tr("守护进程与环境"); },
    get description() { return tr("只读查看当前 corantod 连接状态、版本与运行时信息。"); },
    get keywords() { return [
      "daemon",
      "corantod",
      "version",
      "env",
      tr("守护进程"),
      tr("环境"),
      tr("版本"),
    ]; },
    Icon: Server,
  },
  {
    id: "logs",
    group: "utility",
    get groupLabel() { return tr("系统"); },
    get label() { return tr("运行日志与诊断"); },
    get description() { return tr("检索脱敏后的守护进程与前端运行日志，并一键导出诊断包。"); },
    get keywords() { return ["log", "diagnostic", "debug", tr("日志"), tr("诊断"), tr("导出")]; },
    Icon: ScrollText,
  },
  {
    id: "updates",
    group: "utility",
    get groupLabel() { return tr("系统"); },
    get label() { return tr("版本与更新"); },
    get description() { return tr("查看当前版本、检查更新、阅读更新说明并下载安装新版本。"); },
    get keywords() { return ["update", "version", "release", "upgrade", tr("版本"), tr("软件更新"), tr("升级")]; },
    Icon: CircleArrowUp,
  },
];

const NAV_GROUPS: ReadonlyArray<{ id: SettingsNavGroupId; label: string }> = [
  { id: "general", get label() { return tr("偏好"); } },
  { id: "workspace", get label() { return tr("工作区"); } },
  { id: "utility", get label() { return tr("系统"); } },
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
  const locale = useLocale();
  const fonts = useDeviceFonts();
  const preferences = useUiStore((s) => s.preferences);
  const updatePreferences = useUiStore((s) => s.updatePreferences);
  const resetPreferences = useUiStore((s) => s.resetPreferences);
  const notifySuccess = useUiStore((s) => s.notifySuccess);
  const notifyError = useUiStore((s) => s.notifyError);
  const authenticated = useUiStore((s) => s.authenticated);
  const wsConnected = useUiStore((s) => s.wsConnected);
  const queryClient = useQueryClient();

  const refreshStatus = useQuery<Record<string, PrRefreshStatus>>({
    queryKey: refreshStatusKey,
    queryFn: skipToken,
  });
  const statuses = repos
    .flatMap(({ id }) => refreshStatus.data?.[id] ?? [])
    .sort((a, b) => (b.last_success ?? 0) - (a.last_success ?? 0));
  const latest = Math.max(0, ...statuses.map((s) => s.last_success ?? 0));
  const quota = statuses.find((s) => s.remaining !== null);
  const paused = Math.max(0, ...statuses.map((s) => s.paused_until ?? 0));

  const [navSearch, setNavSearch] = useState("");
  const [refreshAdvancedOpen, setRefreshAdvancedOpen] = useState(false);
  const [connectModalOpen, setConnectModalOpen] = useState(false);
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

  const [editingRepoId, setEditingRepoId] = useState<string | null>(null);
  const [editRepoName, setEditRepoName] = useState("");
  const [editRepoLocalPath, setEditRepoLocalPath] = useState("");
  const [editRepoSlot, setEditRepoSlot] = useState<string>("");
  const [isSavingRepoEdit, setIsSavingRepoEdit] = useState(false);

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

  const filteredNavItems = (() => {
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
  })();

  const activeNav =
    SETTINGS_NAV_ITEMS.find((item) => item.id === section) ??
    SETTINGS_NAV_ITEMS[0]!;
  const selectedSubRepo = repos.find((r) => r.id === subRepoId) ?? repos[0];
  const effectiveSubRepoId = selectedSubRepo?.id ?? "";
  const isMail = selectedSubRepo?.protocol === "mailing_list";
  const kinds = SUB_KINDS.filter(
    (kind) => kind.value.startsWith("github_") !== isMail,
  );
  const effectiveKind =
    kinds.find((kind) => kind.value === subKind)?.value ??
    (isMail ? "lei_query" : "github_pr_query");

  const mailingListsQuery = useQuery({
    queryKey: queryKeys.discoveredMailingLists(effectiveSubRepoId),
    queryFn: () => apiClient.listRepoMailingLists(effectiveSubRepoId),
    enabled:
      authenticated &&
      section === "subscriptions" &&
      isMail &&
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

  const handleSwitchGithubAccount = async (username: string, host: string) => {
    setSwitchingGhUser(username);
    try {
      const updated = await apiClient.switchGithubAccount({ username, host });
      queryClient.setQueryData(queryKeys.githubAuth, updated);
      notifySuccess(tr("已切换 GitHub CLI 活跃账号为 {0}", username));
    } catch (err) {
      notifyError(
        err instanceof Error ? err.message : tr("切换 GitHub 账号失败"),
      );
    } finally {
      setSwitchingGhUser(null);
    }
  };

  const handleRestoreDefaults = () => {
    resetPreferences();
    notifySuccess(tr("已恢复常规偏好设置为默认值"));
  };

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
      notifyError(
        err instanceof Error ? err.message : tr("导出脱敏诊断包失败"),
      );
    } finally {
      setIsExportingDiagnostics(false);
    }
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
      notifyError(tr("显示名称不能为空"));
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
      notifyError(err instanceof Error ? err.message : tr("更新仓库失败"));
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
      notifyError(
        err instanceof Error ? err.message : tr("更新邮件列表订阅失败"),
      );
    } finally {
      setTogglingMlId(null);
    }
  };

  const handleAddSub = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!effectiveSubRepoId || !subQuery.trim()) {
      notifyError(tr("请选择仓库并填写订阅查询规则"));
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
    }, tr("添加订阅失败"));
  };

  return (
    <main
      aria-label={tr("设置页面")}
      className="canvas-sheet relative flex-1 flex h-full min-w-0 overflow-hidden bg-[#F8F9FB]"
    >
      <nav
        aria-label={tr("设置导航")}
        className="w-[224px] shrink-0 border-r border-black/[0.06] bg-[#F7F8FA] p-3 flex flex-col gap-3 overflow-y-auto"
      >
        <div className="space-y-2.5">
          <button
            type="button"
            onClick={() => setSettingsOpen(false)}
            className="w-full px-2.5 py-1.5 rounded-[8px] flex items-center gap-2 text-[12.5px] font-medium text-[#4B5563] hover:text-[#111827] hover:bg-black/[0.045] transition-colors cursor-pointer"
          >
            <ArrowLeft className="w-3.5 h-3.5 shrink-0" />
            <span>{tr("返回工作台")}</span>
          </button>

          <div className="relative flex items-center">
            <Search className="w-3.5 h-3.5 text-[#9CA3AF] absolute left-2.5 pointer-events-none" />
            <input
              ref={navSearchInputRef}
              type="search"
              aria-label={tr("搜索设置")}
              value={navSearch}
              onChange={(e) => setNavSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && filteredNavItems.length > 0) {
                  setSettingsSection(filteredNavItems[0]!.id);
                }
              }}
              placeholder={tr("搜索设置…")}
              className="w-full h-[30px] pl-8 pr-7 rounded-[8px] bg-white border border-black/[0.075] text-[12px] text-[#111827] placeholder:text-[#9CA3AF] outline-none focus:border-[#0071E3]/60 focus:ring-2 focus:ring-[#0071E3]/12 transition-all"
            />
            {navSearch.length > 0 ? (
              <button
                type="button"
                aria-label={tr("清空设置搜索")}
                onClick={() => setNavSearch("")}
                className="absolute right-2 text-[#9CA3AF] hover:text-[#111827] cursor-pointer"
              >
                <X className="w-3 h-3" />
              </button>
            ) : (
              <kbd className="kbd-hint absolute right-2 pointer-events-none text-[10px]">
                /
              </kbd>
            )}
          </div>
        </div>

        {filteredNavItems.length === 0 ? (
          <p className="px-2 py-6 text-[12px] text-[#9CA3AF] text-center">
            {tr("未找到匹配的设置项")}
          </p>
        ) : (
          <div className="space-y-4 pt-1">
            {NAV_GROUPS.map((group) => {
              const items = filteredNavItems.filter(
                (i) => i.group === group.id,
              );
              if (items.length === 0) {
                return null;
              }
              return (
                <div key={group.id} className="space-y-0.5">
                  <div className="px-2.5 pb-1 text-[11px] font-medium text-[#86868B]">
                    {group.label}
                  </div>
                  {items.map(({ id, label, Icon }) => {
                    const active = section === id;
                    return (
                      <button
                        key={id}
                        type="button"
                        aria-current={active ? "page" : undefined}
                        className={`w-full px-2.5 py-[7px] rounded-[8px] flex items-center gap-2.5 text-[13px] text-left transition-all cursor-pointer ${
                          active
                            ? "bg-white text-[#111827] font-medium shadow-[0_1px_2.5px_rgba(15,23,42,0.07),0_0_0_0.5px_rgba(15,23,42,0.05)]"
                            : "text-[#4B5563] hover:text-[#111827] hover:bg-black/[0.035]"
                        }`}
                        onClick={() => setSettingsSection(id)}
                      >
                        <Icon
                          className={`w-4 h-4 shrink-0 ${
                            active ? "text-[#0071E3]" : "text-[#6B7280]"
                          }`}
                        />
                        <span className="min-w-0 break-words">{label}</span>
                        {id === "updates" && <UpdateNavBadge />}
                      </button>
                    );
                  })}
                </div>
              );
            })}
          </div>
        )}

        <button
          type="button"
          onClick={() => setSettingsSection("updates")}
          className="mt-auto pt-3 border-t border-black/[0.055] px-2 flex items-center justify-between text-[11px] text-[#9CA3AF] hover:text-[#4B5563] transition-colors cursor-pointer w-full"
        >
          <span>Coranto</span>
          <span className="font-mono-code">v{appVersion}</span>
        </button>
      </nav>

      <div className="flex-1 overflow-y-auto px-5 py-5 lg:px-8 bg-[#F8F9FB]">
        <div
          className={`w-full mx-auto space-y-4 ${
            section === "logs" || section === "usage" ? "max-w-[1040px]" : "max-w-[740px]"
          }`}
        >
          {section === "general" && (
            <section aria-label={tr("常规设置")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
                actions={
                  <button
                    type="button"
                    onClick={handleRestoreDefaults}
                    title={tr("恢复默认常规偏好设置")}
                    className={SETTING_BTN_SECONDARY}
                  >
                    <RotateCcw className="w-3.5 h-3.5" />
                    <span>{tr("恢复默认")}</span>
                  </button>
                }
              />

              <SettingSection
                title={tr("外观与排版")}
              >
                <SettingCard className="!overflow-visible">
                  <SettingRow
                    title={tr("界面语言")}
                    control={
                      <SettingSelect
                        aria-label={tr("界面语言")}
                        value={locale}
                        onChange={event => {
                          const value = event.currentTarget.value;
                          if (isLocale(value)) setLocale(value);
                        }}
                        className="min-w-[168px]"
                      >
                        {languages.map(({ id, name }) => (
                          <option key={id} value={id} lang={id}>{name}</option>
                        ))}
                      </SettingSelect>
                    }
                  />
                  <SettingRow
                    title={tr("文件图标主题")}
                    control={
                      <div className="flex items-center gap-3">
                        <div className="hidden sm:flex items-center gap-1.5" aria-hidden>
                          <FileIcon path="src" expanded={false} />
                          <FileIcon path="main.cpp" />
                          <FileIcon path="CMakeLists.txt" />
                          <FileIcon path="README.md" />
                        </div>
                        <SettingSelect
                          aria-label={tr("文件图标主题")}
                          value={preferences.fileIconTheme}
                          onChange={event => updatePreferences({ fileIconTheme: readFileIconTheme(event.currentTarget.value) })}
                          className="min-w-[168px]"
                        >
                          <option value="material">Material Icon Theme</option>
                          <option value="classic">{tr("Coranto 经典")}</option>
                          <option value="none">{tr("无图标")}</option>
                        </SettingSelect>
                      </div>
                    }
                  />
                  <SettingRow
                    title={tr("界面字体")}
                    control={
                      <FontPicker<UiFontFamilyPreset>
                        label={tr("界面字体")}
                        fonts={fonts}
                        value={preferences.uiFontFamily}
                        onChange={uiFontFamily => updatePreferences({ uiFontFamily })}
                        css={uiFontCss}
                        presets={[
                          { value: "system", label: tr("系统字体") },
                          { value: "inter", label: tr("Inter（默认）") },
                          { value: "noto-sans", label: "Noto Sans SC" },
                        ]}
                      />
                    }
                  />
                  <SettingRow
                    title={tr("界面字号")}
                    control={
                      <FontSizeControl
                        kind="ui"
                        label={tr("界面字号")}
                        value={preferences.uiFontSize}
                        onChange={uiFontSize => updatePreferences({ uiFontSize })}
                      />
                    }
                  />
                  <SettingRow
                    title={tr("代码与 Diff 字体")}
                    control={
                      <FontPicker<CodeFontFamilyPreset>
                        label={tr("代码与 Diff 字体")}
                        fonts={fonts} code
                        value={preferences.codeFontFamily}
                        onChange={codeFontFamily => updatePreferences({ codeFontFamily })}
                        css={codeFontCss}
                        presets={[
                          { value: "sf-mono", label: "SF Mono / JetBrains Mono" },
                          { value: "jetbrains-mono", label: tr("JetBrains Mono（默认）") },
                          { value: "fira-code", label: "Fira Code" },
                          { value: "system-mono", label: tr("系统等宽 (ui-monospace)") },
                        ]}
                      />
                    }
                  />
                  <SettingRow
                    title={tr("代码字号")}
                    control={
                      <FontSizeControl
                        kind="code"
                        label={tr("代码字号")}
                        value={preferences.codeFontSize}
                        onChange={codeFontSize => updatePreferences({ codeFontSize })}
                      />
                    }
                  />
                  <div className="rounded-b-xl px-4 py-3 bg-[#FAFAFB] space-y-2">
                    <div className="text-[11px] font-medium text-[#86868B]">
                      {tr("实时排版预览")}
                    </div>
                    <div className="rounded-[9px] bg-white border border-black/[0.06] overflow-hidden">
                      <div className="px-3 py-2 text-ui text-[#111827] border-b border-black/[0.045]">
                        {tr("评审摘要：保持邮件正文在 72 列内换行，确保引用与补丁上下文清晰可读。")}
                      </div>
                      <div className="px-3 py-2 bg-[#ECFDF5]/70 font-mono-code text-code text-[#065F46] break-all">
                        + fn verify_worktree_path(root: &amp;Path, leaf:
                        &amp;Path) -&gt; Result&lt;PathBuf&gt;
                      </div>
                    </div>
                  </div>
                </SettingCard>
              </SettingSection>

              <SettingSection
                title={tr("工作台与刷新")}
              >
                <SettingCard>
                  <SettingRow
                    title={tr("默认 Diff 视图模式")}
                    control={
                      <SettingSegmented
                        ariaLabel={tr("默认 Diff 视图模式")}
                        value={preferences.defaultDiffView}
                        onChange={(val) =>
                          updatePreferences({ defaultDiffView: val })
                        }
                        options={[
                          { value: "unified", label: "Unified" },
                          { value: "split", label: "Split" },
                        ]}
                      />
                    }
                  />
                  <SettingRow
                    title={tr("紧凑队列列表")}
                    control={
                      <SettingSwitch
                        label={tr("紧凑队列列表")}
                        checked={preferences.compactQueueRows}
                        onChange={(compactQueueRows) =>
                          updatePreferences({ compactQueueRows })
                        }
                      />
                    }
                  />
                  <div className="px-4 py-2.5 space-y-2.5">
                    <div className="flex items-center justify-between gap-4">
                      <div className="flex items-center gap-1 text-ui font-medium text-[#111827]">
                        {tr("GitHub PR 自动刷新")}
                        <HelpTip label={tr("GitHub PR 自动刷新")}>
                          {tr("仅更新 GitHub 评审数据，不拉取 Git 主线。空闲 6 分钟后自动暂停，额度不足时降频。")}
                        </HelpTip>
                      </div>
                      <SettingSwitch
                        label={tr("自动刷新")}
                        checked={preferences.autoRefresh}
                        onChange={(autoRefresh) =>
                          updatePreferences({ autoRefresh })
                        }
                      />
                    </div>

                    {preferences.autoRefresh && (
                      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 text-[12px] text-[#6B7280]">
                        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                          <span>
                            {latest
                              ? tr("最近刷新 {0}", new Date(latest * 1000).toLocaleTimeString(currentLocale()))
                              : tr("等待首次自动刷新")}
                          </span>
                          {quota && (
                            <span className="tabular-nums">
                              GraphQL {quota.remaining} / {quota.limit}
                            </span>
                          )}
                          {paused > 0 ? (
                            <span className="text-[#B45309]">
                              {tr("受额度限制，暂停至")}{" "}
                              {new Date(paused * 1000).toLocaleTimeString(currentLocale())}
                            </span>
                          ) : (
                            statuses.some((s) => s.failed) && (
                              <span className="text-[#B45309]">
                                {tr("部分刷新未完成，将自动重试")}
                              </span>
                            )
                          )}
                        </div>
                        <button
                          type="button"
                          aria-expanded={refreshAdvancedOpen}
                          onClick={() => setRefreshAdvancedOpen((v) => !v)}
                          className="inline-flex items-center gap-1 text-[12px] font-medium text-[#0071E3] hover:text-[#005BB5] cursor-pointer"
                        >
                          {refreshAdvancedOpen ? (
                            <ChevronDown className="w-3.5 h-3.5" />
                          ) : (
                            <ChevronRight className="w-3.5 h-3.5" />
                          )}
                          {tr("高级频率设置")}
                        </button>
                      </div>
                    )}
                  </div>

                  {preferences.autoRefresh &&
                    refreshAdvancedOpen &&
                    refreshFields.map(({ key, title, description, values }) => (
                      <SettingRow
                        key={key}
                        title={<span className="inline-flex items-center gap-1">{title}<HelpTip label={title}>{description}</HelpTip></span>}
                        control={
                          <SettingSelect
                            aria-label={title}
                            value={preferences.refreshIntervals[key]}
                            onChange={(e) =>
                              updatePreferences({
                                refreshIntervals: {
                                  ...preferences.refreshIntervals,
                                  [key]: Number(e.target.value),
                                },
                              })
                            }
                            className="min-w-[116px]"
                          >
                            {values.map((n) => (
                              <option key={n} value={n}>
                                {n < 60 ? tr("{0} 秒", n) : tr("{0} 分钟", n / 60)}
                              </option>
                            ))}
                          </SettingSelect>
                        }
                      />
                    ))}
                </SettingCard>
              </SettingSection>
            </section>
          )}

          {section === "accounts" && (
            <section aria-label={tr("账号与认证")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
                actions={
                  <button
                    type="button"
                    disabled={githubAuthQuery.isFetching}
                    onClick={() => void githubAuthQuery.refetch()}
                    className={SETTING_BTN_SECONDARY}
                  >
                    <RefreshCw
                      className={`w-3.5 h-3.5 ${
                        githubAuthQuery.isFetching ? "animate-spin" : ""
                      }`}
                    />
                    {tr("刷新状态")}
                  </button>
                }
              />

              <SettingSection
                title={tr("GitHub CLI 账号")}
              >
                <SettingCard>
                  <div className="px-4 py-3 flex items-center justify-between gap-3 bg-[#FAFAFB]">
                    <div className="text-[12.5px] text-[#374151]">
                      {githubAuthQuery.isLoading ? (
                        <span className="inline-flex items-center gap-1.5 text-[#6B7280]">
                          <Loader2 className="w-3.5 h-3.5 animate-spin" />
                          {tr("正在检测")}{" "}
                          <code className="font-mono-code text-[12px]">
                            gh auth status
                          </code>
                          …
                        </span>
                      ) : githubAuthQuery.data?.active_account ? (
                        <span className="inline-flex items-center gap-1.5">
                          <CheckCircle2 className="w-4 h-4 text-[#16A34A]" />
                          {tr("当前活跃账号：")}
                          <strong className="font-mono-code text-[#111827]">
                            {githubAuthQuery.data.active_account}
                          </strong>
                        </span>
                      ) : (
                        <span className="text-[#86868B]">
                          {tr("未检测到活跃的 GitHub CLI 登录账号")}
                        </span>
                      )}
                    </div>
                  </div>

                  {githubAuthQuery.data?.error && (
                    <div className="px-4 py-3 text-[12px] text-[#92400E] bg-[#FFFBEB]">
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
                        : tr("读取 GitHub CLI 登录状态失败")}
                    </div>
                  )}

                  {!githubAuthQuery.isLoading &&
                    (githubAuthQuery.data?.accounts.length ?? 0) === 0 && (
                      <div className="px-4 py-6 text-[12.5px] text-[#6B7280] space-y-1.5">
                        <p>{tr("尚未在本地 gh CLI 中检测到已登录的 GitHub 账号。")}</p>
                        <p className="text-[12px] text-[#86868B]">
                          {tr("请在终端运行")}{" "}
                          <code className="font-mono-code px-1.5 py-0.5 rounded bg-[#F1F3F6] text-[#111827]">
                            gh auth login
                          </code>{" "}
                          {tr("完成登录后点击右上角刷新状态。")}
                        </p>
                      </div>
                    )}

                  {(githubAuthQuery.data?.accounts ?? []).map((acct) => (
                    <div
                      key={`${acct.host}:${acct.username}`}
                      className="px-4 py-2.5 flex flex-wrap sm:flex-nowrap items-center justify-between gap-4"
                    >
                      <div className="flex items-center gap-3 min-w-0">
                        <GithubAvatar name={acct.username} account={acct} />
                        <div className="min-w-0 space-y-0.5">
                          <div className="text-ui font-medium text-[#111827] truncate">
                            {acct.username}
                          </div>
                          <p className="text-ui-sm text-[#6B7280] truncate">
                            {[
                              acct.host,
                              acct.protocol ? tr("协议: {0}", acct.protocol) : null,
                              acct.scopes.length > 0
                                ? tr("权限: {0}", acct.scopes.join(", "))
                                : null,
                            ]
                              .filter(Boolean)
                              .join(" · ")}
                          </p>
                        </div>
                      </div>
                      <div className="shrink-0">
                        {acct.active ? (
                          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full bg-[#DCFCE7] text-[#15803D] text-[11.5px] font-medium">
                            <UserCheck className="w-3.5 h-3.5" />
                            {tr("当前使用中")}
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
                            className={SETTING_BTN_SECONDARY}
                          >
                            {switchingGhUser === acct.username && (
                              <Loader2 className="w-3.5 h-3.5 animate-spin" />
                            )}
                            {tr("设为当前账号")}
                          </button>
                        )}
                      </div>
                    </div>
                  ))}
                </SettingCard>
              </SettingSection>
            </section>
          )}

          {section === "repositories" && (
            <section aria-label={tr("仓库接入")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
                actions={
                  <button
                    type="button"
                    onClick={() => setConnectModalOpen(true)}
                    className={SETTING_BTN_PRIMARY}
                  >
                    <Plus className="w-4 h-4" />
                    {tr("接入仓库")}
                  </button>
                }
              />

              {repos.length === 0 ? (
                <SettingCard>
                  <div className="px-6 py-6 text-center space-y-2">
                    <div className="w-10 h-10 rounded-[10px] bg-[#EFF6FF] text-[#0071E3] flex items-center justify-center mx-auto">
                      <FolderGit2 className="w-5 h-5" />
                    </div>
                    <div className="text-[14px] font-semibold text-[#111827]">
                      {tr("尚未接入任何仓库")}
                    </div>
                    <div className="pt-1">
                      <button
                        type="button"
                        onClick={() => setConnectModalOpen(true)}
                        className={SETTING_BTN_PRIMARY}
                      >
                        <Plus className="w-4 h-4" />
                        {tr("接入第一个仓库")}
                      </button>
                    </div>
                  </div>
                </SettingCard>
              ) : (
                <SettingSection title={tr("已接入仓库 ({0})", repos.length)}>
                  <SettingCard className="!overflow-visible">
                    {repos.map((repo) => {
                      const result = recent[repo.id];
                      const syncing =
                        pending[repo.id] || Boolean(progress[repo.id]);
                      const isEditing = editingRepoId === repo.id;

                      if (isEditing) {
                        return (
                          <form
                            key={repo.id}
                            aria-label={tr("编辑仓库 {0}", repo.display_name)}
                            onSubmit={(e) => void handleSaveEditRepo(e, repo)}
                            className="px-4 py-4 bg-[#F8FAFF] space-y-3 text-[12.5px]"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="font-mono-code text-[12px] font-medium text-[#374151] truncate">
                                {repo.slug}
                              </span>
                              <span className="text-[11px] px-2 py-0.5 rounded bg-black/[0.05] text-[#4B5563] shrink-0">
                                {repo.protocol === "github_pr"
                                  ? "GitHub PR"
                                  : "Mailing List"}
                              </span>
                            </div>
                            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                              <input
                                type="text"
                                aria-label={tr("编辑显示名称")}
                                placeholder={tr("显示名称")}
                                value={editRepoName}
                                onChange={(e) =>
                                  setEditRepoName(e.target.value)
                                }
                                className={`${SETTING_INPUT_CLASS} bg-white`}
                              />
                              <SettingSelect
                                aria-label={tr("编辑固定槽位")}
                                value={editRepoSlot}
                                onChange={(e) =>
                                  setEditRepoSlot(e.target.value)
                                }
                                className="w-full h-[34px] bg-white"
                              >
                                <option value="">{tr("不固定")}</option>
                                <option value="0">{tr("槽位 1")}</option>
                                <option value="1">{tr("槽位 2")}</option>
                                <option value="2">{tr("槽位 3")}</option>
                                <option value="3">{tr("槽位 4")}</option>
                              </SettingSelect>
                              <input
                                type="text"
                                aria-label={tr("编辑本地 Git 路径")}
                                readOnly={repo.managed}
                                placeholder={tr("可选本地 Git 路径（留空则清除）")}
                                value={editRepoLocalPath}
                                onChange={(e) =>
                                  setEditRepoLocalPath(e.target.value)
                                }
                                className={`sm:col-span-2 ${SETTING_INPUT_CLASS} bg-white font-mono-code text-[12px]`}
                              />
                            </div>
                            <div className="flex items-center justify-end gap-2">
                              <button
                                type="button"
                                disabled={isSavingRepoEdit}
                                onClick={handleCancelEditRepo}
                                className={SETTING_BTN_GHOST}
                              >
                                {tr("取消")}
                              </button>
                              <button
                                type="submit"
                                disabled={isSavingRepoEdit}
                                className={SETTING_BTN_PRIMARY}
                              >
                                {isSavingRepoEdit ? tr("保存中…") : tr("保存修改")}
                              </button>
                            </div>
                          </form>
                        );
                      }

                      return (
                        <div
                          key={repo.id}
                          className="px-4 py-2.5 flex flex-wrap sm:flex-nowrap items-center justify-between gap-3 text-[12.5px]"
                        >
                          <div className="flex items-center gap-3 min-w-0 flex-1">
                            <RepoIconPicker repo={repo} />
                            <div className="min-w-0 space-y-0.5">
                              <div className="flex items-center gap-2 flex-wrap">
                                <span
                                  className="font-semibold text-[13.5px] text-[#111827] truncate"
                                  title={repo.display_name}
                                >
                                  {repo.display_name}
                                </span>
                                <span className="shrink-0 text-[11px] bg-[#F1F3F6] text-[#4B5563] px-1.5 py-0.5 rounded-[5px] font-medium">
                                  {repo.protocol === "github_pr"
                                    ? "GitHub PR"
                                    : "Mailing List"}
                                </span>
                                {repo.pinned_slot !== undefined && (
                                  <span className="shrink-0 text-[11px] bg-[#EFF6FF] text-[#0071E3] px-1.5 py-0.5 rounded-[5px] font-medium">
                                    {tr("槽位")} {repo.pinned_slot + 1}
                                  </span>
                                )}
                              </div>
                              <div className="text-[12px] text-[#6B7280] flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
                                <span
                                  className="font-mono-code truncate"
                                  title={repo.slug}
                                >
                                  {repo.slug}
                                </span>
                                {repo.managed ? (
                                  <span
                                    className="shrink-0"
                                    title={repo.local_git_path}
                                  >
                                    {tr("· Coranto 托管 ·")}{" "}
                                    {repo.mainline
                                      ? tr("主线 {0}", repo.mainline)
                                      : tr("等待首次克隆")}
                                  </span>
                                ) : (
                                  repo.local_git_path && (
                                    <span
                                      className="font-mono-code truncate"
                                      title={repo.local_git_path}
                                    >
                                      · {repo.local_git_path}
                                    </span>
                                  )
                                )}
                              </div>
                            </div>
                          </div>

                          <div className="flex items-center gap-3 shrink-0 ml-auto">
                            <div
                              role="status"
                              className="max-w-[220px] text-right text-[12px] text-[#6B7280]"
                            >
                              {syncing ? (
                                <span className="inline-flex items-center gap-1.5 text-[#0071E3]">
                                  <Loader2 className="w-3 h-3 animate-spin" />
                                  {progress[repo.id] ||
                                    (repo.managed
                                      ? repo.mainline
                                        ? tr("正在更新主线与 PR…")
                                        : tr("正在克隆并同步…")
                                      : tr("正在同步…"))}
                                </span>
                              ) : result ? (
                                <div className="space-y-0.5">
                                  <div
                                    className={`inline-flex items-center gap-1.5 font-medium ${
                                      result.status === "failed"
                                        ? "text-[#CF222E]"
                                        : "text-[#15803D]"
                                    }`}
                                  >
                                    <span
                                      className={`w-1.5 h-1.5 rounded-full ${
                                        result.status === "failed"
                                          ? "bg-[#CF222E]"
                                          : "bg-[#22C55E]"
                                      }`}
                                    />
                                    {result.status === "failed"
                                      ? tr("同步失败")
                                      : result.status === "cancelled"
                                        ? tr("已停止同步")
                                        : tr("同步成功 · {0} 条", result.items_touched)}
                                  </div>
                                  {summary[repo.id] && (
                                    <div className="text-[11px] text-[#6B7280]">
                                      {summary[repo.id]}
                                    </div>
                                  )}
                                  <div className="text-[11px] text-[#9CA3AF] tabular-nums">
                                    <time title={tr("此浏览器最近一次同步")}>
                                      {new Date(
                                        result.synced_at * 1000,
                                      ).toLocaleString(currentLocale(), {
                                        hour12: false,
                                      })}
                                    </time>
                                  </div>
                                </div>
                              ) : (
                                <span className="text-[#9CA3AF]">
                                  {tr("暂无同步记录")}
                                </span>
                              )}
                            </div>

                            <div className="flex items-center gap-0.5">
                              {onUpdateRepo && (
                                <button
                                  type="button"
                                  className="w-7 h-7 rounded-[7px] flex items-center justify-center text-[#6B7280] hover:text-[#111827] hover:bg-black/[0.05] transition-colors cursor-pointer"
                                  title={tr("编辑仓库")}
                                  aria-label={tr("编辑 {0}", repo.display_name)}
                                  onClick={() => handleStartEditRepo(repo)}
                                >
                                  <Pencil className="w-3.5 h-3.5" />
                                </button>
                              )}
                              <button
                                type="button"
                                className="w-7 h-7 rounded-[7px] flex items-center justify-center text-[#6B7280] hover:text-[#111827] hover:bg-black/[0.05] transition-colors cursor-pointer disabled:opacity-40"
                                disabled={syncing}
                                title={tr("手动只读同步")}
                                aria-label={tr("同步 {0}", repo.display_name)}
                                onClick={() =>
                                  void runAction(
                                    () => onSyncRepo(repo.id),
                                    tr("同步仓库失败"),
                                  )
                                }
                              >
                                <RefreshCw
                                  className={`w-3.5 h-3.5 ${
                                    syncing ? "animate-spin" : ""
                                  }`}
                                />
                              </button>
                              <button
                                type="button"
                                className="w-7 h-7 rounded-[7px] flex items-center justify-center text-[#6B7280] hover:text-[#CF222E] hover:bg-[#FFF2F2] transition-colors cursor-pointer disabled:opacity-40"
                                disabled={syncing}
                                title={tr("删除仓库")}
                                aria-label={tr("删除 {0}", repo.display_name)}
                                onClick={() =>
                                  void runAction(
                                    () => onDeleteRepo(repo.id),
                                    tr("删除仓库失败"),
                                  )
                                }
                              >
                                <Trash2 className="w-3.5 h-3.5" />
                              </button>
                            </div>
                          </div>
                        </div>
                      );
                    })}
                  </SettingCard>
                </SettingSection>
              )}

              <ConnectRepoModal
                open={connectModalOpen}
                onClose={() => setConnectModalOpen(false)}
                onCreateRepo={onCreateRepo}
              />
            </section>
          )}

          {section === "subscriptions" && (
            <section aria-label={tr("订阅规则")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
              />

              <SettingSection title={tr("当前订阅 ({0})", subscriptions.length)}>
                <SettingCard>
                  {subscriptions.length === 0 ? (
                    <div className="px-4 py-7 text-center text-[12.5px] text-[#86868B]">
                      {tr("暂无自定义订阅规则。")}
                    </div>
                  ) : (
                    subscriptions.map((sub) => {
                      const owner = repos.find((r) => r.id === sub.repo_id);
                      return (
                        <div
                          key={sub.id}
                          className="px-4 py-3 flex items-center justify-between gap-3 text-[12.5px]"
                        >
                          <div className="min-w-0 space-y-0.5">
                            <div className="font-mono-code text-[#111827] truncate">
                              {sub.query}
                            </div>
                            <div className="text-[11.5px] text-[#6B7280]">
                              {owner?.display_name ?? sub.repo_id} · {sub.kind}
                            </div>
                          </div>
                          <div className="flex items-center gap-2 shrink-0">
                            <button
                              type="button"
                              className={`px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium transition-colors cursor-pointer ${
                                sub.enabled
                                  ? "bg-[#DCFCE7] text-[#15803D]"
                                  : "bg-[#F1F3F6] text-[#6B7280]"
                              }`}
                              onClick={() =>
                                void runAction(async () => {
                                  await onToggleSubscription(sub);
                                  await queryClient.invalidateQueries({
                                    queryKey: queryKeys.discoveredMailingLists(
                                      sub.repo_id,
                                    ),
                                  });
                                }, tr("更新订阅状态失败"))
                              }
                            >
                              {sub.enabled ? tr("已启用") : tr("已停用")}
                            </button>
                            <button
                              type="button"
                              aria-label={tr("删除订阅 {0}", sub.query)}
                              className="w-7 h-7 rounded-[7px] flex items-center justify-center text-[#6B7280] hover:text-[#CF222E] hover:bg-[#FFF2F2] transition-colors cursor-pointer"
                              onClick={() =>
                                void runAction(async () => {
                                  await onDeleteSubscription(sub.id);
                                  await queryClient.invalidateQueries({
                                    queryKey: queryKeys.discoveredMailingLists(
                                      sub.repo_id,
                                    ),
                                  });
                                }, tr("删除订阅失败"))
                              }
                            >
                              <Trash2 className="w-3.5 h-3.5" />
                            </button>
                          </div>
                        </div>
                      );
                    })
                  )}
                </SettingCard>
              </SettingSection>

              {repos.length > 0 ? (
                <>
                  {!isMail ? (
                    <div className="flex items-center gap-1 text-ui-sm font-medium">
                      <span>{tr("GitHub PR 同步范围")}</span>
                      <HelpTip label={tr("GitHub PR 同步范围")}>
                        {tr("自动同步个人相关的开放 PR，其余按需加载。可在收件箱按作者、路径、标签和 CI 筛选，或在这里补充跟踪已关闭的 PR。")}
                      </HelpTip>
                    </div>
                  ) : (
                    <SettingSection
                      title={tr("发现的邮件列表（可选订阅）")}
                    >
                      <SettingCard>
                        {mailingListsQuery.isLoading ? (
                          <div className="px-4 py-5 flex items-center gap-2 text-[12.5px] text-[#6B7280]">
                            <Loader2 className="w-3.5 h-3.5 animate-spin" />
                            {tr("正在检测邮件列表…")}
                          </div>
                        ) : mailingListsQuery.isError ? (
                          <p className="px-4 py-4 text-[12.5px] text-[#CF222E]">
                            {mailingListsQuery.error instanceof Error
                              ? mailingListsQuery.error.message
                              : tr("加载邮件列表候选失败")}
                          </p>
                        ) : (mailingListsQuery.data?.items.length ?? 0) ===
                          0 ? (
                          <p className="px-4 py-5 text-[12.5px] text-[#86868B]">
                            {tr("未发现匹配的邮件列表，可在下方手动添加自定义订阅规则。")}
                          </p>
                        ) : (
                          mailingListsQuery.data?.items.map((item) => {
                            const isBusy = togglingMlId === item.id;
                            return (
                              <label
                                key={item.id}
                                className="px-4 py-3 flex items-start gap-3 text-[12.5px] cursor-pointer hover:bg-[#FAFAFB] transition-colors"
                              >
                                <input
                                  type="checkbox"
                                  checked={item.subscribed}
                                  disabled={isBusy}
                                  aria-label={tr("订阅邮件列表 {0}", item.list_address)}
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
                                    <span className="font-medium text-[#111827]">
                                      {item.name}
                                    </span>
                                    <span className="font-mono-code text-[11.5px] text-[#6B7280]">
                                      {item.list_address}
                                    </span>
                                    <span className="px-1.5 py-0.5 rounded bg-[#F1F3F6] text-[10.5px] text-[#4B5563]">
                                      {formatMailingListSource(item.source)}
                                    </span>
                                    {item.subscribed && (
                                      <span className="px-1.5 py-0.5 rounded bg-[#DCFCE7] text-[10.5px] font-medium text-[#15803D]">
                                        {tr("已订阅")}
                                      </span>
                                    )}
                                  </div>
                                  <p className="text-[11.5px] text-[#6B7280]">
                                    {item.description}
                                  </p>
                                  <div className="font-mono-code text-[11px] text-[#9CA3AF]">
                                    {item.query_expr}
                                  </div>
                                </div>
                              </label>
                            );
                          })
                        )}
                      </SettingCard>
                    </SettingSection>
                  )}

                  <SettingSection title={tr("手动添加自定义订阅规则")}>
                    <SettingCard>
                      <form
                        onSubmit={(e) => void handleAddSub(e)}
                        className="p-4 grid grid-cols-1 sm:grid-cols-12 gap-2.5 items-center"
                      >
                        <div className="sm:col-span-3">
                          <SettingSelect
                            value={effectiveSubRepoId}
                            onChange={(e) => {
                              setSubRepoId(e.target.value);
                              setSubQuery("");
                            }}
                            aria-label={tr("订阅所属仓库")}
                            className="w-full h-[34px]"
                          >
                            {repos.map((r) => (
                              <option key={r.id} value={r.id}>
                                {r.display_name}
                              </option>
                            ))}
                          </SettingSelect>
                        </div>
                        <div className="sm:col-span-3">
                          <SettingSelect
                            value={effectiveKind}
                            onChange={(e) => {
                              const matched = kinds.find(
                                (k) => k.value === e.target.value,
                              );
                              if (matched) {
                                setSubKind(matched.value);
                              }
                            }}
                            aria-label={tr("订阅类型")}
                            className="w-full h-[34px]"
                          >
                            {kinds.map((k) => (
                              <option key={k.value} value={k.value}>
                                {k.label}
                              </option>
                            ))}
                          </SettingSelect>
                        </div>
                        <input
                          type="text"
                          placeholder={tr("查询表达式或 PR 号")}
                          value={subQuery}
                          onChange={(e) => setSubQuery(e.target.value)}
                          className={`sm:col-span-4 ${SETTING_INPUT_CLASS} w-full`}
                        />
                        <button
                          type="submit"
                          className={`sm:col-span-2 ${SETTING_BTN_PRIMARY} h-[34px] w-full`}
                        >
                          <Plus className="w-3.5 h-3.5" />
                          {tr("添加订阅")}
                        </button>
                      </form>
                    </SettingCard>
                  </SettingSection>
                </>
              ) : (
                <SettingCard>
                  <SettingRow
                    title={tr("尚未接入仓库")}
                    control={
                      <button
                        type="button"
                        className={SETTING_BTN_PRIMARY}
                        onClick={() => setSettingsSection("repositories")}
                      >
                        {tr("前往仓库接入")}
                      </button>
                    }
                  />
                </SettingCard>
              )}
            </section>
          )}

          {section === "providers" && <ProviderSettings />}
          {section === "translation" && <TranslationSettings />}
          {section === "usage" && <UsageSettings />}
          {section === "storage" && <StorageSettings repos={repos} />}

          {section === "data" && (
            <section aria-label={tr("数据与备份")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
              />

              <SettingSection>
                <SettingCard>
                  <SettingRow
                    align="start"
                    title={tr("导出本地状态备份（JSON）")}
                    description={tr("导出内容包含已接入仓库、订阅规则、本地回信草稿、逐文件已阅状态、分诊与角色覆盖记录及构建配方；不包含会话 Cookie、CSRF 令牌或审批密钥。")}
                    control={
                      <button
                        type="button"
                        className={SETTING_BTN_PRIMARY}
                        onClick={() =>
                          void runAction(onExportJson, tr("导出备份失败"))
                        }
                      >
                        <Download className="w-3.5 h-3.5" />
                        {tr("导出 JSON 备份")}
                      </button>
                    }
                  />
                </SettingCard>
              </SettingSection>
            </section>
          )}

          {section === "system" && (
            <section aria-label={tr("守护进程与环境")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
              />

              <SettingSection title={tr("运行时状态")}>
                <SettingCard>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]">
                    <span className="text-[#6B7280]">{tr("WebSocket 实时连接")}</span>
                    <span
                      className={`inline-flex items-center gap-1.5 font-medium ${
                        wsConnected ? "text-[#15803D]" : "text-[#86868B]"
                      }`}
                    >
                      <span
                        className={`w-2 h-2 rounded-full ${
                          wsConnected ? "bg-[#22C55E]" : "bg-[#C7C7CC]"
                        }`}
                      />
                      {wsConnected ? tr("已连接") : tr("未连接")}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]">
                    <span className="text-[#6B7280]">{tr("守护进程版本")}</span>
                    <span className="font-mono-code text-[12.5px] text-[#111827]">
                      {infoQuery.isLoading
                        ? tr("读取中…")
                        : infoQuery.isError
                          ? tr("无法读取")
                          : infoQuery.data
                            ? `${infoQuery.data.name} ${infoQuery.data.version}`
                            : "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]">
                    <span className="text-[#6B7280]">{tr("API 版本")}</span>
                    <span className="font-mono-code text-[12.5px] text-[#111827]">
                      {infoQuery.data?.api_version ?? "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]">
                    <span className="text-[#6B7280]">{tr("监听地址")}</span>
                    <span className="font-mono-code text-[12.5px] text-[#111827]">
                      {infoQuery.data?.bind_addr ?? "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]">
                    <span className="text-[#6B7280]">{tr("托管静态资源")}</span>
                    <span className="text-[#111827]">
                      {infoQuery.data
                        ? infoQuery.data.static_assets_available
                          ? tr("可用")
                          : tr("未构建")
                        : "—"}
                    </span>
                  </div>
                  <div className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]">
                    <span className="text-[#6B7280]">{tr("访问模式")}</span>
                    <span className="text-[#111827] text-right">
                      {tr("同源相对路径")}{" "}
                      <code className="font-mono-code px-1.5 py-0.5 rounded bg-[#F1F3F6] text-[12px]">
                        /api/v1
                      </code>
                      {tr("（本机浏览器 / SSH 转发 / Tauri 共用）")}
                    </span>
                  </div>
                </SettingCard>
              </SettingSection>
            </section>
          )}

          {section === "logs" && (
            <section aria-label={tr("运行日志与诊断")} className="space-y-5">
              <SettingPageHeader
                title={activeNav.label}
                actions={
                  <>
                    <button
                      type="button"
                      disabled={logsQuery.isFetching}
                      onClick={() => void logsQuery.refetch()}
                      className={SETTING_BTN_SECONDARY}
                    >
                      <RefreshCw
                        className={`w-3.5 h-3.5 ${
                          logsQuery.isFetching ? "animate-spin" : ""
                        }`}
                      />
                      {tr("刷新日志")}
                    </button>
                    <button
                      type="button"
                      disabled={isExportingDiagnostics}
                      onClick={() => void handleExportDiagnostics()}
                      className={SETTING_BTN_PRIMARY}
                    >
                      <Download className="w-3.5 h-3.5" />
                      {isExportingDiagnostics ? tr("导出中…") : tr("导出脱敏诊断包")}
                    </button>
                  </>
                }
              />

              <div className="flex flex-wrap items-center gap-2.5">
                <SettingSelect
                  aria-label={tr("日志级别筛选")}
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
                  className="bg-white h-[34px]"
                >
                  <option value="all">{tr("全部级别")}</option>
                  <option value="error">Error</option>
                  <option value="warn">Warn+</option>
                  <option value="info">Info+</option>
                  <option value="debug">Debug+</option>
                </SettingSelect>

                <div className="relative flex-1 min-w-[200px]">
                  <Search className="w-3.5 h-3.5 text-[#9CA3AF] absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" />
                  <input
                    type="text"
                    aria-label={tr("搜索日志")}
                    placeholder={tr("搜索组件、消息或字段…")}
                    value={logSearchQuery}
                    onChange={(e) => setLogSearchQuery(e.target.value)}
                    className={`${SETTING_INPUT_CLASS} w-full pl-8.5 bg-white`}
                  />
                </div>
              </div>

              {logsQuery.data && (
                <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-[#6B7280] px-0.5">
                  <span>{tr("已保留")} {logsQuery.data.total_retained} {tr("条")}</span>
                  <span>{tr("当前级别：")}{logsQuery.data.log_level}</span>
                  <span>{tr("格式：")}{logsQuery.data.log_format}</span>
                  <span className="font-mono-code text-[11.5px] truncate">
                    {tr("目录：")}{logsQuery.data.log_dir}
                  </span>
                </div>
              )}

              {logsQuery.isLoading ? (
                <SettingCard>
                  <div className="px-4 py-8 flex items-center justify-center gap-2 text-[12.5px] text-[#6B7280]">
                    <Loader2 className="w-4 h-4 animate-spin text-[#0071E3]" />
                    {tr("正在读取运行日志…")}
                  </div>
                </SettingCard>
              ) : logsQuery.isError ? (
                <p
                  role="alert"
                  className="text-[12.5px] text-[#CF222E] bg-[#FFF3F2] border border-[#CF222E]/20 rounded-[10px] px-4 py-3"
                >
                  {logsQuery.error instanceof Error
                    ? logsQuery.error.message
                    : tr("加载运行日志失败")}
                </p>
              ) : (logsQuery.data?.entries.length ?? 0) === 0 ? (
                <SettingCard>
                  <div className="px-4 py-8 text-center text-[12.5px] text-[#86868B]">
                    {tr("当前筛选条件下暂无日志记录。")}
                  </div>
                </SettingCard>
              ) : (
                <SettingCard className="overflow-x-auto divide-y-0">
                  <table
                    aria-label={tr("运行日志列表")}
                    className="w-full text-left border-collapse text-[12px]"
                  >
                    <thead className="bg-[#FAFAFB] border-b border-black/[0.06] text-[11px] text-[#6B7280]">
                      <tr>
                        <th className="py-2.5 px-3.5 font-medium whitespace-nowrap">
                          {tr("时间")}
                        </th>
                        <th className="py-2.5 px-2.5 font-medium whitespace-nowrap">
                          {tr("级别")}
                        </th>
                        <th className="py-2.5 px-2.5 font-medium whitespace-nowrap">
                          {tr("来源")}
                        </th>
                        <th className="py-2.5 px-2.5 font-medium whitespace-nowrap">
                          {tr("组件")}
                        </th>
                        <th className="py-2.5 px-3.5 font-medium">
                          {tr("消息与脱敏字段")}
                        </th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-black/[0.05]">
                      {logsQuery.data?.entries.map((entry, idx) => {
                        const badgeClass =
                          entry.level === "error"
                            ? "bg-[#FFF2F2] text-[#CF222E]"
                            : entry.level === "warn"
                              ? "bg-[#FFFBEB] text-[#B45309]"
                              : entry.level === "info"
                                ? "bg-[#EFF6FF] text-[#0071E3]"
                                : "bg-[#F1F3F6] text-[#6B7280]";
                        const fieldPairs = entry.fields
                          ? Object.entries(entry.fields)
                          : [];
                        const timeLabel = new Date(
                          entry.timestamp_unix_ms,
                        ).toLocaleTimeString(currentLocale());
                        return (
                          <tr
                            key={`${entry.timestamp_unix_ms}-${entry.source}-${entry.component}-${idx}`}
                            className="align-top hover:bg-[#F8F9FB]"
                          >
                            <td className="py-2.5 px-3.5 font-mono-code text-[11px] text-[#86868B] whitespace-nowrap tabular-nums">
                              {timeLabel}
                            </td>
                            <td className="py-2.5 px-2.5 whitespace-nowrap">
                              <span
                                className={`inline-block px-1.5 py-0.5 rounded font-mono-code text-[10.5px] font-medium ${badgeClass}`}
                              >
                                {entry.level}
                              </span>
                            </td>
                            <td className="py-2.5 px-2.5 whitespace-nowrap">
                              <span className="inline-block px-1.5 py-0.5 rounded bg-[#F1F3F6] font-mono-code text-[10.5px] text-[#374151]">
                                {entry.source}
                              </span>
                            </td>
                            <td className="py-2.5 px-2.5 font-mono-code text-[11.5px] text-[#111827] whitespace-nowrap">
                              {entry.component}
                            </td>
                            <td className="py-2.5 px-3.5 min-w-[240px] space-y-1.5">
                              <div className="text-[#111827] break-words leading-[1.45]">
                                {entry.message}
                              </div>
                              {fieldPairs.length > 0 && (
                                <div className="flex flex-wrap gap-1.5">
                                  {fieldPairs.map(([k, v]) => (
                                    <span
                                      key={k}
                                      className="font-mono-code text-[10.5px] px-1.5 py-0.5 rounded bg-[#F1F3F6] text-[#4B5563] break-all"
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
                </SettingCard>
              )}
            </section>
          )}

          {section === "shortcuts" && (
            <section aria-label={tr("快捷键")} className="space-y-4">
              <SettingPageHeader
                title={activeNav.label}
              />

              <SettingCard>
                <ul className="divide-y divide-black/[0.05]">
                  {KEYBOARD_SHORTCUTS.map((entry) => (
                    <li
                      key={entry.keys}
                      className="px-4 py-3 flex items-center justify-between gap-4 text-[13px]"
                    >
                      <span className="text-[#111827]">{entry.desc}</span>
                      <kbd className="kbd-hint shrink-0 font-mono-code text-[11.5px] px-2 py-0.5">
                        {entry.keys}
                      </kbd>
                    </li>
                  ))}
                </ul>
              </SettingCard>
            </section>
          )}

          {section === "updates" && (
            <section aria-label={tr("版本与更新")} className="space-y-4">
              <SettingPageHeader title={activeNav.label} />
              <UpdateSettings />
            </section>
          )}
        </div>
      </div>
    </main>
  );
}
