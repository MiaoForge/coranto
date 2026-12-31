import { afterEach, expect, it, vi } from "vitest";
import { createMemoryStorage } from "./memoryStorage";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true, invoke }));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
  invoke.mockReset();
});

it("loads custom sizes per browser origin and rejects invalid values independently", async () => {
  const storage = createMemoryStorage();
  vi.stubGlobal("localStorage", storage);
  const { useUiStore } = await import("../store/uiStore");
  useUiStore.getState().updatePreferences({ uiFontSize: 16, codeFontSize: 18 });
  vi.resetModules();
  const reloaded = await import("../store/uiStore");
  expect(reloaded.useUiStore.getState().preferences).toMatchObject({ uiFontSize: 16, codeFontSize: 18 });
  storage.setItem("coranto.preferences.v1", JSON.stringify({ uiFontSize: 25, codeFontSize: 36 }));
  vi.resetModules();
  const invalid = await import("../store/uiStore");
  expect(invalid.useUiStore.getState().preferences).toMatchObject({ uiFontSize: 14, codeFontSize: 36 });
});

it("preserves legacy families and restores size-only edits after the desktop port changes", async () => {
  vi.stubGlobal("localStorage", createMemoryStorage());
  const legacy = { ui: "inter", code: "local:Z Mono" };
  invoke.mockResolvedValueOnce(legacy).mockResolvedValue(null);
  const first = await import("../store/uiStore");
  const unsubscribe = await first.restoreDesktopFonts();
  expect(first.useUiStore.getState().preferences).toMatchObject({ codeFontFamily: legacy.code, codeFontSize: 13 });
  first.useUiStore.getState().updatePreferences({ codeFontSize: 18 });
  first.useUiStore.getState().updatePreferences({ uiFontSize: 16 });
  expect(invoke).toHaveBeenLastCalledWith("font_preferences", {
    choices: { ...legacy, uiSize: 16, codeSize: 18 },
  });
  unsubscribe?.();
  vi.resetModules();
  vi.stubGlobal("localStorage", createMemoryStorage());
  invoke.mockResolvedValueOnce({ ...legacy, uiSize: 16, codeSize: 18 });
  const next = await import("../store/uiStore");
  const stop = await next.restoreDesktopFonts();
  expect(next.useUiStore.getState().preferences).toMatchObject({
    uiFontSize: 16, codeFontSize: 18, codeFontFamily: legacy.code,
  });
  next.useUiStore.getState().resetPreferences();
  expect(invoke).toHaveBeenLastCalledWith("font_preferences", {
    choices: { ui: "inter", code: "jetbrains-mono", uiSize: 14, codeSize: 13 },
  });
  stop?.();
});
