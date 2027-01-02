import { tr } from "../../i18n";
import { type ReactNode, useLayoutEffect, useRef } from "react";

export function ChecklistSurface({ modal, dismiss, children }: {
  modal: boolean;
  dismiss: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    const trigger = document.activeElement;
    if (typeof dialog.showModal === "function") dialog.showModal();
    else dialog.open = true;
    return () => {
      dialog.close?.();
      if (trigger instanceof HTMLElement) trigger.focus({ preventScroll: true });
    };
  }, [modal]);

  const surface = "rounded-[10px] bg-[#F7F7F9] border border-black/[0.06]";
  if (!modal) return (
    <section aria-label={tr("作者迭代清单")} className={surface + " overflow-hidden"}>{children}</section>
  );
  return (
    <dialog ref={ref} aria-label={tr("作者迭代清单")} aria-modal="true"
      onCancel={dismiss} onClick={event => { if (event.target === event.currentTarget) dismiss(); }}
      className={surface + " m-auto w-[min(800px,92vw)] max-h-[80vh] overflow-y-auto overscroll-contain p-0 shadow-xl backdrop:bg-black/20 [&>div:first-child]:sticky [&>div:first-child]:top-0 [&>div:first-child]:z-10 [&>div:first-child]:bg-[#F7F7F9]"}>
      {children}
    </dialog>
  );
}

