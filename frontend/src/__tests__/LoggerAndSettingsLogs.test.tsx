import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { SettingsPage } from "../components/SettingsPage";
import type { DiagnosticLogBundleDto, LogListResponse } from "../generated";
import { useUiStore } from "../store/uiStore";
import {
  clearBufferedLogs,
  getBufferedLogs,
  installGlobalErrorListeners,
  logger,
  redactLogFields,
  redactLogText,
  setLogForwarder,
} from "../utils/logger";

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function renderWithQuery(node: React.ReactElement) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

describe("Frontend logger and SettingsPage logs viewer", () => {
  beforeEach(() => {
    clearBufferedLogs();
    setLogForwarder(null);
    apiClient.setCsrfToken("csrf-test");
    useUiStore.setState({
      authenticated: true,
      wsConnected: true,
      settingsOpen: true,
      settingsSection: "logs",
      toasts: [],
    });
  });

  afterEach(() => {
    setLogForwarder(null);
    clearBufferedLogs();
    vi.restoreAllMocks();
  });

  it("redacts tokens, auth headers, URL userinfo, and sensitive fields client-side", () => {
    const scrubbed = redactLogText(
      "Authorization: Bearer jwtsecret123 X-Coranto-Csrf: csrf999 Cookie: sid=abc " +
        "token=ghp_SuperSecretToken123 sk-OpenAiSecret999 https://alice:pass123@example.com/repo",
    );
    expect(scrubbed).not.toContain("jwtsecret123");
    expect(scrubbed).not.toContain("csrf999");
    expect(scrubbed).not.toContain("sid=abc");
    expect(scrubbed).not.toContain("ghp_SuperSecretToken123");
    expect(scrubbed).not.toContain("sk-OpenAiSecret999");
    expect(scrubbed).not.toContain("pass123");
    expect(scrubbed).toContain("[REDACTED]");

    const fields = redactLogFields({
      api_key: "secret-key",
      password: "pw",
      body_text: "sensitive email body",
      raw_diff: "diff --git a/a b/a",
      raw_email: "From: a@b.c",
      smtp_pass: "smtp-pw",
      safe_path: "/api/v1/inbox",
    });
    expect(fields).toEqual({
      api_key: "[REDACTED]",
      password: "[REDACTED]",
      body_text: "[REDACTED]",
      raw_diff: "[REDACTED]",
      raw_email: "[REDACTED]",
      smtp_pass: "[REDACTED]",
      safe_path: "/api/v1/inbox",
    });
  });

  it("forwards warn/error non-reentrantly and never loops when log POST fails", async () => {
    const forwarder = vi.fn().mockRejectedValue(new Error("log endpoint down"));
    setLogForwarder(forwarder);

    logger.info("ui", "info should not forward");
    expect(forwarder).not.toHaveBeenCalled();

    logger.error("ui", "first error");
    // Second error fired synchronously while first forward is in-flight must not re-enter.
    logger.warn("ui", "concurrent warn");

    await waitFor(() => {
      expect(forwarder).toHaveBeenCalledTimes(1);
    });
    // Buffer still retains all local events.
    expect(getBufferedLogs()).toHaveLength(3);

    // Even when `apiClient.postFrontendLog` itself receives HTTP 500, it must not log-loop.
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue(
        jsonResponse({ code: "internal", message: "boom" }, 500),
      );
    setLogForwarder((payload) => apiClient.postFrontendLog(payload));

    logger.error("ui", "trigger failing post");
    await waitFor(() => {
      expect(fetchSpy).toHaveBeenCalledTimes(1);
    });
    await new Promise((resolve) => setTimeout(resolve, 25));
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  it("captures global window error and unhandledrejection events and cleans up", () => {
    const teardown = installGlobalErrorListeners();
    try {
      window.dispatchEvent(
        new ErrorEvent("error", {
          message: "Boom with ghp_leakedGlobalToken123",
          filename: "app.tsx",
          lineno: 12,
          colno: 4,
        }),
      );

      const logs = getBufferedLogs();
      expect(logs[0]?.component).toBe("window");
      expect(logs[0]?.level).toBe("error");
      expect(logs[0]?.message).not.toContain("ghp_leakedGlobalToken123");
      expect(logs[0]?.message).toContain("[REDACTED]");

      // jsdom does not ship PromiseRejectionEvent globally; construct an Event with `reason`.
      const rejEvent = new Event("unhandledrejection");
      Object.defineProperty(rejEvent, "reason", {
        value: new Error("Rejected Bearer secretjwt999"),
      });
      window.dispatchEvent(rejEvent);

      const afterRej = getBufferedLogs();
      expect(afterRej[0]?.component).toBe("promise");
      expect(afterRej[0]?.level).toBe("error");
      expect(afterRej[0]?.message).not.toContain("secretjwt999");
      expect(afterRej[0]?.message).toContain("[REDACTED]");
    } finally {
      teardown();
    }

    const countBefore = getBufferedLogs().length;
    window.dispatchEvent(new ErrorEvent("error", { message: "after teardown" }));
    expect(getBufferedLogs()).toHaveLength(countBefore);
  });

  it("filters, refreshes, and exports redacted diagnostic bundle in SettingsPage", async () => {
    const user = userEvent.setup();
    const initialLogs: LogListResponse = {
      log_dir: "/home/user/.coranto/logs",
      log_level: "info",
      log_format: "json",
      total_retained: 2,
      entries: [
        {
          timestamp_unix_ms: 1700000002000,
          level: "error",
          source: "frontend",
          component: "api",
          message: "sync request failed",
          fields: { api_key: "[REDACTED]", status: "502" },
        },
        {
          timestamp_unix_ms: 1700000001000,
          level: "info",
          source: "corantod",
          component: "http",
          message: "http request completed",
          fields: { request_id: "req-00000001" },
        },
      ],
    };

    const filteredLogs: LogListResponse = {
      ...initialLogs,
      entries: [initialLogs.entries[0]!],
    };

    const exportBundle: DiagnosticLogBundleDto = {
      exported_at: 1700000003000,
      daemon_version: "0.1.0",
      api_version: "v1",
      log_level: "info",
      log_format: "json",
      redacted: true,
      entries: initialLogs.entries,
    };

    const requestedUrls: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      requestedUrls.push(url);
      if (url === "/api/v1/logs/export") {
        return jsonResponse(exportBundle);
      }
      if (url.startsWith("/api/v1/logs")) {
        if (url.includes("level=error") && url.includes("q=sync")) {
          return jsonResponse(filteredLogs);
        }
        return jsonResponse(initialLogs);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const createObjectUrlMock = vi.fn().mockReturnValue("blob:diagnostics-test");
    const revokeObjectUrlMock = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      value: createObjectUrlMock,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      value: revokeObjectUrlMock,
      configurable: true,
      writable: true,
    });
    const clickSpy = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(() => {});

    renderWithQuery(
      <SettingsPage
        repos={[]}
        subscriptions={[]}
        onCreateRepo={vi.fn().mockResolvedValue(undefined)}
        onDeleteRepo={vi.fn().mockResolvedValue(undefined)}
        onSyncRepo={vi.fn().mockResolvedValue(undefined)}
        onCreateSubscription={vi.fn().mockResolvedValue(undefined)}
        onToggleSubscription={vi.fn().mockResolvedValue(undefined)}
        onDeleteSubscription={vi.fn().mockResolvedValue(undefined)}
        onExportJson={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    const table = await screen.findByRole("table", { name: "运行日志列表" });
    expect(within(table).getByText("sync request failed")).toBeInTheDocument();
    expect(within(table).getByText("frontend")).toBeInTheDocument();
    expect(within(table).getByText("corantod")).toBeInTheDocument();
    expect(within(table).getByText("api_key=[REDACTED]")).toBeInTheDocument();

    // Filter by level and search text.
    await user.selectOptions(screen.getByLabelText("日志级别筛选"), "error");
    await user.type(screen.getByLabelText("搜索日志"), "sync");

    await waitFor(() => {
      expect(
        requestedUrls.some(
          (u) => u.includes("level=error") && u.includes("q=sync"),
        ),
      ).toBe(true);
    });
    expect(within(table).queryByText("http request completed")).not.toBeInTheDocument();

    // Manual refresh.
    const countBeforeRefresh = requestedUrls.filter((u) =>
      u.startsWith("/api/v1/logs?"),
    ).length;
    await user.click(screen.getByRole("button", { name: "刷新日志" }));
    await waitFor(() => {
      const countAfter = requestedUrls.filter((u) =>
        u.startsWith("/api/v1/logs?"),
      ).length;
      expect(countAfter).toBeGreaterThan(countBeforeRefresh);
    });

    // Export redacted diagnostic bundle.
    await user.click(screen.getByRole("button", { name: "导出脱敏诊断包" }));
    await waitFor(() => {
      expect(requestedUrls).toContain("/api/v1/logs/export");
      expect(createObjectUrlMock).toHaveBeenCalledTimes(1);
      expect(clickSpy).toHaveBeenCalledTimes(1);
      expect(revokeObjectUrlMock).toHaveBeenCalledTimes(1);
    });
  });
});
