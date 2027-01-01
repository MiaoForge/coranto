import { tr } from "../i18n";
import { type ReactNode, type KeyboardEvent, useLayoutEffect, useRef, useState } from "react";
import { Bold, Code, Italic, Languages, Link2, List, LoaderCircle, Quote } from "lucide-react";
import {
  DraftTranslationPanel,
  type DraftTranslateMode,
  useDraftTranslation,
} from "./InlineTranslation";
import { ReviewText } from "./ReviewText";

interface ReviewEditorProps {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder: string;
  summary?: boolean;
  translateMode?: DraftTranslateMode;
  floating?: { modes: ReactNode; actions: ReactNode; onSubmit?: () => void;
    commands?: { keyDown: (event: KeyboardEvent<HTMLTextAreaElement>) => void; listId?: string; activeId?: string };
  };
  autoFocus?: boolean;
}

const formats = [
  { get label() { return tr("加粗"); }, Icon: Bold, prefix: "**", suffix: "**", key: "b" },
  { get label() { return tr("斜体"); }, Icon: Italic, prefix: "_", suffix: "_", key: "i" },
  { get label() { return tr("引用"); }, Icon: Quote, prefix: "> ", suffix: "" },
  { get label() { return tr("代码"); }, Icon: Code, prefix: "`", suffix: "`" },
  { get label() { return tr("链接"); }, Icon: Link2, prefix: "[", suffix: "](https://)", key: "k" },
  { get label() { return tr("列表"); }, Icon: List, prefix: "- ", suffix: "" },
];

export function ReviewEditor({
  label, value, onChange, placeholder, summary = false, translateMode, autoFocus, floating,
}: ReviewEditorProps) {
  const [preview, setPreview] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const selection = useRef<[number, number] | null>(autoFocus ? [value.length, value.length] : null);
  const draftTranslation = useDraftTranslation(translateMode, value, onChange);

  useLayoutEffect(() => {
    if (selection.current && input.current && !preview) {
      input.current.focus();
      input.current.setSelectionRange(...selection.current);
      selection.current = null;
    }
  }, [value, preview]);

  function format({ prefix, suffix, key }: typeof formats[number]) {
    const field = input.current;
    if (!field) return;
    const { selectionStart: start, selectionEnd: end } = field;
    const selected = value.slice(start, end);
    let inner = selected;
    if (!suffix) {
      const lineStart = value.slice(0, start).lastIndexOf("\n") + 1;
      const lines = value.slice(lineStart, end).replace(/^/gm, prefix);
      selection.current = [start + prefix.length, lineStart + lines.length];
      onChange(value.slice(0, lineStart) + lines + value.slice(end));
      return;
    }
    if (prefix === "`" && selected.includes("\n")) {
      prefix = "```\n";
      suffix = "\n```";
    }
    if (!selected) inner = key === "k" ? tr("链接文字") : "";
    const from = start + prefix.length;
    selection.current = key === "k" && selected
      ? [from + inner.length + 2, from + inner.length + suffix.length - 1]
      : [from, from + inner.length];
    onChange(value.slice(0, start) + prefix + inner + suffix + value.slice(end));
  }

  const size = floating ? "min-h-[32px] max-h-[24vh]" : summary ? "min-h-[132px] max-h-[48vh]" : "min-h-[84px] max-h-[48vh]";
  const tools = (
    <>
        <div className="flex gap-0.5">
          {[tr("编写"), tr("预览")].map((mode, i) => {
            const active = preview === (i === 1);
            return (
              <button type="button" key={mode} aria-pressed={active}
                onClick={() => {
                  if (i === 0 && input.current) {
                    if (preview) selection.current = [input.current.selectionStart, input.current.selectionEnd];
                    else input.current.focus();
                  }
                  setPreview(i === 1);
                }}
                className={floating ? `px-2 py-1 text-ui-sm rounded-md cursor-pointer ${active ? "bg-black/5 text-[#1D1D1F]" : "text-[#62626B] hover:bg-black/5"}` : `-mb-px px-3 py-1.5 rounded-t-md text-ui-sm cursor-pointer border ${active
                  ? "bg-white text-[#1D1D1F] font-medium border-black/10 border-b-white"
                  : "text-[#62626B] border-transparent hover:text-[#0071E3]"}`}>
                {mode}
              </button>
            );
          })}
        </div>
        <div className={`flex items-center gap-0.5 text-[#545B65] ${floating ? "" : "pb-1"}`}>
          {preview ? <span className="px-2 text-ui-meta">Markdown</span> : formats.map((item) => (
            <button type="button" aria-label={item.label} title={item.label} key={item.label}
              className="p-1.5 rounded-md hover:bg-black/[0.07] hover:text-[#0071E3] cursor-pointer"
              onMouseDown={(event) => event.preventDefault()} onClick={() => format(item)}>
              <item.Icon size={15} />
            </button>
          ))}
          {translateMode && !preview && (
            <button
              type="button"
              aria-label={tr("译为英文")}
              title={tr("将草稿翻译为英文")}
              disabled={!value.trim() || draftTranslation.pending}
              onMouseDown={(event) => event.preventDefault()}
              onClick={draftTranslation.translate}
              className="ml-1 inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11.5px] font-medium text-[#545B65] hover:bg-black/[0.07] hover:text-[#0071E3] disabled:opacity-45 cursor-pointer"
            >
              {draftTranslation.pending ? (
                <LoaderCircle size={13} className="animate-spin" />
              ) : (
                <Languages size={13} />
              )}
              <span>{draftTranslation.pending ? tr("翻译中…") : tr("译为英文")}</span>
            </button>
          )}
        </div>
    </>
  );
  return (
    <div role="group" aria-label={label + tr("编辑器")}
      className={floating ? "min-w-0" : "min-w-0 overflow-hidden rounded-[9px] border border-black/15 bg-white focus-within:border-[#0071E3] focus-within:ring-2 focus-within:ring-[#0071E3]/10"}>
      {!floating && (
        <div className="flex flex-wrap items-center justify-between gap-x-1 px-2 pt-1 bg-[#F6F8FA] border-b border-black/10">
          {tools}
        </div>
      )}
      <textarea aria-controls={floating?.commands?.listId} aria-activedescendant={floating?.commands?.activeId}
        aria-autocomplete={floating?.commands?.listId ? "list" : undefined} ref={input} aria-label={label} autoFocus={autoFocus}
        hidden={preview} rows={floating ? 1 : summary ? 5 : 3} value={value} placeholder={placeholder}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          floating?.commands?.keyDown(event);
          if (event.defaultPrevented) return;
          if (floating?.onSubmit) {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault();
              floating.onSubmit();
            }
            return;
          }
          if (!(event.metaKey || event.ctrlKey) || event.altKey || event.nativeEvent.isComposing) return;
          const item = formats.find((entry) => entry.key === event.key.toLowerCase());
          if (!item) return;
          event.preventDefault();
          event.stopPropagation();
          format(item);
        }}
        className={`${size} ${preview ? "hidden" : "block"} w-full [field-sizing:content] ${floating ? "px-1.5 py-1 resize-none" : "px-3.5 py-3 resize-y"} text-ui text-[#1D1D1F] leading-[1.65] outline-none`}
      />
      {preview && (
        <div aria-label={label + tr("预览")} className={`${size} overflow-auto ${floating ? "px-1.5 py-1" : "px-3.5 py-3"} text-ui text-[#1D1D1F] leading-[1.65] [overflow-wrap:anywhere]`}>
          {value.trim() ? <ReviewText text={value} /> : <span className="text-[#6E6E73]">{tr("尚无可预览的内容")}</span>}
        </div>
      )}
      {floating && (
        <div className="mt-2 flex flex-wrap items-center gap-2 text-ui-sm">
          {floating.modes}
          {floating.onSubmit ? floating.actions : (
            <>
              {tools}
              <div className="ml-auto flex items-center gap-2">{floating.actions}</div>
            </>
          )}
        </div>
      )}
      {translateMode && <DraftTranslationPanel state={draftTranslation} />}
    </div>
  );
}
