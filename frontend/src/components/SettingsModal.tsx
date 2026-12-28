import { useState, type FormEvent } from "react";
import { Download, Plus, RefreshCw, Trash2, X } from "lucide-react";
import type {
  CreateRepositoryRequest,
  CreateSubscriptionRequest,
  ProtocolKind,
  RepositoryDto,
  SubscriptionDto,
  SubscriptionKind,
} from "../generated";
import { useUiStore } from "../store/uiStore";

interface SettingsModalProps {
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

export function SettingsModal({
  repos,
  subscriptions,
  onCreateRepo,
  onDeleteRepo,
  onSyncRepo,
  onCreateSubscription,
  onToggleSubscription,
  onDeleteSubscription,
  onExportJson,
}: SettingsModalProps) {
  const open = useUiStore((s) => s.settingsOpen);
  const setSettingsOpen = useUiStore((s) => s.setSettingsOpen);

  const [repoSlug, setRepoSlug] = useState("");
  const [repoName, setRepoName] = useState("");
  const [repoProtocol, setRepoProtocol] = useState<ProtocolKind>("github_pr");
  const [repoLocalPath, setRepoLocalPath] = useState("");
  const [repoSlot, setRepoSlot] = useState<string>("");

  const [subRepoId, setSubRepoId] = useState("");
  const [subKind, setSubKind] = useState<SubscriptionKind>("github_pr_query");
  const [subQuery, setSubQuery] = useState("");
  const [formError, setFormError] = useState<string | null>(null);

  if (!open) {
    return null;
  }

  const effectiveSubRepoId = subRepoId || repos[0]?.id || "";

  const runAction = async (
    action: () => Promise<void>,
    fallbackMessage: string,
  ): Promise<void> => {
    setFormError(null);
    try {
      await action();
    } catch (err) {
      setFormError(err instanceof Error ? err.message : fallbackMessage);
    }
  };

  const handleAddRepo = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const slug = repoSlug.trim();
    const displayName = repoName.trim();
    if (!slug || !displayName) {
      setFormError("请填写仓库 slug 与显示名称");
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
      setFormError("请选择仓库并填写订阅查询规则");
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
    <div
      className="fixed inset-0 z-50 bg-black/[0.16] flex items-center justify-center p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          setSettingsOpen(false);
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="仓库与订阅设置"
        className="raycast-glass animate-pop w-full max-w-[680px] max-h-[84vh] rounded-[14px] flex flex-col overflow-hidden"
      >
        <div className="px-5 py-3.5 hairline-b flex items-center justify-between shrink-0">
          <h2 className="text-[14px] font-semibold text-[#1D1D1F]">
            仓库接入、订阅与数据导出
          </h2>
          <div className="flex items-center gap-2">
            <button
              type="button"
              className="flex items-center gap-1.5 px-2.5 py-1 rounded-[7px] text-[12px] font-medium bg-black/[0.05] hover:bg-black/[0.09] text-[#1D1D1F] cursor-pointer"
              onClick={() => void runAction(onExportJson, "导出备份失败")}
            >
              <Download className="w-3.5 h-3.5" />
              导出 JSON 备份
            </button>
            <button
              type="button"
              aria-label="关闭设置弹窗"
              className="text-[#86868B] hover:text-[#1D1D1F] p-1 rounded-[6px] hover:bg-black/[0.04] cursor-pointer"
              onClick={() => setSettingsOpen(false)}
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-5 space-y-6">
          {formError && (
            <div
              role="alert"
              className="px-3 py-2 rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
            >
              {formError}
            </div>
          )}

          <section>
            <h3 className="text-[12px] font-semibold text-[#6E6E73] uppercase tracking-[0.04em] mb-2.5">
              已接入仓库 ({repos.length})
            </h3>
            <div className="space-y-1.5 mb-3">
              {repos.length === 0 && (
                <p className="text-[12px] text-[#86868B]">暂无仓库配置</p>
              )}
              {repos.map((repo) => (
                <div
                  key={repo.id}
                  className="px-3 py-2 rounded-[8px] bg-white/80 border border-black/[0.06] flex items-center justify-between gap-3 text-[12.5px]"
                >
                  <div className="min-w-0">
                    <div className="font-medium text-[#1D1D1F] truncate">
                      {repo.display_name}{" "}
                      <span className="font-mono-code text-[11px] text-[#86868B] font-normal">
                        {repo.slug}
                      </span>
                    </div>
                    <div className="text-[11px] text-[#86868B]">
                      {repo.protocol === "github_pr" ? "GitHub PR" : "Mailing List"}
                      {repo.pinned_slot !== undefined ? ` · 固定槽位 ${repo.pinned_slot + 1}` : ""}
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
              className="grid grid-cols-1 sm:grid-cols-2 gap-2 p-3 rounded-[9px] bg-black/[0.025] border border-black/[0.05]"
            >
              <input
                type="text"
                placeholder="Slug（如 torvalds/linux）"
                value={repoSlug}
                onChange={(e) => setRepoSlug(e.target.value)}
                className="h-[32px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none focus:border-[#0071E3]"
              />
              <input
                type="text"
                placeholder="显示名（如 Linux）"
                value={repoName}
                onChange={(e) => setRepoName(e.target.value)}
                className="h-[32px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none focus:border-[#0071E3]"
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
                className="h-[32px] px-2 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none"
              >
                <option value="github_pr">GitHub PR</option>
                <option value="mailing_list">Mailing List</option>
              </select>
              <select
                value={repoSlot}
                onChange={(e) => setRepoSlot(e.target.value)}
                aria-label="固定槽位"
                className="h-[32px] px-2 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none"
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
                className="h-[32px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none focus:border-[#0071E3]"
              />
              <button
                type="submit"
                className="h-[32px] px-3 rounded-[7px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12px] font-medium flex items-center justify-center gap-1 cursor-pointer"
              >
                <Plus className="w-3.5 h-3.5" />
                添加仓库
              </button>
            </form>
          </section>

          <section>
            <h3 className="text-[12px] font-semibold text-[#6E6E73] uppercase tracking-[0.04em] mb-2.5">
              订阅规则 ({subscriptions.length})
            </h3>
            <div className="space-y-1.5 mb-3">
              {subscriptions.length === 0 && (
                <p className="text-[12px] text-[#86868B]">暂无订阅规则</p>
              )}
              {subscriptions.map((sub) => {
                const owner = repos.find((r) => r.id === sub.repo_id);
                return (
                  <div
                    key={sub.id}
                    className="px-3 py-2 rounded-[8px] bg-white/80 border border-black/[0.06] flex items-center justify-between gap-3 text-[12px]"
                  >
                    <div className="min-w-0">
                      <div className="font-mono-code text-[#1D1D1F] truncate">
                        {sub.query}
                      </div>
                      <div className="text-[11px] text-[#86868B]">
                        {owner?.display_name ?? sub.repo_id} · {sub.kind}
                      </div>
                    </div>
                    <div className="flex items-center gap-2 shrink-0">
                      <button
                        type="button"
                        className={`px-2 py-0.5 rounded-[5px] text-[11px] cursor-pointer ${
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
                        className="p-1 rounded-[6px] text-[#6E6E73] hover:text-[#CF222E] hover:bg-[#FFF3F2] cursor-pointer"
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

            {repos.length > 0 && (
              <form
                onSubmit={(e) => void handleAddSub(e)}
                className="grid grid-cols-1 sm:grid-cols-4 gap-2 p-3 rounded-[9px] bg-black/[0.025] border border-black/[0.05]"
              >
                <select
                  value={effectiveSubRepoId}
                  onChange={(e) => setSubRepoId(e.target.value)}
                  aria-label="订阅所属仓库"
                  className="h-[32px] px-2 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none"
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
                    const matched = SUB_KINDS.find((k) => k.value === e.target.value);
                    if (matched) {
                      setSubKind(matched.value);
                    }
                  }}
                  aria-label="订阅类型"
                  className="h-[32px] px-2 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none"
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
                  className="h-[32px] px-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[12px] outline-none focus:border-[#0071E3]"
                />
                <button
                  type="submit"
                  className="h-[32px] px-3 rounded-[7px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12px] font-medium flex items-center justify-center gap-1 cursor-pointer"
                >
                  <Plus className="w-3.5 h-3.5" />
                  添加订阅
                </button>
              </form>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
