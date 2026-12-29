/**
 * Shared keyboard shortcut reference displayed in both `ShortcutsModal` and
 * the `shortcuts` section of `SettingsPage`.
 */
export const KEYBOARD_SHORTCUTS: ReadonlyArray<{ keys: string; desc: string }> = [
  { keys: "j / k", desc: "向下 / 向上切换队列条目" },
  { keys: "[ / ]", desc: "切换当前条目内的上一条 / 下一条补丁" },
  { keys: "1 / 2 / 3 / 4", desc: "切换 讨论 · 改动 · 回信 · 构建" },
  { keys: "r", desc: "直达「回信」视图" },
  { keys: "b", desc: "收起 / 展开队列抽屉" },
  { keys: "⌘K / Ctrl+K / /", desc: "打开命令面板" },
  { keys: "⌘, / Ctrl+,", desc: "打开或切换设置页面" },
  { keys: "?", desc: "显示或关闭快捷键说明" },
  { keys: "Esc", desc: "关闭命令面板、弹窗或返回工作台" },
];
