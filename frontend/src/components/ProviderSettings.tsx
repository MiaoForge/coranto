import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  ChevronDown,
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

export function ProviderSettings() {
  const client = useQueryClient();
  const directory = useQuery({
    queryKey: queryKeys.agentProviders,
    queryFn: () => apiClient.listAgentProviders(),
    staleTime: 30_000,
    retry: false,
  });
  const data = directory.data;
  const prefs = data?.preferences ?? defaults;
  const [expanded, expand] = useState<ProviderKind | null>();
  const save = useMutation({
    mutationFn: (next: ProviderPreferences) =>
      apiClient.saveProviderPreferences(next),
    onSuccess: (preferences) =>
      client.setQueryData<AgentProvidersResponse>(
        queryKeys.agentProviders,
        (current) => current && { ...current, preferences },
      ),
  });
  return (
    <section className="space-y-4" aria-label={tr("AI 提供商")}>
      <header className="flex items-center justify-between border-b border-black/[.08] pb-4">
        <h1 className="text-xl font-semibold tracking-tight">
          {tr("AI 提供商")}
        </h1>
        <button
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
        <p role="alert" className="text-red-700">
          {directory.error?.message ?? save.error?.message}
        </p>
      )}
      {directory.isPending && (
        <LoaderCircle className="mx-auto animate-spin" size={20} />
      )}
      <div className="divide-y divide-black/[.06] overflow-hidden rounded-2xl border border-black/[.08] bg-white shadow-sm">
        {data?.providers.map((status) => (
          <ProviderRow
            key={status.kind}
            status={status}
            prefs={prefs}
            saving={save.isPending}
            save={save.mutate}
            codex={data.codex_models}
            open={
              (expanded === undefined ? prefs.primary : expanded) ===
              status.kind
            }
            toggle={(open) => expand(open ? status.kind : null)}
          />
        ))}
      </div>
      <p className="text-ui-sm text-slate-500">
        {tr("测试连接会发送一条简短消息，可能消耗额度。")}
      </p>
    </section>
  );
}

function ProviderRow({
  status,
  prefs,
  codex,
  saving,
  save,
  open,
  toggle,
}: {
  status: ProviderStatusDto;
  prefs: ProviderPreferences;
  codex: AgentModelDto[];
  saving: boolean;
  save: (value: ProviderPreferences) => void;
  open: boolean;
  toggle: (value: boolean) => void;
}) {
  const id = status.kind;
  const enabled = !prefs.disabled.includes(id);
  const primary = id === prefs.primary;
  const selection = prefs.models[id];
  const badge = providerStatusBadge(status, true);
  const Icon =
    PROVIDER_OPTIONS.find((item) => item.id === id)?.icon ?? Terminal;
  const ready = enabled && status.acp_capable;
  const catalog = useProviderCatalog(id, open && ready);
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
      return {
        ...result,
        seconds: ((performance.now() - started) / 1000).toFixed(1),
      };
    },
  });
  const busy = saving || check.isPending;
  function change(value?: AgentModelSelection) {
    check.reset();
    const next = { ...prefs.models };
    if (value) next[id] = value;
    else delete next[id];
    save({ ...prefs, models: next });
  }
  return (
    <article>
      <div className="flex items-center gap-3 px-4 py-3.5">
        <button
          className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 text-left"
          aria-expanded={open}
          onClick={() => toggle(!open)}
        >
          <span
            className={`grid size-9 shrink-0 place-items-center rounded-xl ${open ? "bg-blue-50 text-blue-600" : "bg-slate-100 text-slate-600"}`}
          >
            <Icon size={19} />
          </span>
          <span className="min-w-0">
            <span className="flex flex-wrap items-center gap-2 font-semibold">
              {status.display_name}
              {primary && (
                <span className="rounded-md bg-blue-50 px-1.5 py-0.5 text-xs font-medium text-blue-700">
                  {tr("默认提供商")}
                </span>
              )}
            </span>
            <span className="mt-0.5 block truncate text-xs text-slate-500">
              {status.version ?? status.executable}
            </span>
          </span>
          <span className="ml-auto flex shrink-0 items-center gap-1.5 text-ui-sm text-slate-600">
            <span
              className={`size-1.5 rounded-full ${enabled ? (check.data ? "bg-emerald-500" : badge?.dotClass) : "bg-slate-300"}`}
            />
            {enabled
              ? check.data
                ? tr("连接正常")
                : badge?.label
              : tr("已停用")}
          </span>
          <ChevronDown
            size={15}
            className={`text-slate-400 transition-transform ${open ? "rotate-180" : ""}`}
          />
        </button>
        <SettingSwitch
          label={status.display_name}
          checked={enabled}
          disabled={busy || primary}
          onChange={(on) =>
            save({
              ...prefs,
              disabled: on
                ? prefs.disabled.filter((k) => k !== id)
                : [...prefs.disabled, id],
            })
          }
        />
      </div>
      {open && (
        <div className="space-y-4 border-t border-slate-100 bg-slate-50/60 px-5 py-4 text-ui-sm">
          <div className="flex items-center justify-between gap-3">
            <span className="shrink-0 text-slate-500">{tr("程序路径")}</span>
            <code className="select-text break-all text-right text-xs">
              {status.resolved_path ?? setup[id]}
            </code>
          </div>
          {status.installed &&
            status.auth_state !== "authenticated" &&
            id !== "generic_acp" && (
              <div className="flex justify-between text-slate-500">
                <span>{tr("登录命令")}</span>
                <code className="select-text">{setup[id]}</code>
              </div>
            )}
          {status.detail && (id !== "generic_acp" || status.installed) && (
            <p className="break-words text-amber-700">{status.detail}</p>
          )}
          {ready && (
            <>
              <div className="grid grid-cols-[minmax(0,2fr)_minmax(0,1fr)] gap-3">
                <label className="grid min-w-0 gap-1.5">
                  {tr("默认模型")}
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
                      {catalog.data?.current &&
                        " · " + catalog.data.current.model}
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
                  {tr("推理强度")}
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
              {catalog.error && (
                <p className="text-amber-700">{catalog.error.message}</p>
              )}
              <div className="flex flex-wrap items-center gap-2">
                <button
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
                {!primary && (
                  <button
                    className={SETTING_BTN_SECONDARY}
                    disabled={busy}
                    onClick={() => save({ ...prefs, primary: id })}
                  >
                    <Star size={14} />
                    {tr("设为默认")}
                  </button>
                )}
              </div>
            </>
          )}
        </div>
      )}
      {enabled && (check.data || check.error || check.isPending) && (
        <div
          role="status"
          className={`flex flex-wrap items-center gap-2 px-5 py-2.5 text-ui-sm ${check.error ? "bg-red-50 text-red-700" : check.data ? "bg-emerald-50 text-emerald-800" : "bg-blue-50 text-blue-700"}`}
        >
          {check.error ? (
            <>
              <CircleAlert size={14} />
              {check.error.message}
            </>
          ) : check.data ? (
            <>
              <CheckCircle2 size={14} />
              <code>{check.data.reply}</code>
              <span>
                {[
                  check.data.current?.model,
                  check.data.current?.reasoning_effort,
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
              <span className="ml-auto tabular-nums">
                {check.data.seconds} s
              </span>
            </>
          ) : (
            tr("等待回复…")
          )}
        </div>
      )}
    </article>
  );
}
