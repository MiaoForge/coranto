import { createContext, useContext, useState, type ReactNode } from "react";
import { useQuery, useQueryClient, useMutation } from "@tanstack/react-query";
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import {
  CircleArrowUp,
  Download,
  ExternalLink,
  LoaderCircle,
  RefreshCw,
  RotateCw,
  Sparkles,
} from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { apiClient, CorantoApiError } from "../api/client";
import { tr } from "../i18n";
import { dirty, useBuffers } from "../store/sourceBuffers";
import { useUiStore } from "../store/uiStore";
import {
  SettingCard,
  SettingSection,
  SettingSwitch,
  SETTING_BTN_SECONDARY,
  SETTING_BTN_PRIMARY,
  SETTING_BTN_GHOST,
} from "./settings/SettingsPrimitives";

const interval = 6 * 3600_000;
const key = ["software-update"];
type Preferences = { auto: boolean; skipped: string };
function webPrefs() {
  try {
    return {
      auto: localStorage.getItem("updates.auto") !== "false",
      skipped: localStorage.getItem("updates.skipped") ?? "",
    };
  } catch {
    return { auto: true, skipped: "" };
  }
}

function CircularProgressIcon({ percent }: { percent: number }) {
  const clamped = Math.max(0, Math.min(100, percent));
  const radius = 8;
  const circumference = 2 * Math.PI * radius;
  const offset = circumference * (1 - clamped / 100);
  return (
    <svg
      width="20"
      height="20"
      viewBox="0 0 20 20"
      aria-hidden="true"
      className="text-blue-600"
    >
      <circle
        cx="10"
        cy="10"
        r={radius}
        fill="none"
        stroke="currentColor"
        strokeOpacity="0.18"
        strokeWidth="2.2"
      />
      <circle
        cx="10"
        cy="10"
        r={radius}
        fill="none"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
        strokeDasharray={circumference}
        strokeDashoffset={offset}
        transform="rotate(-90 10 10)"
        className="transition-[stroke-dashoffset] duration-150 ease-out"
      />
    </svg>
  );
}

function useUpdate(enabled: boolean) {
  const client = useQueryClient();
  const notifyError = useUiStore((s) => s.notifyError);
  const prefs = useQuery({
    queryKey: ["update-preferences"],
    queryFn: async () =>
      isTauri()
        ? invoke<Preferences>("update_preferences").catch(webPrefs)
        : webPrefs(),
    staleTime: Infinity,
  });
  const desktop = useQuery({
    queryKey: ["update-supported"],
    queryFn: async () =>
      isTauri() && invoke<boolean>("update_supported").catch(() => false),
    staleTime: Infinity,
  });
  const [progress, setProgress] = useState<number | null>(null);
  const [ready, setReady] = useState("");
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState("");
  const busy = progress !== null || installing;
  const save = async (value: Preferences) => {
    try {
      if (desktop.data) await invoke("update_preferences", { prefs: value });
      else {
        localStorage.setItem("updates.auto", String(value.auto));
        localStorage.setItem("updates.skipped", value.skipped);
      }
      client.setQueryData(["update-preferences"], value);
    } catch {
      setError(tr("无法保存更新偏好"));
    }
  };
  const query = useQuery({
    queryKey: key,
    queryFn: () => apiClient.checkUpdate(false),
    enabled: enabled && !!prefs.data?.auto && !busy,
    staleTime: interval,
    retry: false,
    refetchInterval: ({ state }) =>
      state.error || state.data?.stale
        ? 900_000
        : Math.max(
            60_000,
            Math.min(
              interval,
              (state.data?.checked_at ?? 0) * 1000 + interval - Date.now(),
            ),
          ),
    refetchIntervalInBackground: true,
  });
  const manual = useMutation({
    mutationFn: () => apiClient.checkUpdate(true),
    onMutate: () => setError(""),
    onSuccess: async (data) => {
      client.setQueryData(key, data);
      if (prefs.data?.skipped === data.latest)
        await save({ ...prefs.data, skipped: "" });
    },
    onError: () => setError(tr("检查更新失败")),
  });
  const data = query.data;
  const available =
    !!data &&
    data.latest.localeCompare(data.current, "en", { numeric: true }) > 0 &&
    prefs.data?.skipped !== data.latest;
  const download = async () => {
    if (!data?.signed || !available || busy) return;
    setError("");
    setProgress(0);
    const channel = new Channel<number>();
    channel.onmessage = (value) =>
      setProgress((old) => (old === null ? null : value));
    try {
      await invoke("download_update", {
        version: data.latest,
        progress: channel,
      });
      setReady(data.latest);
    } catch (e) {
      if (e !== "cancelled") {
        const message =
          e === "signature" || e === "missing"
            ? tr("签名或校验失败，已阻止安装")
            : tr("下载失败，请重试");
        setError(message);
        notifyError(message);
      }
    } finally {
      setProgress(null);
    }
  };
  const install = async () => {
    if (!ready || ready !== data?.latest || busy) return;
    if (Object.values(useBuffers.getState().tabs).some(dirty)) {
      const message = tr("请先保存工作台的改动");
      setError(message);
      notifyError(message);
      return;
    }
    setInstalling(true);
    setError("");
    let ticket: string | undefined;
    try {
      ticket = await apiClient.prepareUpdate();
      await invoke("install_update", { version: ready });
    } catch (e) {
      // A failed relaunch happens after the old daemon has already stopped.
      if (ticket && e !== "restart") {
        try {
          await apiClient.cancelUpdate(ticket);
        } catch {
          setInstalling(false);
          const message = tr("请手动重启");
          setError(message);
          notifyError(message);
          return;
        }
      }
      setInstalling(false);
      const message =
        e instanceof CorantoApiError && e.code === "update_busy"
          ? tr("请先结束运行中的任务和终端")
          : e === "restart"
            ? tr("安装完成，请手动重启")
            : e === "signature"
              ? tr("签名或校验失败，已阻止安装")
              : tr("备份或安装失败，请重试");
      setError(message);
      notifyError(message);
    }
  };
  return {
    data,
    available,
    prefs: prefs.data,
    save,
    desktop: desktop.data,
    progress,
    busy,
    installing,
    download,
    install,
    ready: ready === data?.latest,
    check: manual.mutate,
    checking: query.isFetching || manual.isPending,
    error: error || (query.isError || data?.stale ? tr("检查更新失败") : ""),
  };
}
const Context = createContext<ReturnType<typeof useUpdate> | null>(null);
export function UpdateProvider({
  enabled,
  children,
}: {
  enabled: boolean;
  children: ReactNode;
}) {
  return (
    <Context.Provider value={useUpdate(enabled)}>{children}</Context.Provider>
  );
}
export function UpdateDot() {
  const u = useContext(Context);
  return u?.available ? (
    <span className="absolute right-1 top-1 size-2 rounded-full bg-blue-600 ring-2 ring-white" />
  ) : null;
}
export function UpdateNavBadge() {
  const u = useContext(Context);
  return u?.available ? (
    <span
      aria-hidden="true"
      className="ml-auto size-2 shrink-0 rounded-full bg-blue-600"
    />
  ) : null;
}
export function UpdateRail() {
  const u = useContext(Context);
  const open = useUiStore((s) => s.openSettings);
  if (!u?.available) return null;
  const openUpdateSettings = () => {
    open("updates");
  };
  const canAutoInstall = Boolean(u.desktop && u.data?.signed);
  const version = u.data?.latest ?? "";

  if (u.installing) {
    const label = `${tr("正在安装")} v${version}`;
    return (
      <button
        type="button"
        className="rail-btn"
        title={label}
        aria-label={label}
        onClick={openUpdateSettings}
      >
        <LoaderCircle size={17} className="animate-spin text-blue-600" />
      </button>
    );
  }

  if (u.progress !== null) {
    const label =
      u.progress === 100
        ? tr("正在验证签名")
        : `${tr("正在下载更新")} v${version} (${u.progress}%)`;
    return (
      <button
        type="button"
        className="rail-btn"
        title={label}
        aria-label={label}
        onClick={openUpdateSettings}
      >
        <CircularProgressIcon percent={u.progress} />
      </button>
    );
  }

  if (u.ready && canAutoInstall) {
    const label = `${tr("安装并重启")} v${version}`;
    return (
      <button
        type="button"
        className="rail-btn !text-[#1A7F37] hover:!bg-[#34C759]/15"
        title={tr("v{0} 已就绪，点击安装并重启", version)}
        aria-label={label}
        onClick={() => void u.install()}
      >
        <RotateCw size={17} />
      </button>
    );
  }

  const label = tr("发现新版本") + " v" + version;
  return (
    <button
      type="button"
      className="rail-btn"
      title={
        canAutoInstall ? `${label} · ${tr("点击下载更新")}` : label
      }
      aria-label={label}
      onClick={() => {
        if (canAutoInstall) {
          void u.download();
        } else {
          openUpdateSettings();
        }
      }}
    >
      <CircleArrowUp size={18} className="text-blue-600" />
    </button>
  );
}

export function UpdateSettings() {
  const u = useContext(Context);
  if (!u?.prefs) return null;
  const { data, prefs } = u;
  const skipped = data && prefs.skipped === data.latest;
  const canAutoInstall = Boolean(u.desktop && data?.signed);

  return (
    <div id="software-update">
      <SettingSection
        title={tr("软件更新")}
        action={
          <div className="flex items-center gap-2 text-ui-xs text-slate-500">
            {tr("自动检查更新")}
            <SettingSwitch
              checked={prefs.auto}
              label={tr("自动检查更新")}
              onChange={(auto) => void u.save({ ...prefs, auto })}
            />
          </div>
        }
      >
        <SettingCard className="overflow-hidden">
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5">
            <div className="min-w-0" aria-live="polite">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-ui font-semibold text-[#1D1D1F]">
                  Coranto {data && "v" + data.current}
                </span>
                {u.available ? (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[#0071E3]/[0.10] ring-1 ring-inset ring-[#0071E3]/20 px-2 py-0.5 text-ui-meta font-semibold text-[#0058B3]">
                    <Sparkles className="w-3 h-3" />→ v{data?.latest}
                  </span>
                ) : (
                  data &&
                  !u.error && (
                    <span
                      className={`inline-flex items-center rounded-full px-2 py-0.5 text-ui-meta font-medium ${
                        skipped
                          ? "bg-slate-100 text-slate-600"
                          : "bg-[#34C759]/12 text-[#1A7F37]"
                      }`}
                    >
                      {skipped ? tr("已跳过此版本") : tr("已是最新版本")}
                    </span>
                  )
                )}
              </div>
              {data && (
                <div className="mt-1 text-ui-xs text-slate-500">
                  {tr("上次检查")} ·{" "}
                  {new Date(data.checked_at * 1000).toLocaleString()}
                </div>
              )}
            </div>
            <button
              type="button"
              className={SETTING_BTN_SECONDARY}
              disabled={u.checking || u.busy}
              onClick={() => u.check()}
            >
              <RefreshCw
                size={13}
                className={u.checking ? "animate-spin" : ""}
              />
              {tr("检查更新")}
            </button>
          </div>

          {u.available && data && (
            <div className="border-t border-black/[0.06] bg-[#FAFAFC]/70 px-4 py-3.5 space-y-3 text-ui-sm">
              <div className="flex flex-wrap items-center gap-2">
                {canAutoInstall ? (
                  u.progress !== null ? (
                    <div className="flex flex-1 min-w-[220px] items-center gap-2.5">
                      <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-black/[0.08]">
                        <div
                          role="progressbar"
                          aria-valuenow={u.progress}
                          aria-valuemin={0}
                          aria-valuemax={100}
                          className="h-full rounded-full bg-[#0071E3] transition-[width] duration-150 ease-out"
                          style={{ width: `${u.progress}%` }}
                        />
                      </div>
                      <span className="shrink-0 text-ui-xs font-medium text-[#0058B3] tabular-nums">
                        {u.progress === 100
                          ? tr("正在验证签名")
                          : `${u.progress}%`}
                      </span>
                      <button
                        type="button"
                        className={SETTING_BTN_GHOST}
                        onClick={() => void invoke("cancel_update")}
                      >
                        {tr("取消")}
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className={SETTING_BTN_PRIMARY}
                      disabled={u.busy || u.checking}
                      onClick={u.ready ? u.install : u.download}
                    >
                      {u.installing ? (
                        <LoaderCircle size={14} className="animate-spin" />
                      ) : u.ready ? (
                        <RotateCw size={14} />
                      ) : (
                        <Download size={14} />
                      )}
                      {u.installing
                        ? tr("正在安装")
                        : u.ready
                          ? tr("安装并重启")
                          : tr("下载更新")}
                    </button>
                  )
                ) : (
                  u.desktop && (
                    <span className="text-ui-xs text-amber-700">
                      {tr("此版本缺少签名，无法自动安装")}
                    </span>
                  )
                )}

                <a
                  className={SETTING_BTN_SECONDARY}
                  target="_blank"
                  rel="noreferrer"
                  href={
                    "https://github.com/MiaoForge/coranto/releases/tag/v" +
                    data.latest
                  }
                >
                  {tr("查看发布页")}
                  <ExternalLink size={12} />
                </a>

                {!u.busy && (
                  <button
                    type="button"
                    className={SETTING_BTN_GHOST}
                    onClick={() =>
                      void u.save({ ...prefs, skipped: data.latest })
                    }
                  >
                    {tr("跳过此版本")}
                  </button>
                )}
              </div>
            </div>
          )}

          {u.error && (
            <div
              role="alert"
              className="border-t border-amber-200/70 bg-amber-50/70 px-4 py-2 text-ui-sm text-amber-800"
            >
              {u.error}
            </div>
          )}
        </SettingCard>
      </SettingSection>

      {u.available && data?.notes && (
        <div className="mt-4">
          <SettingSection title={tr("更新说明")}>
            <SettingCard>
              <div className="max-h-[460px] overflow-y-auto px-5 py-4 text-[13px] leading-[1.65] text-[#424245] space-y-2.5 [&_h1]:text-[15px] [&_h1]:font-semibold [&_h1]:text-[#1D1D1F] [&_h1]:mb-1.5 [&_h2]:text-[13.5px] [&_h2]:font-semibold [&_h2]:text-[#1D1D1F] [&_h2]:mt-4 [&_h2]:mb-1.5 [&_ul]:list-disc [&_ul]:pl-5 [&_ul]:space-y-1 [&_code]:rounded [&_code]:bg-black/[0.05] [&_code]:px-1.5 [&_code]:py-0.5 [&_code]:font-mono-code [&_code]:text-[12px] [&_a]:text-[#0058B3] [&_a]:hover:underline [&_strong]:font-semibold [&_strong]:text-[#1D1D1F]">
                <ReactMarkdown
                  remarkPlugins={[remarkGfm]}
                  components={{
                    a: ({ href, children }) => (
                      <a href={href} target="_blank" rel="noreferrer">
                        {children}
                      </a>
                    ),
                  }}
                >
                  {data.notes}
                </ReactMarkdown>
              </div>
            </SettingCard>
          </SettingSection>
        </div>
      )}
    </div>
  );
}
