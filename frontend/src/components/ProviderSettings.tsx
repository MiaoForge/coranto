import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  CircleAlert,
  LoaderCircle,
  PlugZap,
  RefreshCw,
  Star,
  Terminal,
} from "lucide-react";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { useProviderCatalog } from "../api/providerCatalog";
import type {
  AgentModelDto,
  AgentModelSelection,
  AgentProvidersResponse,
  ProviderKind,
  ProviderPreferences,
  ProviderStatusDto,
} from "../generated";
import { tr } from "../i18n";
import { PROVIDER_OPTIONS, providerStatusBadge } from "../utils/agentProviders";
import {
  SettingSwitch,
  SETTING_BTN_PRIMARY,
  SETTING_BTN_SECONDARY,
  SETTING_INPUT_CLASS,
} from "./settings/SettingsPrimitives";

const defaults: ProviderPreferences = {
  primary: "codex",
  disabled: [],
  models: {},
};
const setup: Record<ProviderKind, string> = {
  codex: "codex login · codex-acp --version",
  omp: "omp → /login",
  agy: "agy login",
  generic_acp: "corantod --generic-acp-bin <path>",
};

function statusTone(
  enabled: boolean,
  connected: boolean,
  status: ProviderStatusDto,
) {
  if (!enabled) {
    return {
      pill: "bg-slate-100 text-slate-500",
      dot: "bg-slate-300",
    };
  }
  if (connected || (status.installed && status.acp_capable && status.auth_state === "authenticated")) {
    return {
      pill: "bg-emerald-50 text-emerald-700 ring-1 ring-emerald-600/15",
      dot: "bg-emerald-500",
    };
  }
  if (!status.installed || !status.acp_capable) {
    return {
      pill: "bg-slate-100 text-slate-600",
      dot: "bg-slate-400",
    };
  }
  if (status.auth_state === "unauthenticated") {
    return {
      pill: "bg-amber-50 text-amber-700 ring-1 ring-amber-600/15",
      dot: "bg-amber-500",
    };
  }
  return {
    pill: "bg-blue-50/80 text-blue-700 ring-1 ring-blue-600/10",
    dot: "bg-blue-500",
  };
}

export function ProviderSettings() {
  const client = useQueryClient();
  const directory = useQuery({
    queryKey: queryKeys.agentProviders,
    queryFn: () => apiClient.listAgentProviders(),
    staleTime: 0,
    refetchOnMount: "always",
    refetchOnWindowFocus: true,
    refetchInterval: (query) => {
      const current = query.state.data;
      if (!current) return false;
      const disabled = current.preferences?.disabled ?? [];
      const hasPendingAuth = current.providers.some(
        (p) =>
          (p.kind === "agy" || p.kind === "omp") &&
          p.installed &&
          p.acp_capable &&
          p.auth_state === "unknown" &&
          !disabled.includes(p.kind),
      );
      return hasPendingAuth ? 3_000 : false;
    },
    refetchIntervalInBackground: false,
    retry: false,
  });
  const data = directory.data;
  const prefs = data?.preferences ?? defaults;
  const [selectedKind, setSelectedKind] = useState<ProviderKind | null>(null);
  const save = useMutation({
    mutationFn: (next: ProviderPreferences) =>
      apiClient.saveProviderPreferences(next),
    onSuccess: (preferences) =>
      client.setQueryData<AgentProvidersResponse>(
        queryKeys.agentProviders,
        (current) => current && { ...current, preferences },
      ),
  });

  const providers = data?.providers ?? [];
  const activeKind: ProviderKind | null =
    selectedKind && providers.some((p) => p.kind === selectedKind)
      ? selectedKind
      : providers.some((p) => p.kind === prefs.primary)
        ? prefs.primary
        : null;
  const activeStatus =
    activeKind ? (providers.find((p) => p.kind === activeKind) ?? null) : null;

  return (
    <section className="space-y-5" aria-label={tr("AI 提供商")}>
      <header className="flex items-start justify-between gap-4 border-b border-black/[.07] pb-4">
        <div className="space-y-1">
          <h1 className="text-xl font-semibold tracking-tight text-[#1D1D1F]">
            {tr("AI 提供商")}
          </h1>
          <p className="text-ui-sm text-slate-500">
            {tr("测试连接会发送一条简短消息，可能消耗额度。")}
          </p>
        </div>
        <button
          type="button"
          className={SETTING_BTN_SECONDARY}
          disabled={directory.isFetching || save.isPending}
          onClick={() => {
            void directory.refetch();
            void client.invalidateQueries({ queryKey: ["agent-catalog"] });
          }}
        >
          <RefreshCw
            size={14}
            className={directory.isFetching ? "animate-spin" : ""}
          />
          {tr("重新检测")}
        </button>
      </header>

      {(directory.error || save.error) && (
        <p
          role="alert"
          className="rounded-xl border border-red-200 bg-red-50 px-4 py-2.5 text-ui-sm text-red-700"
        >
          {directory.error?.message ?? save.error?.message}
        </p>
      )}

      {directory.isPending && (
        <div className="flex justify-center py-10">
          <LoaderCircle className="animate-spin text-slate-400" size={22} />
        </div>
      )}

      {providers.length > 0 && (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {providers.map((status) => {
            const id = status.kind;
            const enabled = !prefs.disabled.includes(id);
            const primary = id === prefs.primary;
            const isSelected = activeKind === id;
            const badge = providerStatusBadge(status, true);
            const tone = statusTone(enabled, false, status);
            const Icon =
              PROVIDER_OPTIONS.find((item) => item.id === id)?.icon ?? Terminal;
            const savedModel = prefs.models[id];
            const isProbingAuth =
              enabled &&
              (id === "agy" || id === "omp") &&
              status.installed &&
              status.acp_capable &&
              status.auth_state === "unknown";

            return (
              <div
                key={id}
                className={`group relative rounded-2xl border bg-white p-4 transition-all ${
                  isSelected
                    ? "border-[#0071E3]/45 ring-2 ring-[#0071E3]/15 shadow-sm"
                    : "border-black/[0.08] hover:border-black/[0.16] hover:shadow-xs"
                } ${!enabled ? "opacity-75" : ""}`}
              >
                <div className="flex items-start gap-3">
                  <button
                    type="button"
                    aria-expanded={isSelected}
                    onClick={() =>
                      setSelectedKind(isSelected ? null : id)
                    }
                    className="flex min-w-0 flex-1 cursor-pointer items-start gap-3 text-left"
                  >
                    <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-[#F8F9FB] ring-1 ring-black/[0.06]">
                      <Icon size={20} />
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="flex flex-wrap items-center gap-1.5">
                        <span className="text-[14px] font-semibold text-[#1D1D1F]">
                          {status.display_name}
                        </span>
                        {primary && (
                          <span className="inline-flex items-center gap-1 rounded-full bg-[#0071E3]/10 px-2 py-0.5 text-[11px] font-medium text-[#0058B3]">
                            <Star size={10} className="fill-current" />
                            {tr("默认提供商")}
                          </span>
                        )}
                      </span>
                      <span className="mt-0.5 block truncate font-mono-code text-[11.5px] text-slate-500">
                        {status.version ?? status.executable}
                      </span>
                    </span>
                  </button>
                  <div className="shrink-0 pt-0.5">
                    <SettingSwitch
                      label={status.display_name}
                      checked={enabled}
                      disabled={save.isPending || primary}
                      onChange={(on) =>
                        save.mutate({
                          ...prefs,
                          disabled: on
                            ? prefs.disabled.filter((k) => k !== id)
                            : [...prefs.disabled, id],
                        })
                      }
                    />
                  </div>
                </div>

                <div className="mt-3.5 flex items-center justify-between gap-2 border-t border-black/[0.05] pt-2.5 text-xs">
                  <span
                    className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 font-medium ${tone.pill}`}
                  >
                    {isProbingAuth ? (
                      <LoaderCircle size={11} className="animate-spin" />
                    ) : (
                      <span className={`size-1.5 rounded-full ${tone.dot}`} />
                    )}
                    {enabled ? badge?.label : tr("已停用")}
                  </span>
                  <span className="truncate text-[11.5px] text-slate-500">
                    {savedModel
                      ? `${savedModel.model}${savedModel.reasoning_effort ? " · " + savedModel.reasoning_effort : ""}`
                      : tr("跟随 CLI 默认设置")}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {activeStatus && (
        <ProviderInspector
          key={activeStatus.kind}
          status={activeStatus}
          prefs={prefs}
          codex={data?.codex_models ?? []}
          saving={save.isPending}
          save={save.mutate}
        />
      )}
    </section>
  );
}

function ProviderInspector({
  status,
  prefs,
  codex,
  saving,
  save,
}: {
  status: ProviderStatusDto;
  prefs: ProviderPreferences;
  codex: AgentModelDto[];
  saving: boolean;
  save: (value: ProviderPreferences) => void;
}) {
  const client = useQueryClient();
  const id = status.kind;
  const enabled = !prefs.disabled.includes(id);
  const primary = id === prefs.primary;
  const selection = prefs.models[id];
  const badge = providerStatusBadge(status, true);
  const Icon =
    PROVIDER_OPTIONS.find((item) => item.id === id)?.icon ?? Terminal;
  const ready = enabled && status.acp_capable;
  const catalog = useProviderCatalog(id, ready);
  const models = id === "codex" ? codex : (catalog.data?.models ?? []);
  const selected = models.find((m) => m.id === selection?.model);

  const check = useMutation({
    mutationFn: async () => {
      const started = performance.now();
      const result = await apiClient.probeProvider({
        provider: id,
        test: true,
        selection,
      });
      if (result.reply !== "CORANTO_OK") throw new Error(tr("未收到预期回复"));
      if (result.models.length > 0) {
        client.setQueryData(["agent-catalog", id], result);
      }
      return {
        ...result,
        seconds: ((performance.now() - started) / 1000).toFixed(1),
      };
    },
    onSettled: () => {
      void client.invalidateQueries({ queryKey: queryKeys.agentProviders });
    },
  });

  const busy = saving || check.isPending;
  const tone = statusTone(enabled, Boolean(check.data), status);

  function change(value?: AgentModelSelection) {
    check.reset();
    const next = { ...prefs.models };
    if (value) next[id] = value;
    else delete next[id];
    save({ ...prefs, models: next });
  }

  return (
    <article className="overflow-hidden rounded-2xl border border-black/[0.08] bg-white shadow-sm">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-black/[0.06] px-5 py-4">
        <div className="flex min-w-0 items-center gap-3">
          <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-[#F8F9FB] ring-1 ring-black/[0.06]">
            <Icon size={21} />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-[15px] font-semibold text-[#1D1D1F]">
                {status.display_name}
              </h2>
              <span
                className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11.5px] font-medium ${tone.pill}`}
              >
                <span className={`size-1.5 rounded-full ${tone.dot}`} />
                {enabled
                  ? check.data
                    ? tr("连接正常")
                    : badge?.label
                  : tr("已停用")}
              </span>
            </div>
            <p className="mt-0.5 truncate font-mono-code text-xs text-slate-500">
              {status.version ?? status.executable}
            </p>
          </div>
        </div>

        {ready && (
          <div className="flex flex-wrap items-center gap-2">
            {!primary && (
              <button
                type="button"
                className={SETTING_BTN_SECONDARY}
                disabled={busy}
                onClick={() => save({ ...prefs, primary: id })}
              >
                <Star size={14} />
                {tr("设为默认")}
              </button>
            )}
            <button
              type="button"
              className={SETTING_BTN_PRIMARY}
              disabled={busy || catalog.isFetching}
              onClick={() => check.mutate()}
            >
              {check.isPending ? (
                <LoaderCircle size={15} className="animate-spin" />
              ) : (
                <PlugZap size={15} />
              )}
              {tr("测试连接")}
            </button>
          </div>
        )}
      </div>

      {enabled && (check.data || check.error || check.isPending) && (
        <div
          role="status"
          className={`flex flex-wrap items-center gap-2 border-b border-black/[0.05] px-5 py-2.5 text-ui-sm ${
            check.error
              ? "bg-red-50 text-red-700"
              : check.data
                ? "bg-emerald-50 text-emerald-800"
                : "bg-blue-50 text-blue-700"
          }`}
        >
          {check.error ? (
            <>
              <CircleAlert size={14} />
              {check.error.message}
            </>
          ) : check.data ? (
            <>
              <CheckCircle2 size={14} />
              <code className="font-mono-code font-medium">{check.data.reply}</code>
              <span>
                {[
                  check.data.current?.model,
                  check.data.current?.reasoning_effort,
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
              <span className="ml-auto tabular-nums">{check.data.seconds} s</span>
            </>
          ) : (
            <>
              <LoaderCircle size={14} className="animate-spin" />
              {tr("等待回复…")}
            </>
          )}
        </div>
      )}

      <div className="space-y-4 px-5 py-4 text-ui-sm">
        {ready && (
          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
            <label className="grid min-w-0 gap-1.5">
              <span className="text-xs font-medium text-slate-600">
                {tr("默认模型")}
              </span>
              <select
                className={SETTING_INPUT_CLASS + " w-full min-w-0"}
                disabled={busy || catalog.isFetching}
                value={selection?.model ?? ""}
                onChange={(e) => {
                  const m = models.find((m) => m.id === e.target.value);
                  change(
                    m && {
                      model: m.id,
                      reasoning_effort: m.default_effort,
                    },
                  );
                }}
              >
                <option value="">
                  {catalog.isFetching
                    ? tr("读取模型中…")
                    : tr("跟随 CLI 默认设置")}
                  {catalog.data?.current && " · " + catalog.data.current.model}
                </option>
                {selection && !selected && (
                  <option value={selection.model}>{selection.model}</option>
                )}
                {models.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}
                  </option>
                ))}
              </select>
            </label>
            <label className="grid min-w-0 gap-1.5">
              <span className="text-xs font-medium text-slate-600">
                {tr("推理强度")}
              </span>
              <select
                className={SETTING_INPUT_CLASS + " min-w-0"}
                disabled={busy || !selected?.efforts.length}
                value={selection?.reasoning_effort ?? ""}
                onChange={(e) =>
                  selection &&
                  change({ ...selection, reasoning_effort: e.target.value })
                }
              >
                {!selected?.efforts.length && (
                  <option value="">
                    {catalog.data?.current?.reasoning_effort || "Auto"}
                  </option>
                )}
                {selected?.efforts.map((e) => (
                  <option key={e} value={e}>
                    {e}
                  </option>
                ))}
              </select>
            </label>
          </div>
        )}

        {catalog.error && (
          <p className="rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-800">
            {catalog.error.message}
          </p>
        )}

        {status.detail && (id !== "generic_acp" || status.installed) && (
          <p className="break-words rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-800">
            {status.detail}
          </p>
        )}
      </div>

      <footer className="space-y-2 border-t border-black/[0.06] bg-[#FAFAFC] px-5 py-3 text-xs">
        <div className="flex items-center justify-between gap-4">
          <span className="shrink-0 text-slate-500">{tr("程序路径")}</span>
          <code className="select-text break-all rounded-md bg-black/[0.04] px-2 py-0.5 text-right font-mono-code text-[11.5px] text-slate-700">
            {status.resolved_path ?? setup[id]}
          </code>
        </div>
        {status.installed &&
          status.auth_state !== "authenticated" &&
          id !== "generic_acp" && (
            <div className="flex items-center justify-between gap-4">
              <span className="shrink-0 text-slate-500">{tr("登录命令")}</span>
              <code className="select-text rounded-md bg-black/[0.04] px-2 py-0.5 font-mono-code text-[11.5px] text-slate-700">
                {setup[id]}
              </code>
            </div>
          )}
      </footer>
    </article>
  );
}
