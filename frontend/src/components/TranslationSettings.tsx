import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bot,
  Check,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  Cpu,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  LoaderCircle,
  PlugZap,
  Server,
  Sparkles,
  Trash2,
} from "lucide-react";
import { apiClient } from "../api/client";
import { useProviderCatalog } from "../api/providerCatalog";
import { queryKeys } from "../api/ws";
import type {
  AgentModelSelection,
  ApiProviderConfigUpdate,
  ProviderKind,
  SaveTranslationSettingsRequest,
  TranslationSettingsDto,
  TranslationVendor,
} from "../generated";
import { currentLocale, tr } from "../i18n";
import { useUiStore } from "../store/uiStore";
import {
  SETTING_BTN_GHOST,
  SETTING_BTN_PRIMARY,
  SETTING_BTN_SECONDARY,
  SETTING_INPUT_CLASS,
  SettingCard,
  SettingPageHeader,
  SettingRow,
  SettingSection,
  SettingSegmented,
  SettingSelect,
} from "./settings/SettingsPrimitives";

type ApiVendor = Exclude<TranslationVendor, "agent">;

interface ApiVendorMeta {
  id: ApiVendor;
  label: () => string;
  defaultBaseUrl: string;
  requiresApiKey: boolean;
  keyPlaceholder: () => string;
  Icon: typeof KeyRound;
}

const API_VENDORS: ReadonlyArray<ApiVendorMeta> = [
  {
    id: "openai",
    label: () => "OpenAI",
    defaultBaseUrl: "https://api.openai.com/v1",
    requiresApiKey: true,
    keyPlaceholder: () => "sk-...",
    Icon: KeyRound,
  },
  {
    id: "gemini",
    label: () => "Google Gemini",
    defaultBaseUrl: "https://generativelanguage.googleapis.com",
    requiresApiKey: true,
    keyPlaceholder: () => "AIza...",
    Icon: Sparkles,
  },
  {
    id: "deepseek",
    label: () => "DeepSeek",
    defaultBaseUrl: "https://api.deepseek.com/v1",
    requiresApiKey: true,
    keyPlaceholder: () => "sk-...",
    Icon: Cpu,
  },
  {
    id: "openrouter",
    label: () => "OpenRouter",
    defaultBaseUrl: "https://openrouter.ai/api/v1",
    requiresApiKey: true,
    keyPlaceholder: () => "sk-or-...",
    Icon: Globe,
  },
  {
    id: "ollama",
    label: () => "Ollama",
    defaultBaseUrl: "http://127.0.0.1:11434/v1",
    requiresApiKey: false,
    keyPlaceholder: () => "",
    Icon: Server,
  },
  {
    id: "custom_openai",
    label: () => tr("自定义服务"),
    defaultBaseUrl: "",
    requiresApiKey: false,
    keyPlaceholder: () => tr("输入 API Key（如不需要可留空）"),
    Icon: KeyRound,
  },
];

const READING_LANGUAGES: ReadonlyArray<{ value: string; label: () => string }> =
  [
    { value: "", label: () => tr("跟随界面语言") },
    { value: "zh-CN", label: () => "简体中文" },
    { value: "zh-TW", label: () => "繁體中文（台灣）" },
    { value: "zh-HK", label: () => "繁體中文（香港）" },
    { value: "en", label: () => "English" },
    { value: "ja", label: () => "日本語" },
    { value: "ko", label: () => "한국어" },
  ];

const DEFAULTS: TranslationSettingsDto = {
  vendor: "agent",
  reading_target_language: "",
  providers: {},
  agent: {},
};

function apiMetaFor(vendor: ApiVendor): ApiVendorMeta {
  return API_VENDORS.find((v) => v.id === vendor) ?? API_VENDORS[0]!;
}

export function TranslationSettings() {
  const queryClient = useQueryClient();
  const notifyError = useUiStore((s) => s.notifyError);

  const settingsQuery = useQuery({
    queryKey: queryKeys.translationSettings,
    queryFn: () => apiClient.getTranslationSettings(),
    staleTime: 30_000,
    retry: false,
  });

  const providersQuery = useQuery({
    queryKey: queryKeys.agentProviders,
    queryFn: () => apiClient.listAgentProviders(),
    staleTime: 30_000,
    retry: false,
  });

  const saved = settingsQuery.data ?? DEFAULTS;
  const isAgent = saved.vendor === "agent";
  const [lastApiVendor, setLastApiVendor] = useState<ApiVendor>(
    saved.vendor === "agent" ? "openai" : saved.vendor,
  );
  const activeApiVendor: ApiVendor =
    saved.vendor === "agent" ? lastApiVendor : saved.vendor;
  const activeMeta = apiMetaFor(activeApiVendor);
  const activeSavedProvider = saved.providers[activeApiVendor];

  const [keyInput, setKeyInput] = useState("");
  const [editingKey, setEditingKey] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [urlInput, setUrlInput] = useState("");
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [manualModel, setManualModel] = useState(false);
  const [manualModelInput, setManualModelInput] = useState("");

  useEffect(() => {
    if (saved.vendor !== "agent") {
      setLastApiVendor(saved.vendor);
    }
  }, [saved.vendor]);

  useEffect(() => {
    setUrlInput(
      activeSavedProvider?.base_url || activeMeta.defaultBaseUrl,
    );
    setManualModelInput(activeSavedProvider?.model || "");
    setKeyInput("");
    setEditingKey(false);
    setShowKey(false);
    setAdvancedOpen(false);
  }, [activeApiVendor, activeSavedProvider?.base_url, activeSavedProvider?.model, activeMeta.defaultBaseUrl]);

  const persistMutation = useMutation({
    mutationFn: (payload: SaveTranslationSettingsRequest) =>
      apiClient.saveTranslationSettings(payload),
    onSuccess: (next) => {
      queryClient.setQueryData(queryKeys.translationSettings, next);
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("保存翻译设置失败"));
    },
  });

  function savePatch(patch: {
    vendor?: TranslationVendor;
    reading_target_language?: string;
    provider?: { vendor: ApiVendor; update: ApiProviderConfigUpdate };
    agent?: TranslationSettingsDto["agent"];
    onSaved?: (next: TranslationSettingsDto) => void;
  }) {
    const nextVendor = patch.vendor ?? saved.vendor;
    const providers: SaveTranslationSettingsRequest["providers"] = {};
    if (patch.provider) {
      providers[patch.provider.vendor] = patch.provider.update;
    }
    const payload: SaveTranslationSettingsRequest = {
      vendor: nextVendor,
      reading_target_language:
        patch.reading_target_language ?? saved.reading_target_language,
      providers,
      agent: patch.agent ?? saved.agent,
    };
    probeMutation.reset();
    persistMutation.mutate(payload, {
      onSuccess: (next) => {
        patch.onSaved?.(next);
      },
    });
  }

  const modelsReady =
    !isAgent &&
    (activeApiVendor === "ollama" ||
      (activeApiVendor === "custom_openai"
        ? Boolean(activeSavedProvider?.base_url)
        : Boolean(activeSavedProvider?.has_api_key)));

  const modelsQuery = useQuery({
    queryKey: [
      "translation",
      "models",
      activeApiVendor,
      activeSavedProvider?.base_url ?? "",
      activeSavedProvider?.api_key_hint ?? "",
    ],
    queryFn: () =>
      apiClient.listTranslationModels({
        vendor: activeApiVendor,
        clear_api_key: false,
      }),
    enabled: modelsReady,
    staleTime: Infinity,
    retry: false,
  });

  const vendorModels = modelsQuery.data?.models ?? [];
  const modelsError = modelsQuery.error?.message ?? null;

  // When a model list arrives and no model is saved yet, pick the first available model automatically.
  useEffect(() => {
    if (isAgent || !modelsQuery.data || modelsQuery.data.vendor !== activeApiVendor) {
      return;
    }
    const list = modelsQuery.data.models;
    const savedModel = activeSavedProvider?.model?.trim() ?? "";
    if (
      list.length > 0 &&
      !savedModel &&
      !persistMutation.isPending
    ) {
      const first = list[0]!;
      savePatch({
        vendor: activeApiVendor,
        provider: {
          vendor: activeApiVendor,
          update: {
            model: first.id,
            reasoning_effort: "",
            clear_api_key: false,
          },
        },
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isAgent, activeApiVendor, modelsQuery.data, activeSavedProvider?.model]);

  const currentModel = activeSavedProvider?.model ?? "";
  const currentEffort = activeSavedProvider?.reasoning_effort ?? "";

  // Automatically query the selected model's thinking/reasoning capabilities from the provider API.
  const modelInfoQuery = useQuery({
    queryKey: [
      "translation",
      "model-info",
      activeApiVendor,
      currentModel,
      activeSavedProvider?.base_url ?? "",
      activeSavedProvider?.api_key_hint ?? "",
    ],
    queryFn: () =>
      apiClient.getTranslationModelInfo({
        vendor: activeApiVendor,
        model: currentModel,
      }),
    enabled: modelsReady && Boolean(currentModel.trim()),
    staleTime: Infinity,
    retry: false,
  });

  const effectiveAgentProvider: ProviderKind | null =
    saved.agent.provider || providersQuery.data?.preferences?.primary || null;
  const effectiveAgentStatus = providersQuery.data?.providers.find(
    (p) => p.kind === effectiveAgentProvider,
  );
  const agentCatalog = useProviderCatalog(
    effectiveAgentProvider ?? "codex",
    isAgent &&
      Boolean(effectiveAgentProvider && effectiveAgentStatus?.acp_capable),
  );
  const availableAgentModels =
    effectiveAgentProvider === "codex"
      ? (providersQuery.data?.codex_models ?? [])
      : (agentCatalog.data?.models ?? []);
  const selectedAgentModel = availableAgentModels.find(
    (m) => m.id === saved.agent.model?.model,
  );

  const probeMutation = useMutation({
    mutationFn: () =>
      apiClient.probeTranslation({
        vendor: saved.vendor,
        target_language: saved.reading_target_language || currentLocale(),
      }),
  });

  const busy = persistMutation.isPending || probeMutation.isPending;
  const hasSavedKey = Boolean(activeSavedProvider?.has_api_key);
  const showKeyEditor = !hasSavedKey || editingKey;
  const selectedVendorModel = vendorModels.find((m) => m.id === currentModel);
  const availableVendorEfforts =
    modelInfoQuery.data?.efforts ?? selectedVendorModel?.efforts ?? [];
  const canTestTranslation = isAgent
    ? true
    : Boolean(currentModel.trim()) &&
      (!activeMeta.requiresApiKey || hasSavedKey);

  function handleSaveKey() {
    const trimmedKey = keyInput.trim();
    if (!trimmedKey) return;
    savePatch({
      vendor: activeApiVendor,
      provider: {
        vendor: activeApiVendor,
        update: {
          base_url:
            activeApiVendor === "custom_openai"
              ? urlInput.trim() || undefined
              : undefined,
          model: currentModel,
          reasoning_effort: currentEffort,
          api_key: trimmedKey,
          clear_api_key: false,
        },
      },
      onSaved: () => {
        setKeyInput("");
        setEditingKey(false);
        setShowKey(false);
        setManualModel(false);
        void queryClient.invalidateQueries({
          queryKey: ["translation", "models", activeApiVendor],
        });
        void queryClient.invalidateQueries({
          queryKey: ["translation", "model-info", activeApiVendor],
        });
      },
    });
  }

  function handleClearKey() {
    savePatch({
      vendor: activeApiVendor,
      provider: {
        vendor: activeApiVendor,
        update: {
          model: "",
          reasoning_effort: "",
          clear_api_key: true,
        },
      },
      onSaved: () => {
        queryClient.removeQueries({
          queryKey: ["translation", "models", activeApiVendor],
        });
        queryClient.removeQueries({
          queryKey: ["translation", "model-info", activeApiVendor],
        });
        setKeyInput("");
        setEditingKey(false);
      },
    });
  }

  function handleSaveBaseUrl() {
    const trimmed = urlInput.trim();
    savePatch({
      vendor: activeApiVendor,
      provider: {
        vendor: activeApiVendor,
        update: {
          base_url: trimmed || activeMeta.defaultBaseUrl,
          model: currentModel,
          reasoning_effort: currentEffort,
          clear_api_key: false,
        },
      },
      onSaved: () => {
        void queryClient.invalidateQueries({
          queryKey: ["translation", "models", activeApiVendor],
        });
        void queryClient.invalidateQueries({
          queryKey: ["translation", "model-info", activeApiVendor],
        });
      },
    });
  }

  return (
    <section aria-label={tr("翻译设置")} className="space-y-4">
      <SettingPageHeader
        title={tr("翻译")}
        actions={
          <SettingSegmented<"api" | "agent">
            ariaLabel={tr("翻译模式")}
            value={isAgent ? "agent" : "api"}
            onChange={(mode) => {
              if (mode === "agent") {
                savePatch({ vendor: "agent" });
              } else {
                savePatch({ vendor: activeApiVendor });
              }
            }}
            options={[
              { value: "api", label: tr("直连 API") },
              { value: "agent", label: tr("本地 Agent") },
            ]}
          />
        }
      />

      {settingsQuery.error && (
        <p role="alert" className="text-[13px] text-red-700">
          {settingsQuery.error.message}
        </p>
      )}

      {!isAgent ? (
        <>
          <SettingSection title={tr("选择服务商")}>
            <div
              role="radiogroup"
              aria-label={tr("选择服务商")}
              className="grid grid-cols-2 sm:grid-cols-3 gap-2"
            >
              {API_VENDORS.map((item) => {
                const active = activeApiVendor === item.id;
                const configured = Boolean(saved.providers[item.id]?.has_api_key);
                const Icon = item.Icon;
                return (
                  <button
                    key={item.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    onClick={() => {
                      setLastApiVendor(item.id);
                      savePatch({ vendor: item.id });
                    }}
                    className={`flex items-center gap-2.5 rounded-[11px] border px-3 py-2.5 text-left transition-all cursor-pointer ${
                      active
                        ? "border-[#0071E3] bg-white shadow-[0_1px_3px_rgba(0,113,227,0.12)] ring-2 ring-[#0071E3]/15"
                        : "border-black/[0.08] bg-white/80 hover:bg-white hover:border-black/[0.15]"
                    }`}
                  >
                    <span
                      className={`grid size-7 place-items-center rounded-[8px] shrink-0 ${
                        active
                          ? "bg-[#0071E3]/10 text-[#0071E3]"
                          : "bg-black/[0.04] text-[#6B7280]"
                      }`}
                    >
                      <Icon className="w-4 h-4" />
                    </span>
                    <span className="min-w-0 flex-1 text-[13px] font-medium text-[#111827] truncate">
                      {item.label()}
                    </span>
                    {configured && (
                      <span
                        title={tr("已配置")}
                        className="size-1.5 rounded-full bg-emerald-500 shrink-0"
                      />
                    )}
                  </button>
                );
              })}
            </div>
          </SettingSection>

          <SettingSection title={activeMeta.label()}>
            <SettingCard>
              <div className="px-4 py-3.5 space-y-4">
                {activeApiVendor === "custom_openai" && (
                  <div className="grid gap-1.5">
                    <label
                      htmlFor="translation-custom-url"
                      className="text-[12.5px] font-medium text-[#374151]"
                    >
                      {tr("接口地址")}
                    </label>
                    <div className="flex items-center gap-2">
                      <input
                        id="translation-custom-url"
                        type="url"
                        aria-label={tr("接口地址")}
                        value={urlInput}
                        onChange={(e) => setUrlInput(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && urlInput.trim()) {
                            e.preventDefault();
                            handleSaveBaseUrl();
                          }
                        }}
                        placeholder="https://your-endpoint.example.com/v1"
                        className={SETTING_INPUT_CLASS + " flex-1 font-mono-code"}
                      />
                      <button
                        type="button"
                        disabled={busy || !urlInput.trim()}
                        onClick={handleSaveBaseUrl}
                        className={SETTING_BTN_SECONDARY + " shrink-0"}
                      >
                        {tr("连接")}
                      </button>
                    </div>
                  </div>
                )}

                {activeApiVendor !== "ollama" && (
                  <div className="grid gap-1.5">
                    <span className="text-[12.5px] font-medium text-[#374151]">
                      API Key
                    </span>
                    {!showKeyEditor ? (
                      <div className="flex items-center justify-between gap-2 rounded-[8px] border border-black/[0.07] bg-[#F9FAFB] px-3 py-2 text-[12.5px]">
                        <span className="inline-flex items-center gap-2 text-[#1A7F37] font-medium min-w-0">
                          <Check className="w-3.5 h-3.5 shrink-0" />
                          <span>{tr("已保存")}</span>
                          {activeSavedProvider?.api_key_hint && (
                            <code className="font-mono-code text-[12px] text-[#4B5563] font-normal">
                              {activeSavedProvider.api_key_hint}
                            </code>
                          )}
                        </span>
                        <div className="flex items-center gap-1 shrink-0">
                          <button
                            type="button"
                            onClick={() => setEditingKey(true)}
                            className={SETTING_BTN_GHOST + " text-[12px]"}
                          >
                            {tr("更换")}
                          </button>
                          <button
                            type="button"
                            disabled={busy}
                            onClick={handleClearKey}
                            className={
                              SETTING_BTN_GHOST + " text-[12px] text-red-700"
                            }
                          >
                            <Trash2 className="w-3 h-3" />
                            <span>{tr("清除")}</span>
                          </button>
                        </div>
                      </div>
                    ) : (
                      <div className="flex items-center gap-2">
                        <div className="relative flex flex-1 items-center">
                          <input
                            type={showKey ? "text" : "password"}
                            aria-label="API Key"
                            autoComplete="off"
                            value={keyInput}
                            onChange={(e) => setKeyInput(e.target.value)}
                            onKeyDown={(e) => {
                              if (
                                e.key === "Enter" &&
                                keyInput.trim() &&
                                !busy
                              ) {
                                e.preventDefault();
                                handleSaveKey();
                              }
                            }}
                            placeholder={activeMeta.keyPlaceholder()}
                            className={
                              SETTING_INPUT_CLASS + " w-full pr-9 font-mono-code"
                            }
                          />
                          <button
                            type="button"
                            aria-label={
                              showKey ? tr("隐藏密钥") : tr("显示密钥")
                            }
                            onClick={() => setShowKey((v) => !v)}
                            className="absolute right-2.5 text-[#6B7280] hover:text-[#111827] cursor-pointer"
                          >
                            {showKey ? (
                              <EyeOff className="w-3.5 h-3.5" />
                            ) : (
                              <Eye className="w-3.5 h-3.5" />
                            )}
                          </button>
                        </div>
                        <button
                          type="button"
                          disabled={
                            busy ||
                            modelsQuery.isFetching ||
                            !keyInput.trim()
                          }
                          onClick={handleSaveKey}
                          className={SETTING_BTN_PRIMARY + " shrink-0"}
                        >
                          {persistMutation.isPending ||
                          modelsQuery.isFetching ? (
                            <LoaderCircle className="w-3.5 h-3.5 animate-spin" />
                          ) : (
                            <Check className="w-3.5 h-3.5" />
                          )}
                          <span>{tr("保存密钥")}</span>
                        </button>
                        {editingKey && (
                          <button
                            type="button"
                            onClick={() => {
                              setEditingKey(false);
                              setKeyInput("");
                            }}
                            className={SETTING_BTN_GHOST + " shrink-0"}
                          >
                            {tr("取消")}
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                )}

                <div className="grid grid-cols-1 sm:grid-cols-[minmax(0,2fr)_minmax(0,1fr)] gap-3">
                  <div className="grid min-w-0 gap-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[12.5px] font-medium text-[#374151]">
                        {tr("模型")}
                      </span>
                      <button
                        type="button"
                        onClick={() => setManualModel((v) => !v)}
                        className="text-[11.5px] text-[#6B7280] hover:text-[#111827] cursor-pointer"
                      >
                        {manualModel ? tr("从列表选择") : tr("手动输入")}
                      </button>
                    </div>

                    {manualModel ? (
                      <div className="flex items-center gap-1.5">
                        <input
                          type="text"
                          aria-label={tr("模型名称")}
                          value={manualModelInput}
                          onChange={(e) => setManualModelInput(e.target.value)}
                          onBlur={() => {
                            if (manualModelInput.trim() !== currentModel) {
                              savePatch({
                                vendor: activeApiVendor,
                                provider: {
                                  vendor: activeApiVendor,
                                  update: {
                                    model: manualModelInput.trim(),
                                    reasoning_effort: currentEffort,
                                    clear_api_key: false,
                                  },
                                },
                              });
                            }
                          }}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") {
                              e.preventDefault();
                              savePatch({
                                vendor: activeApiVendor,
                                provider: {
                                  vendor: activeApiVendor,
                                  update: {
                                    model: manualModelInput.trim(),
                                    reasoning_effort: currentEffort,
                                    clear_api_key: false,
                                  },
                                },
                              });
                            }
                          }}
                          placeholder="model-id"
                          className={
                            SETTING_INPUT_CLASS + " w-full min-w-0 font-mono-code"
                          }
                        />
                      </div>
                    ) : (
                      <SettingSelect
                        aria-label={tr("模型")}
                        value={currentModel}
                        disabled={
                          busy ||
                          modelsQuery.isFetching ||
                          (vendorModels.length === 0 && !currentModel)
                        }
                        onChange={(e) => {
                          const nextModelId = e.target.value;
                          const nextMeta = vendorModels.find(
                            (m) => m.id === nextModelId,
                          );
                          const nextEfforts = nextMeta?.efforts ?? [];
                          const nextEffort =
                            currentEffort && nextEfforts.includes(currentEffort)
                              ? currentEffort
                              : "";
                          savePatch({
                            vendor: activeApiVendor,
                            provider: {
                              vendor: activeApiVendor,
                              update: {
                                model: nextModelId,
                                reasoning_effort: nextEffort,
                                clear_api_key: false,
                              },
                            },
                          });
                        }}
                        className="w-full min-w-0"
                      >
                        {!currentModel && (
                          <option value="">
                            {modelsQuery.isFetching
                              ? tr("拉取模型中…")
                              : activeApiVendor === "ollama"
                                ? tr("未检测到本地模型")
                                : tr("保存密钥后自动拉取可用模型")}
                          </option>
                        )}
                        {currentModel &&
                          !vendorModels.some((m) => m.id === currentModel) && (
                            <option value={currentModel}>{currentModel}</option>
                          )}
                        {vendorModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.name}
                          </option>
                        ))}
                      </SettingSelect>
                    )}
                  </div>

                  <label className="grid min-w-0 gap-1.5 text-[12.5px] font-medium text-[#374151]">
                    <span>{tr("思考程度")}</span>
                    <SettingSelect
                      aria-label={tr("思考程度")}
                      value={
                        availableVendorEfforts.includes(currentEffort)
                          ? currentEffort
                          : ""
                      }
                      disabled={
                        busy ||
                        modelInfoQuery.isFetching ||
                        availableVendorEfforts.length === 0
                      }
                      onChange={(e) => {
                        savePatch({
                          vendor: activeApiVendor,
                          provider: {
                            vendor: activeApiVendor,
                            update: {
                              model: currentModel,
                              reasoning_effort: e.target.value,
                              clear_api_key: false,
                            },
                          },
                        });
                      }}
                      className="w-full min-w-0"
                    >
                      <option value="">
                        {modelInfoQuery.isFetching ? tr("检测中…") : tr("默认")}
                      </option>
                      {availableVendorEfforts.map((level) => (
                        <option key={level} value={level}>
                          {level}
                        </option>
                      ))}
                    </SettingSelect>
                  </label>
                </div>

                {vendorModels.length > 0 && !modelsError && (
                  <p className="text-[11.5px] text-[#6B7280]">
                    {tr("已从服务商获取 {0} 个可用模型", vendorModels.length)}
                  </p>
                )}
                {modelsError && (
                  <p role="alert" className="text-[11.5px] text-amber-700">
                    {modelsError}
                  </p>
                )}

                <TranslationPreviewBox
                  canTest={canTestTranslation}
                  busy={busy}
                  pending={probeMutation.isPending}
                  data={probeMutation.data}
                  error={probeMutation.error}
                  onTest={() => probeMutation.mutate()}
                />

                {activeApiVendor !== "custom_openai" && (
                  <div className="flex justify-end">
                    <button
                      type="button"
                      onClick={() => setAdvancedOpen((v) => !v)}
                      className="inline-flex items-center gap-1 text-[11.5px] text-[#6B7280] hover:text-[#111827] cursor-pointer"
                    >
                      {advancedOpen ? (
                        <ChevronDown className="w-3.5 h-3.5" />
                      ) : (
                        <ChevronRight className="w-3.5 h-3.5" />
                      )}
                      <span>{tr("自定义代理地址")}</span>
                    </button>
                  </div>
                )}

                {advancedOpen && activeApiVendor !== "custom_openai" && (
                  <div className="flex items-center gap-2 pt-2 border-t border-black/[0.05]">
                    <input
                      type="url"
                      aria-label={tr("自定义接口地址")}
                      value={urlInput}
                      onChange={(e) => setUrlInput(e.target.value)}
                      placeholder={activeMeta.defaultBaseUrl}
                      className={SETTING_INPUT_CLASS + " flex-1 font-mono-code"}
                    />
                    <button
                      type="button"
                      disabled={busy}
                      onClick={handleSaveBaseUrl}
                      className={SETTING_BTN_SECONDARY + " shrink-0"}
                    >
                      {tr("应用")}
                    </button>
                  </div>
                )}
              </div>
            </SettingCard>
          </SettingSection>
        </>
      ) : (
        <SettingSection title={tr("本地 Agent（Session 登录）")}>
          <SettingCard>
            <div className="px-4 py-3.5 space-y-4">
              <div className="flex items-center gap-2 text-[12.5px] text-[#4B5563]">
                <Bot className="w-4 h-4 text-[#0071E3] shrink-0" />
                <span>
                  {tr(
                    "直接复用已通过 CLI 登录的本地 Agent Session，无需额外配置 API Key。",
                  )}
                </span>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <label className="grid min-w-0 gap-1.5 text-[12.5px] font-medium text-[#374151]">
                  <span>{tr("Agent 提供商")}</span>
                  <SettingSelect
                    aria-label={tr("翻译用 Agent 提供商")}
                    value={saved.agent.provider ?? ""}
                    disabled={busy}
                    onChange={(e) => {
                      const next = (e.target.value || undefined) as
                        | ProviderKind
                        | undefined;
                      savePatch({
                        vendor: "agent",
                        agent: { provider: next, model: undefined },
                      });
                    }}
                    className="w-full min-w-0"
                  >
                    <option value="">{tr("跟随默认 AI 提供商")}</option>
                    {(providersQuery.data?.providers ?? []).map((p) => (
                      <option key={p.kind} value={p.kind}>
                        {p.display_name}
                      </option>
                    ))}
                  </SettingSelect>
                </label>

                <label className="grid min-w-0 gap-1.5 text-[12.5px] font-medium text-[#374151]">
                  <span>{tr("模型")}</span>
                  <SettingSelect
                    aria-label={tr("翻译用 Agent 模型")}
                    value={saved.agent.model?.model ?? ""}
                    disabled={busy || agentCatalog.isFetching}
                    onChange={(e) => {
                      const val = e.target.value;
                      let nextModel: AgentModelSelection | undefined;
                      if (val) {
                        const found = availableAgentModels.find(
                          (m) => m.id === val,
                        );
                        nextModel = {
                          model: val,
                          reasoning_effort: found?.default_effort ?? "",
                        };
                      }
                      savePatch({
                        vendor: "agent",
                        agent: { ...saved.agent, model: nextModel },
                      });
                    }}
                    className="w-full min-w-0"
                  >
                    <option value="">
                      {agentCatalog.isFetching
                        ? tr("读取模型中…")
                        : tr("跟随提供商默认模型")}
                    </option>
                    {saved.agent.model && !selectedAgentModel && (
                      <option value={saved.agent.model.model}>
                        {saved.agent.model.model}
                      </option>
                    )}
                    {availableAgentModels.map((m) => (
                      <option key={m.id} value={m.id}>
                        {m.name}
                      </option>
                    ))}
                  </SettingSelect>
                </label>

                <label className="grid min-w-0 gap-1.5 text-[12.5px] font-medium text-[#374151]">
                  <span>{tr("思考程度")}</span>
                  <SettingSelect
                    aria-label={tr("翻译推理强度")}
                    value={saved.agent.model?.reasoning_effort ?? ""}
                    disabled={busy || !selectedAgentModel?.efforts.length}
                    onChange={(e) => {
                      if (!saved.agent.model) return;
                      savePatch({
                        vendor: "agent",
                        agent: {
                          ...saved.agent,
                          model: {
                            ...saved.agent.model,
                            reasoning_effort: e.target.value,
                          },
                        },
                      });
                    }}
                    className="w-full min-w-0"
                  >
                    {!selectedAgentModel?.efforts.length && (
                      <option value="">{tr("默认")}</option>
                    )}
                    {selectedAgentModel?.efforts.map((effort) => (
                      <option key={effort} value={effort}>
                        {effort}
                      </option>
                    ))}
                  </SettingSelect>
                </label>
              </div>

              <TranslationPreviewBox
                canTest={canTestTranslation}
                busy={busy}
                pending={probeMutation.isPending}
                data={probeMutation.data}
                error={probeMutation.error}
                onTest={() => probeMutation.mutate()}
              />
            </div>
          </SettingCard>
        </SettingSection>
      )}

      <SettingSection title={tr("翻译偏好")}>
        <SettingCard>
          <SettingRow
            title={tr("阅读翻译目标语言")}
            description={tr(
              "在讨论区、PR 描述和邮件正文中点击翻译时使用的默认目标语言。",
            )}
            control={
              <SettingSelect
                aria-label={tr("阅读翻译目标语言")}
                value={saved.reading_target_language}
                disabled={busy}
                onChange={(e) =>
                  savePatch({ reading_target_language: e.target.value })
                }
                className="min-w-[180px]"
              >
                {READING_LANGUAGES.map((item) => (
                  <option key={item.value} value={item.value}>
                    {item.label()}
                  </option>
                ))}
              </SettingSelect>
            }
          />
        </SettingCard>
      </SettingSection>

      <p className="text-[11.5px] text-[#6B7280]">
        {tr(
          "API Key 仅保存在本机 Coranto 私有配置目录（权限 0600），不会回传到浏览器，也不会暴露给受限的 Agent 进程。",
        )}
      </p>
    </section>
  );
}

const PREVIEW_SAMPLE = "Fix null pointer dereference when session expires.";

function TranslationPreviewBox({
  canTest,
  busy,
  pending,
  data,
  error,
  onTest,
}: {
  canTest: boolean;
  busy: boolean;
  pending: boolean;
  data?: {
    provider_label: string;
    translated_sample: string;
    elapsed_ms: number;
  };
  error?: Error | null;
  onTest: () => void;
}) {
  return (
    <div className="rounded-[10px] border border-black/[0.07] bg-[#F8F9FB] px-3.5 py-2.5 space-y-1.5">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11.5px] font-medium text-[#6B7280]">
          {tr("翻译预览")}
          {data && (
            <span className="ml-1.5 font-normal text-[#1A7F37] tabular-nums">
              · {(data.elapsed_ms / 1000).toFixed(2)} s
            </span>
          )}
        </span>
        <button
          type="button"
          disabled={busy || !canTest}
          onClick={onTest}
          className={SETTING_BTN_SECONDARY + " !h-[26px] !px-2.5 !text-[11.5px]"}
        >
          {pending ? (
            <LoaderCircle className="w-3 h-3 animate-spin" />
          ) : (
            <PlugZap className="w-3 h-3" />
          )}
          <span>{tr("测试翻译")}</span>
        </button>
      </div>
      <div className="text-[12.5px] text-[#1D1D1F] leading-[1.55]">
        {PREVIEW_SAMPLE}
      </div>
      <div
        role="status"
        className={`min-h-[22px] border-l-2 pl-2.5 text-[12.5px] leading-[1.55] ${
          error
            ? "border-[#CF222E]/50 text-[#B42318]"
            : data
              ? "border-[#0071E3]/35 text-[#4B5563]"
              : "border-black/[0.1] text-[#9CA3AF]"
        }`}
      >
        {pending ? (
          <span className="inline-flex items-center gap-1.5 text-[#0058B3]">
            <LoaderCircle className="w-3 h-3 animate-spin shrink-0" />
            <span>{tr("正在翻译…")}</span>
          </span>
        ) : error ? (
          <span className="inline-flex items-center gap-1.5">
            <CircleAlert className="w-3.5 h-3.5 shrink-0" />
            <span>{error.message}</span>
          </span>
        ) : data ? (
          data.translated_sample
        ) : (
          tr("点击右上角「测试翻译」实时预览译文效果")
        )}
      </div>
    </div>
  );
}
