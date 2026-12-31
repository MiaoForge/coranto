import { useMemo } from "react";
import { Minus, Plus, FileCode2 } from "lucide-react";
import { buildSplitRows } from "../utils/diffLayout";
import { useShikiBatchHighlighter, type HighlightToken } from "../utils/shiki";
import type { DiffLineDto, DiffFileDto } from "../generated";
import { tr } from "../i18n";

export function WorkbenchDiff({
  file,
  split,
  stage,
  staged,
  busy,
}: {
  file: DiffFileDto;
  split: boolean;
  stage?: (hunk: number | null) => void;
  staged: boolean;
  busy: boolean;
}) {
  const paths = useMemo(() => [file.display_path], [file.display_path]);
  const highlighter = useShikiBatchHighlighter(paths);
  const label = staged ? tr("取消暂存") : tr("暂存");
  const Icon = staged ? Minus : Plus;
  const path = file.display_path;
  return (
    <>
      <div className="flex gap-2 items-center px-4 h-11 shrink-0 border-b border-black/[.07]">
        <FileCode2 size={15} className="shrink-0 text-slate-500" />
        <div title={path} className="truncate font-medium">
          <span className="text-slate-500 font-normal">
            {path.slice(0, path.lastIndexOf("/") + 1)}
          </span>
          {path.split("/").pop()}
        </div>
        <span className="text-xs text-emerald-700">+{file.additions}</span>
        <span className="text-xs text-red-600">−{file.deletions}</span>
        {stage && (
          <button
            className="ml-auto flex items-center gap-1 rounded-md border border-black/10 hover:bg-slate-50 px-2 py-1 text-xs font-medium shrink-0 disabled:opacity-40"
            disabled={busy}
            onClick={() => stage(null)}
          >
            <Icon size={13} />
            {label}
          </button>
        )}
      </div>
      <div className="flex-1 min-h-0 overflow-auto pb-24">
        {!file.hunks.length && (
          <p className="p-5 text-slate-500">{tr("二进制文件或仅元数据变更")}</p>
        )}
        <div className="min-w-full w-max">
          {file.hunks.map((h, i) => {
            const tokens = highlighter.tokenizeBlock(
              path,
              h.lines.map((l) => l.content),
            );
            const byLine = new Map(h.lines.map((l, n) => [l, tokens[n]]));
            return (
              <section key={i}>
                <div className="flex items-center gap-4 bg-[#f1f6fd] text-[#496282] px-4 min-h-8 text-xs">
                  <code className="font-mono-code">{h.header}</code>
                  {stage && file.status === "modified" && (
                    <button
                      disabled={busy}
                      className="hover:text-blue-700 hover:underline font-medium flex items-center gap-1"
                      onClick={() => stage(i)}
                    >
                      <Icon size={12} />
                      {label} Hunk
                    </button>
                  )}
                </div>
                {split
                  ? buildSplitRows(h.lines).map((r, n) => (
                      <div
                        key={n}
                        className="grid grid-cols-2 divide-x divide-black/10"
                      >
                        <Line
                          line={r.left?.line}
                          tokens={r.left && byLine.get(r.left.line)}
                          side="old"
                        />
                        <Line
                          line={r.right?.line}
                          tokens={r.right && byLine.get(r.right.line)}
                          side="new"
                        />
                      </div>
                    ))
                  : h.lines.map((l, n) => (
                      <Line key={n} line={l} tokens={tokens[n]} />
                    ))}
              </section>
            );
          })}
        </div>
      </div>
    </>
  );
}

function Line({
  line,
  tokens,
  side,
}: {
  line?: DiffLineDto;
  tokens?: readonly HighlightToken[] | null;
  side?: "old" | "new";
}) {
  const add = line?.kind === "addition",
    del = line?.kind === "deletion";
  const number = side === "old" || del ? line?.old_line : line?.new_line;
  return (
    <div
      className={
        "flex whitespace-pre font-mono-code text-code leading-[1.75] " +
        (add
          ? "bg-[#e7f8ec]"
          : del
            ? "bg-[#ffebe9]"
            : !line
              ? "bg-slate-50"
              : "")
      }
    >
      <span
        className={
          "select-none w-14 pr-3 text-right text-line-number " +
          (add
            ? "bg-[#d4f3de] text-emerald-800"
            : del
              ? "bg-red-100 text-red-800"
              : "text-slate-400")
        }
      >
        {side !== "new" && line?.old_line && (
          <span id={"local-old-" + line.old_line} />
        )}
        {side !== "old" && line?.new_line && (
          <span id={"local-new-" + line.new_line} />
        )}
        {number}
      </span>
      <span
        className={
          "select-none w-8 text-center " +
          (add ? "text-emerald-700" : "text-red-600")
        }
      >
        {add ? "+" : del ? "−" : ""}
      </span>
      <span>
        {tokens?.length
          ? tokens.map((t, n) => (
              <span key={n} style={{ color: t.color }}>
                {t.content}
              </span>
            ))
          : line?.content}
      </span>
    </div>
  );
}
