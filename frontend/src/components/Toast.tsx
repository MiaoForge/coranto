import { tr } from "../i18n";
import { useEffect, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  CheckCircle2,
  Info,
  X,
} from "lucide-react";
import {
  isPersistentToastSeverity,
  type ToastItem,
  type ToastSeverity,
  useUiStore,
} from "../store/uiStore";

const AUTO_DISMISS_MS: Record<Extract<ToastSeverity, "info" | "success">, number> = {
  info: 3200,
  success: 3000,
};
const EXIT_ANIMATION_MS = 200;

const SEVERITY_STYLES: Record<
  ToastSeverity,
  {
    container: string;
    iconColor: string;
    titleColor: string;
    textColor: string;
    closeColor: string;
  }
> = {
  info: {
    container:
      "bg-white/95 border-black/[0.10] shadow-[0_10px_30px_-8px_rgba(15,23,42,0.16),0_2px_8px_rgba(15,23,42,0.06)]",
    iconColor: "text-[#0071E3]",
    titleColor: "text-[#1D1D1F]",
    textColor: "text-[#1D1D1F]",
    closeColor: "text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.05]",
  },
  success: {
    container:
      "bg-white/95 border-[#1A7F37]/25 shadow-[0_10px_30px_-8px_rgba(26,127,55,0.14),0_2px_8px_rgba(15,23,42,0.06)]",
    iconColor: "text-[#1A7F37]",
    titleColor: "text-[#116329]",
    textColor: "text-[#1D1D1F]",
    closeColor: "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05]",
  },
  warning: {
    container:
      "bg-[#FFFBF0]/95 border-[#FF9500]/35 shadow-[0_10px_30px_-8px_rgba(154,103,0,0.16),0_2px_8px_rgba(15,23,42,0.06)]",
    iconColor: "text-[#9A6700]",
    titleColor: "text-[#7A4F01]",
    textColor: "text-[#5C3D00]",
    closeColor: "text-[#8A6116]/75 hover:text-[#5C3D00] hover:bg-[#FF9500]/12",
  },
  error: {
    container:
      "bg-[#FFF5F5]/95 border-[#CF222E]/30 shadow-[0_10px_30px_-8px_rgba(207,34,46,0.18),0_2px_8px_rgba(15,23,42,0.06)]",
    iconColor: "text-[#CF222E]",
    titleColor: "text-[#7C1D24]",
    textColor: "text-[#7C1D24]",
    closeColor: "text-[#A4262C]/75 hover:text-[#7C1D24] hover:bg-[#CF222E]/10",
  },
};

function ToastIcon({ severity }: { severity: ToastSeverity }) {
  const className = `w-4 h-4 shrink-0 mt-0.5 ${SEVERITY_STYLES[severity].iconColor}`;
  switch (severity) {
    case "info":
      return <Info className={className} aria-hidden="true" />;
    case "success":
      return <CheckCircle2 className={className} aria-hidden="true" />;
    case "warning":
      return <AlertTriangle className={className} aria-hidden="true" />;
    case "error":
      return <AlertCircle className={className} aria-hidden="true" />;
  }
}

interface ToastCardProps {
  toast: ToastItem;
  onDismiss: (id: string) => void;
}

function ToastCard({ toast, onDismiss }: ToastCardProps) {
  const [exiting, setExiting] = useState(false);
  const persistent = isPersistentToastSeverity(toast.severity);
  const styles = SEVERITY_STYLES[toast.severity];

  useEffect(() => {
    if (persistent) {
      return;
    }
    const duration =
      toast.severity === "success"
        ? AUTO_DISMISS_MS.success
        : AUTO_DISMISS_MS.info;
    let removeTimer: number | undefined;
    const fadeTimer = window.setTimeout(() => {
      setExiting(true);
      removeTimer = window.setTimeout(() => {
        onDismiss(toast.id);
      }, EXIT_ANIMATION_MS);
    }, duration);
    return () => {
      window.clearTimeout(fadeTimer);
      if (removeTimer !== undefined) {
        window.clearTimeout(removeTimer);
      }
    };
  }, [onDismiss, persistent, toast.id, toast.severity]);

  return (
    <div
      role={persistent ? "alert" : "status"}
      aria-live={persistent ? "assertive" : "polite"}
      aria-atomic="true"
      data-severity={toast.severity}
      className={`pointer-events-auto w-full rounded-[11px] border backdrop-blur-xl px-3.5 py-2.5 flex items-start gap-2.5 ${styles.container} ${
        exiting ? "toast-exit" : "toast-anim"
      }`}
    >
      <ToastIcon severity={toast.severity} />
      <div className="min-w-0 flex-1 text-[12.5px] leading-[1.45]">
        {toast.title && (
          <div className={`font-semibold mb-0.5 ${styles.titleColor}`}>
            {toast.title}
          </div>
        )}
        <p className={`break-words ${styles.textColor}`}>{toast.message}</p>
      </div>
      <button
        type="button"
        aria-label={tr("关闭通知")}
        onClick={() => onDismiss(toast.id)}
        className={`shrink-0 -mr-1 -mt-0.5 p-1 rounded-[6px] transition-colors cursor-pointer ${styles.closeColor}`}
      >
        <X className="w-3.5 h-3.5" />
      </button>
    </div>
  );
}

export function Toast({ children }: {children?: React.ReactNode} = {}) {
  const toasts = useUiStore((s) => s.toasts);
  const dismissToast = useUiStore((s) => s.dismissToast);

  if (!children && toasts.length === 0) {
    return null;
  }

  return (
    <div
      data-testid="toast-stack"
      className="fixed bottom-5 right-5 z-[60] flex flex-col items-end gap-2 max-w-[380px] w-[calc(100vw-2.5rem)] pointer-events-none"
    >
      {children}
      {toasts.map((toast) => (
        <ToastCard key={toast.id} toast={toast} onDismiss={dismissToast} />
      ))}
    </div>
  );
}
