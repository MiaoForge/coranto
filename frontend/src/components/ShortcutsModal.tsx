import { tr } from "../i18n";
import { useDialogFocus } from "../hooks/useDialogFocus";
import { X } from "lucide-react";
import { useUiStore } from "../store/uiStore";
import { KEYBOARD_SHORTCUTS } from "../utils/shortcuts";

export function ShortcutsModal() {
  const open = useUiStore((s) => s.shortcutsOpen);
  const setShortcutsOpen = useUiStore((s) => s.setShortcutsOpen);

  const dialogRef = useDialogFocus(open);
  if (!open) {
    return null;
  }

  return (
    <div
      className="fixed inset-0 z-50 bg-black/[0.16] flex items-center justify-center p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          setShortcutsOpen(false);
        }
      }}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-label={tr("键盘快捷键")}
        className="raycast-glass animate-pop w-full max-w-[440px] rounded-[14px] max-h-[80vh] overflow-y-auto"
      >
        <div className="px-5 py-3.5 hairline-b flex items-center justify-between">
          <h2 className="text-[14px] font-semibold text-[#1D1D1F]">{tr("键盘快捷键")}</h2>
          <button
            type="button"
            aria-label={tr("关闭快捷键弹窗")}
            className="text-[#86868B] hover:text-[#1D1D1F] p-1 rounded-[6px] hover:bg-black/[0.04] cursor-pointer"
            onClick={() => setShortcutsOpen(false)}
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <ul className="divide-y divide-black/[0.05] px-5 py-2">
          {KEYBOARD_SHORTCUTS.map((entry) => (
            <li
              key={entry.keys}
              className="py-2.5 flex items-center justify-between gap-4 text-[12.5px]"
            >
              <span className="text-[#1D1D1F]">{entry.desc}</span>
              <kbd className="kbd-hint shrink-0">{entry.keys}</kbd>
            </li>
          ))}
        </ul>

        <div className="px-5 py-2.5 hairline-t bg-black/[0.02] text-[11px] text-[#86868B]">
          {tr("单键快捷键在输入框、文本框、下拉框、可编辑区域或弹窗打开时自动禁用。")}
        </div>
      </div>
    </div>
  );
}
