import { tr } from "../i18n";
import { useRef, useState } from "react";
import type { QueueSection } from "../utils/inboxFilter";

const storageKey = "coranto.personalQueueHeights.v1";
const minimumHeight = 96;
const equal = [100, 100, 100];

function readWeights(): number[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(storageKey) ?? "null");
    if (Array.isArray(stored) && stored.length === equal.length &&
        stored.every(n => typeof n === "number" && Number.isFinite(n) && n >= 1 && n <= 300)) {
      return stored;
    }
  } catch {
    // The drawer also works with unavailable or malformed local storage.
  }
  return equal;
}

export function useQueueHeights() {
  const [weights, setWeights] = useState(readWeights);
  const panels = useRef<Array<HTMLElement | null>>([]);
  function update(next: number[], save: boolean) {
    setWeights(next);
    if (save) {
      try {
        localStorage.setItem(storageKey, JSON.stringify(next));
      } catch {
        // Keep the adjusted heights for this session.
      }
    }
  }
  return { weights, panels, update, minimumHeight };
}

export function QueueDivider({ layout, upper, lower, sections }: {
  layout: ReturnType<typeof useQueueHeights>;
  upper: number;
  lower: number;
  sections: QueueSection[];
}) {
  const { weights, panels, update } = layout;
  const first = weights[upper] ?? 100;
  const total = first + (weights[lower] ?? 100);
  const drag = useRef<{ y: number; start: number; scale: number } | null>(null);
  const resize = (value: number, save: boolean) => {
    const next = [...weights];
    next[upper] = Math.max(1, Math.min(total - 1, value));
    next[lower] = total - next[upper];
    update(next, save);
  };

  return (
    <div
      role="separator"
      aria-label={tr("调整「{0}」与「{1}」高度", sections[upper]?.label, sections[lower]?.label)}
      aria-orientation="horizontal"
      aria-valuenow={Math.round(100 * first / total)}
      title={tr("拖动或按上下方向键调整高度，双击或按 Home 恢复等高")}
      tabIndex={0}
      className="group absolute inset-x-1 top-[calc(100%+0.375rem)] z-10 flex h-3 -translate-y-1/2 touch-none cursor-row-resize items-center justify-center rounded focus-visible:outline-blue-500"
      onPointerDown={event => {
        if (!event.isPrimary || event.button !== 0) return;
        const top = panels.current[upper];
        const bottom = panels.current[lower];
        if (!top || !bottom) return;
        // Flex distributes only the space above the two minimum heights.
        const extra = top.offsetHeight + bottom.offsetHeight - 2 * minimumHeight;
        if (extra <= 0) return;
        event.currentTarget.setPointerCapture(event.pointerId);
        drag.current = { y: event.clientY, start: first, scale: total / extra };
      }}
      onPointerMove={event => {
        const origin = drag.current;
        if (origin && event.currentTarget.hasPointerCapture(event.pointerId)) {
          resize(origin.start + (event.clientY - origin.y) * origin.scale, false);
        }
      }}
      onLostPointerCapture={() => {
        drag.current = null;
        update(weights, true);
      }}
      onDoubleClick={() => update(equal, true)}
      onKeyDown={event => {
        if (event.key === "Home") update(equal, true);
        else if (event.key === "ArrowUp") resize(first - total * 0.05, true);
        else if (event.key === "ArrowDown") resize(first + total * 0.05, true);
        else return;
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <span className="h-[3px] w-9 rounded-full bg-transparent transition-colors group-hover:bg-blue-500 group-focus-visible:bg-blue-500 group-active:bg-blue-500" />
    </div>
  );
}
