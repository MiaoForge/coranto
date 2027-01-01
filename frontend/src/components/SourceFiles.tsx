import { FileIcon } from "./FileIcon";
import { warmSource } from "../utils/warmSource";
import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronRight, Loader2, Search } from "lucide-react";
import { apiClient } from "../api/client";
import { tr } from "../i18n";
import type { SourceLocation } from "../store/sourceBuffers";
import type { GitStatusIndex } from "../utils/workbenchGit";

type Props = {
  repo: string;
  root: string;
  open: (location: SourceLocation) => void;
  active?: string;
  gitIndex?: GitStatusIndex;
};
const row =
  "flex gap-1.5 w-full items-center text-left rounded-md hover:bg-white/60 px-1 py-1.5 aria-pressed:bg-white aria-pressed:shadow-sm";

export function Directory(props: Props & { path: string; depth?: number }) {
  const { root, repo, path, depth = 0, active, open } = props;
  const [expanded, setExpanded] = useState<string[]>(() =>
    active?.includes("/")
      ? [active.split("/").slice(0, depth + 1).join("/")]
      : [],
  );
  const query = useQuery({
    queryKey: ["source-list", repo, root, path],
    queryFn: () =>
      apiClient.source(repo, {
        checkout: root,
        path,
        operation: { action: "list" },
      }),
    staleTime: 15000,
    retry: false,
  });
  const style = { paddingLeft: 6 + depth * 14 };
  return (
    <>
      {query.isLoading && <Loader2 className="animate-spin m-3" size={15} />}
      {query.error && (
        <p role="alert" className="p-2 text-red-700 break-all">
          {query.error.message}
        </p>
      )}
      {query.data?.directories.map((dir) => {
        const shown = expanded.includes(dir);
        const dirDec = props.gitIndex?.folders.get(dir);
        return (
          <div key={dir}>
            <button
              className={row}
              aria-expanded={shown}
              title={dirDec ? `${dir} (${dirDec.title})` : dir}
              style={style}
              onClick={() =>
                setExpanded(
                  shown
                    ? expanded.filter((d) => d !== dir)
                    : [...expanded, dir],
                )
              }
            >
              <ChevronRight size={12} className={shown ? "rotate-90" : ""} />
              <FileIcon path={dir} expanded={shown} />
              <span className={"truncate " + (dirDec?.textClass ?? "")}>
                {dir.split("/").pop()}
              </span>
              {dirDec && (
                <span
                  className={"ml-auto shrink-0 w-1.5 h-1.5 rounded-full " + dirDec.dotClass}
                  data-git-folder-status={dirDec.badge}
                  aria-hidden="true"
                />
              )}
            </button>
            {shown && <Directory {...props} path={dir} depth={depth + 1} />}
          </div>
        );
      })}
      {query.data?.files.map((file) => {
        const fileDec = props.gitIndex?.files.get(file);
        return (
          <button
            key={file}
            className={row}
            aria-pressed={file === active}
            style={{ paddingLeft: style.paddingLeft + 18 }}
            title={fileDec ? `${file} (${fileDec.title})` : file}
            onPointerEnter={() => warmSource(file)}
            onFocus={() => warmSource(file)}
            onClick={() => open({ path: file })}
          >
            <FileIcon path={file} />
            <span className={"truncate " + (fileDec?.textClass ?? "")}>
              {file.split("/").pop()}
            </span>
            {fileDec && (
              <span
                className={
                  "ml-auto shrink-0 text-[11px] font-semibold font-mono-code " +
                  fileDec.textClass
                }
                data-git-status={fileDec.badge}
                aria-label={fileDec.title}
              >
                {fileDec.badge}
              </span>
            )}
          </button>
        );
      })}
    </>
  );
}

export function QuickOpen({
  repo,
  root,
  open,
  close,
}: Props & { close: () => void }) {
  const [input, setInput] = useState("");
  const [term, setTerm] = useState("");
  const [index, setIndex] = useState(0);
  const match = input.trim().match(/^(.+?)(?::(\d+)(?::(\d+))?)?$/);
  const path = match?.[1] ?? "";
  useEffect(() => {
    const timer = setTimeout(() => setTerm(path), 180);
    return () => clearTimeout(timer);
  }, [path]);
  const query = useQuery({
    queryKey: ["source-find", repo, root, term],
    queryFn: () =>
      apiClient.source(repo, {
        checkout: root,
        path: term,
        operation: { action: "find" },
      }),
    enabled: term.length >= 2 && path === term,
    staleTime: 10000,
    retry: false,
  });
  const files = path === term ? (query.data?.files ?? []) : [];
  const candidate = files[index];
  useEffect(() => {
    if (candidate) warmSource(candidate);
  }, [candidate]);
  function choose(file: string) {
    open({
      path: file,
      line: Number(match?.[2]) || undefined,
      column: Number(match?.[3]) || undefined,
    });
    close();
  }
  return (
    <div
      className="fixed inset-0 bg-black/10 z-[100] flex justify-center items-start pt-[12vh]"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) close();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={tr("快速打开")}
        className="w-[min(90vw,580px)] rounded-xl bg-white shadow-2xl border border-black/10 p-2"
      >
        <label className="flex items-center gap-2 px-2">
          <Search size={16} />
          <input
            autoFocus
            className="flex-1 outline-none py-2 text-ui"
            placeholder={tr("输入文件名或路径，至少两个字符")}
            value={input}
            onChange={(e) => {
              setInput(e.target.value);
              setIndex(0);
            }}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Escape") close();
              if (e.key === "Enter" && files[index]) {
                e.preventDefault();
                e.stopPropagation();
                choose(files[index]);
              }
              if (
                (e.key === "ArrowDown" || e.key === "ArrowUp") &&
                files.length
              ) {
                e.preventDefault();
                const next =
                  (index + (e.key === "ArrowDown" ? 1 : -1) + files.length) %
                  files.length;
                setIndex(next);
                document
                  .getElementById("quick-" + next)
                  ?.scrollIntoView({ block: "nearest" });
              }
            }}
          />
          {query.isFetching && <Loader2 size={14} className="animate-spin" />}
          <button onClick={close}>Esc</button>
        </label>
        {query.error && <p role="alert">{query.error.message}</p>}
        {query.data && path === term && !files.length && (
          <p className="p-3 text-slate-500">{tr("没有匹配的文件")}</p>
        )}
        <div className="max-h-[50vh] overflow-y-auto">
          {files.map((file, i) => (
            <button
              key={file}
              id={"quick-" + i}
              className={
                row + " aria-selected:bg-blue-50 aria-selected:text-blue-700"
              }
              aria-selected={i === index}
              onClick={() => choose(file)}
              title={file}
            >
              <FileIcon path={file} />
              <span className="font-medium shrink-0">
                {file.split("/").pop()}
              </span>
              <span className="truncate text-xs text-slate-500">{file}</span>
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
