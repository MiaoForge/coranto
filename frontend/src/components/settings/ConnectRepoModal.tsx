import { tr, currentLocale } from "../../i18n";
import { useEffect, useState, type FormEvent } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  FolderGit2,
  GitFork,
  Loader2,
  Lock,
  Mail,
  Plus,
  Search,
  Star,
  X,
} from "lucide-react";
import { apiClient } from "../../api/client";
import type {
  CreateRepositoryRequest,
  GithubRepoSearchItemDto,
  InspectLocalRepoResponse,
  ProtocolKind,
} from "../../generated";
import { useUiStore } from "../../store/uiStore";
import {
  SETTING_BTN_GHOST,
  SETTING_BTN_PRIMARY,
  SETTING_BTN_SECONDARY,
  SETTING_INPUT_CLASS,
  SettingSegmented,
  SettingSelect,
  SettingSwitch,
} from "./SettingsPrimitives";

type ConnectMode = "github" | "local";

interface ConnectRepoModalProps {
  open: boolean;
  onClose: () => void;
  onCreateRepo: (payload: CreateRepositoryRequest) => Promise<void>;
}

export function ConnectRepoModal({
  open,
  onClose,
  onCreateRepo,
}: ConnectRepoModalProps) {
  const notifyError = useUiStore((s) => s.notifyError);

  const [mode, setMode] = useState<ConnectMode>("github");
  const [adding, setAdding] = useState(false);
  const [showAdvanced, setShowAdvanced] = useState(false);

  const [repoSlug, setRepoSlug] = useState("");
  const [repoName, setRepoName] = useState("");
  const [repoProtocol, setRepoProtocol] = useState<ProtocolKind>("github_pr");
  const [repoLocalPath, setRepoLocalPath] = useState("");
  const [autoClone, setAutoClone] = useState(true);
  const [repoSlot, setRepoSlot] = useState("");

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

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  if (!open) {
    return null;
  }

  const github = repoProtocol === "github_pr";
  const repoIdentifier = github
    ? repoSlug
        .trim()
        .replace(/^https:\/\/github\.com\//i, "")
        .replace(/\/$/, "")
        .replace(/\.git$/, "")
    : repoSlug.trim();
  const defaultName = github ? (repoIdentifier.split("/")[1] ?? "") : "";

  const resetForm = () => {
    setMode("github");
    setShowAdvanced(false);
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
  };

  const handleClose = () => {
    if (adding) return;
    onClose();
  };

  const handleSearchGithub = async () => {
    const trimmed = ghSearchQuery.trim();
    if (!trimmed) {
      setGhSearchError(tr("请输入 GitHub 仓库搜索关键词"));
      return;
    }
    setGhSearching(true);
    setGhSearchError(null);
    try {
      const resp = await apiClient.searchGithubRepos(trimmed);
      setGhSearchResults(resp.items);
    } catch (err) {
      setGhSearchResults(null);
      setGhSearchError(
        err instanceof Error ? err.message : tr("搜索 GitHub 仓库失败"),
      );
    } finally {
      setGhSearching(false);
    }
  };

  const handleSelectGithubRepo = (item: GithubRepoSearchItemDto) => {
    setRepoSlug(item.full_name);
    setRepoName(item.name);
    setRepoProtocol("github_pr");
    setGhSearchError(null);
  };

  const handleInspectLocalRepo = async () => {
    const trimmed = repoLocalPath.trim();
    if (!trimmed) {
      setInspectError(tr("请先填写本地 Git 仓库路径"));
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
      setInspectError(
        err instanceof Error ? err.message : tr("检测本地仓库上游失败"),
      );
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

  const handleSubmit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (adding || ghSearching || inspectingLocal) return;
    const slug = repoIdentifier;
    const displayName = repoName.trim() || defaultName;
    if (!slug || !displayName) {
      notifyError(tr("请填写仓库标识和显示名称"));
      return;
    }
    const parsedSlot =
      repoSlot === "" ? undefined : Number.parseInt(repoSlot, 10);
    setAdding(true);
    try {
      await onCreateRepo({
        slug,
        display_name: displayName,
        protocol: repoProtocol,
        local_git_path: repoLocalPath.trim() || undefined,
        managed:
          github && !repoLocalPath.trim() && autoClone ? true : undefined,
        pinned_slot: Number.isNaN(parsedSlot) ? undefined : parsedSlot,
      });
      resetForm();
      onClose();
    } catch (err) {
      notifyError(err instanceof Error ? err.message : tr("添加仓库失败"));
    } finally {
      setAdding(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[#0F172A]/25 backdrop-blur-[3px]"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          handleClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={tr("接入新仓库")}
        className="animate-pop w-full max-w-[540px] max-h-[86vh] flex flex-col rounded-[16px] bg-white border border-black/[0.08] shadow-[0_24px_60px_-14px_rgba(15,23,42,0.22),0_4px_16px_rgba(15,23,42,0.06)] overflow-hidden"
      >
        <div className="px-5 py-4 flex items-center justify-between gap-3 border-b border-black/[0.06]">
          <h2 className="text-[15.5px] font-semibold text-[#111827]">
            {tr("接入新仓库")}
          </h2>
          <button
            type="button"
            aria-label={tr("关闭接入仓库弹窗")}
            onClick={handleClose}
            className="w-7 h-7 rounded-[7px] flex items-center justify-center text-[#6B7280] hover:text-[#111827] hover:bg-black/[0.05] transition-colors cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <form
          onSubmit={(e) => void handleSubmit(e)}
          className="flex flex-col min-h-0 flex-1"
        >
          <fieldset
            disabled={adding}
            className="flex-1 overflow-y-auto px-5 py-4 space-y-4 min-w-0"
          >
            <SettingSegmented
              ariaLabel={tr("接入方式")}
              fullWidth
              value={mode}
              onChange={(next) => {
                setMode(next);
                if (next === "github") {
                  setRepoProtocol("github_pr");
                }
              }}
              options={[
                { value: "github", label: tr("GitHub 仓库") },
                { value: "local", label: tr("本地路径 / 邮件列表") },
              ]}
            />

            {mode === "github" ? (
              <div className="space-y-3">
                <div className="space-y-1.5">
                  <div className="flex gap-2">
                    <div className="relative flex-1 min-w-0">
                      <Search className="w-3.5 h-3.5 text-[#86868B] absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" />
                      <input
                        type="text"
                        aria-label={tr("搜索 GitHub 仓库")}
                        placeholder={tr("搜索 GitHub 仓库名或组织名/仓库名…")}
                        disabled={ghSearching}
                        value={ghSearchQuery}
                        onChange={(e) => {
                          setGhSearchQuery(e.target.value);
                          setGhSearchResults(null);
                          setGhSearchError(null);
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            void handleSearchGithub();
                          }
                        }}
                        className={`${SETTING_INPUT_CLASS} w-full pl-8.5`}
                      />
                    </div>
                    <button
                      type="button"
                      disabled={ghSearching}
                      onClick={() => void handleSearchGithub()}
                      className={`${SETTING_BTN_SECONDARY} h-[34px] shrink-0`}
                    >
                      {ghSearching ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      ) : (
                        <Search className="w-3.5 h-3.5" />
                      )}
                      {tr("搜索 GitHub")}
                    </button>
                  </div>

                  {ghSearchError && (
                    <p
                      role="alert"
                      className="text-[12px] text-[#CF222E] bg-[#FFF3F2] border border-[#CF222E]/20 rounded-[8px] px-3 py-2"
                    >
                      {ghSearchError}
                    </p>
                  )}

                  {ghSearchResults !== null && (
                    <div
                      aria-label={tr("GitHub 搜索结果")}
                      className="rounded-[10px] border border-black/[0.08] bg-white divide-y divide-black/[0.05] max-h-[200px] overflow-y-auto"
                    >
                      {ghSearchResults.length === 0 ? (
                        <p className="px-3 py-3 text-[12px] text-[#86868B] text-center">
                          {tr("未找到匹配的 GitHub 仓库")}
                        </p>
                      ) : (
                        ghSearchResults.map((item) => {
                          const selected = repoIdentifier === item.full_name;
                          return (
                            <button
                              key={item.full_name}
                              type="button"
                              className={`w-full px-3 py-2.5 text-left transition-colors flex items-start justify-between gap-3 cursor-pointer ${
                                selected
                                  ? "bg-[#EFF6FF]"
                                  : "hover:bg-[#F8F9FB]"
                              }`}
                              onClick={() => handleSelectGithubRepo(item)}
                            >
                              <div className="min-w-0 space-y-0.5">
                                <div className="flex items-center gap-1.5 min-w-0">
                                  <span className="font-mono-code text-[12.5px] font-medium text-[#111827] truncate">
                                    {item.full_name}
                                  </span>
                                  {item.is_private && (
                                    <span className="inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded bg-black/[0.05] text-[10.5px] text-[#6B7280] shrink-0">
                                      <Lock className="w-2.5 h-2.5" />
                                      {tr("私有")}
                                    </span>
                                  )}
                                </div>
                                {item.description && (
                                  <p className="text-[11.5px] text-[#6B7280] line-clamp-1">
                                    {item.description}
                                  </p>
                                )}
                              </div>
                              <div className="flex items-center gap-2 shrink-0 text-[11.5px] text-[#6B7280]">
                                <span className="inline-flex items-center gap-1 tabular-nums">
                                  <Star className="w-3 h-3" />
                                  {item.stargazers_count.toLocaleString(currentLocale())}
                                </span>
                                {selected ? (
                                  <Check className="w-4 h-4 text-[#0071E3]" />
                                ) : (
                                  <span className="text-[#0071E3] font-medium">
                                    {tr("选择")}
                                  </span>
                                )}
                              </div>
                            </button>
                          );
                        })
                      )}
                    </div>
                  )}
                </div>

                <label className="grid gap-1.5">
                  <span className="text-[12.5px] font-medium text-[#374151]">
                    {tr("仓库标识")}
                  </span>
                  <input
                    type="text"
                    placeholder={tr("team/project 或 GitHub 仓库网址")}
                    value={repoSlug}
                    onChange={(e) => setRepoSlug(e.target.value)}
                    className={`${SETTING_INPUT_CLASS} w-full font-mono-code`}
                  />
                </label>

                {!repoLocalPath.trim() && (
                  <div className="flex items-center justify-between gap-3 py-1">
                    <div className="min-w-0 space-y-0.5">
                      <div className="text-[13px] font-medium text-[#111827]">
                        {tr("由 Coranto 自动克隆并同步主线")}
                      </div>
                      <p className="text-[11.5px] text-[#6B7280]">
                        {autoClone
                          ? tr("共享一份默认分支的 Git 对象库，首次准备工作树时按需拉取 PR 提交。")
                          : tr("仅同步 PR 元数据，后续可再绑定本地路径。")}
                      </p>
                    </div>
                    <SettingSwitch
                      label={tr("由 Coranto 自动克隆并同步主线")}
                      checked={autoClone}
                      onChange={setAutoClone}
                    />
                  </div>
                )}

                <div className="pt-1">
                  <button
                    type="button"
                    onClick={() => setShowAdvanced((v) => !v)}
                    className="inline-flex items-center gap-1 text-[12px] font-medium text-[#6B7280] hover:text-[#111827] transition-colors cursor-pointer"
                  >
                    {showAdvanced ? (
                      <ChevronDown className="w-3.5 h-3.5" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5" />
                    )}
                    {tr("更多选项（显示名称、固定槽位、本地路径）")}
                  </button>

                  {showAdvanced && (
                    <div className="mt-3 pt-3 border-t border-black/[0.06] grid grid-cols-1 sm:grid-cols-2 gap-3">
                      <label className="grid gap-1.5">
                        <span className="text-[12px] font-medium text-[#374151]">
                          {tr("显示名称")}
                        </span>
                        <input
                          type="text"
                          placeholder={defaultName || tr("例如 Project")}
                          value={repoName}
                          onChange={(e) => setRepoName(e.target.value)}
                          className={`${SETTING_INPUT_CLASS} w-full`}
                        />
                      </label>
                      <label className="grid gap-1.5">
                        <span className="text-[12px] font-medium text-[#374151]">
                          {tr("固定槽位")}
                        </span>
                        <SettingSelect
                          aria-label={tr("固定槽位")}
                          value={repoSlot}
                          onChange={(e) => setRepoSlot(e.target.value)}
                          className="w-full h-[34px]"
                        >
                          <option value="">{tr("不固定")}</option>
                          <option value="0">{tr("槽位 1")}</option>
                          <option value="1">{tr("槽位 2")}</option>
                          <option value="2">{tr("槽位 3")}</option>
                          <option value="3">{tr("槽位 4")}</option>
                        </SettingSelect>
                      </label>
                      <div className="sm:col-span-2 space-y-1.5">
                        <label
                          htmlFor="modal-github-local-path"
                          className="text-[12px] font-medium text-[#374151]"
                        >
                          {tr("本地 Git 路径")}{" "}
                          <span className="font-normal text-[#86868B]">
                            {tr("（可选）")}
                          </span>
                        </label>
                        <input
                          id="modal-github-local-path"
                          type="text"
                          placeholder={tr("例如 /home/user/workspace/project")}
                          value={repoLocalPath}
                          onChange={(e) => setRepoLocalPath(e.target.value)}
                          className={`${SETTING_INPUT_CLASS} w-full font-mono-code`}
                        />
                      </div>
                    </div>
                  )}
                </div>
              </div>
            ) : (
              <div className="space-y-3.5">
                <div className="space-y-1.5">
                  <label
                    htmlFor="repo-local-path"
                    className="text-[12.5px] font-medium text-[#374151]"
                  >
                    {tr("本地 Git 路径")}{" "}
                    <span className="font-normal text-[#86868B]">
                      {tr("（用于检测上游或邮件列表）")}
                    </span>
                  </label>
                  <div className="flex gap-2">
                    <input
                      type="text"
                      id="repo-local-path"
                      placeholder={tr("例如 /home/user/workspace/linux")}
                      value={repoLocalPath}
                      onChange={(e) => setRepoLocalPath(e.target.value)}
                      className={`${SETTING_INPUT_CLASS} flex-1 min-w-0 font-mono-code`}
                    />
                    <button
                      type="button"
                      disabled={inspectingLocal || !repoLocalPath.trim()}
                      onClick={() => void handleInspectLocalRepo()}
                      className={`${SETTING_BTN_SECONDARY} h-[34px] shrink-0`}
                    >
                      {inspectingLocal ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      ) : (
                        <GitFork className="w-3.5 h-3.5" />
                      )}
                      {tr("检测上游")}
                    </button>
                  </div>
                </div>

                {inspectError && (
                  <p
                    role="alert"
                    className="text-[12px] text-[#CF222E] bg-[#FFF3F2] border border-[#CF222E]/20 rounded-[8px] px-3 py-2"
                  >
                    {inspectError}
                  </p>
                )}

                {inspectedRepo && (
                  <div
                    aria-label={tr("本地仓库检测结果")}
                    className="p-3.5 rounded-[10px] bg-[#F8FAFF] border border-[#0071E3]/25 space-y-2.5 text-[12px]"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 space-y-0.5">
                        <div className="flex items-center gap-1.5 flex-wrap font-medium text-[#111827]">
                          {inspectedRepo.is_fork &&
                          inspectedRepo.upstream_slug ? (
                            <>
                              <GitFork className="w-3.5 h-3.5 text-[#0071E3] shrink-0" />
                              <span>{tr("检测到 Fork 上游：")}</span>
                              {inspectedRepo.detected_slug && (
                                <span className="font-mono-code text-[#6B7280]">
                                  {inspectedRepo.detected_slug}
                                </span>
                              )}
                              <span className="text-[#9CA3AF]">→</span>
                              <span className="font-mono-code text-[#0071E3]">
                                {inspectedRepo.upstream_slug}
                              </span>
                            </>
                          ) : inspectedRepo.detected_slug ? (
                            <>
                              <FolderGit2 className="w-3.5 h-3.5 text-[#1A7F37] shrink-0" />
                              <span>{tr("检测到仓库：")}</span>
                              <span className="font-mono-code text-[#111827]">
                                {inspectedRepo.detected_slug}
                              </span>
                            </>
                          ) : (
                            <>
                              <Mail className="w-3.5 h-3.5 text-[#6B7280] shrink-0" />
                              <span>
                                {tr("未检测到 GitHub 远端")}
                                {inspectedRepo.discovered_mailing_lists.length >
                                0
                                  ? tr("（发现 {0} 个邮件列表）", inspectedRepo.discovered_mailing_lists.length)
                                  : ""}
                              </span>
                            </>
                          )}
                        </div>
                        <div className="font-mono-code text-[11px] text-[#6B7280] truncate">
                          {inspectedRepo.local_path}
                        </div>
                      </div>
                      <button
                        type="button"
                        aria-label={tr("关闭检测结果")}
                        onClick={() => setInspectedRepo(null)}
                        className="p-1 rounded text-[#6B7280] hover:text-[#111827] hover:bg-black/[0.05] cursor-pointer shrink-0"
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
                            <span className="font-mono-code font-medium text-[#111827] shrink-0">
                              {remote.name}
                            </span>
                            <span className="font-mono-code text-[#6B7280] truncate">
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
                      <div className="text-[11.5px] text-[#6B7280] border-t border-black/[0.06] pt-2">
                        {tr("已发现邮件列表：")}{" "}
                        <span className="font-mono-code text-[#111827]">
                          {inspectedRepo.discovered_mailing_lists
                            .slice(0, 4)
                            .map((ml) => ml.list_address)
                            .join("、")}
                          {inspectedRepo.discovered_mailing_lists.length > 4
                            ? tr(" 等 {0} 个", inspectedRepo.discovered_mailing_lists.length)
                            : ""}
                        </span>
                      </div>
                    )}

                    <div className="flex justify-end pt-0.5">
                      <button
                        type="button"
                        onClick={handleApplyInspectedRepo}
                        className={`${SETTING_BTN_PRIMARY} h-[28px] px-2.5 text-[12px]`}
                      >
                        <Check className="w-3.5 h-3.5" />
                        {tr("应用推荐配置")}
                      </button>
                    </div>
                  </div>
                )}

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <label className="grid gap-1.5">
                    <span className="text-[12.5px] font-medium text-[#374151]">
                      {tr("仓库标识")}
                    </span>
                    <input
                      type="text"
                      placeholder={tr("例如 torvalds/linux")}
                      value={repoSlug}
                      onChange={(e) => setRepoSlug(e.target.value)}
                      className={`${SETTING_INPUT_CLASS} w-full font-mono-code`}
                    />
                  </label>
                  <label className="grid gap-1.5">
                    <span className="text-[12.5px] font-medium text-[#374151]">
                      {tr("显示名称")}
                    </span>
                    <input
                      type="text"
                      placeholder={defaultName || tr("例如 Linux")}
                      value={repoName}
                      onChange={(e) => setRepoName(e.target.value)}
                      className={`${SETTING_INPUT_CLASS} w-full`}
                    />
                  </label>
                  <label className="grid gap-1.5">
                    <span className="text-[12.5px] font-medium text-[#374151]">
                      {tr("仓库协议")}
                    </span>
                    <SettingSelect
                      aria-label={tr("仓库协议")}
                      value={repoProtocol}
                      onChange={(e) =>
                        setRepoProtocol(
                          e.target.value === "mailing_list"
                            ? "mailing_list"
                            : "github_pr",
                        )
                      }
                      className="w-full h-[34px]"
                    >
                      <option value="github_pr">GitHub PR</option>
                      <option value="mailing_list">Mailing List</option>
                    </SettingSelect>
                  </label>
                  <label className="grid gap-1.5">
                    <span className="text-[12.5px] font-medium text-[#374151]">
                      {tr("固定槽位")}
                    </span>
                    <SettingSelect
                      aria-label={tr("固定槽位")}
                      value={repoSlot}
                      onChange={(e) => setRepoSlot(e.target.value)}
                      className="w-full h-[34px]"
                    >
                      <option value="">{tr("不固定")}</option>
                      <option value="0">{tr("槽位 1")}</option>
                      <option value="1">{tr("槽位 2")}</option>
                      <option value="2">{tr("槽位 3")}</option>
                      <option value="3">{tr("槽位 4")}</option>
                    </SettingSelect>
                  </label>
                </div>
              </div>
            )}
          </fieldset>

          <div className="px-5 py-3.5 bg-[#FAFAFB] border-t border-black/[0.06] flex items-center justify-between gap-3">
            <p className="text-[11.5px] text-[#6B7280] leading-[1.4]">
              {repoProtocol === "github_pr"
                ? tr("同步个人相关的开放 PR 及最近更新，其余按需加载。")
                : tr("添加后可前往订阅规则选择邮件列表。")}
            </p>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={adding}
                onClick={handleClose}
                className={SETTING_BTN_GHOST}
              >
                {tr("取消")}
              </button>
              <button
                type="submit"
                disabled={adding || ghSearching || inspectingLocal}
                className={SETTING_BTN_PRIMARY}
              >
                {adding ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <Plus className="w-3.5 h-3.5" />
                )}
                {adding ? tr("添加中…") : tr("添加仓库")}
              </button>
            </div>
          </div>
        </form>
      </div>
    </div>
  );
}
