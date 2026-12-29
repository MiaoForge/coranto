import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsPage } from "../components/SettingsPage";
import { Toast } from "../components/Toast";
import { MAX_VISIBLE_TOASTS, useUiStore } from "../store/uiStore";

describe("Toast notification system", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useUiStore.setState({
      toasts: [],
      codeJumpNotice: null,
      settingsOpen: false,
      settingsSection: "repositories",
    });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("auto-dismisses info and success toasts with polite status semantics", () => {
    render(<Toast />);

    act(() => {
      useUiStore.getState().notifySuccess("已保存草稿");
      useUiStore.getState().notifyInfo("正在同步仓库");
    });

    const stack = screen.getByTestId("toast-stack");
    expect(stack.className).toContain("bottom-5");
    expect(stack.className).toContain("right-5");
    expect(stack.className).toContain("z-[60]");
    expect(stack.className).toContain("pointer-events-none");

    const statuses = screen.getAllByRole("status");
    expect(statuses).toHaveLength(2);
    for (const status of statuses) {
      expect(status).toHaveAttribute("aria-live", "polite");
      expect(status.className).toContain("pointer-events-auto");
    }

    // success auto-dismisses at 3000ms + 200ms fade.
    act(() => {
      vi.advanceTimersByTime(3250);
    });
    expect(screen.queryByText("已保存草稿")).not.toBeInTheDocument();
    expect(screen.getByText("正在同步仓库")).toBeInTheDocument();

    // info auto-dismisses at 3200ms + 200ms fade.
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expect(screen.queryByText("正在同步仓库")).not.toBeInTheDocument();
  });

  it("keeps warning and error toasts persistent until explicitly dismissed", () => {
    render(<Toast />);

    act(() => {
      useUiStore.getState().notifyWarning("未找到目标行");
      useUiStore.getState().notifyError("启动构建失败");
    });

    const alerts = screen.getAllByRole("alert");
    expect(alerts).toHaveLength(2);
    for (const alert of alerts) {
      expect(alert).toHaveAttribute("aria-live", "assertive");
      expect(alert.className).toContain("pointer-events-auto");
    }

    act(() => {
      vi.advanceTimersByTime(60_000);
    });
    expect(screen.getByText("未找到目标行")).toBeInTheDocument();
    expect(screen.getByText("启动构建失败")).toBeInTheDocument();

    const warningCard = screen.getByText("未找到目标行").closest('[role="alert"]');
    expect(warningCard).not.toBeNull();
    fireEvent.click(
      within(warningCard as HTMLElement).getByRole("button", { name: "关闭通知" }),
    );
    expect(screen.queryByText("未找到目标行")).not.toBeInTheDocument();
    expect(screen.getByText("启动构建失败")).toBeInTheDocument();

    const errorCard = screen.getByText("启动构建失败").closest('[role="alert"]');
    expect(errorCard).not.toBeNull();
    fireEvent.click(
      within(errorCard as HTMLElement).getByRole("button", { name: "关闭通知" }),
    );
    expect(screen.queryByText("启动构建失败")).not.toBeInTheDocument();
  });

  it("stacks concurrent toasts and prevents routine notices from evicting persistent alerts", () => {
    render(<Toast />);

    act(() => {
      useUiStore.getState().notifyError("持久化错误 1");
      useUiStore.getState().notifyWarning("持久化警告 2");
      for (let i = 1; i <= MAX_VISIBLE_TOASTS; i += 1) {
        useUiStore.getState().notifyInfo(`常规提示 ${i}`);
      }
    });

    expect(screen.getByText("持久化错误 1")).toBeInTheDocument();
    expect(screen.getByText("持久化警告 2")).toBeInTheDocument();
    expect(useUiStore.getState().toasts).toHaveLength(MAX_VISIBLE_TOASTS);
    expect(screen.queryByText("常规提示 1")).not.toBeInTheDocument();
    expect(screen.queryByText("常规提示 2")).not.toBeInTheDocument();
    expect(screen.getByText("常规提示 5")).toBeInTheDocument();
  });

  it("updates dedupeKey toasts in place and clears codeJumpNotice when dismissed", () => {
    render(<Toast />);

    act(() => {
      useUiStore.getState().pushToast({
        severity: "info",
        message: "正在同步…",
        dedupeKey: "sync",
      });
      useUiStore.getState().pushToast({
        severity: "error",
        message: "同步失败：网络超时",
        dedupeKey: "sync",
      });
      useUiStore.getState().setCodeJumpNotice("未在当前版本找到文件 foo.rs");
    });

    expect(screen.queryByText("正在同步…")).not.toBeInTheDocument();
    expect(screen.getByText("同步失败：网络超时")).toBeInTheDocument();
    expect(screen.getByText("未在当前版本找到文件 foo.rs")).toBeInTheDocument();

    // Sync failure stays persistent because dedupe update switched to error.
    act(() => {
      vi.advanceTimersByTime(10_000);
    });
    expect(screen.getByText("同步失败：网络超时")).toBeInTheDocument();

    const jumpCard = screen
      .getByText("未在当前版本找到文件 foo.rs")
      .closest('[role="alert"]');
    expect(jumpCard).not.toBeNull();
    fireEvent.click(
      within(jumpCard as HTMLElement).getByRole("button", { name: "关闭通知" }),
    );
    expect(useUiStore.getState().codeJumpNotice).toBeNull();
  });

  it("routes SettingsPage validation errors to a persistent bottom-right alert toast", () => {
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    useUiStore.setState({ settingsOpen: true, settingsSection: "subscriptions" });
    render(
      <QueryClientProvider client={queryClient}>
        <SettingsPage
          repos={[
            {
              id: "repo-1",
              slug: "torvalds/linux",
              display_name: "Linux",
              protocol: "github_pr",
              created_at: 1,
              updated_at: 1,
            },
          ]}
          subscriptions={[]}
          onCreateRepo={vi.fn()}
          onDeleteRepo={vi.fn()}
          onSyncRepo={vi.fn()}
          onCreateSubscription={vi.fn()}
          onToggleSubscription={vi.fn()}
          onDeleteSubscription={vi.fn()}
          onExportJson={vi.fn()}
        />
        <Toast />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "添加订阅" }));

    const stack = screen.getByTestId("toast-stack");
    const alert = within(stack).getByRole("alert");
    expect(alert).toHaveTextContent("请选择仓库并填写订阅查询规则");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
  });
});
