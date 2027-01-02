use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use axum::{extract::State, Json};
use coranto_core::{
    ApiProviderConfigUpdate, ListTranslationModelsRequest, ListTranslationModelsResponse,
    TranslationModelDto, TranslationModelInfoRequest, TranslationModelInfoResponse,
    TranslationVendor,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{error::HttpError, secret_file::write_secret_file, server::AppState};

use super::providers::{map_reqwest_error, map_upstream_status};
use super::settings::{
    load_stored, merge_api_provider_config, validate_base_url, validate_model_name,
};
use super::{
    MAX_LISTED_MODELS, MAX_MODEL_LEN, MODEL_CACHE_FILE, MODEL_CACHE_TTL_SECS, MODEL_LIST_TIMEOUT,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct CachedVendorModels {
    pub(super) base_url: String,
    pub(super) models: Vec<TranslationModelDto>,
    pub(super) fetched_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct CachedModelEfforts {
    pub(super) efforts: Vec<String>,
    pub(super) fetched_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct TranslationModelCache {
    #[serde(default)]
    pub(super) vendors: BTreeMap<TranslationVendor, CachedVendorModels>,
    /// Keyed by `"{vendor}:{base_url}:{model}"`.
    #[serde(default)]
    pub(super) efforts: BTreeMap<String, CachedModelEfforts>,
}

impl TranslationModelCache {
    pub(super) fn effort_key(vendor: TranslationVendor, base_url: &str, model: &str) -> String {
        format!("{}:{}:{}", vendor.as_str(), base_url, model)
    }

    pub(super) fn invalidate_vendor(&mut self, vendor: TranslationVendor) {
        self.vendors.remove(&vendor);
        let prefix = format!("{}:", vendor.as_str());
        self.efforts.retain(|k, _| !k.starts_with(&prefix));
    }
}

pub(super) fn unix_secs_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(super) fn is_cache_stale(fetched_at: i64, now: i64) -> bool {
    now.saturating_sub(fetched_at) >= MODEL_CACHE_TTL_SECS
}

/// In-memory fallback store (for settings when `coranto_home` is unavailable),
/// lazy-loaded persistent model/capability cache, and shared HTTP client.
pub(super) async fn load_model_cache(state: &AppState) -> TranslationModelCache {
    if let Some(cached) = state
        .services
        .translation_settings
        .model_cache
        .read()
        .await
        .as_ref()
    {
        return cached.clone();
    }
    let loaded = match &state.runtime.sandbox_config.coranto_home {
        Some(dir) => match tokio::fs::read(dir.join(MODEL_CACHE_FILE)).await {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_default(),
            Err(_) => TranslationModelCache::default(),
        },
        None => TranslationModelCache::default(),
    };
    *state
        .services
        .translation_settings
        .model_cache
        .write()
        .await = Some(loaded.clone());
    loaded
}

pub(super) async fn persist_model_cache(state: &AppState, cache: &TranslationModelCache) {
    *state
        .services
        .translation_settings
        .model_cache
        .write()
        .await = Some(cache.clone());
    let Some(dir) = &state.runtime.sandbox_config.coranto_home else {
        return;
    };
    let Ok(serialized) = serde_json::to_string_pretty(cache) else {
        return;
    };
    let path = dir.join(MODEL_CACHE_FILE);
    let _ = tokio::task::spawn_blocking(move || write_secret_file(&path, &serialized)).await;
}

pub(super) async fn invalidate_vendor_model_cache(state: &AppState, vendor: TranslationVendor) {
    let mut cache = load_model_cache(state).await;
    cache.invalidate_vendor(vendor);
    persist_model_cache(state, &cache).await;
}

pub(super) fn standard_reasoning_efforts() -> Vec<String> {
    vec![
        "none".to_owned(),
        "minimal".to_owned(),
        "low".to_owned(),
        "medium".to_owned(),
        "high".to_owned(),
    ]
}

/// Parses supported `reasoning_effort` values from an OpenAI-compatible HTTP 400
/// validation error message such as:
/// `Invalid value: '__coranto_probe__'. Supported values are: 'none', 'low', 'medium', 'high', 'xhigh', and 'max'.`
///
/// Returns `Some(vec)` when the server explicitly enumerated supported values,
/// `Some(vec![])` when the server explicitly stated `reasoning_effort` is unsupported,
/// or `None` when the error message could not be interpreted.
pub(super) fn parse_reasoning_efforts_from_error(body: &Value) -> Option<Vec<String>> {
    let message = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| body.get("message").and_then(Value::as_str))?;
    let lower = message.to_ascii_lowercase();

    if lower.contains("unsupported parameter")
        || (lower.contains("reasoning_effort")
            && (lower.contains("not supported") || lower.contains("unknown parameter")))
    {
        return Some(Vec::new());
    }

    let marker_pos = lower
        .find("supported values")
        .or_else(|| lower.find("valid values"))
        .or_else(|| lower.find("must be one of"))?;
    let tail = &message[marker_pos..];

    let mut values = Vec::new();
    let mut chars = tail.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            let mut token = String::new();
            for inner in chars.by_ref() {
                if inner == quote {
                    break;
                }
                token.push(inner);
            }
            let cleaned = token.trim();
            if !cleaned.is_empty()
                && cleaned.len() <= 32
                && cleaned
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && cleaned != "__coranto_probe__"
                && !values.iter().any(|v| v == cleaned)
            {
                values.push(cleaned.to_owned());
            }
        }
    }

    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

pub(super) async fn probe_openai_responses_efforts(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
    model: &str,
    timeout: Duration,
) -> Option<Vec<String>> {
    let endpoint = if base.ends_with("/responses") {
        base.to_owned()
    } else {
        format!("{base}/responses")
    };
    let payload = serde_json::to_vec(&json!({
        "model": model,
        "input": "hi",
        "reasoning": { "effort": "__coranto_probe__" },
        "max_output_tokens": 16,
        "store": false
    }))
    .ok()?;
    let mut req = client
        .post(&endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().await.ok()?;
    if resp.status().as_u16() == 400 || resp.status().as_u16() == 422 {
        let bytes = resp.bytes().await.ok()?;
        let body: Value = serde_json::from_slice(&bytes).ok()?;
        return parse_reasoning_efforts_from_error(&body);
    }
    None
}

pub(super) async fn probe_openai_reasoning_efforts(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
    model: &str,
    timeout: Duration,
) -> Option<Vec<String>> {
    let endpoint = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else {
        format!("{base}/chat/completions")
    };
    let payload = serde_json::to_vec(&json!({
        "model": model,
        "messages": [{ "role": "user", "content": "hi" }],
        "reasoning_effort": "__coranto_probe__",
        "max_completion_tokens": 1
    }))
    .ok()?;
    let mut req = client
        .post(&endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().await.ok()?;
    if resp.status().as_u16() == 400 || resp.status().as_u16() == 422 {
        let bytes = resp.bytes().await.ok()?;
        let body: Value = serde_json::from_slice(&bytes).ok()?;
        return parse_reasoning_efforts_from_error(&body);
    }
    None
}

/// Extracts explicit thinking/reasoning effort metadata from a single OpenAI-compatible
/// model JSON object. Returns `None` when the API did not include any capability fields.
pub(super) fn extract_openai_model_efforts_explicit(item: &Value) -> Option<Vec<String>> {
    for key in [
        "reasoning_efforts",
        "supported_reasoning_efforts",
        "thinking_levels",
    ] {
        if let Some(arr) = item.get(key).and_then(Value::as_array) {
            let list: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
                .map(str::to_owned)
                .collect();
            if !list.is_empty() {
                return Some(list);
            }
        }
    }

    if let Some(params) = item.get("supported_parameters").and_then(Value::as_array) {
        let supports = params.iter().any(|p| {
            matches!(
                p.as_str(),
                Some("reasoning" | "reasoning_effort" | "include_reasoning")
            )
        });
        return Some(if supports {
            standard_reasoning_efforts()
        } else {
            Vec::new()
        });
    }

    if let Some(supported) = [
        item.get("thinking").and_then(Value::as_bool),
        item.get("supports_reasoning").and_then(Value::as_bool),
        item.get("capabilities")
            .and_then(|c| c.get("reasoning"))
            .and_then(Value::as_bool),
    ]
    .into_iter()
    .flatten()
    .next()
    {
        return Some(if supported {
            standard_reasoning_efforts()
        } else {
            Vec::new()
        });
    }

    None
}

pub(super) fn extract_openai_model_efforts(item: &Value) -> Vec<String> {
    extract_openai_model_efforts_explicit(item).unwrap_or_default()
}

pub(super) fn extract_gemini_model_efforts(id: &str, item: &Value) -> Vec<String> {
    let supports_thinking = item.get("thinking").and_then(Value::as_bool) == Some(true);
    if !supports_thinking {
        return Vec::new();
    }
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("gemini-3")
        || lower.starts_with("gemini-4")
        || lower.starts_with("gemini-5")
    {
        vec![
            "minimal".to_owned(),
            "low".to_owned(),
            "medium".to_owned(),
            "high".to_owned(),
        ]
    } else {
        standard_reasoning_efforts()
    }
}

pub(super) fn extract_openai_models(body: &Value) -> Vec<TranslationModelDto> {
    let Some(items) = body.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() || id.len() > MAX_MODEL_LEN || !seen.insert(id.to_owned()) {
            continue;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_MODEL_LEN)
            .unwrap_or(id);
        let efforts = extract_openai_model_efforts(item);
        out.push(TranslationModelDto {
            id: id.to_owned(),
            name: name.to_owned(),
            efforts,
        });
        if out.len() >= MAX_LISTED_MODELS {
            break;
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub(super) fn extract_gemini_models(body: &Value) -> Vec<TranslationModelDto> {
    let Some(items) = body.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if let Some(methods) = item
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
        {
            let supports_generate = methods
                .iter()
                .any(|m| m.as_str() == Some("generateContent"));
            if !supports_generate {
                continue;
            }
        }
        let Some(raw_name) = item.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name);
        if id.is_empty() || id.len() > MAX_MODEL_LEN || !seen.insert(id.to_owned()) {
            continue;
        }
        let display = item
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_MODEL_LEN)
            .unwrap_or(id);
        let efforts = extract_gemini_model_efforts(id, item);
        out.push(TranslationModelDto {
            id: id.to_owned(),
            name: if display == id {
                id.to_owned()
            } else {
                format!("{display} ({id})")
            },
            efforts,
        });
        if out.len() >= MAX_LISTED_MODELS {
            break;
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub(super) fn openai_models_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if let Some(prefix) = trimmed
        .strip_suffix("/chat/completions")
        .or_else(|| trimmed.strip_suffix("/responses"))
    {
        format!("{prefix}/models")
    } else if trimmed.ends_with("/models") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/models")
    }
}

pub(super) fn gemini_models_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/v1beta") || trimmed.ends_with("/v1") {
        format!("{trimmed}/models?pageSize=200")
    } else {
        format!("{trimmed}/v1beta/models?pageSize=200")
    }
}

pub(super) async fn fetch_vendor_models_live(
    client: &reqwest::Client,
    vendor: TranslationVendor,
    base: &str,
    api_key: &str,
) -> Result<Vec<TranslationModelDto>, HttpError> {
    let vendor_name = vendor.display_name();

    let (resp, is_gemini) = if vendor == TranslationVendor::Gemini {
        let endpoint = gemini_models_endpoint(base);
        let resp = client
            .get(&endpoint)
            .timeout(MODEL_LIST_TIMEOUT)
            .header("x-goog-api-key", api_key)
            .send()
            .await
            .map_err(|err| map_reqwest_error(vendor_name, &err))?;
        (resp, true)
    } else {
        let endpoint = openai_models_endpoint(base);
        let mut builder = client.get(&endpoint).timeout(MODEL_LIST_TIMEOUT);
        if !api_key.is_empty() {
            builder = builder.bearer_auth(api_key);
        }
        let resp = builder
            .send()
            .await
            .map_err(|err| map_reqwest_error(vendor_name, &err))?;
        (resp, false)
    };

    if !resp.status().is_success() {
        return Err(map_upstream_status(vendor_name, resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| map_reqwest_error(vendor_name, &err))?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| {
        HttpError::service_unavailable(
            "translation_provider_error",
            format!("{vendor_name} returned invalid JSON for model list"),
        )
    })?;

    Ok(if is_gemini {
        extract_gemini_models(&body)
    } else {
        extract_openai_models(&body)
    })
}

/// `POST /api/v1/translation/models`
pub(crate) async fn list_models(
    State(state): State<AppState>,
    Json(req): Json<ListTranslationModelsRequest>,
) -> Result<Json<ListTranslationModelsResponse>, HttpError> {
    if req.vendor == TranslationVendor::Agent {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Use the Agent provider catalog to list Agent models",
        ));
    }

    let is_ephemeral_override = req.api_key.as_deref().is_some_and(|k| !k.trim().is_empty())
        || req
            .base_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
        || req.clear_api_key;

    let existing = load_stored(&state).await?;
    let current = existing.provider_cfg(req.vendor);
    let merged = merge_api_provider_config(
        req.vendor,
        &current,
        &ApiProviderConfigUpdate {
            base_url: req.base_url,
            model: current.model.clone(),
            reasoning_effort: None,
            api_key: req.api_key,
            clear_api_key: req.clear_api_key,
        },
        false,
    )?;

    let base = validate_base_url(
        &merged.effective_base_url(req.vendor),
        &format!("{} base_url", req.vendor.display_name()),
    )?;
    let api_key = merged.api_key.trim().to_owned();
    if req.vendor.requires_api_key() && api_key.is_empty() {
        return Err(HttpError::bad_request(
            "translation_missing_api_key",
            format!(
                "{} API key is required to load models",
                req.vendor.display_name()
            ),
        ));
    }

    if !is_ephemeral_override {
        let cache = load_model_cache(&state).await;
        if let Some(entry) = cache.vendors.get(&req.vendor) {
            if entry.base_url == base && !entry.models.is_empty() {
                if is_cache_stale(entry.fetched_at, unix_secs_now()) {
                    let bg_state = state.clone();
                    let bg_vendor = req.vendor;
                    let bg_base = base.clone();
                    let bg_key = api_key.clone();
                    tokio::spawn(async move {
                        if let Ok(fresh) = fetch_vendor_models_live(
                            bg_state.services.translation_settings.http_client(),
                            bg_vendor,
                            &bg_base,
                            &bg_key,
                        )
                        .await
                        {
                            if !fresh.is_empty() {
                                let mut c = load_model_cache(&bg_state).await;
                                c.vendors.insert(
                                    bg_vendor,
                                    CachedVendorModels {
                                        base_url: bg_base,
                                        models: fresh,
                                        fetched_at: unix_secs_now(),
                                    },
                                );
                                persist_model_cache(&bg_state, &c).await;
                            }
                        }
                    });
                }
                return Ok(Json(ListTranslationModelsResponse {
                    vendor: req.vendor,
                    models: entry.models.clone(),
                }));
            }
        }
    }

    let models = fetch_vendor_models_live(
        state.services.translation_settings.http_client(),
        req.vendor,
        &base,
        &api_key,
    )
    .await?;

    if !is_ephemeral_override && !models.is_empty() {
        let mut cache = load_model_cache(&state).await;
        cache.vendors.insert(
            req.vendor,
            CachedVendorModels {
                base_url: base,
                models: models.clone(),
                fetched_at: unix_secs_now(),
            },
        );
        persist_model_cache(&state, &cache).await;
    }

    Ok(Json(ListTranslationModelsResponse {
        vendor: req.vendor,
        models,
    }))
}

pub(super) async fn fetch_model_efforts_live(
    client: &reqwest::Client,
    vendor: TranslationVendor,
    base: &str,
    api_key: &str,
    model: &str,
) -> Result<Vec<String>, HttpError> {
    let efforts = match vendor {
        TranslationVendor::Gemini => {
            let segment = model.strip_prefix("models/").unwrap_or(model);
            let endpoint = if base.ends_with("/v1beta") || base.ends_with("/v1") {
                format!("{base}/models/{segment}")
            } else {
                format!("{base}/v1beta/models/{segment}")
            };
            match client
                .get(&endpoint)
                .timeout(MODEL_LIST_TIMEOUT)
                .header("x-goog-api-key", api_key)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => resp
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .map(|v| extract_gemini_model_efforts(segment, &v))
                    .unwrap_or_default(),
                _ => Vec::new(),
            }
        }
        TranslationVendor::Ollama => {
            let origin = base.strip_suffix("/v1").unwrap_or(base);
            let endpoint = format!("{origin}/api/show");
            let payload = serde_json::to_vec(&json!({ "name": model })).unwrap_or_default();
            match client
                .post(&endpoint)
                .timeout(MODEL_LIST_TIMEOUT)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(payload)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => resp
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .map(|v| {
                        let supports = v
                            .get("capabilities")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| arr.iter().any(|c| c.as_str() == Some("thinking")));
                        if supports {
                            standard_reasoning_efforts()
                        } else {
                            Vec::new()
                        }
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            }
        }
        TranslationVendor::Openai => {
            let models_url = openai_models_endpoint(base);
            let detail_url = format!("{models_url}/{model}");
            let mut builder = client.get(&detail_url).timeout(MODEL_LIST_TIMEOUT);
            if !api_key.is_empty() {
                builder = builder.bearer_auth(api_key);
            }
            let explicit = match builder.send().await {
                Ok(resp) if resp.status().is_success() => resp
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .and_then(|v| extract_openai_model_efforts_explicit(&v)),
                _ => None,
            };
            if let Some(efforts) = explicit {
                efforts
            } else if let Some(probed) =
                probe_openai_responses_efforts(client, base, api_key, model, MODEL_LIST_TIMEOUT)
                    .await
            {
                probed
            } else {
                let codex_catalog = crate::agent_models::catalog().await;
                codex_catalog
                    .into_iter()
                    .find(|m| m.id == model)
                    .map(|m| m.efforts)
                    .unwrap_or_default()
            }
        }
        _ => {
            let models_url = openai_models_endpoint(base);
            let detail_url = format!("{models_url}/{model}");
            let mut builder = client.get(&detail_url).timeout(MODEL_LIST_TIMEOUT);
            if !api_key.is_empty() {
                builder = builder.bearer_auth(api_key);
            }
            let explicit = match builder.send().await {
                Ok(resp) if resp.status().is_success() => resp
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .and_then(|v| extract_openai_model_efforts_explicit(&v)),
                _ => None,
            };
            if let Some(efforts) = explicit {
                efforts
            } else {
                probe_openai_reasoning_efforts(client, base, api_key, model, MODEL_LIST_TIMEOUT)
                    .await
                    .unwrap_or_default()
            }
        }
    };
    Ok(efforts)
}

/// `POST /api/v1/translation/model-info`
///
/// Queries the provider's per-model metadata endpoint when a model is selected
/// to determine its supported thinking/reasoning effort levels. Results are
/// persisted locally with a 7-day stale-while-revalidate window.
pub(crate) async fn model_info(
    State(state): State<AppState>,
    Json(req): Json<TranslationModelInfoRequest>,
) -> Result<Json<TranslationModelInfoResponse>, HttpError> {
    if req.vendor == TranslationVendor::Agent {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Use the Agent provider catalog for Agent model capabilities",
        ));
    }
    let model = validate_model_name(&req.model, "model")?;
    let existing = load_stored(&state).await?;
    let cfg = existing.provider_cfg(req.vendor);
    let base = validate_base_url(
        &cfg.effective_base_url(req.vendor),
        &format!("{} base_url", req.vendor.display_name()),
    )?;
    let api_key = cfg.api_key.trim().to_owned();
    if req.vendor.requires_api_key() && api_key.is_empty() {
        return Ok(Json(TranslationModelInfoResponse {
            vendor: req.vendor,
            model,
            efforts: Vec::new(),
        }));
    }

    let cache_key = TranslationModelCache::effort_key(req.vendor, &base, &model);
    let cache = load_model_cache(&state).await;
    if let Some(entry) = cache.efforts.get(&cache_key) {
        if is_cache_stale(entry.fetched_at, unix_secs_now()) {
            let bg_state = state.clone();
            let bg_vendor = req.vendor;
            let bg_base = base.clone();
            let bg_key = api_key.clone();
            let bg_model = model.clone();
            let bg_cache_key = cache_key.clone();
            tokio::spawn(async move {
                if let Ok(fresh) = fetch_model_efforts_live(
                    bg_state.services.translation_settings.http_client(),
                    bg_vendor,
                    &bg_base,
                    &bg_key,
                    &bg_model,
                )
                .await
                {
                    let mut c = load_model_cache(&bg_state).await;
                    c.efforts.insert(
                        bg_cache_key,
                        CachedModelEfforts {
                            efforts: fresh,
                            fetched_at: unix_secs_now(),
                        },
                    );
                    persist_model_cache(&bg_state, &c).await;
                }
            });
        }
        return Ok(Json(TranslationModelInfoResponse {
            vendor: req.vendor,
            model,
            efforts: entry.efforts.clone(),
        }));
    }

    let efforts = fetch_model_efforts_live(
        state.services.translation_settings.http_client(),
        req.vendor,
        &base,
        &api_key,
        &model,
    )
    .await?;
    let mut cache = load_model_cache(&state).await;
    cache.efforts.insert(
        cache_key,
        CachedModelEfforts {
            efforts: efforts.clone(),
            fetched_at: unix_secs_now(),
        },
    );
    persist_model_cache(&state, &cache).await;

    Ok(Json(TranslationModelInfoResponse {
        vendor: req.vendor,
        model,
        efforts,
    }))
}
