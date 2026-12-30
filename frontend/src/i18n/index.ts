import { create } from "zustand";
import messages from "./messages.json";

export const languages = [
  { id: "zh-CN", name: "简体中文" },
  { id: "en", name: "English" },
  { id: "ja", name: "日本語" },
  { id: "zh-TW", name: "繁體中文（台灣）" },
  { id: "zh-HK", name: "繁體中文（香港）" },
] as const;

export type Locale = typeof languages[number]["id"];
type Message = keyof typeof messages;
const storageKey = "coranto.locale.v1";

export function isLocale(value: unknown): value is Locale {
  return languages.some(language => language.id === value);
}

export function readLocale(): Locale {
  try {
    const saved = localStorage.getItem(storageKey);
    if (isLocale(saved)) return saved;
  } catch {
    // A webview may disable persistent storage.
  }
  return "zh-CN";
}

export const useLocale = create<Locale>(() => readLocale());
export const currentLocale = useLocale.getState;

export function setLocale(locale: Locale) {
  try {
    localStorage.setItem(storageKey, locale);
  } catch {
    // Keep the choice for this session.
  }
  useLocale.setState(locale, true);
}

// Only application-owned literals are keys. Substitutions are never reinterpreted
// as messages, HTML, replacement patterns, or further placeholders.
export function tr(key: Message, ...args: unknown[]): string {
  const locale = currentLocale();
  const pattern = locale === "zh-CN" ? key : messages[key][locale];
  return pattern.replace(/\{(\d+)\}/g, (_, index: string) => String(args[Number(index)]));
}
