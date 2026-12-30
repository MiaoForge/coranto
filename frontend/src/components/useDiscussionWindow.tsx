import { tr } from "../i18n";
import { GripVertical, RotateCcw } from "lucide-react";
import { useCallback, useLayoutEffect, useRef, useState } from "react";

type Point = { x: number; y: number };

export function useDiscussionWindow(
  itemId: string | undefined,
  { discussionWindow, reserveScrollSpace }: { discussionWindow: boolean; reserveScrollSpace: boolean },
) {
  const floating = useRef<HTMLDivElement>(null);
  const scrollArea = useRef<HTMLDivElement>(null);
  const drag = useRef<(Point & { id: number }) | null>(null);
  const [position, setPosition] = useState<Point | null>(null);

  useLayoutEffect(() => {
    setPosition(null);
    drag.current = null;
  }, [itemId]);

  useLayoutEffect(() => {
    const panel = floating.current;
    const area = scrollArea.current;
    if (!itemId || !panel || !area) return;
    // Grow the available scroll range without following the new bottom. On shrink,
    // retire extra space only as the reader scrolls back up.
    const layout = () => {
      const height = panel.offsetHeight + "px";
      if (panel.style.getPropertyValue("--panel-height") !== height) {
        panel.style.setProperty("--panel-height", height);
      }
      if (!reserveScrollSpace) return;
      const current = parseFloat(area.style.paddingBottom) || 0;
      const needed = panel.offsetHeight + 20;
      const used = current - Math.max(0, area.scrollHeight - area.clientHeight - area.scrollTop);
      const space = Math.max(needed, Math.ceil(used)) + "px";
      if (area.style.paddingBottom !== space) area.style.paddingBottom = space;
      area.style.scrollPaddingBottom = needed + "px";
    };
    layout();
    if (reserveScrollSpace) area.addEventListener("scroll", layout);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(layout);
    observer?.observe(panel);
    if (reserveScrollSpace) observer?.observe(area);
    return () => {
      observer?.disconnect();
      area.removeEventListener("scroll", layout);
      area.style.paddingBottom = "";
      area.style.scrollPaddingBottom = "";
    };
  }, [itemId, reserveScrollSpace]);

  const manual = position !== null;
  const avoidReply = useCallback((source: HTMLElement) => {
    const panel = floating.current;
    const area = scrollArea.current;
    if (manual || !panel || !area) return;
    // Never follow scrolling. Only re-evaluate on opening or resizing the editor.
    const place = () => {
      const viewport = area.getBoundingClientRect();
      const target = source.getBoundingClientRect();
      const height = panel.offsetHeight;
      const above = target.top - viewport.top;
      const below = viewport.bottom - target.bottom;
      if (source.isConnected && target.bottom > viewport.top && target.top < viewport.bottom &&
          below < height + 32 && above > below && above >= height + 24) {
        panel.style.setProperty("--reply-bottom", viewport.bottom - target.top + 12 + "px");
      } else {
        panel.style.removeProperty("--reply-bottom");
      }
    };
    place();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    observer?.observe(panel);
    observer?.observe(area);
    return () => {
      observer?.disconnect();
      panel.style.removeProperty("--reply-bottom");
    };
  }, [manual]);

  const handle = (
    <div className="flex shrink-0 items-center">
      <button type="button" aria-label={discussionWindow ? tr("移动讨论悬浮窗") : tr("移动 Agent 悬浮窗")}
        title={tr("拖动或按方向键移动，双击或按 Home 复位")}
        className="touch-none select-none cursor-grab active:cursor-grabbing rounded-md px-1 py-1.5 text-[#62626B] hover:bg-black/5"
        onPointerDown={(event) => {
          const panel = floating.current;
          if (!panel || event.button !== 0 || drag.current) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          drag.current = { id: event.pointerId, x: event.clientX - panel.offsetLeft, y: event.clientY - panel.offsetTop };
        }}
        onPointerMove={(event) => {
          const start = drag.current;
          if (!start || start.id !== event.pointerId) return;
          setPosition({ x: event.clientX - start.x, y: event.clientY - start.y });
        }}
        onLostPointerCapture={() => { drag.current = null; }}
        onDoubleClick={() => setPosition(null)}
        onKeyDown={(event) => {
          const panel = floating.current;
          if (!panel) return;
          const step = event.shiftKey ? 48 : 12;
          let x = panel.offsetLeft;
          let y = panel.offsetTop;
          switch (event.key) {
            case "ArrowLeft": x -= step; break;
            case "ArrowRight": x += step; break;
            case "ArrowUp": y -= step; break;
            case "ArrowDown": y += step; break;
            case "Home": event.preventDefault(); setPosition(null); return;
            default: return;
          }
          event.preventDefault();
          setPosition({ x, y });
        }}>
        <GripVertical size={16} />
      </button>
      {position && (
        <button type="button" aria-label={tr("复位悬浮窗")} title={tr("恢复底部居中")}
          className="rounded-md p-1.5 text-[#62626B] hover:bg-black/5"
          onClick={() => setPosition(null)}>
          <RotateCcw size={14} />
        </button>
      )}
    </div>
  );
  return { floating, scrollArea, handle, position, avoidReply };
}
