//! Native translation settings, per-vendor API adapters (OpenAI, Google Gemini,
//! DeepSeek, OpenRouter, Ollama, Custom OpenAI-compatible, and local ACP Agent),
//! live model discovery, and HTTP handlers.

mod acp;
mod models;
mod prompts;
mod providers;
mod settings;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use axum::{extract::State, Json};
use coranto_core::{
    TranslateDraftRequest, TranslateDraftResponse, TranslateMode, TranslateTargetKind,
    TranslateTextRequest, TranslateTextResponse, TranslationProbeRequest, TranslationProbeResponse,
    TranslationVendor,
};

use crate::{error::HttpError, server::AppState};

use self::acp::translate_via_agent;
use self::models::unix_secs_now;
use self::prompts::{build_prompts, postprocess_translation};
use self::providers::{
    translate_via_gemini, translate_via_openai_compatible, translate_via_openai_responses,
};
use self::settings::{merge_api_provider_config, validate_agent_config};

pub(crate) use self::models::{list_models, model_info};
pub(crate) use self::settings::{
    get_settings, load_stored, save_settings, StoredTranslationSettings, TranslationSettingsStore,
};

const TRANSLATION_SETTINGS_FILE: &str = "translation.json";
const MAX_SOURCE_TEXT_BYTES: usize = 64 * 1024;
const MAX_CONTEXT_HINT_BYTES: usize = 4 * 1024;
const MAX_MODEL_LEN: usize = 256;
const MAX_URL_LEN: usize = 512;
const MAX_API_KEY_LEN: usize = 1024;
const MAX_LISTED_MODELS: usize = 512;
const TRANSLATION_TIMEOUT: Duration = Duration::from_secs(45);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(20);
const MODEL_CACHE_FILE: &str = "translation_models_cache.json";
const MODEL_CACHE_TTL_SECS: i64 = 7 * 24 * 60 * 60;
const PROBE_SAMPLE_TEXT: &str = "Fix null pointer dereference when session expires.";

async fn execute_translation(
    state: &AppState,
    settings: &StoredTranslationSettings,
    mode: TranslateMode,
    source_text: &str,
    target_language: &str,
    context_hint: Option<&str>,
    timeout: Duration,
) -> Result<TranslateTextResponse, HttpError> {
    let (system_prompt, user_prompt, resolved_lang) =
        build_prompts(mode, source_text, target_language, context_hint);

    let client = state.services.translation_settings.http_client();
    let call = match settings.vendor {
        TranslationVendor::Agent => {
            translate_via_agent(
                state,
                &settings.agent,
                &system_prompt,
                &user_prompt,
                timeout,
            )
            .await?
        }
        TranslationVendor::Openai => {
            let cfg = settings.provider_cfg(TranslationVendor::Openai);
            translate_via_openai_responses(client, &cfg, &system_prompt, &user_prompt, timeout)
                .await?
        }
        TranslationVendor::Gemini => {
            let cfg = settings.provider_cfg(TranslationVendor::Gemini);
            translate_via_gemini(client, &cfg, &system_prompt, &user_prompt, timeout).await?
        }
        other => {
            let cfg = settings.provider_cfg(other);
            translate_via_openai_compatible(
                client,
                other,
                &cfg,
                &system_prompt,
                &user_prompt,
                timeout,
            )
            .await?
        }
    };

    if let Some(counts) = call.usage_counts {
        crate::usage::record_translation_usage(
            state.db.pool(),
            &call.usage_provider,
            call.usage_model,
            counts,
            call.reported_usd,
            unix_secs_now(),
        )
        .await;
    }

    let (translated_text, stripped_forbidden_trailers) = postprocess_translation(mode, &call.text);
    if translated_text.is_empty() {
        return Err(HttpError::service_unavailable(
            "translation_provider_error",
            "Translation provider returned empty output",
        ));
    }

    let mut warnings = Vec::new();
    if stripped_forbidden_trailers {
        warnings
            .push("Removed agent-generated Signed-off-by:/Tested-by: trailer line(s).".to_owned());
    }

    Ok(TranslateTextResponse {
        mode,
        vendor: settings.vendor,
        provider_label: call.provider_label,
        translated_text,
        target_language: resolved_lang,
        stripped_forbidden_trailers,
        warnings,
    })
}

/// `POST /api/v1/translate`
pub(crate) async fn translate_text(
    State(state): State<AppState>,
    Json(req): Json<TranslateTextRequest>,
) -> Result<Json<TranslateTextResponse>, HttpError> {
    let source = req.source_text.trim();
    if source.is_empty() {
        return Err(HttpError::bad_request(
            "invalid_translation_request",
            "source_text must not be empty",
        ));
    }
    if source.len() > MAX_SOURCE_TEXT_BYTES {
        return Err(HttpError::bad_request(
            "invalid_translation_request",
            "source_text exceeds the 64 KiB limit",
        ));
    }
    if let Some(hint) = &req.context_hint {
        if hint.len() > MAX_CONTEXT_HINT_BYTES {
            return Err(HttpError::bad_request(
                "invalid_translation_request",
                "context_hint exceeds the 4 KiB limit",
            ));
        }
    }

    let settings = load_stored(&state).await?;
    let target_language = req
        .target_language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let saved = settings.reading_target_language.trim();
            (!saved.is_empty()).then_some(saved)
        })
        .unwrap_or("zh-CN");

    let response = execute_translation(
        &state,
        &settings,
        req.mode,
        source,
        target_language,
        req.context_hint.as_deref(),
        TRANSLATION_TIMEOUT,
    )
    .await?;

    Ok(Json(response))
}

/// `POST /api/v1/translation/probe`
pub(crate) async fn probe_settings(
    State(state): State<AppState>,
    Json(req): Json<TranslationProbeRequest>,
) -> Result<Json<TranslationProbeResponse>, HttpError> {
    let existing = load_stored(&state).await?;
    let mut providers_map = existing.providers.clone();
    if req.vendor != TranslationVendor::Agent {
        if let Some(update) = &req.provider {
            let current = existing.provider_cfg(req.vendor);
            let merged = merge_api_provider_config(req.vendor, &current, update, true)?;
            providers_map.insert(req.vendor, merged);
        }
    }

    let agent = match req.agent {
        Some(agent) => {
            validate_agent_config(&agent)?;
            agent
        }
        None => existing.agent.clone(),
    };

    let candidate = StoredTranslationSettings {
        vendor: req.vendor,
        reading_target_language: existing.reading_target_language.clone(),
        providers: providers_map,
        agent,
    };

    let target_lang = req
        .target_language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let saved = candidate.reading_target_language.trim();
            (!saved.is_empty()).then_some(saved)
        })
        .unwrap_or("zh-CN");

    let started = Instant::now();
    let result = execute_translation(
        &state,
        &candidate,
        TranslateMode::Reading,
        PROBE_SAMPLE_TEXT,
        target_lang,
        None,
        PROBE_TIMEOUT,
    )
    .await?;

    let model = match candidate.vendor {
        TranslationVendor::Agent => candidate.agent.model.map(|m| m.model),
        other => Some(candidate.provider_cfg(other).effective_model(other)),
    };

    Ok(Json(TranslationProbeResponse {
        ok: true,
        vendor: candidate.vendor,
        provider_label: result.provider_label,
        model,
        translated_sample: result.translated_text,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }))
}

/// Optional direct-API dispatch for `POST /api/v1/items/:item_id/agent/translate`
/// when no explicit ACP provider override was requested and the user selected a
/// direct API vendor in Translation Settings.
pub(crate) async fn try_translate_draft_via_direct_provider(
    state: &AppState,
    item_id: &str,
    req: &TranslateDraftRequest,
) -> Result<Option<TranslateDraftResponse>, HttpError> {
    if req.provider.is_some() {
        return Ok(None);
    }
    let settings = load_stored(state).await?;
    if settings.vendor == TranslationVendor::Agent {
        return Ok(None);
    }
    let source = req.source_text.trim();
    if source.is_empty() {
        return Err(HttpError::bad_request(
            "invalid_translation_request",
            "source_text must not be empty",
        ));
    }
    let mode = match req.target {
        TranslateTargetKind::MailingList72Col => TranslateMode::MailingList72Col,
        TranslateTargetKind::GithubPrSummary => TranslateMode::GithubPrSummary,
    };

    match execute_translation(
        state,
        &settings,
        mode,
        source,
        "en",
        req.context_hint.as_deref(),
        TRANSLATION_TIMEOUT,
    )
    .await
    {
        Ok(resp) => Ok(Some(TranslateDraftResponse {
            item_id: item_id.to_owned(),
            target: req.target,
            provider: resp.provider_label,
            suggested_text: resp.translated_text,
            used_fallback: false,
            stripped_forbidden_trailers: resp.stripped_forbidden_trailers,
            warnings: resp.warnings,
        })),
        Err(err) => {
            let (formatted, stripped) = postprocess_translation(mode, source);
            let mut warnings = vec![format!(
                "Translation failed ({}); kept original draft for manual editing.",
                err.message
            )];
            if stripped {
                warnings.push(
                    "Removed agent-restricted Signed-off-by:/Tested-by: trailer line(s)."
                        .to_owned(),
                );
            }
            Ok(Some(TranslateDraftResponse {
                item_id: item_id.to_owned(),
                target: req.target,
                provider: settings.vendor.as_str().to_owned(),
                suggested_text: formatted,
                used_fallback: true,
                stripped_forbidden_trailers: stripped,
                warnings,
            }))
        }
    }
}
