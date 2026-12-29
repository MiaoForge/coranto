import { useLayoutEffect, useRef } from "react";

export function useDialogFocus(open: boolean) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current;
    if (!open || !dialog) return;
    const previous = document.activeElement;
    const controls = () => Array.from(dialog.querySelectorAll<HTMLElement>(
      "button, input, select, textarea, a[href], [tabindex]",
    )).filter((el) => el.tabIndex >= 0 && !el.matches(":disabled, [hidden], [type=hidden]"));
    const focusFirst = () => (controls()[0] ?? dialog).focus({ preventScroll: true });
    const contain = (event: FocusEvent) => {
      if (event.target instanceof Node && !dialog.contains(event.target)) focusFirst();
    };
    const cycle = (event: KeyboardEvent) => {
      if (event.key !== "Tab") return;
      const items = controls();
      const first = items[0] ?? dialog;
      const last = items.at(-1) ?? dialog;
      if (document.activeElement === (event.shiftKey ? first : last) ||
          document.activeElement === dialog) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
      }
    };
    focusFirst();
    document.addEventListener("focusin", contain);
    dialog.addEventListener("keydown", cycle);
    return () => {
      document.removeEventListener("focusin", contain);
      dialog.removeEventListener("keydown", cycle);
      if (previous instanceof HTMLElement && previous.isConnected) {
        previous.focus({ preventScroll: true });
      }
    };
  }, [open]);
  return ref;
}
