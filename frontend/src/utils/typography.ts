import type { CodeFontFamilyPreset, UiFontFamilyPreset } from "../store/uiStore";

// Local fonts only. Keep Simplified Chinese fallback ahead of generic CJK fonts.
const chinese = '"PingFang SC", "Microsoft YaHei UI", "Noto Sans SC", "Noto Sans CJK SC"';
const mono = 'ui-monospace, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace';

export const uiFontMap: Record<UiFontFamilyPreset, string> = {
  system: `-apple-system, BlinkMacSystemFont, system-ui, ${chinese}, sans-serif`,
  inter: `Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", "Noto Sans", ${chinese}, sans-serif`,
  "noto-sans": '"Noto Sans SC", "Noto Sans CJK SC", "PingFang SC", system-ui, sans-serif',
};

export const codeFontMap: Record<CodeFontFamilyPreset, string> = {
  "sf-mono": '"SF Mono", ui-monospace, "JetBrains Mono", Menlo, Consolas, monospace',
  "jetbrains-mono": `"JetBrains Mono", "Cascadia Mono", ${mono}`,
  "fira-code": `"Fira Code", "JetBrains Mono", ${mono}`,
  "system-mono": 'ui-monospace, Menlo, Consolas, "Liberation Mono", monospace',
};
