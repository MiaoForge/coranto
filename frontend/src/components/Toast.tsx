import { useEffect } from "react";
import { useUiStore } from "../store/uiStore";

export function Toast() {
  const message = useUiStore((s) => s.toastMessage);
  const setToastMessage = useUiStore((s) => s.setToastMessage);

  useEffect(() => {
    if (!message) {
      return;
    }
    const timer = window.setTimeout(() => {
      setToastMessage(null);
    }, 2600);
    return () => window.clearTimeout(timer);
  }, [message, setToastMessage]);

  if (!message) {
    return null;
  }

  return (
    <div
      role="status"
      aria-live="polite"
      className="toast-anim fixed bottom-24 left-1/2 z-50 px-3.5 py-2 rounded-[9px] bg-[#1D1D1F] text-white text-[12px] font-medium shadow-lg pointer-events-none"
    >
      {message}
    </div>
  );
}
