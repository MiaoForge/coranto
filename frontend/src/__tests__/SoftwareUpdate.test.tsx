import { createMemoryStorage } from "./memoryStorage";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import {
  UpdateProvider,
  UpdateRail,
  UpdateSettings,
} from "../components/SoftwareUpdate";

const { invoke, isTauri } = vi.hoisted(() => ({
  invoke: vi.fn(),
  isTauri: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke, isTauri, Channel: class {} }));
const release = {
  current: "0.1.2",
  latest: "0.1.10",
  signed: true,
  checked_at: Date.now() / 1000,
  notes: "Changes",
  stale: false,
};
beforeEach(() => {
  vi.stubGlobal("localStorage", createMemoryStorage());
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});
function mount(desktop = false, signed = true) {
  isTauri.mockReturnValue(desktop);
  invoke.mockImplementation(async (cmd: string) =>
    cmd === "update_preferences" ? { auto: true, skipped: "" } : true,
  );
  const check = vi
    .spyOn(apiClient, "checkUpdate")
    .mockResolvedValue({ ...release, signed });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <UpdateProvider enabled>
        <UpdateRail />
        <UpdateSettings />
      </UpdateProvider>
    </QueryClientProvider>,
  );
  return check;
}
it("checks automatically and restores skipped releases on manual check in web mode", async () => {
  const check = mount();
  expect(await screen.findByLabelText("发现新版本 v0.1.10")).toBeTruthy();
  expect(check).toHaveBeenCalledWith(false);
  expect(screen.getByText(/查看发布页/)).toBeTruthy();
  expect(screen.queryByText("下载更新")).toBeNull();
  fireEvent.click(screen.getByText("跳过此版本"));
  await screen.findByText("已跳过此版本");
  expect(screen.queryByLabelText("发现新版本 v0.1.10")).toBeNull();
  fireEvent.click(screen.getByText("检查更新"));
  await screen.findByText("跳过此版本");
  expect(check).toHaveBeenCalledWith(true);
});
it("keeps manual checks available when automatic checking is off", async () => {
  localStorage.setItem("updates.auto", "false");
  const check = mount();
  const button = await screen.findByText("检查更新");
  expect(check).not.toHaveBeenCalled();
  fireEvent.click(button);
  await screen.findByText("跳过此版本");
  expect(check).toHaveBeenCalledWith(true);
});
it("blocks unsigned releases", async () => {
  mount(true, false);
  await screen.findByText("此版本缺少签名，无法自动安装");
  expect(screen.queryByText("下载更新")).toBeNull();
});
it("requires a separate install action and successful backup", async () => {
  const prepare = vi
    .spyOn(apiClient, "prepareUpdate")
    .mockRejectedValueOnce(new Error())
    .mockResolvedValue("ticket");
  mount(true);
  fireEvent.click(await screen.findByText("下载更新"));
  const install = await screen.findByText("安装并重启");
  expect(prepare).not.toHaveBeenCalled();
  fireEvent.click(install);
  await screen.findByText("备份或安装失败，请重试");
  expect(invoke).not.toHaveBeenCalledWith("install_update", expect.anything());
  fireEvent.click(install);
  await waitFor(() =>
    expect(invoke).toHaveBeenCalledWith("install_update", {
      version: release.latest,
    }),
  );
});
it("resumes the daemon on install failure and keeps it paused on success", async () => {
  vi.spyOn(apiClient, "prepareUpdate").mockResolvedValueOnce("first").mockResolvedValue("second");
  const cancel = vi.spyOn(apiClient, "cancelUpdate").mockResolvedValue(undefined);
  mount(true);
  fireEvent.click(await screen.findByText("下载更新"));
  const install = await screen.findByText("安装并重启");
  invoke.mockRejectedValueOnce("write");
  fireEvent.click(install);
  await screen.findByText("备份或安装失败，请重试");
  expect(cancel).toHaveBeenCalledWith("first");
  fireEvent.click(install);
  await waitFor(() => expect(invoke.mock.calls.filter(([cmd]) => cmd === "install_update")).toHaveLength(2));
  expect(cancel).toHaveBeenCalledTimes(1);
});

it("does not offer installation when desktop verification fails", async () => {
  mount(true);
  const download = await screen.findByText("下载更新");
  invoke.mockRejectedValueOnce("signature");
  fireEvent.click(download);
  await screen.findByText("签名或校验失败，已阻止安装");
  expect(screen.queryByText("安装并重启")).toBeNull();
  expect(screen.getByText("下载更新")).toBeTruthy();
});

it("downloads from the rail icon with circular progress and restarts on click when ready", async () => {
  const state: {
    resolveDownload: (() => void) | null;
    progressChannel: { onmessage?: (v: number) => void } | null;
  } = { resolveDownload: null, progressChannel: null };
  vi.spyOn(apiClient, "prepareUpdate").mockResolvedValue("ticket");
  isTauri.mockReturnValue(true);
  invoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "update_preferences") return { auto: true, skipped: "" };
    if (cmd === "update_supported") return true;
    if (cmd === "download_update") {
      state.progressChannel = (args?.progress as { onmessage?: (v: number) => void }) ?? null;
      await new Promise<void>((resolve) => {
        state.resolveDownload = resolve;
      });
      return undefined;
    }
    return undefined;
  });
  vi.spyOn(apiClient, "checkUpdate").mockResolvedValue({
    ...release,
    notes: "# Coranto v0.1.10\n\n## Highlights\n\n- Better updater",
  });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <UpdateProvider enabled>
        <UpdateRail />
        <UpdateSettings />
      </UpdateProvider>
    </QueryClientProvider>,
  );

  // Markdown heading is rendered as real heading instead of raw "# Coranto v0.1.10".
  expect(await screen.findByRole("heading", { name: "Coranto v0.1.10" })).toBeTruthy();

  const railDownload = screen.getByLabelText("发现新版本 v0.1.10");
  fireEvent.click(railDownload);
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("download_update", expect.anything()));
  state.progressChannel?.onmessage?.(65);
  expect(await screen.findByLabelText("正在下载更新 v0.1.10 (65%)")).toBeTruthy();

  state.resolveDownload?.();
  const railRestart = await screen.findByLabelText("安装并重启 v0.1.10");
  fireEvent.click(railRestart);
  await waitFor(() =>
    expect(invoke).toHaveBeenCalledWith("install_update", { version: "0.1.10" }),
  );
});
