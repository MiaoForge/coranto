import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { ProviderSettings } from "../components/ProviderSettings";

afterEach(() => {
  vi.restoreAllMocks();
});

it("separates discovery from paid checks and uses the saved OMP selection", async () => {
  const user = userEvent.setup();
  vi.spyOn(apiClient, "listAgentProviders").mockResolvedValue({
    providers: [
      {
        kind: "omp",
        display_name: "OMP",
        executable: "omp",
        installed: true,
        auth_state: "unknown",
        acp_capable: true,
      },
    ],
    codex_models: [],
  });
  const probe = vi
    .spyOn(apiClient, "probeProvider")
    .mockImplementation(async (req) => ({
      models: [
        {
          id: "local",
          name: "Local model",
          efforts: ["low", "high"],
          default_effort: "low",
        },
      ],
      current: req.selection ?? null,
      reply: req.test ? "CORANTO_OK" : null,
    }));
  const save = vi
    .spyOn(apiClient, "saveProviderPreferences")
    .mockImplementation(async (prefs) => prefs);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <ProviderSettings />
    </QueryClientProvider>,
  );
  await user.click(await screen.findByRole("button", { name: /OMP/ }));
  await screen.findByRole("option", { name: "Local model" });
  expect(probe).toHaveBeenCalledExactlyOnceWith({
    provider: "omp",
    test: false,
  });
  await user.selectOptions(
    screen.getByRole("combobox", { name: /默认模型/ }),
    "local",
  );
  const effort = screen.getByRole("combobox", { name: /推理强度/ });
  await waitFor(() => expect(effort).toBeEnabled());
  await user.selectOptions(effort, "high");
  const selection = { model: "local", reasoning_effort: "high" };
  await waitFor(() =>
    expect(save).toHaveBeenLastCalledWith({
      primary: "codex",
      disabled: [],
      models: { omp: selection },
    }),
  );
  await user.click(screen.getByRole("button", { name: "测试连接" }));
  expect(await screen.findByText("CORANTO_OK")).toBeVisible();
  expect(probe).toHaveBeenLastCalledWith({
    provider: "omp",
    test: true,
    selection,
  });
  await user.click(screen.getByRole("button", { name: "设为默认" }));
  expect(await screen.findByText("默认提供商")).toBeVisible();
  expect(screen.getByRole("switch", { name: "OMP" })).toBeDisabled();
});
