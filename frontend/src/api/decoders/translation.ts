import type {
  ApiProviderConfigDto,
  ListTranslationModelsResponse,
  TranslateTextResponse,
  TranslationModelDto,
  TranslationModelInfoResponse,
  TranslationProbeResponse,
  TranslationSettingsDto,
  TranslationVendor,
} from "../../generated";
import {
  asRecord,
  makeEnumDecoder,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
  reqStringArray,
} from "./primitives";
import {
  decodeProviderKind,
  decodeSelection,
} from "./agent";

function decodeTranslationVendor(
  value: unknown,
  label: string,
): TranslationVendor {
  if (
    value === "openai" ||
    value === "gemini" ||
    value === "deepseek" ||
    value === "openrouter" ||
    value === "ollama" ||
    value === "custom_openai" ||
    value === "agent"
  ) {
    return value;
  }
  throw new Error(`${label} must be a valid TranslationVendor`);
}

const decodeTranslateMode = makeEnumDecoder("TranslateMode", [
  "reading",
  "github_pr_comment",
  "github_pr_summary",
  "mailing_list72_col",
] as const);

function decodeApiProviderConfig(
  value: unknown,
  label: string,
): ApiProviderConfigDto {
  const obj = asRecord(value, label);
  return {
    base_url: reqString(obj, "base_url", label),
    model: reqString(obj, "model", label),
    reasoning_effort: optString(obj, "reasoning_effort", label) ?? "",
    has_api_key: reqBoolean(obj, "has_api_key", label),
    api_key_hint: optString(obj, "api_key_hint", label),
  };
}

export function decodeTranslationSettings(
  value: unknown,
): TranslationSettingsDto {
  const label = "TranslationSettingsDto";
  const obj = asRecord(value, label);
  const providersObj = asRecord(obj.providers, `${label}.providers`);
  const providers: TranslationSettingsDto["providers"] = {};
  for (const [key, entry] of Object.entries(providersObj)) {
    const vendor = decodeTranslationVendor(key, `${label}.providers`);
    providers[vendor] = decodeApiProviderConfig(
      entry,
      `${label}.providers.${key}`,
    );
  }
  const agent = asRecord(obj.agent, `${label}.agent`);
  const provider =
    agent.provider === undefined || agent.provider === null
      ? undefined
      : decodeProviderKind(agent.provider, `${label}.agent.provider`);
  const model =
    agent.model === undefined || agent.model === null
      ? undefined
      : decodeSelection(agent.model, `${label}.agent.model`);
  return {
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    reading_target_language: reqString(obj, "reading_target_language", label),
    providers,
    agent: {
      provider,
      model,
    },
  };
}

export function decodeListTranslationModelsResponse(
  value: unknown,
): ListTranslationModelsResponse {
  const label = "ListTranslationModelsResponse";
  const obj = asRecord(value, label);
  return {
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    models: reqArray(obj.models, `${label}.models`, (item): TranslationModelDto => {
      const m = asRecord(item, `${label}.model`);
      return {
        id: reqString(m, "id", `${label}.model`),
        name: reqString(m, "name", `${label}.model`),
        efforts:
          m.efforts === undefined
            ? []
            : reqStringArray(m.efforts, `${label}.model.efforts`),
      };
    }),
  };
}

export function decodeTranslationModelInfoResponse(
  value: unknown,
): TranslationModelInfoResponse {
  const label = "TranslationModelInfoResponse";
  const obj = asRecord(value, label);
  return {
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    model: reqString(obj, "model", label),
    efforts:
      obj.efforts === undefined
        ? []
        : reqStringArray(obj.efforts, `${label}.efforts`),
  };
}

export function decodeTranslationProbeResponse(
  value: unknown,
): TranslationProbeResponse {
  const label = "TranslationProbeResponse";
  const obj = asRecord(value, label);
  return {
    ok: reqBoolean(obj, "ok", label),
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    provider_label: reqString(obj, "provider_label", label),
    model: optString(obj, "model", label),
    translated_sample: reqString(obj, "translated_sample", label),
    elapsed_ms: reqNumber(obj, "elapsed_ms", label),
  };
}

export function decodeTranslateTextResponse(
  value: unknown,
): TranslateTextResponse {
  const label = "TranslateTextResponse";
  const obj = asRecord(value, label);
  return {
    mode: decodeTranslateMode(obj.mode, `${label}.mode`),
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    provider_label: reqString(obj, "provider_label", label),
    translated_text: reqString(obj, "translated_text", label),
    target_language: reqString(obj, "target_language", label),
    stripped_forbidden_trailers: reqBoolean(
      obj,
      "stripped_forbidden_trailers",
      label,
    ),
    warnings:
      obj.warnings === undefined
        ? []
        : reqStringArray(obj.warnings, `${label}.warnings`),
  };
}
