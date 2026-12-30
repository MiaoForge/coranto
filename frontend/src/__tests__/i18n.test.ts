import { afterEach, describe, expect, it, vi } from "vitest";
import { languages, readLocale, setLocale, tr } from "../i18n";
import messages from "../i18n/messages.json";
import { createMemoryStorage } from "./memoryStorage";

describe("interface translations", () => {
  afterEach(() => {
    setLocale("zh-CN");
    vi.unstubAllGlobals();
  });

  it("provides every locale and preserves all placeholders", () => {
    const placeholders = (s: string) => s.match(/\{\d+\}/g)?.sort() ?? [];
    for (const [key, translations] of Object.entries(messages)) {
      for (const { id } of languages) {
        if (id === "zh-CN") continue;
        const value = translations[id];
        expect(value.trim(), key).not.toBe("");
        expect(placeholders(value), key).toEqual(placeholders(key));
        if (id === "en") expect(value, key).not.toMatch(/\p{Script=Han}/u);
      }
    }
  });

  it("does not interpret user text as formatting or translation keys", () => {
    vi.stubGlobal("localStorage", createMemoryStorage());
    setLocale("en");
    expect(tr("编辑 {0}", "$& {1} 设置")).toBe("Edit $& {1} 设置");
  });

  it("falls back on invalid preferences and still works without storage", () => {
    vi.stubGlobal("localStorage", createMemoryStorage());
    localStorage.setItem("coranto.locale.v1", "invalid");
    expect(readLocale()).toBe("zh-CN");
    vi.stubGlobal("localStorage", undefined);
    expect(readLocale()).toBe("zh-CN");
    setLocale("ja");
    expect(tr("回信")).toBe("返信");
  });
});
