import { HelpTip } from "./HelpTip";
import { IndexPanel } from "./ClangdIndex";
import { useIndex } from "./useIndex";
import { tr, currentLocale } from "../i18n";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Archive,
  GitBranch,
  HardDrive,
  LoaderCircle,
  RefreshCw,
} from "lucide-react";
import { apiClient } from "../api/client";
import type {
  CompilationStatsDto,
  RepositoryDto,
  StorageAction,
  StorageDetailsDto,
} from "../generated";
import { useUiStore } from "../store/uiStore";
import { formatSize } from "./StorageBar";
import {
  SETTING_BTN_DANGER,
  SETTING_BTN_PRIMARY,
  SETTING_BTN_SECONDARY,
  SETTING_INPUT_CLASS,
  SettingCard,
  SettingPageHeader,
  SettingSection,
  SettingSelect,
} from "./settings/SettingsPrimitives";

const date = (seconds: number) =>
  new Date(seconds * 1000).toLocaleString(currentLocale(), {
    dateStyle: "short",
    timeStyle: "short",
  });

type Operation = StorageAction | { action: "remove"; id: string };

export function StorageSettings({
  repos,
}: {
  repos: readonly RepositoryDto[];
}) {
  const selected = useUiStore((s) => s.selectedRepoId);
  const [choice, setChoice] = useState(selected);
  const repo = repos.find((r) => r.id === choice) ?? repos[0];

  if (!repo) {
    return (
      <div className="space-y-4">
        <SettingPageHeader
          title={tr("存储管理")}
        />
        <SettingCard>
          <div className="px-5 py-10 text-center space-y-2">
            <HardDrive className="w-6 h-6 text-[#9CA3AF] mx-auto" />
            <p className="text-[13px] text-[#6B7280]">{tr("接入仓库后可管理存储。")}</p>
          </div>
        </SettingCard>
      </div>
    );
  }

  return (
    <Project
      key={repo.id}
      repo={repo}
      repos={repos}
      onSelectRepo={setChoice}
    />
  );
}

function Project({
  repo,
  repos,
  onSelectRepo,
}: {
  repo: RepositoryDto;
  repos: readonly RepositoryDto[];
  onSelectRepo: (id: string) => void;
}) {
  const id = repo.id;
  const indexed = !!repo.local_git_path && !repo.managed;
  const index = useIndex(id, indexed);
  const indexBytes = index.data?.snapshots.reduce((sum, s) => sum + s.bytes, 0) ?? 0;
  const llvm = repo.slug.toLowerCase() === "llvm/llvm-project";
  const [outputInput, setOutputInput] = useState<string>();
  const [probe, setProbe] = useState<CompilationStatsDto[]>([]);
  const [sample, setSample] = useState("");
  const [treeId, setTreeId] = useState("");
  const client = useQueryClient();
  const [input, setInput] = useState<string>();
  const [confirm, setConfirm] = useState<string>();
  const [expanded, setExpanded] = useState(false);

  const query = useQuery({
    queryKey: ["storage-details", id],
    queryFn: ({ signal }) => apiClient.storageDetails(id, signal),
    retry: false,
    refetchOnWindowFocus: false,
  });

  const mutation = useMutation({
    mutationFn: async (op: Operation) => {
      if (op.action === "remove") {
        await apiClient.deleteWorktree(op.id);
        return [];
      }
      return apiClient.changeStorage(id, op);
    },
    onSettled: async (stats, error, op) => {
      setConfirm(undefined);
      if (op.action === "probe") {
        setProbe(stats ?? []);
        setSample(op.key.split("/")[1]?.slice(0, 12) ?? "");
        return;
      }
      if (!error && op.action === "pin") {
        // A pin changes only the protection flag. Avoid a full LLVM checkout scan.
        client.setQueryData<StorageDetailsDto>(
          ["storage-details", id],
          (current) =>
            current && {
              ...current,
              trees: current.trees.map((t) =>
                t.id === op.id ? { ...t, pinned: op.pinned } : t,
              ),
            },
        );
        return;
      }
      const keys =
        op.action === "remove"
          ? ["project-storage", "storage-details", "worktrees"]
          : ["project-storage", "storage-details"];
      await Promise.all(
        keys.map((key) =>
          client.invalidateQueries({
            queryKey: [key],
            refetchType: key === "project-storage" ? "all" : "active",
          }),
        ),
      );
      if (!error && op.action === "limit") setInput(undefined);
      if (!error && op.action === "artifacts") setOutputInput(undefined);
      setProbe([]);
    },
  });

  const data = query.data;
  const sharedCache = data?.managed || (llvm && repo.protocol === "github_pr" && !!repo.local_git_path);
  const pending = mutation.isPending || query.isFetching;

  const header = (
    <SettingPageHeader
      title={tr("存储管理")}
      actions={
        <>
          <SettingSelect
            aria-label={tr("当前仓库")}
            value={repo.id}
            onChange={(e) => onSelectRepo(e.target.value)}
            className="max-w-[220px] font-mono-code text-[12px]"
          >
            {repos.map((r) => (
              <option key={r.id} value={r.id}>
                {r.slug}
              </option>
            ))}
          </SettingSelect>
          <button
            type="button"
            className={SETTING_BTN_SECONDARY}
            disabled={pending}
            onClick={() => {
              setConfirm(undefined);
              setProbe([]);
              mutation.reset();
              void query.refetch();
            }}
          >
            <RefreshCw
              className={`w-3.5 h-3.5 ${query.isFetching ? "animate-spin" : ""}`}
            />
            {tr("刷新")}
          </button>
        </>
      }
    />
  );

  if (!data) {
    return (
      <div className="space-y-4">
        {header}
        <SettingCard>
          <div className="px-5 py-8 flex items-center justify-center gap-2.5 text-[13px] text-[#6B7280]">
            {query.isError ? (
              <button
                type="button"
                className={SETTING_BTN_SECONDARY}
                onClick={() => void query.refetch()}
              >
                {tr("读取失败，重试")}
              </button>
            ) : (
              <>
                <LoaderCircle className="w-4 h-4 animate-spin text-[#0071E3]" />
                <span>{tr("正在统计工作树并检查本地修改…")}</span>
              </>
            )}
          </div>
        </SettingCard>
      </div>
    );
  }

  const probing = mutation.isPending && mutation.variables.action === "probe";
  const outputMb = Number(outputInput ?? data.artifact_limit_mb);
  const validOutput =
    outputInput !== "" &&
    Number.isInteger(outputMb) &&
    outputMb >= 0 &&
    outputMb <= 1000000;
  const outputs = data.trees.filter((t) => t.artifact_bytes > 0);
  const eligible = outputs
    .filter((t) => !t.pinned && !t.active && t.artifact_snapshot)
    .sort(
      (a, b) => a.last_used_at - b.last_used_at || a.id.localeCompare(b.id),
    );
  let remaining = eligible.reduce((sum, t) => sum + t.artifact_bytes, 0);
  const planned = eligible.filter((t) => {
    if (!validOutput || !outputMb || remaining <= outputMb * 1000000)
      return false;
    remaining -= t.artifact_bytes;
    return true;
  });

  const tree = data.trees.find((t) => t.id === treeId) ?? data.trees[0];
  const mb = Number(input ?? data.limit_mb);
  const valid =
    input !== "" && Number.isInteger(mb) && mb >= 0 && mb <= 1000000;
  const cacheTotal = data.caches.reduce((n, e) => n + e.bytes, 0);
  let removed = 0;
  let count = 0;
  for (const entry of data.caches) {
    if (!valid || mb === 0 || cacheTotal - removed <= mb * 1000000) break;
    removed += entry.bytes;
    count++;
  }

  const worktreeBytes = data.trees.reduce((n, t) => n + t.bytes, 0);
  const artifactBytes = outputs.reduce((n, t) => n + t.artifact_bytes, 0);
  const grandTotal = worktreeBytes + artifactBytes + cacheTotal + indexBytes;
  const pct = (bytes: number) =>
    grandTotal > 0 ? Math.max(bytes > 0 ? 1.5 : 0, (bytes / grandTotal) * 100) : 0;

  function action(
    key: string,
    label: string,
    op: Operation,
    disabled: boolean,
    message: string,
    destructive = false,
  ) {
    if (
      op.action === "probe" &&
      probing &&
      mutation.variables.action === "probe" &&
      mutation.variables.key === op.key
    ) {
      return (
        <span
          role="status"
          className="inline-flex items-center gap-1.5 text-[12px] text-[#0071E3]"
        >
          <LoaderCircle className="w-3.5 h-3.5 animate-spin" />
          {tr("正在试编 LLVMDemangle…")}
        </span>
      );
    }
    return confirm === key ? (
      <div className="flex flex-wrap items-center justify-end gap-2 text-[12px]">
        <span className="text-[#4B5563]">{message}</span>
        <button
          type="button"
          className={`${SETTING_BTN_SECONDARY} h-[28px] px-2.5 text-[12px]`}
          disabled={pending}
          onClick={() => setConfirm(undefined)}
        >
          {tr("取消")}
        </button>
        <button
          type="button"
          className={
            op.action === "probe"
              ? `${SETTING_BTN_PRIMARY} h-[28px] px-2.5 text-[12px]`
              : `${SETTING_BTN_DANGER} h-[28px] px-2.5 text-[12px]`
          }
          disabled={disabled || pending}
          onClick={() => mutation.mutate(op)}
        >
          {tr("确认")}{label}
        </button>
      </div>
    ) : (
      <button
        type="button"
        className={
          destructive
            ? `${SETTING_BTN_DANGER} h-[28px] px-2.5 text-[12px]`
            : `${SETTING_BTN_SECONDARY} h-[28px] px-2.5 text-[12px]`
        }
        disabled={disabled || pending}
        onClick={() => setConfirm(key)}
      >
        {label}
      </button>
    );
  }

  return (
    <div className="space-y-4">
      {header}

      <SettingCard>
        <div className="px-4 py-4 space-y-3">
          <div className="flex items-baseline justify-between gap-3">
            <span className="text-[13px] font-medium text-[#111827]">
              {tr("总占用空间")}
            </span>
            <span className="text-[18px] font-semibold tabular-nums tracking-[-0.02em] text-[#111827]">
              {formatSize(grandTotal)}
            </span>
          </div>
          <div className="h-2 w-full overflow-hidden rounded-full bg-[#F1F3F6] flex gap-[2px]">
            {worktreeBytes > 0 && (
              <div
                className="h-full bg-[#0D9488] first:rounded-l-full last:rounded-r-full transition-all"
                style={{ width: `${pct(worktreeBytes)}%` }}
              />
            )}
            {artifactBytes > 0 && (
              <div
                className="h-full bg-[#7C3AED] first:rounded-l-full last:rounded-r-full transition-all"
                style={{ width: `${pct(artifactBytes)}%` }}
              />
            )}
            {indexBytes > 0 && <div className="h-full bg-[#5282DB]" style={{width: pct(indexBytes) + "%"}}/>}
            {cacheTotal > 0 && (
              <div
                className="h-full bg-[#D97706] first:rounded-l-full last:rounded-r-full transition-all"
                style={{ width: `${pct(cacheTotal)}%` }}
              />
            )}
          </div>
          <div className="flex flex-wrap items-center gap-x-5 gap-y-1.5 text-[12px] text-[#6B7280] tabular-nums">
            <span className="inline-flex items-center gap-1.5">
              <span className="w-2 h-2 rounded-full bg-[#0D9488]" />
              {tr("工作树源码")} {formatSize(worktreeBytes)}
            </span>
            {indexBytes > 0 && <span className="inline-flex items-center gap-1.5"><span className="w-2 h-2 rounded-full bg-[#5282DB]"/>{tr("共享索引")} {formatSize(indexBytes)}</span>}
            {sharedCache && (
              <>
                <span className="inline-flex items-center gap-1.5">
                  <span className="w-2 h-2 rounded-full bg-[#7C3AED]" />
                  {tr("构建产物")} {formatSize(artifactBytes)}
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <span className="w-2 h-2 rounded-full bg-[#D97706]" />
                  {tr("共享缓存")} {formatSize(cacheTotal)}
                  {data.limit_mb > 0 &&
                    tr(" / {0} 上限", formatSize(data.limit_mb * 1000000))}
                </span>
              </>
            )}
          </div>
        </div>
        {(mutation.isError || pending || query.isError || mutation.isSuccess) && <div
          role="status"
          className="px-4 py-2.5 bg-[#FAFAFB] text-[12px] text-[#6B7280]"
        >
          {mutation.isError ? (
            <span className="text-[#CF222E]">{mutation.error.message}</span>
          ) : pending ? (
            mutation.variables?.action === "probe" ? (
              tr("正在沙箱内配置 LLVM 并试编 LLVMDemangle…")
            ) : (
              tr("正在更新存储信息…")
            )
          ) : query.isError ? (
            tr("刷新失败，请重试")
          ) : mutation.isSuccess ? (
            mutation.variables.action === "probe" ? (
              tr("试编完成，结果见共享缓存")
            ) : (
              tr("存储设置已更新")
            )
          ) : null}
        </div>}
      </SettingCard>

      <SettingSection
        title={tr("工作树源码 · {0}", data.trees.length)}
        action={
          <span className="inline-flex items-center gap-1 text-[12px] text-[#6B7280] tabular-nums">
            <GitBranch className="w-3.5 h-3.5 text-[#0D9488]" />
            {formatSize(worktreeBytes)}
          </span>
        }
      >
        <SettingCard>
          {!data.trees.length ? (
            <div className="px-4 py-6 text-center text-[12.5px] text-[#86868B]">
              {tr("暂无本地工作树")}
            </div>
          ) : (
            data.trees.map((t) => (
              <div
                key={t.id}
                className="px-4 py-2.5 flex flex-wrap items-center gap-3"
              >
                <div className="min-w-0 flex-[1_1_280px] space-y-1">
                  <div
                    className="truncate text-[13.5px] font-medium text-[#111827]"
                    title={t.title}
                  >
                    {t.title}
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-[12px] text-[#6B7280]">
                    <code className="font-mono-code px-1.5 py-0.5 rounded bg-[#F1F3F6] text-[11px] text-[#374151]">
                      {t.revision.slice(0, 10)}
                    </code>
                    <span>{tr("上次使用")} {date(t.last_used_at)}</span>
                    {(t.pinned || t.protection) && (
                      <span className="px-1.5 py-0.5 rounded bg-[#FFF7ED] text-[#B45309] text-[11px] font-medium">
                        {[t.pinned && tr("已固定"), t.protection]
                          .filter(Boolean)
                          .join(" · ")}
                      </span>
                    )}
                  </div>
                </div>
                <span className="text-[13px] font-medium tabular-nums text-[#111827]">
                  {formatSize(t.bytes)}
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    className={`${SETTING_BTN_SECONDARY} h-[28px] px-2.5 text-[12px]`}
                    disabled={pending || t.active}
                    onClick={() =>
                      mutation.mutate({
                        action: "pin",
                        id: t.id,
                        pinned: !t.pinned,
                      })
                    }
                  >
                    {t.pinned ? tr("取消固定") : tr("固定")}
                  </button>
                  {action(
                    t.id,
                    tr("移除"),
                    { action: "remove", id: t.id },
                    t.pinned || !!t.protection || !data.managed,
                    tr("将删除此本地检出，保留评审记录。"),
                    true,
                  )}
                </div>
              </div>
            ))
          )}
        </SettingCard>
      </SettingSection>

      {data.managed && (
          <SettingSection
            title={tr("构建产物")}
            description={tr("超出上限时按上次使用时间从早到晚清理 build-review/，设为 0 关闭自动回收。")}
            action={
              <span className="inline-flex items-center gap-1 text-[12px] text-[#6B7280] tabular-nums">
                <Archive className="w-3.5 h-3.5 text-[#7C3AED]" />
                {formatSize(artifactBytes)}
              </span>
            }
          >
            <SettingCard>
              <div className="px-4 py-2.5 space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <label className="inline-flex items-center gap-2 text-[13px] font-medium text-[#111827]">
                    {tr("产物上限")}
                    <input
                      type="number"
                      className={`${SETTING_INPUT_CLASS} h-[30px] w-28 tabular-nums`}
                      min={0}
                      max={1000000}
                      disabled={pending}
                      value={outputInput ?? data.artifact_limit_mb}
                      onChange={(e) => {
                        setOutputInput(e.target.value);
                        setConfirm(undefined);
                      }}
                    />
                    <span className="text-[12px] font-normal text-[#6B7280]">
                      MB
                    </span>
                  </label>
                  {action(
                    "outputs",
                    tr("应用上限"),
                    {
                      action: "artifacts",
                      limit_mb: outputMb,
                      snapshots: outputMb
                        ? eligible.map((t) => t.artifact_snapshot)
                        : [],
                    },
                    !validOutput ||
                      (outputMb === data.artifact_limit_mb &&
                        (!outputMb || !eligible.some((t) => !t.approved))),
                    outputMb
                      ? tr("授权回收以下 {0} 个可清理目录，立即执行并每 5 分钟复查。", eligible.length)
                      : tr("关闭产物自动回收？"),
                  )}
                </div>
                {!validOutput && (
                  <p className="text-[12px] text-[#CF222E]">
                    {tr("请输入 0 至 1000000 的整数。")}
                  </p>
                )}
                {planned.length > 0 && (
                  <p className="rounded-[8px] bg-[#FFFBEB] border border-[#FDE68A] px-3 py-2 text-[12px] text-[#92400E]">
                    {tr("确认应用后预计清理")} {planned.length} {tr("个目录，共")}{" "}
                    {formatSize(
                      planned.reduce((n, t) => n + t.artifact_bytes, 0),
                    )}
                    {tr("。目录内所有文件都会删除。")}
                  </p>
                )}
              </div>

              {!outputs.length ? (
                <div className="px-4 py-5 text-center text-[12.5px] text-[#86868B]">
                  {tr("暂无识别到的构建产物")}
                </div>
              ) : (
                outputs.map((t) => (
                  <div
                    className="px-4 py-3 flex flex-wrap items-center gap-3"
                    key={t.id}
                  >
                    <div className="min-w-0 flex-[1_1_230px] space-y-0.5">
                      <div
                        className="truncate text-[13px] font-medium text-[#111827]"
                        title={t.title}
                      >
                        {t.title}
                      </div>
                      <p className="text-[12px] text-[#6B7280]">
                        <code className="font-mono-code">build-review/</code> ·{" "}
                        {t.pinned
                          ? tr("已固定")
                          : t.active
                            ? tr("正在使用")
                            : !t.artifact_snapshot
                              ? tr("来源未确认，仅统计")
                              : data.artifact_limit_mb > 0 &&
                                  !t.approved &&
                                  confirm !== "outputs"
                                ? tr("需重新确认")
                                : planned.includes(t)
                                  ? tr("确认后清理")
                                  : t.approved
                                    ? tr("已授权")
                                    : tr("可清理")}
                      </p>
                    </div>
                    <span className="text-[13px] font-medium tabular-nums text-[#111827]">
                      {formatSize(t.artifact_bytes)}
                    </span>
                    {action(
                      "output-" + t.id,
                      tr("清理产物"),
                      {
                        action: "clean_output",
                        id: t.id,
                        snapshot: t.artifact_snapshot,
                      },
                      !eligible.includes(t),
                      tr("删除整个 build-review/ 目录，保留源码和共享缓存。"),
                      true,
                    )}
                  </div>
                ))
              )}
            </SettingCard>
          </SettingSection>

      )}
      {indexed && <SettingSection title={"clangd · " + tr("共享索引")} description={tr("每 24 小时检查 main，每周保留一份索引，历史保留 30 天。")}><SettingCard><IndexPanel index={index}/></SettingCard></SettingSection>}
      {sharedCache ? (
          <SettingSection
            title={tr("共享缓存")}
            description={llvm
              ? tr("每 24 小时检查上游 main，提交或编译配置变化时更新。每周保留最新一份，历史缓存保留 30 天。所有 LLVM 评审工作树按从新到旧的顺序只读复用。")
              : tr("优先回收最早发布的编译缓存，不含临时目录与工作树内的构建产物。")}
            action={
              <span className="inline-flex items-center gap-1 text-[12px] text-[#6B7280] tabular-nums">
                <Archive className="w-3.5 h-3.5 text-[#D97706]" />
                {formatSize(cacheTotal)}
                {data.limit_mb > 0 &&
                  ` / ${formatSize(data.limit_mb * 1000000)}`}
              </span>
            }
          >
            <SettingCard>
              <div className="px-4 py-2.5 space-y-2.5">
                {data.limit_mb > 0 && (
                  <div className="h-1.5 overflow-hidden rounded-full bg-[#F1F3F6]">
                    <div
                      className="h-full rounded-full bg-[#D97706]"
                      style={{
                        width: `${Math.min(100, cacheTotal / data.limit_mb / 10000)}%`,
                      }}
                    />
                  </div>
                )}
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <label className="inline-flex items-center gap-2 text-[13px] font-medium text-[#111827]">
                    {tr("缓存上限")}
                    <input
                      type="number"
                      className={`${SETTING_INPUT_CLASS} h-[30px] w-28 tabular-nums`}
                      min={0}
                      max={1000000}
                      value={input ?? data.limit_mb}
                      disabled={pending}
                      onChange={(e) => {
                        setInput(e.target.value);
                        setConfirm(undefined);
                      }}
                    />
                    <span className="text-[12px] font-normal text-[#6B7280]">
                      MB
                    </span>
                  </label>
                  <HelpTip label={tr("缓存上限")}>{tr("设为 0 关闭自动回收。")}</HelpTip>
                  {action(
                    "budget",
                    tr("保存"),
                    { action: "limit", limit_mb: mb },
                    !valid || mb === data.limit_mb || data.busy,
                    !mb
                      ? tr("关闭自动回收？")
                      : tr("启用后立即按此上限回收，之后每 5 分钟检查一次。"),
                  )}
                </div>
                {(data.busy || !valid) && (
                  <p className="text-[12px] text-[#6B7280]">
                    {data.busy ? tr("正在使用缓存，请稍后刷新。") : tr("请输入 0 至 1000000 的整数。")}
                  </p>
                )}
                {count > 0 && (
                  <p className="rounded-[8px] bg-[#FFFBEB] border border-[#FDE68A] px-3 py-2 text-[12px] text-[#92400E]">
                    {tr("预计回收最早的")} {count} {tr("项，共")} {formatSize(removed)}
                    {tr("。下次构建时可能需要重新编译。")}
                  </p>
                )}
                {llvm && data.managed &&
                  tree &&
                  data.caches.some((e) => e.key.startsWith("cmake/")) && (
                    <div className="pt-2 border-t border-black/[0.05] space-y-2 text-[12px] text-[#6B7280]">
                      <span className="inline-flex items-center text-ui-sm">
                        {tr("验证复用")}
                        <HelpTip label={tr("验证复用")}>{tr("验证复用会在断网沙箱内用选定工作树试编 LLVMDemangle 并检查热缓存和跨代复用，不写入共享缓存。")}</HelpTip>
                      </span>
                      {data.trees.length > 1 && (
                        <SettingSelect
                          disabled={pending}
                          aria-label={tr("验证工作树")}
                          value={tree.id}
                          onChange={(e) => {
                            setTreeId(e.target.value);
                            setProbe([]);
                            setConfirm(undefined);
                          }}
                          className="max-w-full"
                        >
                          {data.trees.map((t) => (
                            <option key={t.id} value={t.id}>
                              {t.title}
                            </option>
                          ))}
                        </SettingSelect>
                      )}
                    </div>
                  )}
              </div>

              {!data.caches.length ? (
                <div className="px-4 py-5 text-center text-[12.5px] text-[#86868B]">
                  {tr("暂无已发布的缓存")}
                </div>
              ) : (
                data.caches
                  .slice(0, expanded ? undefined : 8)
                  .map((e) => (
                    <div
                      className="px-4 py-3 flex flex-wrap items-center gap-3 text-[13px]"
                      key={e.key}
                    >
                      <span className="px-2 py-0.5 rounded bg-[#F1F3F6] text-[11.5px] font-medium text-[#374151]">
                        {e.key.startsWith("cmake/") ? "CMake" : "Python"}
                      </span>
                      <code
                        className="font-mono-code text-[12px] text-[#6B7280]"
                        title={e.key}
                      >
                        {e.key.split("/")[1]?.slice(0, 12)}
                      </code>
                      <span className="text-[12px] text-[#86868B]">
                        {date(e.modified_at)}
                      </span>
                      <span className="ml-auto font-medium tabular-nums text-[#111827]">
                        {formatSize(e.bytes)}
                      </span>
                      {tree &&
                        llvm &&
                        e.key.startsWith("cmake/") &&
                        action(
                          "probe-" + e.key,
                          tr("验证复用"),
                          { action: "probe", id: tree.id, key: e.key },
                          tree.active,
                          tr("使用 {0} 运行本地试编？", tree.title.split(" · ")[0]),
                        )}
                      {action(
                        e.key,
                        tr("回收"),
                        { action: "evict", key: e.key },
                        data.busy,
                        tr("下次构建可能需要重新编译。"),
                        true,
                      )}
                    </div>
                  ))
              )}

              {mutation.isError && mutation.variables.action === "probe" && (
                <div className="px-4 py-2.5 text-[12px] text-[#CF222E] bg-[#FFF3F2]">
                  {mutation.error.message}
                </div>
              )}

              {!probing && probe.length > 0 && (
                <div className="p-4">
                  <Stats
                    title={tr("本次试编 · LLVMDemangle · {0} · {1}", tree?.title.split(" · ")[0], sample)}
                    rows={probe}
                  />
                </div>
              )}

              {data.compilations.length > 0 && (
                <div className="p-4">
                  <Stats
                    title={tr("最近评审 · 各阶段最后一次记录")}
                    rows={data.compilations}
                  />
                </div>
              )}

              {data.caches.length > 8 && (
                <div className="px-4 py-3 bg-[#FAFAFB] text-center">
                  <button
                    type="button"
                    className={SETTING_BTN_SECONDARY}
                    onClick={() => setExpanded(!expanded)}
                  >
                    {expanded ? tr("收起") : tr("展开全部 {0} 项", data.caches.length)}
                  </button>
                </div>
              )}
            </SettingCard>
          </SettingSection>
      ) : (
        <p className="text-[12.5px] text-[#6B7280] px-1">
          {tr("此仓库不支持共享缓存管理。仅托管仓库支持移除工作树。")}
        </p>
      )}
    </div>
  );
}

function Stats({
  title,
  rows,
}: {
  title: string;
  rows: CompilationStatsDto[];
}) {
  return (
    <div className="rounded-[9px] bg-[#F8F9FB] border border-black/[0.05] p-3 text-[12px]">
      <h4 className="mb-2 font-medium text-[#111827]">{title}</h4>
      <div className="divide-y divide-black/[0.04]">
        {rows.map((r) => (
          <div
            key={r.label}
            className="flex flex-wrap items-center gap-x-4 py-1.5 tabular-nums text-[#374151]"
          >
            <span title={date(r.measured_at)}>{r.label}</span>
            <span className="ml-auto text-[#6B7280]">
              {tr("命中")} {r.hits} / {r.hits + r.misses}
            </span>
            <span className="w-16 text-right font-medium text-[#111827]">
              {r.hits + r.misses
                ? `${((100 * r.hits) / (r.hits + r.misses)).toFixed(1)}%`
                : tr("无样本")}
            </span>
            <span className="w-28 text-right text-[#6B7280]">
              {tr("共享读取")} {r.reads} {tr("次")}
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}
