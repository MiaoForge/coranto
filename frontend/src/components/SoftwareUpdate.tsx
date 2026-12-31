import { createContext, useContext, useState, type ReactNode } from "react";
import { useQuery, useQueryClient, useMutation } from "@tanstack/react-query";
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { CircleArrowUp, LoaderCircle, RefreshCw } from "lucide-react";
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
function useUpdate(enabled: boolean) {
  const client = useQueryClient();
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
    channel.onmessage = (value) => setProgress((old) => old === null ? null : value);
    try {
      await invoke("download_update", {
        version: data.latest,
        progress: channel,
      });
      setReady(data.latest);
    } catch (e) {
      if (e !== "cancelled")
        setError(
          e === "signature" || e === "missing"
            ? tr("签名或校验失败，已阻止安装")
            : tr("下载失败，请重试"),
        );
    } finally {
      setProgress(null);
    }
  };
  const install = async () => {
    if (!ready || ready !== data?.latest || busy) return;
    if (Object.values(useBuffers.getState().tabs).some(dirty)) {
      setError(tr("请先保存工作台的改动"));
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
          setError(tr("请手动重启"));
          return;
        }
      }
      setInstalling(false);
      setError(
        e instanceof CorantoApiError && e.code === "update_busy"
          ? tr("请先结束运行中的任务和终端")
          : e === "restart"
            ? tr("安装完成，请手动重启")
            : e === "signature"
              ? tr("签名或校验失败，已阻止安装")
              : tr("备份或安装失败，请重试"),
      );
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
export function UpdateRail() {
  const u = useContext(Context);
  const open = useUiStore((s) => s.openSettings);
  if (!u?.available) return null;
  const label = tr("发现新版本") + " v" + u.data?.latest;
  return (
    <button
      className="rail-btn"
      title={label}
      aria-label={label}
      onClick={() => {
        open("general");
        requestAnimationFrame(() =>
          document
            .getElementById("software-update")
            ?.scrollIntoView?.({ block: "nearest" }),
        );
      }}
    >
      {u.busy ? (
        <LoaderCircle size={17} className="animate-spin text-blue-600" />
      ) : (
        <CircleArrowUp size={18} className="text-blue-600" />
      )}
    </button>
  );
}
export function UpdateSettings() {
  const u = useContext(Context);
  if (!u?.prefs) return null;
  const { data, prefs } = u;
  const skipped = data && prefs.skipped === data.latest;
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
        <SettingCard className="px-4 py-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div aria-live="polite">
              <div className="text-ui font-semibold">
                Coranto {data && "v" + data.current}
                {u.available ? (
                  <span className="ml-2 text-blue-600">→ v{data?.latest}</span>
                ) : (
                  data &&
                  !u.error && (
                    <span className="ml-2 font-normal text-ui-sm text-slate-500">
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
            <div className="mt-3 border-t border-black/5 pt-3 text-ui-sm">
              {data.notes && (
                <details>
                  <summary className="cursor-pointer">{tr("更新说明")}</summary>
                  <div className="mt-2 max-h-48 overflow-auto whitespace-pre-wrap break-words text-slate-600">
                    {data.notes}
                  </div>
                </details>
              )}
              <div className="mt-2 flex flex-wrap items-center gap-2">
                {u.desktop && data.signed ? (
                  u.progress !== null ? (
                    <>
                      <progress
                        className="h-2 flex-1"
                        max={100}
                        value={u.progress}
                      />
                      {u.progress === 100
                        ? tr("正在验证签名")
                        : u.progress + "%"}
                      <button
                        className={SETTING_BTN_GHOST}
                        onClick={() => void invoke("cancel_update")}
                      >
                        {tr("取消")}
                      </button>
                    </>
                  ) : (
                    <button
                      className={SETTING_BTN_PRIMARY}
                      disabled={u.busy || u.checking}
                      onClick={u.ready ? u.install : u.download}
                    >
                      {u.installing
                        ? tr("正在安装")
                        : u.ready
                          ? tr("安装并重启")
                          : tr("下载更新")}
                    </button>
                  )
                ) : (
                  <>
                    {u.desktop && (
                      <span>{tr("此版本缺少签名，无法自动安装")}</span>
                    )}
                    <a
                      className="text-blue-600"
                      target="_blank"
                      rel="noreferrer"
                      href={
                        "https://github.com/MiaoForge/coranto/releases/tag/v" +
                        data.latest
                      }
                    >
                      {tr("查看发布页")} ↗
                    </a>
                  </>
                )}
                {!u.busy && (
                  <button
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
            <div role="alert" className="mt-2 text-ui-sm text-amber-700">
              {u.error}
            </div>
          )}
        </SettingCard>
      </SettingSection>
    </div>
  );
}
