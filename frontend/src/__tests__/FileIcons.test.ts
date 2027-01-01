import { afterEach, expect, it, vi } from "vitest";
import { materialIconUrl } from "../utils/fileIcons";
import { createMemoryStorage } from "./memoryStorage";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

it("matches Material light icons by exact name, compound suffix and LLVM file type", () => {
  for (const [path, icon] of Object.entries({
    "lib/IR/Type.cpp": "cpp",
    "include/llvm/IR/Type.h": "h",
    "X86.td": "table",
    "example.ll": "assembly",
    "example.mir": "assembly",
    "llvm/CMakeLists.txt": "cmake",
    "README.md": "readme",
    "a.test.ts": "test-ts",
    "tool.toml": "toml_light",
    "file.constructor": "file",
    "unknown.xyzabc": "file",
  })) {
    expect(materialIconUrl(path)).toMatch("/" + icon + ".svg");
  }
});

it("uses distinct icons for expanded folders and files with the same name", () => {
  expect(materialIconUrl("llvm/test", false)).toMatch("/folder-test.svg");
  expect(materialIconUrl("llvm/test", true)).toMatch("/folder-test-open.svg");
  expect(materialIconUrl("llvm/test")).toMatch("/file.svg");
  expect(materialIconUrl("constructor", true)).toMatch("/folder-open.svg");
});

it("persists the selection and defaults to Material for old or unknown preferences", async () => {
  const storage = createMemoryStorage();
  vi.stubGlobal("localStorage", storage);
  const key = "coranto.preferences.v1";
  storage.setItem(key, JSON.stringify({ uiFontSize: 15 }));
  const { useUiStore } = await import("../store/uiStore");
  expect(useUiStore.getState().preferences.fileIconTheme).toBe("material");
  useUiStore.getState().updatePreferences({ fileIconTheme: "classic" });
  vi.resetModules();
  const next = await import("../store/uiStore");
  expect(next.useUiStore.getState().preferences).toMatchObject({
    fileIconTheme: "classic",
    uiFontSize: 15,
  });
  storage.setItem(key, JSON.stringify({ fileIconTheme: "unknown" }));
  vi.resetModules();
  const invalid = await import("../store/uiStore");
  expect(invalid.useUiStore.getState().preferences.fileIconTheme).toBe(
    "material",
  );
});
