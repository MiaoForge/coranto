import { RepoIcon } from "./RepoIcon";
import { SourceLinks } from "../utils/sourceLinks";
import { Directory, QuickOpen } from "./SourceFiles";
import { warmSource } from "../utils/warmSource";
import { SourceTabs, SourcePane } from "./SourcePane";
import { useBuffers, lastSource, dirty, type SourceLocation } from "../store/sourceBuffers";
import { useCallback, useMemo, useRef, useState, useEffect } from "react";
import { buildGitStatusIndex } from "../utils/workbenchGit";
import {
  EMPTY_HISTORY,
  useWorkbenchHistory,
  type NavEntry,
} from "../utils/workbenchHistory";
import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  ArrowRight,
  ChevronRight,
  PanelLeft,
  GitCompareArrows,
  Hammer,
  Search,
  CircleCheck,
  CircleX,
  Check,
  ChevronDown,
  FolderGit2,
  GitCommitHorizontal,
  History,
  Loader2,
  Plus,
  RefreshCw,
  Sparkles,
  X,
} from "lucide-react";
import { apiClient } from "../api/client";
import { queryKeys, setWorkbenchWatch } from "../api/ws";
import { tr } from "../i18n";
import { useUiStore } from "../store/uiStore";
import type {
  DiffFileDto,
  LocalAction,
  LocalScope,
  RepositoryDto,
  WorkbenchRequest,
  WorkbenchResponse,
  WorktreeDto,
} from "../generated";
import { WorkbenchDiff } from "./WorkbenchDiff";
import { BranchMenu, Menu, FileGroup, Resize } from "./WorkbenchControls";
import { useWorkbenchLayout } from "../store/workbenchLayout";
import { useAgentDrafts } from "../store/useAgentDraft";
import { AgentBar } from "./AgentBar";
import { LocalBuild } from "./LocalBuild";

const control =
  "rounded-lg border border-black/10 bg-white/80 px-2 py-1.5 min-w-0 text-ui-sm";
const button =
  "flex items-center justify-center gap-1.5 rounded-md px-2 py-1.5 hover:bg-black/5 disabled:opacity-40";
const primary =
  "rounded-lg bg-[#1d1d1f] text-white px-3 py-1.5 flex items-center justify-center gap-2 font-medium hover:bg-black disabled:opacity-40";
const initial: Omit<WorkbenchRequest, "operation"> = {
  checkout: null,
  scope: "unstaged",
  target: null,
  base: null,
};
function scopeName(scope: LocalScope) {
  return {
    working: tr("全部改动"),
    unstaged: tr("未暂存"),
    staged: tr("已暂存"),
    commit: tr("单个提交"),
    branch: tr("分支对比"),
    merge: tr("合并预览"),
  }[scope];
}

export function Workbench({ repos }: { repos: readonly RepositoryDto[] }) {
  const client = useQueryClient();
  const local = repos.filter((r) => r.local_git_path && !r.managed);
  const id = useWorkbenchLayout((s) => s.repoId);
  const setId = (repoId: string) => useWorkbenchLayout.setState({ repoId });
  const repo = local.find((r) => r.id === id) ?? local[0];
  const [adding, setAdding] = useState(false);
  const [path, setPath] = useState("");
  const [slug, setSlug] = useState("");
  const connect = useMutation({
    mutationFn: async () => {
      const info = await apiClient.inspectLocalRepo({ local_git_path: path });
      const name = slug.trim() || info.upstream_slug || info.detected_slug;
      if (!name) throw Error(tr("请填写仓库标识"));
      const existing = repos.find((r) => r.slug === name);
      if (
        existing?.local_git_path &&
        existing.local_git_path !== info.local_path
      )
        throw Error(tr("仓库已绑定其他路径，请在设置中修改"));
      const result = existing
        ? await apiClient.updateRepo(existing.id, {
            local_git_path: info.local_path,
            clear_local_git_path: false,
            clear_pinned_slot: false,
          })
        : await apiClient.createRepo({
            slug: name,
            display_name: name.split("/").at(-1) || name,
            protocol: info.suggested_protocol,
            local_git_path: info.local_path,
          });
      await client.invalidateQueries({ queryKey: queryKeys.repos });
      setId(result.id);
      setAdding(false);
      setPath("");
      setSlug("");
    },
  });
  const form = (
    <form
      className="space-y-2"
      onSubmit={(e) => {
        e.preventDefault();
        connect.mutate();
      }}
    >
      <input
        required
        className={control + " w-full"}
        placeholder="~/workspace/owner/repo"
        aria-label={tr("本地 Git 路径")}
        value={path}
        onChange={(e) => setPath(e.target.value)}
      />
      <input
        className={control + " w-full"}
        placeholder={tr("仓库标识（自动检测）")}
        value={slug}
        onChange={(e) => setSlug(e.target.value)}
      />
      <button className={primary + " w-full"} disabled={connect.isPending}>
        {connect.isPending ? (
          <Loader2 className="animate-spin" size={15} />
        ) : (
          <FolderGit2 size={15} />
        )}
        {tr("接入本地仓库")}
      </button>
      {connect.error && (
        <p role="alert" className="text-red-700 break-words">
          {connect.error.message}
        </p>
      )}
    </form>
  );
  if (!repo)
    return (
      <main className="canvas-sheet flex-1 grid place-content-center gap-3 text-ui-sm [&>form]:w-[min(22rem,55vw)]">
        <FolderGit2 size={32} className="text-blue-500" />
        <h1 className="font-semibold text-lg">{tr("工作台")}</h1>
        {form}
      </main>
    );
  return (
    <LocalPanel key={repo.id} repo={repo}>
      <Menu
        label={tr("本地仓库")}
        className="flex-1"
        trigger={
          <>
            <RepoIcon key={repo.id} id={repo.id} protocol={repo.protocol} size={20} />
            <span className="font-semibold truncate text-ui" title={repo.slug}>
              {repo.display_name}
            </span>
            <ChevronDown size={14} />
          </>
        }
      >
        {(close) => (
          <>
            {local.map((r) => (
              <button
                className={button + " w-full !justify-start"}
                key={r.id}
                onClick={() => {
                  setId(r.id);
                  close();
                }}
              >
                <RepoIcon id={r.id} protocol={r.protocol} />
                <span className="truncate">{r.slug}</span>
                {repo === r && <Check size={14} />}
              </button>
            ))}
            <button
              className={
                button + " w-full !justify-start border-t border-black/5"
              }
              onClick={() => setAdding(!adding)}
            >
              {adding ? <X size={14} /> : <Plus size={14} />}
              {tr("接入本地仓库")}
            </button>
            {adding && form}
          </>
        )}
      </Menu>
    </LocalPanel>
  );
}

type Params = typeof initial;
function useChanges(
  id: string,
  params: Params,
  enabled = true,
  fallbackPoll = false,
) {
  return useQuery({
    queryKey: ["local-changes", id, params],
    queryFn: () =>
      apiClient.workbench(id, { ...params, operation: { action: "inspect" } }),
    retry: false,
    staleTime: 0,
    refetchOnWindowFocus: true,
    refetchInterval: fallbackPoll ? 5000 : false,
    refetchIntervalInBackground: false,
    enabled,
  });
}

function LocalPanel({
  repo,
  children,
}: {
  repo: RepositoryDto;
  children: React.ReactNode;
}) {
  const client = useQueryClient();
  const { left, right, hidden, split, checkouts } = useWorkbenchLayout();
  const layout = useWorkbenchLayout.setState;
  const [params, setParams] = useState({
    ...initial,
    checkout: checkouts[repo.id] || initial.checkout,
  });
  const { scope, checkout } = params;
  const changes = scope === "staged" || scope === "unstaged";
  const comparing = scope === "branch" || scope === "merge";
  const [selected, select] = useState("");
  const [filter, setFilter] = useState("");
  const [search, showSearch] = useState(false);
  const [tree, setTree] = useState<WorktreeDto | null>(null);
  const [showReview, setShowReview] = useState(false);
  const [dock, setDock] = useState(false);
  const [building, setBuilding] = useState(false);
  const [archive, setArchive] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [reviewLabel, setReviewLabel] = useState("");
  const [browser, showBrowser] = useState(true);
  const [quick, setQuick] = useState(false);
  const [location, edit] = useState<SourceLocation | null>(() =>
    lastSource(checkout ?? repo.local_git_path ?? ""),
  );
  const wsConnected = useUiStore((s) => s.wsConnected);
  const needGitStatus = changes || browser || Boolean(location);
  const unstaged = useChanges(
    repo.id,
    { ...initial, checkout },
    needGitStatus,
    needGitStatus && !wsConnected,
  );
  const staged = useChanges(
    repo.id,
    { ...initial, checkout, scope: "staged" },
    needGitStatus,
    needGitStatus && !wsConnected,
  );
  const other = useChanges(
    repo.id,
    params,
    !changes,
    !changes && scope === "working" && !wsConnected,
  );
  const primaryQuery =
    scope === "staged" ? staged : scope === "unstaged" ? unstaged : other;
  const menu =
    primaryQuery.data ??
    unstaged.data ??
    staged.data ??
    client.getQueryData<WorkbenchResponse>(["local-changes", repo.id, initial]);
  const root = checkout ?? menu?.checkout ?? repo.local_git_path ?? "";
  useEffect(() => {
    if (!root) return;
    setWorkbenchWatch({ repoId: repo.id, checkout: root });
    return () => setWorkbenchWatch(null);
  }, [repo.id, root]);
  const gitIndex = useMemo(
    () => buildGitStatusIndex(unstaged.data?.files ?? [], staged.data?.files ?? []),
    [unstaged.data?.files, staged.data?.files],
  );
  const unsaved = useBuffers((s) =>
    Object.values(s.tabs).some((b) => b.root === root && dirty(b)),
  );
  const cursorRef = useRef<NavEntry | null>(null);
  const navHistory = useWorkbenchHistory((s) =>
    root ? (s.byRoot[root] ?? EMPTY_HISTORY) : EMPTY_HISTORY,
  );
  const canGoBack = navHistory.index > 0;
  const canGoForward =
    navHistory.index >= 0 && navHistory.index < navHistory.entries.length - 1;
  const prevNavTarget = canGoBack
    ? navHistory.entries[navHistory.index - 1]
    : undefined;
  const nextNavTarget = canGoForward
    ? navHistory.entries[navHistory.index + 1]
    : undefined;

  useEffect(() => {
    if (root && location) {
      useWorkbenchHistory.getState().seed(root, {
        path: location.path,
        line: location.line,
        column: location.column,
      });
    }
  }, [root, location]);

  useEffect(() => {
    if (browser || quick) warmSource();
  }, [browser, quick]);

  const applySourceLocation = useCallback(
    (where: SourceLocation) => {
      warmSource(where.path);
      setArchive(false);
      useBuffers.setState(({ activePaths }) => ({
        activePaths: { ...activePaths, [root]: where.path },
      }));
      edit(where);
    },
    [root],
  );

  const openSource = useCallback(
    (where: SourceLocation) => {
      if (root) {
        const currentCursor =
          cursorRef.current && cursorRef.current.path === location?.path
            ? cursorRef.current
            : location
              ? {
                  path: location.path,
                  line: location.line,
                  column: location.column,
                }
              : null;
        useWorkbenchHistory.getState().push(
          root,
          {
            path: where.path,
            line: where.line,
            column: where.column,
          },
          currentCursor,
        );
      }
      applySourceLocation(where);
    },
    [root, location, applySourceLocation],
  );

  const stepSourceHistory = useCallback(
    (delta: -1 | 1) => {
      if (!root) return;
      const currentCursor =
        cursorRef.current && cursorRef.current.path === location?.path
          ? cursorRef.current
          : location
            ? {
                path: location.path,
                line: location.line,
                column: location.column,
              }
            : null;
      const target = useWorkbenchHistory
        .getState()
        .step(root, delta, currentCursor);
      if (target) {
        applySourceLocation({
          path: target.path,
          line: target.line,
          column: target.column,
        });
      }
    },
    [root, location, applySourceLocation],
  );

  function showDiff() {
    if (location) {
      select(location.path);
      if (!changes || scope !== "unstaged") setParams({ ...initial, checkout });
      setBuilding(false);
    }
    setFilter("");
    showBrowser(false);
    edit(null);
  }
  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (
        (e.ctrlKey || e.metaKey) &&
        e.key.toLowerCase() === "p" &&
        !e.shiftKey
      ) {
        e.preventDefault();
        e.stopPropagation();
        setQuick(true);
        return;
      }
      const goBack =
        (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && e.key === "ArrowLeft") ||
        (e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey && e.key === "-");
      if (goBack) {
        e.preventDefault();
        e.stopPropagation();
        stepSourceHistory(-1);
        return;
      }
      const goForward =
        (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && e.key === "ArrowRight") ||
        (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && (e.key === "_" || e.key === "-"));
      if (goForward) {
        e.preventDefault();
        e.stopPropagation();
        stepSourceHistory(1);
      }
    }
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [stepSourceHistory]);
  const current = menu?.checkouts.find((w) => w.path === menu.checkout);
  const history = useQuery({
    queryKey: queryKeys.worktrees,
    queryFn: () => apiClient.listWorktrees(),
  });
  const past = (history.data?.worktrees ?? [])
    .filter(
      (t) =>
        t.repo_id === repo.id &&
        t.item_id.startsWith("local-") &&
        t.status === "ready",
    )
    .sort((a, b) => b.created_at - a.created_at);
  const saved = useQuery({
    queryKey: ["local-diff", tree?.id],
    queryFn: () => apiClient.getItemDiff(tree!.item_id, tree!.applied_revision),
    enabled: !!tree && archive,
    retry: false,
  });
  const builds = useQuery({
    queryKey: queryKeys.itemBuilds(tree?.item_id ?? ""),
    queryFn: () => apiClient.listItemBuilds(tree!.item_id),
    enabled: !!tree,
    refetchInterval: (q) =>
      q.state.data?.runs.some((r) => r.status === "running") ? 2000 : false,
  });
  const run = builds.data?.runs.find(
    (r) => r.revision === tree?.applied_revision,
  );
  const ms = run?.steps.reduce((sum, s) => sum + s.duration_ms, 0);
  const matches = (f: DiffFileDto) =>
    f.display_path.toLowerCase().includes(filter.toLowerCase());
  // A partially staged file has two diffs and two different Git index guards.
  const groups: { scope: LocalScope; data: WorkbenchResponse | undefined }[] =
    changes
      ? [
          { scope: "staged", data: staged.data },
          { scope: "unstaged", data: unstaged.data },
        ]
      : [{ scope, data: other.data }];
  const group =
    groups.find((g) => g.scope === scope && g.data?.files.some(matches)) ??
    groups.find((g) => g.data?.files.some(matches)) ??
    groups.find((g) => g.scope === scope);
  const files = archive ? saved.data?.files : group?.data?.files;
  const active = browser && !location ? undefined :
    files?.find((f) => matches(f) && f.display_path === selected) ??
    files?.find(matches);
  const count = new Set(
    groups.flatMap((g) => g.data?.files.map((f) => f.display_path) ?? []),
  ).size;
  const refresh = () =>
    client.invalidateQueries({ queryKey: ["local-changes", repo.id] });
  const change = useMutation({
    mutationFn: async ({
      source,
      operation,
      buildOnly,
    }: {
      source: Params;
      operation: LocalAction;
      buildOnly?: boolean;
    }) => {
      const result = await apiClient.workbench(repo.id, {
        ...source,
        operation,
      });
      if (
        operation.action === "snapshot" &&
        result.item_id &&
        result.revision
      ) {
        const item = result.item_id,
          revision = result.revision;
        const prepared = await apiClient.prepareWorktree(item, { revision });
        const key = JSON.stringify([item, revision]);
        if (!buildOnly && (prompt.trim() || !useAgentDrafts.getState()[key]))
          useAgentDrafts.setState((s) => ({
            [key]: {
              ...s[key],
              text:
                prompt.trim() ||
                tr(
                  "帮我 Review 这份本地改动，运行相关构建与测试，并按文件和行号列出问题。",
                ),
            },
          }));
        setReviewLabel(scopeName(source.scope));
        if (!buildOnly) setPrompt("");
        setTree(prepared);
        if (!buildOnly) {
          setShowReview(true);
          setDock(true);
        }
        setBuilding(!!buildOnly);
        setArchive(false);
        void client.invalidateQueries({ queryKey: queryKeys.worktrees });
      } else if (
        operation.action === "create" ||
        operation.action === "open_branch"
      ) {
        reset({ ...initial, checkout: result.checkout });
        await refresh();
      } else {
        await refresh();
      }
    },
  });
  function reset(next: Params) {
    const keepBrowser = next.checkout !== checkout && browser;
    edit(keepBrowser ? lastSource(next.checkout ?? repo.local_git_path ?? "") : null);
    showBrowser(keepBrowser);
    setQuick(false);
    if (next.checkout !== checkout) {
      layout({ checkouts: { ...checkouts, [repo.id]: next.checkout ?? "" } });
      setTree(null);
      setShowReview(false);
      setPrompt("");
    }
    setBuilding(false);
    setParams(next);
    select("");
    setFilter("");
    setArchive(false);
    change.reset();
  }
  function openScope(next: LocalScope) {
    reset({ ...initial, scope: next, checkout });
    layout({ hidden: false });
  }
  const busy =
    change.isPending ||
    (changes ? unstaged.isFetching || staged.isFetching : other.isFetching);
  const error =
    change.error ??
    (archive
      ? saved.error
      : changes
        ? (unstaged.error ?? staged.error)
        : other.error);
  function stage(g: typeof group, file: DiffFileDto, hunk: number | null) {
    if (!g?.data || !changes || archive || busy) return;
    change.mutate({
      source: { ...initial, checkout, scope: g.scope },
      operation: {
        action: g.scope === "unstaged" ? "stage" : "unstage",
        file: g.data.files.indexOf(file),
        hunk,
        fingerprint: g.data.fingerprint,
      },
    });
  }
  const reviewScope = group?.scope ?? scope;
  const reviewData = group?.data;
  function review(buildOnly = false) {
    if (!reviewData?.files.length || busy || archive || error || unsaved)
      return;
    change.mutate({
      source: { ...params, scope: reviewScope },
      buildOnly,
      operation: { action: "snapshot", fingerprint: reviewData.fingerprint },
    });
  }
  const branch =
    current?.branch === "HEAD"
      ? "HEAD · " + menu?.head.slice(0, 8)
      : current?.branch;
  const chat = showReview && tree ? undefined : { checkout: root };
  const session = useQuery({
    queryKey: [
      "workspace-chat",
      repo.id,
      root,
      current?.branch,
      current?.branch === "HEAD" ? menu?.head : null,
    ],
    enabled: dock && !!chat && !!current && menu?.checkout === root,
    retry: false,
    queryFn: () => (chat ? apiClient.openWorkspaceChat(repo.id, chat) : null),
  });
  const buildLabel = run
    ? {
        passed: tr("通过"),
        failed: tr("失败"),
        error: tr("失败"),
        running: tr("运行中"),
        cancelled: tr("已取消"),
      }[run.status]
    : tr("构建");
  return (
    <>
      {!hidden && (
        <aside
          className="relative shrink-0 flex flex-col min-h-0 px-2 text-ui-sm text-slate-800"
          style={{ width: left, maxWidth: "40vw" }}
        >
          <Resize side="left" />
          <div className="flex h-12 items-center gap-1 shrink-0">
            {children}
            <button
              className={button}
              aria-label={tr("刷新")}
              title={tr("刷新")}
              disabled={busy}
              onClick={() => {
                change.reset();
                void client.invalidateQueries({
                  queryKey: ["source-list", repo.id],
                });
                void client.invalidateQueries({
                  queryKey: ["source-find", repo.id],
                });
                void refresh();
                void history.refetch();
              }}
            >
              <RefreshCw size={14} className={busy ? "animate-spin" : ""} />
            </button>
          </div>
          <fieldset
            disabled={change.isPending}
            className="min-w-0 flex flex-col min-h-0 flex-1"
          >
            <div className="flex items-center gap-3 border-b border-black/10 px-1 mb-1">
              <button
                className="py-2 font-medium border-b-2 border-transparent text-slate-500 aria-pressed:border-blue-600 aria-pressed:text-blue-700"
                aria-pressed={browser}
                onClick={() => {
                  if (!location) edit(lastSource(root));
                  showBrowser(true);
                  setArchive(false);
                  showSearch(false);
                }}
              >
                {tr("文件")}
              </button>
              {(["unstaged", "commit"] as const).map((s) => (
                <button
                  key={s}
                  aria-pressed={
                    !archive &&
                    !browser &&
                    (s === "commit"
                      ? scope === "commit"
                      : changes || scope === "working")
                  }
                  className="flex items-center gap-1.5 text-slate-500 py-2 border-b-2 border-transparent aria-pressed:border-blue-600 aria-pressed:text-blue-700 font-medium"
                  onClick={() => openScope(s)}
                >
                  {s === "commit" ? (
                    <>
                      <History size={14} />
                      {tr("提交历史")}
                    </>
                  ) : (
                    <>
                      {tr("改动")}
                      {changes && <span className="text-xs">{count}</span>}
                    </>
                  )}
                </button>
              ))}
              <button
                className={button + " ml-auto"}
                title={browser ? tr("快速打开") + " (Ctrl+P)" : tr("筛选文件")}
                aria-label={browser ? tr("快速打开") : tr("筛选文件")}
                aria-pressed={search}
                onClick={() => {
                  if (browser) {
                    setQuick(true);
                    return;
                  }
                  showSearch(!search);
                  setFilter("");
                }}
              >
                <Search size={14} />
              </button>
            </div>
            {browser ? (
              <div className="flex-1 min-h-0 overflow-auto">
                <button
                  className={
                    button +
                    " w-full !justify-between text-slate-500 my-1 bg-white/50"
                  }
                  onClick={() => setQuick(true)}
                >
                  {tr("快速打开")}
                  <kbd className="text-xs">Ctrl P</kbd>
                </button>
                {root && (
                  <Directory
                    key={root}
                    root={root}
                    repo={repo.id}
                    open={openSource}
                    active={location?.path}
                    gitIndex={gitIndex}
                    path=""
                  />
                )}
              </div>
            ) : (
              <>
                {search && (
                  <input
                    autoFocus
                    className={control + " my-1"}
                    placeholder={tr("筛选文件")}
                    value={filter}
                    onChange={(e) => setFilter(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        setFilter("");
                        showSearch(false);
                      }
                    }}
                  />
                )}
                {!archive && comparing && (
                  <div className="space-y-1 p-1">
                    <div className="flex items-center justify-between font-medium">
                      {scopeName(scope)}
                      <button
                        className={button}
                        onClick={() => openScope("unstaged")}
                        aria-label={tr("返回改动")}
                      >
                        <X size={14} />
                      </button>
                    </div>
                    {(["target", "base"] as const).map((field) => (
                      <label
                        key={field}
                        className="flex items-center gap-2 text-xs"
                      >
                        {field === "target" ? tr("来源分支") : tr("目标分支")}
                        <select
                          className={control + " flex-1"}
                          value={
                            params[field] ?? (field === "base" ? "" : "HEAD")
                          }
                          onChange={(e) =>
                            reset({
                              ...params,
                              [field]: e.target.value || null,
                            })
                          }
                        >
                          {field === "base" && (
                            <option value="">
                              {tr("自动")} · {other.data?.base.slice(0, 8)}
                            </option>
                          )}
                          <option>HEAD</option>
                          {menu?.branches.map((b) => (
                            <option key={b}>{b}</option>
                          ))}
                        </select>
                      </label>
                    ))}
                  </div>
                )}
                {!archive && scope === "commit" && (
                  <div className="max-h-[48%] overflow-auto border-b border-black/10 py-1">
                    {menu?.commits.map((c) => {
                      const [sha = "", ...title] = c.split(" ");
                      return (
                        <button
                          key={sha}
                          title={title.join(" ")}
                          className="flex gap-2 text-left w-full p-2 rounded-lg aria-pressed:bg-white hover:bg-white/50"
                          aria-pressed={sha === (params.target ?? menu.head)}
                          onClick={() => reset({ ...params, target: sha })}
                        >
                          <GitCommitHorizontal
                            size={16}
                            className="shrink-0 text-slate-500"
                          />
                          <span className="min-w-0">
                            <span className="block truncate">
                              {title.join(" ")}
                            </span>
                            <code className="text-xs text-slate-500">
                              {sha?.slice(0, 8)}
                            </code>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
                <div className="flex-1 min-h-0 overflow-auto">
                  {archive ? (
                    <FileGroup
                      scope={scope}
                      label={tr("评审快照")}
                      files={saved.data?.files ?? []}
                      selected={active}
                      filter={filter}
                      select={(f) => select(f.display_path)}
                      busy={busy}
                    />
                  ) : (
                    groups.map((g) => (
                      <FileGroup
                        key={g.scope}
                        scope={g.scope}
                        label={scopeName(g.scope)}
                        files={g.data?.files ?? []}
                        selected={active}
                        filter={filter}
                        busy={busy}
                        select={(f) => {
                          edit(null);
                          setParams({ ...params, scope: g.scope });
                          select(f.display_path);
                        }}
                        stage={changes ? (f) => stage(g, f, null) : undefined}
                      />
                    ))
                  )}
                </div>
              </>
            )}
          </fieldset>
          <div className="flex items-center border-t border-black/10 py-2 gap-1">
            <BranchMenu
              openBranch={(name) =>
                change.mutate({
                  source: { ...initial, checkout },
                  operation: { action: "open_branch", name },
                })
              }
              key={checkout}
              data={menu}
              busy={change.isPending}
              choose={(path) => reset({ ...initial, checkout: path })}
              compare={openScope}
              create={(name, target) =>
                change.mutate({
                  source: { ...initial, checkout, target },
                  operation: { action: "create", name },
                })
              }
            />
            <button
              className={button}
              title={tr("分支对比")}
              aria-label={tr("分支对比")}
              onClick={() => openScope("branch")}
              disabled={change.isPending}
            >
              <GitCompareArrows size={15} />
            </button>
          </div>
        </aside>
      )}
      {quick && root && (
        <QuickOpen
          root={root}
          repo={repo.id}
          open={openSource}
          close={() => setQuick(false)}
        />
      )}
      <main
        className="canvas-sheet relative flex flex-1 min-w-0 overflow-hidden text-ui-sm"
        onMouseUp={(e) => {
          if (e.button === 3) {
            e.preventDefault();
            stepSourceHistory(-1);
          } else if (e.button === 4) {
            e.preventDefault();
            stepSourceHistory(1);
          }
        }}
      >
        <div className="flex flex-col flex-1 min-w-0">
          <header className="hairline-b flex items-center px-3 h-12 shrink-0 gap-2">
            <button
              className={button}
              title={hidden ? tr("展开文件树") : tr("收起文件树")}
              aria-label={hidden ? tr("展开文件树") : tr("收起文件树")}
              onClick={() => layout({ hidden: !hidden })}
            >
              <PanelLeft size={15} />
            </button>
            <div className="flex items-center gap-0.5 shrink-0">
              <button
                type="button"
                className={button + " !px-1.5"}
                disabled={!canGoBack}
                aria-label={tr("后退")}
                title={
                  prevNavTarget
                    ? `${tr("后退")} (Alt+←) · ${prevNavTarget.path}`
                    : `${tr("后退")} (Alt+←)`
                }
                onClick={() => stepSourceHistory(-1)}
              >
                <ArrowLeft size={14} />
              </button>
              <button
                type="button"
                className={button + " !px-1.5"}
                disabled={!canGoForward}
                aria-label={tr("前进")}
                title={
                  nextNavTarget
                    ? `${tr("前进")} (Alt+→) · ${nextNavTarget.path}`
                    : `${tr("前进")} (Alt+→)`
                }
                onClick={() => stepSourceHistory(1)}
              >
                <ArrowRight size={14} />
              </button>
            </div>
            <span
              title={menu?.checkout}
              className="flex gap-2 items-center min-w-0 font-medium"
            >
              <span className="truncate">
                {archive || hidden ? repo.display_name : branch}
              </span>
              <ChevronRight size={13} className="text-slate-400 shrink-0" />
              <span className="truncate text-slate-500">
                {location || browser
                  ? tr("文件")
                  : archive
                    ? tr("评审快照")
                    : scopeName(reviewScope)}
              </span>
            </span>
            {archive ? (
              <button
                className={button + " text-blue-600 shrink-0"}
                onClick={() => {
                  setArchive(false);
                  if (showReview) setDock(false);
                  setBuilding(false);
                  select("");
                  setFilter("");
                }}
              >
                {tr("返回改动")}
              </button>
            ) : (
              menu?.upstream && (
                <span className="truncate text-xs text-slate-500 hidden lg:inline">
                  {menu.upstream}{" "}
                  {menu.ahead != null &&
                    menu.behind != null &&
                    "↑" + menu.ahead + " ↓" + menu.behind}
                </span>
              )
            )}
            {location ? (
              <button onClick={showDiff} className={button + " ml-auto"}>
                Diff
              </button>
            ) : !browser && (
              <div className="ml-auto seg-track shrink-0">
                {["Unified", "Split"].map((mode, i) => (
                  <button
                    key={mode}
                    className={"seg-btn " + (split === !!i ? "active" : "")}
                    aria-pressed={split === !!i}
                    onClick={() => layout({ split: !!i })}
                  >
                    {mode}
                  </button>
                ))}
              </div>
            )}
            {!location &&
              active &&
              active.status !== "deleted" &&
              active.status !== "binary" && (
                <button
                  className={button + " text-blue-700"}
                  title={tr("编辑工作区文件")}
                  onClick={() =>
                    openSource({
                      path: active.display_path,
                      line: active.hunks[0]?.new_start,
                    })
                  }
                >
                  {tr("编辑")}
                </button>
              )}

            <button
              className={
                button + (browser && !location ? " ml-auto" : "") + " aria-pressed:bg-blue-50 aria-pressed:text-blue-700"
              }
              aria-pressed={dock && !showReview}
              title={tr("AI 助手")}
              aria-label={tr("AI 助手")}
              onClick={() => {
                setShowReview(false);
                setDock(!dock || showReview);
              }}
            >
              <Sparkles size={15} /> AI
            </button>
          </header>
          <SourceTabs
            root={root}
            active={location?.path}
            open={openSource}
            exit={() => edit(null)}
            gitIndex={gitIndex}
          />
          {error && (
            <p role="alert" className="bg-red-50 text-red-700 p-3 break-words">
              {error.message}
              {checkout && (
                <button
                  className="underline ml-3"
                  onClick={() => reset(initial)}
                >
                  {tr("返回本地仓库")}
                </button>
              )}
            </p>
          )}
          <div className="flex flex-col relative min-h-0 flex-1">
            {location ? (
              <SourcePane
                open={openSource}
                key={root}
                repo={repo.id}
                root={root}
                location={location}
                refresh={() => void refresh()}
                dismiss={() => edit({ ...location, suggestion: undefined })}
                gitUnstaged={gitIndex.unstagedByPath.get(location.path)}
                gitStaged={gitIndex.stagedByPath.get(location.path)}
                onCursorChange={(p, l, c) => {
                  cursorRef.current = { path: p, line: l, column: c };
                }}
              />
            ) : browser ? (
              <div className="grid flex-1 place-items-center">
                <button className={button} onClick={() => setQuick(true)}>
                  <Search size={15} />
                  {tr("快速打开")}
                  <kbd className="text-xs text-slate-500">Ctrl P</kbd>
                </button>
              </div>
            ) : active ? (
              <WorkbenchDiff
                key={active.display_path + reviewScope + archive}
                file={active}
                split={split}
                staged={group?.scope === "staged"}
                busy={busy}
                stage={
                  !archive && changes
                    ? (h) => stage(group, active, h)
                    : undefined
                }
              />
            ) : (
              <div className="grid flex-1 place-content-center justify-items-center gap-2 text-slate-500">
                {busy || saved.isLoading ? (
                  <Loader2 className="animate-spin" />
                ) : (
                  !error && (
                    <>
                      {filter ? (
                        <Search />
                      ) : (
                        <CircleCheck className="text-emerald-600" />
                      )}
                      {filter ? tr("没有匹配的文件") : tr("这个范围没有改动")}
                    </>
                  )
                )}
              </div>
            )}
            {!browser && !location && !archive && !dock && !!reviewData?.files.length && (
              <div className="absolute bottom-4 left-1/2 -translate-x-1/2 w-[min(94%,620px)] flex items-center p-1.5 gap-1 bg-white/95 shadow-[0_4px_24px_#1f293718] ring-1 ring-black/10 rounded-2xl backdrop-blur-md">
                {changes || scope === "working" ? (
                  <Menu
                    disabled={change.isPending}
                    position="bottom-full left-0 mb-2"
                    label={tr("评审范围")}
                    trigger={
                      <>
                        <span className="truncate text-xs font-medium">
                          {scopeName(reviewScope)}
                        </span>
                        <ChevronDown size={13} />
                      </>
                    }
                  >
                    {(close) => (
                      <>
                        {(["working", "staged", "unstaged"] as const).map(
                          (s) => (
                            <button
                              key={s}
                              disabled={
                                s !== "working" &&
                                !groups.find((g) => g.scope === s)?.data?.files
                                  .length &&
                                changes
                              }
                              className={button + " w-full !justify-start"}
                              onClick={() => {
                                openScope(s);
                                close();
                              }}
                            >
                              {scopeName(s)}
                              {s === reviewScope && <Check size={14} />}
                            </button>
                          ),
                        )}
                      </>
                    )}
                  </Menu>
                ) : (
                  <span className="text-xs px-2">{scopeName(scope)}</span>
                )}
                <input
                  className="min-w-0 flex-1 px-2 border-l border-black/10 outline-none placeholder:text-slate-500"
                  aria-label={tr("评审要求")}
                  placeholder={
                    unsaved ? tr("请先保存修改") : tr("让 AI 评审当前改动…")
                  }
                  value={prompt}
                  disabled={change.isPending}
                  onChange={(e) => setPrompt(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !e.nativeEvent.isComposing)
                      review();
                  }}
                />
                <button
                  className={primary + " shrink-0 !rounded-xl"}
                  disabled={busy || !!error || unsaved}
                  onClick={() => review()}
                >
                  {change.isPending ? (
                    <Loader2 size={14} className="animate-spin" />
                  ) : (
                    <Sparkles size={14} />
                  )}
                  {tr("自我评审")}
                </button>
              </div>
            )}
          </div>
          {building && tree && (
            <div className="flex flex-col border-t border-black/10 h-[46%] shrink-0 overflow-auto">
              <div className="flex items-center px-4 py-1 gap-2 border-b border-black/5">
                <Hammer size={14} />
                {tr("构建")}
                <code className="text-xs text-slate-500">
                  {tree.applied_revision.slice(0, 9)}
                </code>
                <button
                  className={button + " ml-auto"}
                  aria-label={tr("关闭")}
                  onClick={() => setBuilding(false)}
                >
                  <X size={14} />
                </button>
              </div>
              <LocalBuild key={tree.id} tree={tree} onSource={openSource} />
            </div>
          )}
          <footer className="flex items-center px-2 border-t border-black/[.07] h-9 shrink-0 gap-1 text-xs text-slate-600">
            {!archive && (
              <>
                <GitCommitHorizontal size={15} className="ml-1" />
                <span className="font-mono-code truncate">
                  {(scope === "commit"
                    ? other.data?.target
                    : menu?.head
                  )?.slice(0, 9)}
                </span>
              </>
            )}
            {unsaved && (
              <span className="text-amber-700 truncate">{tr("尚未保存")}</span>
            )}
            <div className="flex-1" />
            {!browser && !archive && !location && reviewData?.files.length ? (
              <button
                disabled={busy || unsaved || !!error}
                className={button}
                onClick={() => review(true)}
              >
                <Hammer size={14} />
                {tr("构建当前改动")}
              </button>
            ) : null}
            {tree && (
              <button
                className={button + " truncate disabled:!opacity-100"}
                disabled={archive}
                title={tree.path}
                onClick={() => {
                  edit(null);
                  showBrowser(false);
                  setArchive(true);
                  setFilter("");
                  select("");
                }}
              >
                {tr("评审快照")} ·{" "}
                <code>{tree.applied_revision.slice(0, 8)}</code>
              </button>
            )}
            {tree && (
              <button
                className={button + " shrink-0 aria-pressed:bg-slate-100"}
                aria-pressed={building}
                aria-label={tr("构建")}
                title={run?.recipe_name}
                onClick={() => setBuilding(!building)}
              >
                {run?.status === "passed" ? (
                  <CircleCheck size={14} className="text-emerald-600" />
                ) : run?.status === "failed" || run?.status === "error" ? (
                  <CircleX size={14} className="text-red-600" />
                ) : (
                  <Hammer size={14} />
                )}
                {buildLabel}
                {!!ms &&
                  " · " +
                    (ms < 1000 ? ms + " ms" : (ms / 1000).toFixed(2) + " s")}
              </button>
            )}
            <Menu
              position="bottom-full right-0 mb-1"
              label={tr("评审历史")}
              disabled={change.isPending}
              trigger={
                <>
                  <History size={14} />
                  {tr("评审历史")}
                </>
              }
            >
              {(close) => (
                <>
                  {!past.length && (
                    <p className="p-2 text-slate-500">{tr("暂无评审记录")}</p>
                  )}
                  {past.map((t) => (
                    <button
                      key={t.id}
                      className={button + " w-full !justify-between"}
                      onClick={() => {
                        setTree(t);
                        setShowReview(true);
                        setReviewLabel(tr("评审历史"));
                        setDock(true);
                        setBuilding(false);
                        edit(null);
                        showBrowser(false);
                        setArchive(true);
                        setFilter("");
                        select("");
                        change.reset();
                        close();
                      }}
                    >
                      <code>{t.applied_revision.slice(0, 9)}</code>
                      {new Date(t.created_at * 1000).toLocaleString()}
                    </button>
                  ))}
                </>
              )}
            </Menu>
          </footer>
        </div>
        {dock && (
          <aside
            style={{ width: right }}
            className="relative shrink-0 flex flex-col border-l border-black/10 bg-white max-w-[52%] max-lg:absolute max-lg:inset-y-0 max-lg:right-0 max-lg:max-w-full max-lg:shadow-xl z-30"
          >
            <Resize side="right" />
            {(!chat ||
              !session.data ||
              !current ||
              menu?.checkout !== root) && (
              <div className="flex items-center px-3 gap-2 h-11 border-b border-black/10">
                <Sparkles size={15} className="text-blue-600" />
                <strong>{chat ? tr("AI 助手") : tr("自我评审")}</strong>
                {!chat && tree && (
                  <span className="text-xs text-slate-500">
                    {reviewLabel} · {tree.applied_revision.slice(0, 8)}
                  </span>
                )}
                <button
                  className={button + " ml-auto"}
                  aria-label={tr("关闭")}
                  onClick={() => setDock(false)}
                >
                  <X size={15} />
                </button>
              </div>
            )}
            <SourceLinks.Provider value={{ root, open: openSource }}>
              <div className="min-h-0 flex-1">
                {chat ? (
                  session.data && current && menu?.checkout === root ? (
                    <AgentBar
                      key={session.data.item_id}
                      itemId={session.data.item_id}
                      revision={session.data.revision}
                      protocol="github_pr"
                      onDockClose={() => setDock(false)}
                      workspace={{
                        repo: repo.id,
                        chat,
                        blocked: unsaved,
                        branch,
                        fullAccess: session.data.full_access,
                        file:
                          location?.path ??
                          (archive ? undefined : active?.display_path),
                        diff:
                          archive ||
                          (location && location.path !== active?.display_path)
                            ? undefined
                            : active,
                      }}
                    />
                  ) : (
                    <div className="p-4 text-ui-sm">
                      {session.error?.message ?? (error ? String(error) : "…")}
                      {session.error && (
                        <button
                          className={button}
                          onClick={() => void session.refetch()}
                        >
                          {tr("重试")}
                        </button>
                      )}
                    </div>
                  )
                ) : tree ? (
                  <AgentBar
                    key={tree.item_id}
                    itemId={tree.item_id}
                    revision={tree.applied_revision}
                    protocol="github_pr"
                    buildRuns={builds.data?.runs}
                    onDockClose={() => setDock(false)}
                    onLocalFinding={(comment) => {
                      if (comment.side === "new") {
                        openSource({
                          path: comment.file_path,
                          line: comment.line_start,
                          suggestion: comment.suggested_comment.includes(
                            "```suggestion",
                          )
                            ? comment
                            : undefined,
                        });
                        return;
                      }
                      setFilter("");
                      edit(null);
                      showBrowser(false);
                      setArchive(true);
                      select(comment.file_path);
                      const jump = () =>
                        requestAnimationFrame(() => {
                          const row = document.getElementById(
                            "local-" + comment.side + "-" + comment.line_start,
                          );
                          row?.scrollIntoView({ block: "center" });
                          row?.parentElement?.parentElement?.animate(
                            [
                              { backgroundColor: "#ffeb99" },
                              { backgroundColor: "transparent" },
                            ],
                            { duration: 1800 },
                          );
                        });
                      void saved.refetch().then(jump);
                    }}
                  />
                ) : null}
              </div>
            </SourceLinks.Provider>
          </aside>
        )}
      </main>
    </>
  );
}
