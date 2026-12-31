import { tr } from "../i18n";
import { useEffect, useRef, useState } from "react";
import type { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { ChevronDown, ChevronRight, RotateCw, TerminalSquare, Trash2, X } from "lucide-react";
import { apiClient } from "../api/client";
import { buildPtyWebSocketUrl, parsePtyServerFrame } from "../api/ws";
import type { PtyClientFrame } from "../generated";
import { codeFontCss } from "../utils/typography";
import { useUiStore } from "../store/uiStore";

const PRESET_DIAGNOSTIC_COMMANDS: ReadonlyArray<{
  label: string;
  command: string;
}> = [
  { label: "git status", command: "git status" },
  { label: "git log -n 5 --oneline", command: "git log -n 5 --oneline" },
  { label: "git diff --stat", command: "git diff --stat" },
];

type TerminalConnectionState =
  | "idle"
  | "connecting"
  | "connected"
  | "exited"
  | "disconnected"
  | "error";

export interface EmbeddedTerminalProps {
  /** Optional directory relative to (or inside) the daemon's configured worktree root. */
  cwd?: string;
  /** Whether the terminal panel starts expanded. Defaults to `false`. */
  defaultExpanded?: boolean;
  /** Optional override invoked when the WebSocket closes with policy code 1008. */
  onAuthExpired?: () => void;
}

function sendFrame(socket: WebSocket | null, frame: PtyClientFrame): boolean {
  if (!socket || socket.readyState !== WebSocket.OPEN) {
    return false;
  }
  socket.send(JSON.stringify(frame));
  return true;
}

function statusMeta(
  state: TerminalConnectionState,
  exitLabel: string | null,
): { text: string; dotClass: string } {
  switch (state) {
    case "idle":
      return { text: tr("未连接"), dotClass: "bg-[#C7C7CC]" };
    case "connecting":
      return { text: tr("连接中…"), dotClass: "bg-[#FF9500]" };
    case "connected":
      return { text: tr("已连接"), dotClass: "bg-[#34C759]" };
    case "exited":
      return { text: exitLabel ?? tr("已退出"), dotClass: "bg-[#8E8E93]" };
    case "disconnected":
      return { text: tr("已断开"), dotClass: "bg-[#FF9500]" };
    case "error":
      return { text: tr("错误"), dotClass: "bg-[#FF3B30]" };
  }
}

export function EmbeddedTerminal({
  cwd,
  defaultExpanded = false,
  onAuthExpired,
}: EmbeddedTerminalProps) {
  const setAuthenticated = useUiStore((s) => s.setAuthenticated);

  const [expanded, setExpanded] = useState(defaultExpanded);
  const [connectNonce, setConnectNonce] = useState(0);
  const [connState, setConnState] = useState<TerminalConnectionState>("idle");
  const [resolvedCwd, setResolvedCwd] = useState<string | null>(null);
  const [exitLabel, setExitLabel] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const socketRef = useRef<WebSocket | null>(null);
  const terminalRef = useRef<Terminal | null>(null);

  const onAuthExpiredRef = useRef(onAuthExpired);
  useEffect(() => {
    onAuthExpiredRef.current = onAuthExpired;
  }, [onAuthExpired]);

  const setAuthenticatedRef = useRef(setAuthenticated);
  useEffect(() => {
    setAuthenticatedRef.current = setAuthenticated;
  }, [setAuthenticated]);

  useEffect(() => {
    if (!expanded) {
      setConnState("idle");
      setResolvedCwd(null);
      setExitLabel(null);
      setErrorMessage(null);
      return;
    }

    const container = containerRef.current;
    if (!container) {
      return;
    }

    let disposed = false;
    let lastCols = 0;
    let lastRows = 0;
    let teardown: (() => void) | null = null;

    setConnState("connecting");
    setResolvedCwd(null);
    setExitLabel(null);
    setErrorMessage(null);

    void Promise.all([import("@xterm/xterm"), import("@xterm/addon-fit")])
      .then(([{ Terminal: XTerm }, { FitAddon }]) => {
        if (disposed) {
          return;
        }

        const { codeFontSize, codeFontFamily } = useUiStore.getState().preferences;
        const terminal = new XTerm({
          cursorBlink: true,
          convertEol: false,
          fontSize: codeFontSize,
          fontFamily: codeFontCss(codeFontFamily),
          theme: {
            background: "#181A1F",
            foreground: "#E6E8EE",
            cursor: "#58A6FF",
            selectionBackground: "rgba(88, 166, 255, 0.28)",
          },
        });
        const fitAddon = new FitAddon();
        terminal.loadAddon(fitAddon);
        terminal.open(container);
        terminalRef.current = terminal;

        const tryFitAndNotify = (force: boolean) => {
          if (disposed) {
            return;
          }
          try {
            fitAddon.fit();
          } catch {
            // Ignore fit attempts before layout dimensions are ready.
            return;
          }
          const cols = terminal.cols;
          const rows = terminal.rows;
          if (cols >= 1 && rows >= 1 && (force || cols !== lastCols || rows !== lastRows)) {
            lastCols = cols;
            lastRows = rows;
            sendFrame(socketRef.current, {
              type: "resize",
              payload: { cols, rows },
            });
          }
        };

        try {
          fitAddon.fit();
        } catch {
          // Initial dimensions fall back to defaults until ResizeObserver fires.
        }
        const initialCols = terminal.cols >= 1 ? terminal.cols : 80;
        const initialRows = terminal.rows >= 1 ? terminal.rows : 24;
        lastCols = initialCols;
        lastRows = initialRows;

        const wsUrl = buildPtyWebSocketUrl({
          cwd,
          cols: initialCols,
          rows: initialRows,
        });
        let socket: WebSocket;
        try {
          socket = new WebSocket(wsUrl);
        } catch (err) {
          setConnState("error");
          setErrorMessage(err instanceof Error ? err.message : tr("无法建立终端连接"));
          terminal.dispose();
          terminalRef.current = null;
          return;
        }
        socketRef.current = socket;

        const dataDisposable = terminal.onData((data) => {
          if (disposed) {
            return;
          }
          sendFrame(socket, {
            type: "input",
            payload: { data },
          });
        });

        const handleOpen = () => {
          if (disposed) {
            return;
          }
          tryFitAndNotify(true);
        };

        const handleMessage = (event: MessageEvent) => {
          if (disposed || typeof event.data !== "string") {
            return;
          }
          const frame = parsePtyServerFrame(event.data);
          if (!frame) {
            return;
          }
          switch (frame.type) {
            case "ready":
              setConnState("connected");
              setResolvedCwd(frame.payload.cwd);
              setErrorMessage(null);
              tryFitAndNotify(false);
              break;
            case "output":
              terminal.write(frame.payload.data);
              break;
            case "exited": {
              const detail = frame.payload.signal
                ? tr("已退出 ({0})", frame.payload.signal)
                : frame.payload.exit_code !== undefined
                  ? tr("已退出 (code {0})", frame.payload.exit_code)
                  : tr("已退出");
              setExitLabel(detail);
              setConnState("exited");
              terminal.writeln(`\r\n[${detail}]`);
              break;
            }
            case "error":
              setConnState("error");
              setErrorMessage(`${frame.payload.code}: ${frame.payload.message}`);
              break;
          }
        };

        const handleClose = (closeEvent: CloseEvent) => {
          if (disposed) {
            return;
          }
          if (socketRef.current === socket) {
            socketRef.current = null;
          }
          if (closeEvent.code === 1008) {
            setConnState("error");
            setErrorMessage(tr("会话已过期，请重新登录工作台"));
            if (onAuthExpiredRef.current) {
              onAuthExpiredRef.current();
            } else {
              apiClient.setCsrfToken(null);
              setAuthenticatedRef.current(false);
            }
            return;
          }
          setConnState((prev) =>
            prev === "exited" || prev === "error" ? prev : "disconnected",
          );
        };

        const handleError = () => {
          if (disposed) {
            return;
          }
          setConnState((prev) =>
            prev === "exited" || prev === "error" ? prev : "error",
          );
          setErrorMessage((prev) => prev ?? tr("终端 WebSocket 连接异常"));
        };

        socket.addEventListener("open", handleOpen);
        socket.addEventListener("message", handleMessage);
        socket.addEventListener("close", handleClose);
        socket.addEventListener("error", handleError);

        const resizeObserver = new ResizeObserver(() => {
          tryFitAndNotify(false);
        });
        resizeObserver.observe(container);

        teardown = () => {
          resizeObserver.disconnect();
          dataDisposable.dispose();
          socket.removeEventListener("open", handleOpen);
          socket.removeEventListener("message", handleMessage);
          socket.removeEventListener("close", handleClose);
          socket.removeEventListener("error", handleError);
          if (socket.readyState === WebSocket.OPEN) {
            sendFrame(socket, { type: "close" });
            socket.close(1000, "terminal closed");
          } else if (socket.readyState === WebSocket.CONNECTING) {
            socket.close(1000, "terminal closed");
          }
          if (socketRef.current === socket) {
            socketRef.current = null;
          }
          terminal.dispose();
          if (terminalRef.current === terminal) {
            terminalRef.current = null;
          }
        };
      })
      .catch((err: unknown) => {
        if (disposed) {
          return;
        }
        setConnState("error");
        setErrorMessage(err instanceof Error ? err.message : tr("加载终端组件失败"));
      });

    return () => {
      disposed = true;
      teardown?.();
      teardown = null;
    };
  }, [expanded, connectNonce, cwd]);

  const handleRunPreset = (command: string) => {
    const sent = sendFrame(socketRef.current, {
      type: "input",
      payload: { data: `${command}\r` },
    });
    if (sent) {
      terminalRef.current?.focus();
    }
  };

  const handleClear = () => {
    terminalRef.current?.clear();
    terminalRef.current?.focus();
  };

  const handleReconnect = () => {
    setConnectNonce((n) => n + 1);
  };

  const handleClose = () => {
    setExpanded(false);
  };

  const badge = statusMeta(connState, exitLabel);
  const canSendInput = connState === "connected";

  return (
    <section
      aria-label={tr("内嵌 Worktree 调试终端")}
      className="rounded-[10px] bg-white border border-black/[0.08] overflow-hidden shadow-[0_1px_2px_rgba(15,23,42,0.03)]"
    >
      <div className="px-4 py-2.5 bg-[#FAFAFC] hairline-b flex items-center justify-between gap-3">
        <button
          type="button"
          aria-expanded={expanded}
          className="flex items-center gap-2 text-[13px] font-medium text-[#1D1D1F] hover:text-[#0071E3] transition-colors cursor-pointer min-w-0"
          onClick={() => setExpanded((prev) => !prev)}
        >
          {expanded ? (
            <ChevronDown className="w-4 h-4 text-[#86868B] shrink-0" />
          ) : (
            <ChevronRight className="w-4 h-4 text-[#86868B] shrink-0" />
          )}
          <TerminalSquare className="w-4 h-4 text-[#6E6E73] shrink-0" />
          <span className="truncate">{tr("Worktree 调试终端")}</span>
          <span className="inline-flex items-center gap-1.5 text-[11.5px] font-normal text-[#6E6E73] shrink-0">
            <span className={`w-1.5 h-1.5 rounded-full ${badge.dotClass}`} />
            {badge.text}
          </span>
        </button>

        <div className="flex items-center gap-1.5 shrink-0">
          {expanded && resolvedCwd && (
            <span
              title={resolvedCwd}
              className="hidden sm:inline font-mono-code text-[11px] text-[#86868B] bg-black/[0.035] px-2 py-0.5 rounded-[5px] max-w-[260px] truncate"
            >
              {resolvedCwd}
            </span>
          )}
          {expanded &&
            (connState === "exited" ||
              connState === "disconnected" ||
              connState === "error") && (
              <button
                type="button"
                className="inline-flex items-center gap-1 px-2 py-1 rounded-[6px] text-[11.5px] text-[#1D1D1F] hover:bg-black/[0.05] transition-colors cursor-pointer"
                onClick={handleReconnect}
              >
                <RotateCw className="w-3.5 h-3.5" />
                <span>{tr("重连")}</span>
              </button>
            )}
          {expanded && (
            <>
              <button
                type="button"
                aria-label={tr("清空终端输出")}
                title={tr("清空终端输出")}
                className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors cursor-pointer"
                onClick={handleClear}
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                aria-label={tr("关闭终端")}
                title={tr("关闭并终止终端会话")}
                className="p-1.5 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors cursor-pointer"
                onClick={handleClose}
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </>
          )}
        </div>
      </div>

      {expanded && (
        <div className="flex flex-col">
          <div className="px-4 py-2 bg-[#F7F7F9] hairline-b flex flex-wrap items-center gap-1.5">
            <span className="text-[11px] text-[#86868B] mr-1">{tr("诊断命令：")}</span>
            {PRESET_DIAGNOSTIC_COMMANDS.map((preset) => (
              <button
                key={preset.command}
                type="button"
                disabled={!canSendInput}
                className="font-mono-code text-[11.5px] px-2.5 py-1 rounded-[6px] bg-white border border-black/[0.08] text-[#1D1D1F] hover:border-[#0071E3]/40 hover:text-[#0058B3] disabled:opacity-45 disabled:cursor-not-allowed transition-colors cursor-pointer"
                onClick={() => handleRunPreset(preset.command)}
              >
                {preset.label}
              </button>
            ))}
          </div>

          {errorMessage && (
            <div
              role="alert"
              className="px-4 py-2 bg-[#FFF3F2] border-b border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
            >
              {errorMessage}
            </div>
          )}

          <div
            ref={containerRef}
            data-testid="xterm-container"
            className="h-[320px] w-full bg-[#181A1F] p-2 overflow-hidden"
          />
        </div>
      )}
    </section>
  );
}
