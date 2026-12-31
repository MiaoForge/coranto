import type { CodeFontFamilyPreset, UiFontFamilyPreset } from "../store/uiStore";

export const fontSizes = {
  ui: { min: 10, max: 24, presets: [12, 13, 14, 15] },
  code: { min: 8, max: 36, presets: [11, 12, 13, 14] },
};

export function validFontSize(kind: keyof typeof fontSizes, value: unknown): value is number {
  const { min, max } = fontSizes[kind];
  return typeof value === "number" && Number.isInteger(value) && value >= min && value <= max;
}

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

export type LocalFont = `local:${string}`;

export function localFont(name: string): LocalFont | undefined {
  const family = name.trim();
  if (!family || family.length > 120 || /[\p{Cc}]/u.test(family)) return;
  return `local:${family}`;
}

export function readFamily<K extends string>(value: unknown, presets: Record<K, string>, fallback: K): K | LocalFont {
  if (typeof value !== "string") return fallback;
  if (isPreset(value, presets)) return value;
  return value.startsWith("local:") ? localFont(value.slice(6)) ?? fallback : fallback;
}

function isPreset<K extends string>(key: string, presets: Record<K, string>): key is K {
  return Object.hasOwn(presets, key);
}

export function familyCss<K extends string>(value: K | LocalFont, presets: Record<K, string>, fallback: K) {
  if (isPreset(value, presets)) return presets[value];
  // A quoted family keeps commas, quotes and CSS keywords inside a single name.
  return JSON.stringify(value.slice(6)) + ", " + presets[fallback];
}

export const uiFontCss = (font: UiFontFamilyPreset | LocalFont) => familyCss(font, uiFontMap, "system");
export const codeFontCss = (font: CodeFontFamilyPreset | LocalFont) => familyCss(font, codeFontMap, "system-mono");
