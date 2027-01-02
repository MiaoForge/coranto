import { tr } from "../../i18n";
import {
  CircleArrowUp,
  Database,
  FolderGit2,
  HardDrive,
  Blocks,
  ChartNoAxesCombined,
  Keyboard,
  Languages,
  Radio,
  ScrollText,
  Server,
  ShieldCheck,
  SlidersHorizontal,
} from "lucide-react";
import type {
  SubscriptionKind,
} from "../../generated";
import {
  type SettingsSection,
} from "../../store/uiStore";

export function formatMailingListSource(source: string): string {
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


export const SUB_KINDS: ReadonlyArray<{ value: SubscriptionKind; label: string }> = [
  { value: "lei_query", get label() { return tr("lei 查询"); } },
  { value: "b4_mbox", label: "b4 mbox" },
  { value: "github_pr_query", get label() { return tr("GitHub PR 查询"); } },
  { value: "github_pr_number", get label() { return tr("GitHub PR 编号"); } },
];

export type SettingsNavGroupId = "general" | "workspace" | "utility";

export interface SettingsNavItem {
  id: SettingsSection;
  group: SettingsNavGroupId;
  groupLabel: string;
  label: string;
  description: string;
  keywords: ReadonlyArray<string>;
  Icon: typeof FolderGit2;
}

export const SETTINGS_NAV_ITEMS: ReadonlyArray<SettingsNavItem> = [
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

export const NAV_GROUPS: ReadonlyArray<{ id: SettingsNavGroupId; label: string }> = [
  { id: "general", get label() { return tr("偏好"); } },
  { id: "workspace", get label() { return tr("工作区"); } },
  { id: "utility", get label() { return tr("系统"); } },
];

