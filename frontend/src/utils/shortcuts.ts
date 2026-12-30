import { tr } from "../i18n";
/**
 * Shared keyboard shortcut reference displayed in both `ShortcutsModal` and
 * the `shortcuts` section of `SettingsPage`.
 */
export const KEYBOARD_SHORTCUTS: ReadonlyArray<{ keys: string; desc: string }> = [
  { keys: "j / k", get desc() { return tr("向下 / 向上切换队列条目"); } },
  { keys: "[ / ]", get desc() { return tr("切换当前条目内的上一条 / 下一条补丁"); } },
  { keys: "1 / 2 / 3 / 4", get desc() { return tr("切换 讨论 · 改动 · 回信 · 构建"); } },
  { keys: "r", get desc() { return tr("直达「回信」视图"); } },
  { keys: "b", get desc() { return tr("收起 / 展开队列抽屉"); } },
  { keys: "⌘K / Ctrl+K / /", get desc() { return tr("打开命令面板"); } },
  { keys: "⌘, / Ctrl+,", get desc() { return tr("打开或切换设置页面"); } },
  { keys: "?", get desc() { return tr("显示或关闭快捷键说明"); } },
  { keys: "Esc", get desc() { return tr("关闭命令面板、弹窗或返回工作台"); } },
];
