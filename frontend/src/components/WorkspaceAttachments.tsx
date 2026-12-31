import { useState } from "react";
import type { DiffFileDto, WorkspaceChat } from "../generated";
import { bufferKey, sourceSelections } from "../store/sourceBuffers";
import { tr } from "../i18n";

export type LiveWorkspace = {
  repo: string;
  chat: WorkspaceChat;
  blocked: boolean;
  branch?: string;
  fullAccess: boolean;
  file?: string;
  diff?: DiffFileDto;
};

export function WorkspaceAttachments({
  workspace,
  append,
}: {
  workspace: LiveWorkspace;
  append: (text: string) => void;
}) {
  const { file, diff, chat } = workspace;
  const [terminal, setTerminal] = useState(false);
  const [missing, setMissing] = useState(false);
  const style =
    "px-2 py-1 rounded-md bg-slate-100 hover:bg-blue-50 hover:text-blue-700 disabled:opacity-40";
  function excerpt(title: string, text: string) {
    append(
      title +
        "\n~~~\n" +
        text.slice(0, 8000) +
        (text.length > 8000 ? "\n…" : "") +
        "\n~~~\n",
    );
  }
  return (
    <>
      <button
        className={style}
        disabled={!file}
        title={file}
        onClick={() => file && append("@" + file + " ")}
      >
        {tr("当前文件")}
      </button>
      <button
        className={style}
        disabled={!file}
        onClick={() => {
          if (!file) return;
          const text = sourceSelections.get(bufferKey(chat.checkout, file))?.();
          if (text) excerpt(file, text);
          else setMissing(true);
        }}
      >
        {tr("选中代码")}
      </button>
      <button
        className={style}
        disabled={!diff?.hunks.length}
        onClick={() =>
          diff &&
          excerpt(
            "Diff · " + diff.display_path,
            diff.hunks
              .flatMap((h) => [
                h.header,
                ...h.lines.map(
                  (l) =>
                    ({ addition: "+", deletion: "-", context: " " })[l.kind] +
                    l.content,
                ),
              ])
              .join("\n"),
          )
        }
      >
        Diff
      </button>
      <button className={style} onClick={() => setTerminal(!terminal)}>
        {tr("终端输出")}
      </button>
      {missing && <span>{tr("请先选择代码")}</span>}
      {terminal && (
        <textarea
          className="w-full p-2 border rounded-md"
          autoFocus
          placeholder={tr("粘贴终端输出")}
          aria-label={tr("粘贴终端输出")}
          onPaste={(e) => {
            e.preventDefault();
            excerpt(tr("终端输出"), e.clipboardData.getData("text/plain"));
          }}
        />
      )}
    </>
  );
}
