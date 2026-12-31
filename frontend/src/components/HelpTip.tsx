import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Info } from "lucide-react";
import { tr } from "../i18n";

// Keep optional explanations out of the layout, including in clipped settings cards.
export function HelpTip({
  label,
  children,
}: {
  label: string;
  children: string;
}) {
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const tip = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);
  const pinned = useRef(false);
  function close() {
    pinned.current = false;
    setOpen(false);
  }

  useLayoutEffect(() => {
    if (!open || !button.current || !tip.current) return;
    const anchor = button.current.getBoundingClientRect();
    const box = tip.current.getBoundingClientRect();
    const left = Math.min(anchor.left, window.innerWidth - box.width - 8);
    const top =
      anchor.bottom + box.height + 8 < window.innerHeight
        ? anchor.bottom
        : anchor.top - box.height;
    tip.current.style.left = Math.max(8, left) + "px";
    tip.current.style.top = Math.max(8, top) + "px";
  }, [open, children]);

  useEffect(() => {
    if (!open) return;
    function outside(event: PointerEvent) {
      if (
        event.target instanceof Node &&
        !button.current?.contains(event.target) &&
        !tip.current?.contains(event.target)
      )
        close();
    }
    function escape(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.isComposing) {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    }
    document.addEventListener("keydown", escape, true);
    document.addEventListener("pointerdown", outside);
    window.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    return () => {
      document.removeEventListener("keydown", escape, true);
      document.removeEventListener("pointerdown", outside);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
    };
  }, [open]);

  return (
    <span
      className="inline-flex align-middle"
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => {
        if (!pinned.current && document.activeElement !== button.current)
          close();
      }}
    >
      <button
        ref={button}
        type="button"
        aria-label={tr("{0}说明", label)}
        aria-describedby={open ? id : undefined}
        className="grid size-6 place-items-center rounded-md text-slate-500 hover:bg-black/5 focus-visible:ring-2 focus-visible:ring-blue-500"
        onFocus={() => setOpen(true)}
        onBlur={close}
        onClick={() => {
          if (pinned.current) close();
          else {
            pinned.current = true;
            setOpen(true);
          }
        }}
      >
        <Info size={14} />
      </button>
      {open &&
        createPortal(
          <span
            ref={tip}
            id={id}
            role="tooltip"
            className="fixed z-[1000] w-max max-w-[min(19rem,calc(100vw-16px))] py-1"
          >
            <span className="block rounded-lg bg-slate-900 px-3 py-2 text-left text-xs font-normal leading-relaxed text-white shadow-lg">
              {children}
            </span>
          </span>,
          button.current?.closest("dialog") ?? document.body,
        )}
    </span>
  );
}
