import { FileIcon } from "./FileIcon";
import { IndexBar } from "./ClangdIndex";
import { lazy, Suspense, useState, useEffect, useRef } from "react";
import { useQuery } from "@tanstack/react-query";
import { ExternalLink, Loader2, Save, X } from "lucide-react";
import { diffLines } from "diff";
import { apiClient, CorantoApiError } from "../api/client";
import type { DiffFileDto } from "../generated";
import { tr } from "../i18n";
import {
  dirty,
  bufferKey,
  useBuffers,
  reconcile,
  updateBuffer,
  replacement,
  type Buffer,
  type SourceLocation,
} from "../store/sourceBuffers";
import { useUiStore } from "../store/uiStore";
import type { GitStatusIndex } from "../utils/workbenchGit";
import { Menu } from "./WorkbenchControls";

import { loadEditor } from "../utils/warmSource";

const Monaco = lazy(loadEditor);
const btn =
  "flex items-center gap-1.5 px-2 py-1.5 rounded-md hover:bg-black/5 disabled:opacity-40 shrink-0";
function Comparison({ before, after }: { before: string; after: string }) {
  // Bound comparison work for large external rewrites.
  const parts = diffLines(before, after, { maxEditLength: 500 });
  return (
    <div className="overflow-auto max-h-48 text-code font-mono-code">
      {parts ? (
        parts.map((part, n) =>
          part.added || part.removed ? (
            <pre
              key={n}
              className={
                part.added
                  ? "bg-emerald-50 text-emerald-900"
                  : "bg-red-50 text-red-900"
              }
            >
              {part.value}
            </pre>
          ) : null,
        )
      ) : (
        <div className="grid grid-cols-2 gap-2">
          <pre className="overflow-auto">{before}</pre>
          <pre className="overflow-auto">{after}</pre>
        </div>
      )}
    </div>
  );
}
export function SourceTabs({
  root,
  active,
  open,
  exit,
  gitIndex,
}: {
  root: string;
  active?: string;
  open: (location: SourceLocation) => void;
  exit: () => void;
  gitIndex?: GitStatusIndex;
}) {
  const tabs = useBuffers((s) => s.tabs);
  const list = Object.values(tabs).filter((b) => b.root === root);
  if (!list.length) return null;
  return (
    <div className="flex overflow-x-auto shrink-0 border-b border-black/10 bg-slate-50">
      {list.map((b, i) => {
        const fileDec = gitIndex?.files.get(b.path);
        return (
          <div
            key={b.path}
            className={
              "flex items-center gap-1 pl-3 pr-1 border-r border-black/5 shrink-0 " +
              (active === b.path
                ? "bg-white text-blue-700 shadow-[inset_0_2px_#0071e3]"
                : "text-slate-600")
            }
          >
            <button
              className="flex items-center gap-1.5 h-9 max-w-52"
              title={fileDec ? `${b.path} (${fileDec.title})` : b.path}
              aria-pressed={active === b.path}
              onClick={() => open({ path: b.path })}
            >
              <FileIcon path={b.path} />
              <span className={"truncate " + (fileDec?.textClass ?? "")}>
                {dirty(b) && "● "}
                {b.path.split("/").pop()}
              </span>
              {fileDec && (
                <span
                  className={
                    "text-[10px] font-semibold font-mono-code shrink-0 " +
                    fileDec.textClass
                  }
                  data-git-tab-status={fileDec.badge}
                  aria-label={fileDec.title}
                >
                  {fileDec.badge}
                </span>
              )}
            </button>
            <button
              className={btn}
              aria-label={tr("关闭") + " " + b.path}
              disabled={b.saving}
              onClick={() => {
                if (dirty(b) && !window.confirm(tr("放弃未保存的修改？"))) return;
                if (active === b.path) {
                  const next = list[i + 1] ?? list[i - 1];
                  if (next) open({ path: next.path });
                  else exit();
                }
                updateBuffer(bufferKey(root, b.path), () => undefined);
              }}
            >
              <X size={12} />
            </button>
          </div>
        );
      })}
    </div>
  );
}

export function SourcePane({
  open,
  repo,
  root,
  location,
  refresh,
  dismiss,
  gitUnstaged,
  gitStaged,
  onCursorChange,
}: {
  repo: string;
  root: string;
  open: (location: SourceLocation) => void;
  location: SourceLocation;
  refresh: () => void;
  dismiss: () => void;
  gitUnstaged?: DiffFileDto;
  gitStaged?: DiffFileDto;
  onCursorChange?: (path: string, line: number, column: number) => void;
}) {
  const { path, suggestion } = location;
  const id = bufferKey(root, path);
  const tab = useBuffers((s) => s.tabs[id]);
  const [clangd, setClangd] = useState("");
  const [cycle, restart] = useState(0);
  const [pos, setPos] = useState([1, 1]);
  const [comparison, setComparison] = useState<string>();
  const comparing = comparison === id;
  const wsConnected = useUiStore((s) => s.wsConnected);
  const check = useQuery({
    queryKey: ["source-content", repo, root, path],
    retry: false,
    gcTime: 0,
    staleTime: 0,
    refetchOnWindowFocus: "always",
    refetchInterval: wsConnected ? false : 5000,
    queryFn: async () => {
      const initial = useBuffers.getState().tabs[id];
      const known = initial?.version ?? null;
      const result = await apiClient.source(repo, {
        checkout: root,
        path,
        operation: { action: "read", known_version: known },
      });
      const { version, content } = result;
      if (!version) throw Error(tr("无法读取源码"));
      return { version, content, known };
    },
  });
  const { data } = check;
  useEffect(() => {
    if (!data) return;
    const { known, version, content } = data;
    updateBuffer(id, (b) => {
      if ((b?.version ?? null) !== known || b?.saving) return b;
      if (content === null)
        return b?.external ? { ...b, external: undefined } : b;
      return b
        ? reconcile(b, { version, content })
        : { root, path, version, content, draft: content };
    });
  }, [id, data, root, path]);
  const current = useRef<string | undefined>(id);
  useEffect(() => {
    current.current = id;
    return () => {
      current.current = undefined;
    };
  }, [id]);
  async function save() {
    const b = useBuffers.getState().tabs[id];
    if (!b || !dirty(b) || b.saving || b.external) return;
    updateBuffer(
      id,
      (old) => old && { ...old, saving: true, error: undefined },
    );
    try {
      const result = await apiClient.source(repo, {
        checkout: root,
        path,
        operation: { action: "write", version: b.version, content: b.draft },
      });
      if (!result.version) throw Error(tr("保存失败"));
      const version = result.version;
      updateBuffer(
        id,
        (old) => old && { ...old, version, content: b.draft, saving: false },
      );
      refresh();
    } catch (e) {
      updateBuffer(
        id,
        (old) =>
          old && {
            ...old,
            saving: false,
            error: e instanceof Error ? e.message : String(e),
          },
      );
      if (
        e instanceof CorantoApiError &&
        e.status === 409 &&
        current.current === id
      )
        void check.refetch();
    }
  }
  useEffect(() => {
    function key(e: KeyboardEvent) {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        e.stopPropagation();
        void save();
      }
    }
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  });
  const suggestionEdit =
    suggestion && tab ? replacement(tab.draft, suggestion) : null;
  const absolute = (root + "/" + path)
    .split("/")
    .map(encodeURIComponent)
    .join("/");
  const external = tab?.external;
  function resolve(b: Buffer, keep: boolean) {
    return external
      ? {
          ...b,
          ...external,
          draft: keep ? b.draft : external.content,
          external: undefined,
          error: undefined,
        }
      : b;
  }
  return (
    <>
      <div className="flex gap-2 px-3 h-10 items-center border-b border-black/5 shrink-0">
        <span title={path} className="truncate flex-1">
          {path}
        </span>
        <span className="text-xs text-slate-500">{pos.join(":")}</span>
        <Menu
          position="top-full right-0 mt-1"
          label={tr("用外部编辑器打开")}
          trigger={<ExternalLink size={15} />}
        >
          {(close) => (
            <>
              {["vscode", "zed"].map((app) => (
                <a
                  className={btn}
                  key={app}
                  href={app + "://file" + absolute + ":" + pos.join(":")}
                  onClick={close}
                >
                  {app === "zed" ? "Zed" : "VS Code"}
                </a>
              ))}
              <p className="text-xs text-slate-500 p-2">
                {tr("外部编辑器使用此设备上的路径。")}
              </p>
            </>
          )}
        </Menu>
        <button
          className={btn + " text-blue-700 font-medium"}
          disabled={!tab || !dirty(tab) || !!external || tab.saving}
          onClick={() => void save()}
        >
          <Save size={14} />
          {tab?.saving ? tr("处理中…") : tr("保存")}
        </button>
      </div>
      {(check.error || tab?.error) && !external && (
        <div role="alert" className="p-2 text-red-600">
          {check.error?.message ?? tab?.error}
        </div>
      )}
      {tab && external && (
        <div className="border-b border-amber-200 bg-amber-50 p-2">
          <div className="flex flex-wrap items-center gap-2">
            <strong>{tr("文件已在外部更改")}</strong>
            <button
              className={btn}
              onClick={() => setComparison(comparing ? undefined : id)}
            >
              {tr("比较")}
            </button>
            <button
              className={btn}
              onClick={() => {
                if (window.confirm(tr("放弃未保存的修改？")))
                  updateBuffer(id, (b) => b && resolve(b, false));
              }}
            >
              {tr("重新载入")}
            </button>
            <button
              className={btn}
              onClick={() => updateBuffer(id, (b) => b && resolve(b, true))}
            >
              {tr("保留草稿")}
            </button>
          </div>
          {comparing && (
            <Comparison before={external.content} after={tab.draft} />
          )}
        </div>
      )}
      {suggestion && tab && (
        <div className="p-3 border-b border-black/10">
          <div className="flex items-center gap-2">
            <strong className="truncate flex-1">{suggestion.title}</strong>
            {suggestionEdit && (
              <button
                className={btn + " text-blue-600"}
                disabled={!!external}
                onClick={() => {
                  updateBuffer(
                    id,
                    (b) => b && { ...b, draft: suggestionEdit.text },
                  );
                  dismiss();
                }}
              >
                {tr("应用到草稿")}
              </button>
            )}
            <button className={btn} aria-label={tr("关闭")} onClick={dismiss}>
              <X size={14} />
            </button>
          </div>
          {suggestionEdit ? (
            <Comparison
              before={suggestionEdit.before}
              after={suggestionEdit.after}
            />
          ) : (
            <p className="text-sm text-slate-600">
              {tr("建议没有可安全应用的替换内容，请手动检查。")}
            </p>
          )}
        </div>
      )}
      <div className="flex-1 relative min-h-0">
        {!tab && check.isLoading && <Loader2 className="animate-spin m-4" />}
        <Suspense
          fallback={tab ? <Loader2 className="animate-spin m-4" /> : null}
        >
          <Monaco
            open={open}
            repo={repo}
            onAnalysis={setClangd}
            cycle={cycle}
            id={id}
            location={location}
            onSave={() => void save()}
            onPosition={(l, c) => {
              setPos([l, c]);
              onCursorChange?.(path, l, c);
            }}
            gitUnstaged={gitUnstaged}
            gitStaged={gitStaged}
          />
        </Suspense>
      </div>
      {tab && clangd && (
        <IndexBar
          key={root}
          repo={repo}
          status={clangd}
          refresh={() => restart((n) => n + 1)}
        />
      )}
    </>
  );
}
