import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { CornerDownLeft } from "lucide-react";
import { tr } from "../i18n";

const commands = ["/model", "/new", "/history", "/review", "/review --quick", "/context", "/usage", "/help"] as const;
type Command = typeof commands[number];

function descriptions(): Record<Command, string> {
  return {
    "/model": tr("切换模型与推理强度"),
    "/new": tr("新会话"),
    "/history": tr("历史会话"),
    "/review": tr("独立评审并运行验证"),
    "/review --quick": tr("仅静态评审"),
    "/context": tr("附加上下文"),
    "/usage": tr("查看订阅额度、Token 用量与费用估算。"),
    "/help": tr("查看可用指令"),
  };
}

function matches(cmd: Command, query: string, label: string) {
  if (label.toLowerCase().includes(query)) return true;
  let pos = 0;
  for (const ch of query) {
    pos = cmd.indexOf(ch, pos) + 1;
    if (!pos) return false;
  }
  return true;
}

export function useAgentCommands(prompt: string, choose: (cmd: Command) => void, busy: boolean, live = false) {
  const [index, setIndex] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const selected = useRef<HTMLButtonElement>(null);
  const id = useId();
  const labels = descriptions();
  const available = commands.filter(cmd => !live || !cmd.startsWith("/review"));
  const query = prompt.slice(1).toLowerCase();
  const items = !dismissed && /^\/[^\n]*$/.test(prompt)
    ? available.filter(cmd => !(busy && cmd === "/new") && matches(cmd, query, labels[cmd]))
      .sort((a, b) => Number(b.startsWith(prompt)) - Number(a.startsWith(prompt))) : [];
  const current = items[index];
  useLayoutEffect(() => {
    const item = selected.current;
    const list = item?.parentElement;
    if (!item || !list) return;
    // Keep navigation inside the menu without moving the underlying discussion.
    if (item.offsetTop < list.scrollTop) list.scrollTop = item.offsetTop;
    else if (item.offsetTop + item.offsetHeight > list.scrollTop + list.clientHeight) {
      list.scrollTop = item.offsetTop + item.offsetHeight - list.clientHeight;
    }
  }, [current]);

  function reset(hide = false) {
    setIndex(0);
    setDismissed(hide);
  }
  function accept(cmd: Command) {
    reset(true);
    choose(cmd);
  }
  function keyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (!current || event.nativeEvent.isComposing || event.shiftKey) return;
    switch (event.key) {
      case "ArrowDown": setIndex((index + 1) % items.length); break;
      case "ArrowUp": setIndex((index + items.length - 1) % items.length); break;
      case "Escape": reset(true); break;
      case "Enter":
      case "Tab": accept(current); break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
  }

  return {
    reset, keyDown,
    help: (
      <div className="space-y-2 text-ui-sm">
        {available.map(cmd => <div className="flex gap-2" key={cmd}>
          <code className="w-32 shrink-0">{cmd}</code><span>{labels[cmd]}</span>
        </div>)}
        <p className="text-slate-500">{tr("追问优先恢复同一版本的原生会话。旧版记录、历史分支或缓存失效时，最多带入最近八轮公开问答。新会话不带入之前的问答。")}</p>
      </div>
    ),
    isLocal: (value: string) => value === "/resume" || commands.some(cmd => !cmd.startsWith("/review") && cmd === value),
    listId: current ? id : undefined,
    activeId: current ? id + index : undefined,
    menu: current && (
      <div id={id} role="listbox" aria-label={tr("可用指令")}
        className="absolute bottom-[calc(100%+6px)] inset-x-2 z-20 max-h-[min(290px,32vh)] overflow-auto overscroll-contain rounded-xl border border-black/10 bg-white p-1.5 shadow-lg">
        {items.map((cmd, i) => (
          <button key={cmd} type="button" tabIndex={-1} role="option" aria-selected={index === i}
            ref={i === index ? selected : undefined} id={id + i}
            onMouseDown={e => e.preventDefault()} onClick={() => accept(cmd)}
            className="flex w-full cursor-pointer items-center gap-3 rounded-lg px-3 py-2 text-left text-ui-sm hover:bg-slate-100 aria-selected:bg-blue-50 aria-selected:text-[#0058B3]">
            <span className="font-medium shrink-0 sm:w-32">{cmd}</span>
            <span className="truncate text-slate-500">{labels[cmd]}</span>
            {index === i && <CornerDownLeft size={14} className="ml-auto shrink-0" />}
          </button>
        ))}
      </div>
    ),
  };
}
