import { afterEach, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import userEvent from "@testing-library/user-event";
import { IndexBar } from "../components/ClangdIndex";
import { apiClient } from "../api/client";
import { decodeIndexStatus } from "../api/decoders";
import { tr } from "../i18n";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("shows actual worktree reindex counts separately from the baseline and restarts without a rebuild", async () => {
  const p = {
    phase: "ready",
    file_status: "idle",
    completed: 1,
    total: 1,
    queued: 65,
    indexed: 2,
    failed: 0,
    logs: ["fixture"],
  };
  const status = decodeIndexStatus({
    running: false,
    current: "cafefeed",
    mounted: "cafefeed",
    checked: 0,
    publisher: { ...p, indexed: 65 },
    service: p,
    snapshots: [],
  });
  const api = vi.spyOn(apiClient, "clangdIndex").mockResolvedValue(status);
  const refresh = vi.fn();
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={new QueryClient()}>
      <IndexBar repo="local" status="clangd" refresh={refresh} />
    </QueryClientProvider>,
  );
  await user.click(await screen.findByText(/cafefeed/));
  expect(screen.getByText(new RegExp(tr("重新索引") + " 2"))).toBeTruthy();
  await user.click(screen.getByText(tr("重启服务")));
  await waitFor(() => expect(refresh).toHaveBeenCalledOnce());
  expect(api).toHaveBeenCalledWith("local", "restart");
  expect(api).not.toHaveBeenCalledWith("local", "rebuild");
});

it("does not display the previous worktree's ready snapshot during didOpen", () => {
  const client = new QueryClient();
  client.setQueryData(["clangd-index", "local"], {
    mounted: "cafefeed",
    service: { phase: "ready" },
  });
  render(
    <QueryClientProvider client={client}>
      <IndexBar repo="local" status="clangd …" refresh={vi.fn()} />
    </QueryClientProvider>,
  );
  expect(screen.queryByText(/cafefeed/)).toBeNull();
  expect(screen.getByRole("status").textContent).toContain(tr("准备中"));
});
