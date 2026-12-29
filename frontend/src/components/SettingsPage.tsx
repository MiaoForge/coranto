import { useState, type FormEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  ArrowLeft,
  Database,
  Download,
  FolderGit2,
  Keyboard,
  Plus,
  Radio,
  RefreshCw,
  Server,
  Trash2,
} from "lucide-react";
import type {
  CreateRepositoryRequest,
  CreateSubscriptionRequest,
  ProtocolKind,
  RepositoryDto,
  SubscriptionDto,
  SubscriptionKind,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { type SettingsSection, useUiStore } from "../store/uiStore";
import { KEYBOARD_SHORTCUTS } from "../utils/shortcuts";

interface SettingsPageProps {
  repos: ReadonlyArray<RepositoryDto>;
  subscriptions: ReadonlyArray<SubscriptionDto>;
  onCreateRepo: (payload: CreateRepositoryRequest) => Promise<void>;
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

  const [repoSlug, setRepoSlug] = useState("");
  const [repoName, setRepoName] = useState("");
  const [repoProtocol, setRepoProtocol] = useState<ProtocolKind>("github_pr");
  const [repoLocalPath, setRepoLocalPath] = useState("");
  const [repoSlot, setRepoSlot] = useState<string>("");

  const [subRepoId, setSubRepoId] = useState("");
  const [subKind, setSubKind] = useState<SubscriptionKind>("github_pr_query");
  const [subQuery, setSubQuery] = useState("");

  const infoQuery = useQuery({
    queryKey: queryKeys.info,
    queryFn: () => apiClient.getInfo(),
    enabled: authenticated && section === "system",
  });

  const activeNav =
    SETTINGS_NAV_ITEMS.find((item) => item.id === section) ??
    SETTINGS_NAV_ITEMS[0]!;
  const effectiveSubRepoId = subRepoId || repos[0]?.id || "";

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
    }, "添加仓库失败");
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

        <div className="flex-1 overflow-y-auto p-6 lg:p-8 bg-white">
          <div className="max-w-[780px] space-y-6">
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
                  {repos.map((repo) => (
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
                  ))}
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
                  <input
                    type="text"
                    placeholder="可选本地 Git 路径"
                    value={repoLocalPath}
                    onChange={(e) => setRepoLocalPath(e.target.value)}
                    className="h-[34px] px-3 rounded-[7px] bg-white border border-black/[0.10] text-[12.5px] outline-none focus:border-[#0071E3]"
                  />
                  <button
                    type="submit"
                    className="h-[34px] px-3 rounded-[7px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium flex items-center justify-center gap-1.5 cursor-pointer"
                  >
                    <Plus className="w-3.5 h-3.5" />
                    添加仓库
                  </button>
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
                              void runAction(
                                () => onToggleSubscription(sub),
                                "更新订阅状态失败",
                              )
                            }
                          >
                            {sub.enabled ? "已启用" : "已停用"}
                          </button>
                          <button
                            type="button"
                            aria-label={`删除订阅 ${sub.query}`}
                            className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#CF222E] hover:bg-[#FFF3F2] cursor-pointer"
                            onClick={() =>
                              void runAction(
                                () => onDeleteSubscription(sub.id),
                                "删除订阅失败",
                              )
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
                    本页已为 CLI / Provider 配置、身份与 Trailer 策略、沙箱护栏及守护进程日志查看预留分类结构；在后端对应接口就绪前，暂不提供无效开关或占位表单。
                  </p>
                </div>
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
