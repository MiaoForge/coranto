import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PtyClientFrame } from "../generated";

const mockTerminalState = vi.hoisted(() => ({
  written: [] as string[],
  cleared: 0,
  disposed: 0,
  focused: 0,
  opened: 0,
  cols: 92,
  rows: 28,
  dataListeners: [] as Array<(data: string) => void>,
  fitCalls: 0,
  reset() {
    this.written = [];
    this.cleared = 0;
    this.disposed = 0;
    this.focused = 0;
    this.opened = 0;
    this.cols = 92;
    this.rows = 28;
    this.dataListeners = [];
    this.fitCalls = 0;
  },
}));

vi.mock("@xterm/xterm", () => {
  class MockTerminal {
    cols = mockTerminalState.cols;
    rows = mockTerminalState.rows;
    loadAddon() {}
    open() {
      mockTerminalState.opened += 1;
    }
    write(data: string) {
      mockTerminalState.written.push(data);
    }
    writeln(data: string) {
      mockTerminalState.written.push(`${data}\n`);
    }
    clear() {
      mockTerminalState.cleared += 1;
    }
    focus() {
      mockTerminalState.focused += 1;
    }
    onData(listener: (data: string) => void) {
      mockTerminalState.dataListeners.push(listener);
      return {
        dispose: () => {
          mockTerminalState.dataListeners = mockTerminalState.dataListeners.filter(
            (fn) => fn !== listener,
          );
        },
      };
    }
    dispose() {
      mockTerminalState.disposed += 1;
    }
  }
  return { Terminal: MockTerminal };
});

vi.mock("@xterm/addon-fit", () => {
  class MockFitAddon {
    fit() {
      mockTerminalState.fitCalls += 1;
    }
  }
  return { FitAddon: MockFitAddon };
});

import { EmbeddedTerminal } from "../components/EmbeddedTerminal";

type WsListener = (event: Event) => void;

class MockPtyWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  static instances: MockPtyWebSocket[] = [];

  readonly url: string;
  readyState = MockPtyWebSocket.CONNECTING;
  sent: PtyClientFrame[] = [];
  closedWith: { code?: number; reason?: string } | null = null;
  private listeners = new Map<string, Set<WsListener>>();

  constructor(url: string) {
    this.url = url;
    MockPtyWebSocket.instances.push(this);
  }

  addEventListener(name: string, listener: EventListenerOrEventListenerObject) {
    if (typeof listener !== "function") {
      return;
    }
    let set = this.listeners.get(name);
    if (!set) {
      set = new Set();
      this.listeners.set(name, set);
    }
    set.add(listener as WsListener);
  }

  removeEventListener(name: string, listener: EventListenerOrEventListenerObject) {
    if (typeof listener !== "function") {
      return;
    }
    this.listeners.get(name)?.delete(listener as WsListener);
  }

  send(data: string) {
    this.sent.push(JSON.parse(data) as PtyClientFrame);
  }

  close(code?: number, reason?: string) {
    this.readyState = MockPtyWebSocket.CLOSED;
    this.closedWith = { code, reason };
  }

  emitOpen() {
    this.readyState = MockPtyWebSocket.OPEN;
    for (const fn of this.listeners.get("open") ?? []) {
      fn(new Event("open"));
    }
  }

  emitText(payload: unknown) {
    const raw = typeof payload === "string" ? payload : JSON.stringify(payload);
    for (const fn of this.listeners.get("message") ?? []) {
      fn(new MessageEvent("message", { data: raw }));
    }
  }

  emitClose(code: number) {
    this.readyState = MockPtyWebSocket.CLOSED;
    for (const fn of this.listeners.get("close") ?? []) {
      fn(new CloseEvent("close", { code }));
    }
  }
}

describe("EmbeddedTerminal", () => {
  beforeEach(() => {
    mockTerminalState.reset();
    MockPtyWebSocket.instances = [];
    vi.stubGlobal("WebSocket", MockPtyWebSocket);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("stays collapsed by default, connects on expand, runs preset chips, and closes cleanly", async () => {
    const user = userEvent.setup();
    const { unmount } = render(<EmbeddedTerminal cwd="linux/item-1" />);

    expect(MockPtyWebSocket.instances).toHaveLength(0);
    expect(screen.getByText("未连接")).toBeInTheDocument();

    // Expand terminal panel.
    await user.click(screen.getByRole("button", { name: /Worktree 调试终端/ }));
    await waitFor(() => {
      expect(MockPtyWebSocket.instances).toHaveLength(1);
    });
    const ws = MockPtyWebSocket.instances[0]!;
    expect(ws.url).toContain("/api/v1/pty/ws?");
    expect(ws.url).toContain("cwd=linux%2Fitem-1");
    expect(mockTerminalState.opened).toBe(1);

    // Preset chips are disabled until `ready`.
    expect(screen.getByRole("button", { name: "git status" })).toBeDisabled();

    act(() => {
      ws.emitOpen();
      ws.emitText({
        type: "ready",
        payload: {
          session_id: "sess-1",
          cwd: "/home/dev/.coranto/wt/linux/item-1",
          cols: 92,
          rows: 28,
        },
      });
    });

    expect(screen.getByText("已连接")).toBeInTheDocument();
    expect(
      screen.getByText("/home/dev/.coranto/wt/linux/item-1"),
    ).toBeInTheDocument();
    expect(ws.sent[0]).toEqual({
      type: "resize",
      payload: { cols: 92, rows: 28 },
    });

    // Malformed frames are ignored safely.
    act(() => {
      ws.emitText("not-json");
      ws.emitText({ type: "output", payload: { data: 123 } });
      ws.emitText({ type: "output", payload: { data: "hello worktree\r\n" } });
    });
    expect(mockTerminalState.written).toEqual(["hello worktree\r\n"]);

    // Click preset diagnostic command chips.
    await user.click(screen.getByRole("button", { name: "git status" }));
    await user.click(screen.getByRole("button", { name: "git diff --stat" }));
    expect(ws.sent).toContainEqual({
      type: "input",
      payload: { data: "git status\r" },
    });
    expect(ws.sent).toContainEqual({
      type: "input",
      payload: { data: "git diff --stat\r" },
    });
    expect(mockTerminalState.focused).toBeGreaterThanOrEqual(2);

    // Clear terminal output.
    await user.click(screen.getByRole("button", { name: "清空终端输出" }));
    expect(mockTerminalState.cleared).toBe(1);

    // Collapse sends explicit `close` frame and disposes terminal.
    await user.click(screen.getByRole("button", { name: "关闭终端" }));
    expect(ws.sent).toContainEqual({ type: "close" });
    expect(ws.closedWith?.code).toBe(1000);
    expect(mockTerminalState.disposed).toBe(1);

    // Re-expand and unmount tears down cleanly.
    await user.click(screen.getByRole("button", { name: /Worktree 调试终端/ }));
    await waitFor(() => {
      expect(MockPtyWebSocket.instances).toHaveLength(2);
    });
    const ws2 = MockPtyWebSocket.instances[1]!;
    act(() => {
      ws2.emitOpen();
    });
    unmount();
    expect(ws2.sent).toContainEqual({ type: "close" });
    expect(mockTerminalState.disposed).toBe(2);
  });

  it("displays error frames, handles exit state, and triggers onAuthExpired on close 1008", async () => {
    const onAuthExpired = vi.fn();
    render(<EmbeddedTerminal defaultExpanded onAuthExpired={onAuthExpired} />);

    await waitFor(() => {
      expect(MockPtyWebSocket.instances).toHaveLength(1);
    });
    const ws = MockPtyWebSocket.instances[0]!;
    act(() => {
      ws.emitOpen();
      ws.emitText({
        type: "error",
        payload: { code: "invalid_cwd", message: "path escapes root" },
      });
    });

    expect(screen.getByRole("alert")).toHaveTextContent(
      "invalid_cwd: path escapes root",
    );
    expect(screen.getByRole("button", { name: "重连" })).toBeInTheDocument();

    act(() => {
      ws.emitText({
        type: "exited",
        payload: { exit_code: 0 },
      });
    });
    expect(screen.getByText("已退出 (code 0)")).toBeInTheDocument();

    act(() => {
      ws.emitClose(1008);
    });
    expect(onAuthExpired).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alert")).toHaveTextContent("会话已过期");
  });

  it("does not reconnect when onAuthExpired callback identity changes", async () => {
    const firstHandler = vi.fn();
    const secondHandler = vi.fn();
    const { rerender } = render(
      <EmbeddedTerminal defaultExpanded onAuthExpired={firstHandler} />,
    );

    await waitFor(() => {
      expect(MockPtyWebSocket.instances).toHaveLength(1);
    });
    const ws = MockPtyWebSocket.instances[0]!;
    act(() => {
      ws.emitOpen();
    });

    rerender(<EmbeddedTerminal defaultExpanded onAuthExpired={secondHandler} />);
    expect(MockPtyWebSocket.instances).toHaveLength(1);
    expect(ws.closedWith).toBeNull();

    act(() => {
      ws.emitClose(1008);
    });
    expect(firstHandler).not.toHaveBeenCalled();
    expect(secondHandler).toHaveBeenCalledTimes(1);
  });
});
