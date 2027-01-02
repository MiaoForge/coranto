//! Native translation settings, per-vendor API adapters (OpenAI, Google Gemini,
//! DeepSeek, OpenRouter, Ollama, Custom OpenAI-compatible, and local ACP Agent),
//! live model discovery, and HTTP handlers.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{extract::State, http::HeaderMap, Json};
use coranto_acp::{AcpError, SessionNewParams, SessionPromptParams};
use coranto_core::{
    usage::TokenCounts, AcpSessionEvent, AgentModelSelection, AgentProviderChoice,
    AgentTranslationConfigDto, ApiProviderConfigDto, ApiProviderConfigUpdate,
    ListTranslationModelsRequest, ListTranslationModelsResponse, ProviderKind,
    SaveTranslationSettingsRequest, TranslateDraftRequest, TranslateDraftResponse, TranslateMode,
    TranslateTargetKind, TranslateTextRequest, TranslateTextResponse, TranslationModelDto,
    TranslationModelInfoRequest, TranslationModelInfoResponse, TranslationProbeRequest,
    TranslationProbeResponse, TranslationSettingsDto, TranslationVendor,
};
use coranto_mcp::{sanitize_and_wrap_72_columns, strip_forbidden_trailers};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::{
    error::HttpError,
    handlers::{require_mutation_auth, require_session},
    providers,
    secret_file::write_secret_file,
    server::AppState,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredApiProviderConfig {
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    reasoning_effort: String,
    #[serde(default)]
    api_key: String,
}

impl StoredApiProviderConfig {
    fn default_for(vendor: TranslationVendor) -> Self {
        Self {
            base_url: vendor.default_base_url().to_owned(),
            model: vendor.default_model().to_owned(),
            reasoning_effort: String::new(),
            api_key: String::new(),
        }
    }

    fn effective_base_url(&self, vendor: TranslationVendor) -> String {
        let trimmed = self.base_url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            vendor.default_base_url().to_owned()
        }
    }

    fn effective_model(&self, vendor: TranslationVendor) -> String {
        let trimmed = self.model.trim();
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            vendor.default_model().to_owned()
        }
    }

    fn to_dto(&self, vendor: TranslationVendor) -> ApiProviderConfigDto {
        ApiProviderConfigDto {
            base_url: self.effective_base_url(vendor),
            model: self.effective_model(vendor),
            reasoning_effort: self.reasoning_effort.clone(),
            has_api_key: !self.api_key.trim().is_empty(),
            api_key_hint: mask_api_key(&self.api_key),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct StoredTranslationSettings {
    #[serde(default)]
    vendor: TranslationVendor,
    #[serde(default)]
    reading_target_language: String,
    #[serde(default)]
    providers: BTreeMap<TranslationVendor, StoredApiProviderConfig>,
    #[serde(default)]
    agent: AgentTranslationConfigDto,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedVendorModels {
    base_url: String,
    models: Vec<TranslationModelDto>,
    fetched_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedModelEfforts {
    efforts: Vec<String>,
    fetched_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TranslationModelCache {
    #[serde(default)]
    vendors: BTreeMap<TranslationVendor, CachedVendorModels>,
    /// Keyed by `"{vendor}:{base_url}:{model}"`.
    #[serde(default)]
    efforts: BTreeMap<String, CachedModelEfforts>,
}

impl TranslationModelCache {
    fn effort_key(vendor: TranslationVendor, base_url: &str, model: &str) -> String {
        format!("{}:{}:{}", vendor.as_str(), base_url, model)
    }

    fn invalidate_vendor(&mut self, vendor: TranslationVendor) {
        self.vendors.remove(&vendor);
        let prefix = format!("{}:", vendor.as_str());
        self.efforts.retain(|k, _| !k.starts_with(&prefix));
    }
}

fn unix_secs_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_cache_stale(fetched_at: i64, now: i64) -> bool {
    now.saturating_sub(fetched_at) >= MODEL_CACHE_TTL_SECS
}

/// In-memory fallback store (for settings when `coranto_home` is unavailable),
/// lazy-loaded persistent model/capability cache, and shared HTTP client.
#[derive(Clone)]
pub(crate) struct TranslationSettingsStore {
    memory: Arc<RwLock<StoredTranslationSettings>>,
    model_cache: Arc<RwLock<Option<TranslationModelCache>>>,
    http_client: reqwest::Client,
}

impl TranslationSettingsStore {
    pub(crate) fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            memory: Arc::default(),
            model_cache: Arc::default(),
            http_client: build_http_client()?,
        })
    }

    pub(crate) fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }
}

fn storage_error() -> HttpError {
    HttpError::internal(
        "translation_settings",
        "Cannot access translation settings storage",
    )
}

pub(crate) fn mask_api_key(key: &str) -> Option<String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return Some("••••".to_owned());
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("{prefix}•••{suffix}"))
}

impl StoredTranslationSettings {
    fn provider_cfg(&self, vendor: TranslationVendor) -> StoredApiProviderConfig {
        self.providers
            .get(&vendor)
            .cloned()
            .unwrap_or_else(|| StoredApiProviderConfig::default_for(vendor))
    }

    fn to_dto(&self) -> TranslationSettingsDto {
        let mut providers = BTreeMap::new();
        for vendor in TranslationVendor::API_VENDORS {
            let cfg = self.provider_cfg(vendor);
            providers.insert(vendor, cfg.to_dto(vendor));
        }
        TranslationSettingsDto {
            vendor: self.vendor,
            reading_target_language: self.reading_target_language.clone(),
            providers,
            agent: self.agent.clone(),
        }
    }
}

fn validate_base_url(raw: &str, field: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LEN || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            format!("Invalid {field}"),
        ));
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| {
        HttpError::bad_request(
            "invalid_translation_settings",
            format!("Invalid {field}: must be a valid http(s) URL"),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            format!("Invalid {field}: must be a clean http(s) URL without credentials or query"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_model_name(raw: &str, field: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MODEL_LEN || trimmed.chars().any(char::is_control)
    {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            format!("Invalid {field}"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_api_key_input(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.len() > MAX_API_KEY_LEN || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Invalid API key format",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_reasoning_effort(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.len() <= 64 && !trimmed.chars().any(char::is_control) {
        Ok(trimmed.to_owned())
    } else {
        Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Invalid reasoning_effort",
        ))
    }
}

fn validate_language_tag(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.len() > 32 || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Invalid target language",
        ));
    }
    Ok(trimmed.to_owned())
}

fn merge_api_provider_config(
    vendor: TranslationVendor,
    existing: &StoredApiProviderConfig,
    update: &ApiProviderConfigUpdate,
    require_model_and_url: bool,
) -> Result<StoredApiProviderConfig, HttpError> {
    let raw_url = update
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| existing.effective_base_url(vendor));

    let base_url = if raw_url.is_empty() {
        if require_model_and_url {
            return Err(HttpError::bad_request(
                "invalid_translation_settings",
                format!("Base URL is required for {}", vendor.display_name()),
            ));
        }
        String::new()
    } else {
        validate_base_url(&raw_url, &format!("{} base_url", vendor.display_name()))?
    };

    let raw_model = update.model.trim();
    let model = if raw_model.is_empty() {
        if require_model_and_url {
            let fallback = vendor.default_model();
            if fallback.is_empty() {
                return Err(HttpError::bad_request(
                    "invalid_translation_settings",
                    format!("Model is required for {}", vendor.display_name()),
                ));
            }
            fallback.to_owned()
        } else {
            String::new()
        }
    } else {
        validate_model_name(raw_model, &format!("{} model", vendor.display_name()))?
    };

    let api_key = if update.clear_api_key {
        String::new()
    } else if let Some(raw_key) = &update.api_key {
        let cleaned = validate_api_key_input(raw_key)?;
        if cleaned.is_empty() {
            existing.api_key.clone()
        } else {
            cleaned
        }
    } else {
        existing.api_key.clone()
    };

    let reasoning_effort = match &update.reasoning_effort {
        Some(raw) => validate_reasoning_effort(raw)?,
        None => existing.reasoning_effort.clone(),
    };

    Ok(StoredApiProviderConfig {
        base_url,
        model,
        reasoning_effort,
        api_key,
    })
}

fn validate_agent_config(cfg: &AgentTranslationConfigDto) -> Result<(), HttpError> {
    if let Some(model) = &cfg.model {
        if !providers::valid(model) {
            return Err(HttpError::bad_request(
                "invalid_translation_settings",
                "Invalid agent model selection",
            ));
        }
    }
    Ok(())
}

async fn load_model_cache(state: &AppState) -> TranslationModelCache {
    if let Some(cached) = state.translation_settings.model_cache.read().await.as_ref() {
        return cached.clone();
    }
    let loaded = match &state.sandbox_config.coranto_home {
        Some(dir) => match tokio::fs::read(dir.join(MODEL_CACHE_FILE)).await {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_default(),
            Err(_) => TranslationModelCache::default(),
        },
        None => TranslationModelCache::default(),
    };
    *state.translation_settings.model_cache.write().await = Some(loaded.clone());
    loaded
}

async fn persist_model_cache(state: &AppState, cache: &TranslationModelCache) {
    *state.translation_settings.model_cache.write().await = Some(cache.clone());
    let Some(dir) = &state.sandbox_config.coranto_home else {
        return;
    };
    let Ok(serialized) = serde_json::to_string_pretty(cache) else {
        return;
    };
    let path = dir.join(MODEL_CACHE_FILE);
    let _ = tokio::task::spawn_blocking(move || write_secret_file(&path, &serialized)).await;
}

async fn invalidate_vendor_model_cache(state: &AppState, vendor: TranslationVendor) {
    let mut cache = load_model_cache(state).await;
    cache.invalidate_vendor(vendor);
    persist_model_cache(state, &cache).await;
}

pub(crate) async fn load_stored(state: &AppState) -> Result<StoredTranslationSettings, HttpError> {
    let Some(dir) = &state.sandbox_config.coranto_home else {
        return Ok(state.translation_settings.memory.read().await.clone());
    };
    match tokio::fs::read(dir.join(TRANSLATION_SETTINGS_FILE)).await {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| storage_error()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(_) => Err(storage_error()),
    }
}

async fn persist_stored(
    state: &AppState,
    settings: &StoredTranslationSettings,
) -> Result<(), HttpError> {
    let Some(dir) = &state.sandbox_config.coranto_home else {
        *state.translation_settings.memory.write().await = settings.clone();
        return Ok(());
    };
    let serialized = serde_json::to_string_pretty(settings).map_err(|_| storage_error())?;
    let path = dir.join(TRANSLATION_SETTINGS_FILE);
    tokio::task::spawn_blocking(move || write_secret_file(&path, &serialized))
        .await
        .map_err(|_| storage_error())?
        .map_err(|_| storage_error())
}

/// `GET /api/v1/translation/settings`
pub(crate) async fn get_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<TranslationSettingsDto>, HttpError> {
    require_session(&state, &headers)?;
    let stored = load_stored(&state).await?;
    Ok(Json(stored.to_dto()))
}

/// `PUT /api/v1/translation/settings`
pub(crate) async fn save_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SaveTranslationSettingsRequest>,
) -> Result<Json<TranslationSettingsDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    validate_agent_config(&req.agent)?;
    let reading_target_language = validate_language_tag(&req.reading_target_language)?;

    let existing = load_stored(&state).await?;
    let mut providers_map = existing.providers.clone();

    let mut invalidated_vendors = Vec::new();
    for (vendor, update) in &req.providers {
        if *vendor == TranslationVendor::Agent {
            continue;
        }
        let current = existing.provider_cfg(*vendor);
        let merged = merge_api_provider_config(*vendor, &current, update, false)?;
        if merged.api_key != current.api_key
            || merged.effective_base_url(*vendor) != current.effective_base_url(*vendor)
        {
            invalidated_vendors.push(*vendor);
        }
        providers_map.insert(*vendor, merged);
    }

    let next = StoredTranslationSettings {
        vendor: req.vendor,
        reading_target_language,
        providers: providers_map,
        agent: req.agent,
    };
    persist_stored(&state, &next).await?;
    for v in invalidated_vendors {
        invalidate_vendor_model_cache(&state, v).await;
    }
    Ok(Json(next.to_dto()))
}

fn describe_target_language(code: &str) -> (&str, &str) {
    match code.trim() {
        "" | "zh-CN" | "zh" | "zh-Hans" => ("zh-CN", "Simplified Chinese (简体中文)"),
        "zh-TW" | "zh-Hant" => ("zh-TW", "Traditional Chinese (繁體中文，台灣)"),
        "zh-HK" => ("zh-HK", "Traditional Chinese (繁體中文，香港)"),
        "en" | "en-US" | "en-GB" => ("en", "English"),
        "ja" | "ja-JP" => ("ja", "Japanese (日本語)"),
        "ko" | "ko-KR" => ("ko", "Korean (한국어)"),
        "fr" => ("fr", "French"),
        "de" => ("de", "German"),
        "es" => ("es", "Spanish"),
        other => (other, other),
    }
}

fn build_prompts(
    mode: TranslateMode,
    source_text: &str,
    target_language: &str,
    context_hint: Option<&str>,
) -> (String, String, String) {
    let hint_line = context_hint
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(|h| format!("\nContext: {h}"))
        .unwrap_or_default();

    match mode {
        TranslateMode::Reading => {
            let (code, lang_label) = describe_target_language(target_language);
            let system = format!(
                "You are a senior software engineer translating code reviews, GitHub pull requests, and open-source mailing list discussions into natural, idiomatic {lang_label}.\n\
                 Rules:\n\
                 - Prioritize fluent, idiomatic engineering phrasing in {lang_label} — reorder clauses naturally and avoid stiff word-for-word translationese.\n\
                 - Use authentic developer terminology (for Chinese, e.g., translate 'eviction' as '淘汰/清理' not '驱逐', 'active map' as '活跃映射表' not '活动映射', 'iterations' in tests as '次运行' not '迭代'; keep widely used terms like panic, flaky, token, CI, PR, diff, lock, race natural or untranslated where appropriate).\n\
                 - Keep code identifiers, CLI flags, API/symbol names, file paths, commit hashes, @mentions, URLs, and error codes exact and untranslated.\n\
                 - Preserve Markdown formatting, inline `code`, and `>` quote markers.\n\
                 - If the input contains numbered segment tags like [[0]]...[[/0]], preserve the exact [[N]]...[[/N]] tags around each corresponding translated segment in the same order without adding, merging, or removing tags.\n\
                 - Output ONLY the translated text with no preamble, explanations, or surrounding quotes.\n\
                 - If a segment is already natural {lang_label}, keep it as-is with minimal edits."
            );
            let user = format!("{source_text}{hint_line}");
            (system, user, code.to_owned())
        }
        TranslateMode::GithubPrComment => {
            let system = "You are a senior software engineer writing a GitHub pull request review comment in natural, concise, constructive English.\n\
                 Rules:\n\
                 - Rewrite the user's draft into idiomatic English that sounds like an experienced open-source maintainer — polite, direct, and free of awkward literal phrasing.\n\
                 - Preserve Markdown formatting, code blocks, inline `code`, file paths, symbol names, and @mentions.\n\
                 - Output ONLY the translated Markdown comment with no preamble or surrounding quotes.\n\
                 - Never include Signed-off-by: or Tested-by: trailers."
                .to_owned();
            let user = format!("{source_text}{hint_line}");
            (system, user, "en".to_owned())
        }
        TranslateMode::GithubPrSummary => {
            let system = "You are a senior software engineer writing a GitHub pull request review summary in crisp, constructive, idiomatic English.\n\
                 Rules:\n\
                 - Rewrite the user's draft into clear, natural English suitable for an upstream PR review.\n\
                 - Preserve Markdown formatting, code blocks, inline `code`, file paths, symbol names, and @mentions.\n\
                 - Output ONLY the translated summary with no preamble or surrounding quotes.\n\
                 - Never include Signed-off-by: or Tested-by: trailers."
                .to_owned();
            let user = format!("{source_text}{hint_line}");
            (system, user, "en".to_owned())
        }
        TranslateMode::MailingList72Col => {
            let system = "You are a senior open-source kernel/systems maintainer writing a plain-text mailing list code review reply in clear, polite, idiomatic English.\n\
                 Rules:\n\
                 - Rewrite the user's draft into concise, natural technical English matching Linux/open-source mailing list etiquette.\n\
                 - Wrap prose lines at 72 columns.\n\
                 - Preserve any inline `>` quote markers.\n\
                 - Output ONLY the translated plain-text reply with no preamble or surrounding quotes.\n\
                 - Never include Signed-off-by: or Tested-by: trailers."
                .to_owned();
            let user = format!("{source_text}{hint_line}");
            (system, user, "en".to_owned())
        }
    }
}

fn postprocess_translation(mode: TranslateMode, raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    match mode {
        TranslateMode::Reading => (trimmed.to_owned(), false),
        TranslateMode::GithubPrComment | TranslateMode::GithubPrSummary => {
            let (cleaned, stripped) = strip_forbidden_trailers(trimmed);
            (cleaned.trim().to_owned(), stripped)
        }
        TranslateMode::MailingList72Col => sanitize_and_wrap_72_columns(trimmed),
    }
}

fn build_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn map_upstream_status(provider: &str, status: reqwest::StatusCode) -> HttpError {
    let detail = match status.as_u16() {
        401 | 403 => format!(
            "{provider} authentication failed (HTTP {})",
            status.as_u16()
        ),
        404 => format!("{provider} endpoint or model not found (HTTP 404)"),
        429 => format!("{provider} rate limit exceeded (HTTP 429)"),
        400..=499 => format!("{provider} rejected the request (HTTP {})", status.as_u16()),
        _ => format!(
            "{provider} upstream service error (HTTP {})",
            status.as_u16()
        ),
    };
    HttpError::service_unavailable("translation_provider_error", detail)
}

fn map_reqwest_error(provider: &str, err: &reqwest::Error) -> HttpError {
    let detail = if err.is_timeout() {
        format!("{provider} request timed out")
    } else if err.is_connect() {
        format!("Cannot connect to {provider} endpoint")
    } else {
        format!("{provider} request failed")
    };
    HttpError::service_unavailable("translation_provider_error", detail)
}

fn extract_openai_text(body: &Value) -> Option<String> {
    let content = body
        .get("choices")?
        .as_array()?
        .first()?
        .get("message")?
        .get("content")?;
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    if let Some(parts) = content.as_array() {
        let joined: String = parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

fn standard_reasoning_efforts() -> Vec<String> {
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
fn parse_reasoning_efforts_from_error(body: &Value) -> Option<Vec<String>> {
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

async fn probe_openai_responses_efforts(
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

async fn probe_openai_reasoning_efforts(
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
fn extract_openai_model_efforts_explicit(item: &Value) -> Option<Vec<String>> {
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

fn extract_openai_model_efforts(item: &Value) -> Vec<String> {
    extract_openai_model_efforts_explicit(item).unwrap_or_default()
}

fn extract_gemini_model_efforts(id: &str, item: &Value) -> Vec<String> {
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

fn extract_openai_models(body: &Value) -> Vec<TranslationModelDto> {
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

fn extract_gemini_models(body: &Value) -> Vec<TranslationModelDto> {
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

fn openai_models_endpoint(base_url: &str) -> String {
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

fn gemini_models_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/v1beta") || trimmed.ends_with("/v1") {
        format!("{trimmed}/models?pageSize=200")
    } else {
        format!("{trimmed}/v1beta/models?pageSize=200")
    }
}

async fn fetch_vendor_models_live(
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
    headers: HeaderMap,
    Json(req): Json<ListTranslationModelsRequest>,
) -> Result<Json<ListTranslationModelsResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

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
                            bg_state.translation_settings.http_client(),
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
        state.translation_settings.http_client(),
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

async fn fetch_model_efforts_live(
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
    headers: HeaderMap,
    Json(req): Json<TranslationModelInfoRequest>,
) -> Result<Json<TranslationModelInfoResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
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
                    bg_state.translation_settings.http_client(),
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
        state.translation_settings.http_client(),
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

fn extract_openai_responses_text(body: &Value) -> Option<String> {
    if let Some(text) = body.get("output_text").and_then(Value::as_str) {
        if !text.trim().is_empty() {
            return Some(text.to_owned());
        }
    }
    let output = body.get("output")?.as_array()?;
    let mut joined = String::new();
    for item in output {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        if let Some(parts) = item.get("content").and_then(Value::as_array) {
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(kind, "output_text" | "text") {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        joined.push_str(text);
                    }
                }
            }
        }
    }
    if joined.trim().is_empty() {
        None
    } else {
        Some(joined)
    }
}

struct TranslationCallResult {
    text: String,
    provider_label: String,
    usage_provider: String,
    usage_model: Option<String>,
    usage_counts: Option<TokenCounts>,
    reported_usd: Option<f64>,
}

fn build_token_counts(
    input: u64,
    output: u64,
    total_raw: Option<u64>,
    cached_read: u64,
    cached_write: u64,
    thought: u64,
) -> Option<TokenCounts> {
    let total = total_raw
        .filter(|&t| t == input.saturating_add(output) && t > 0)
        .unwrap_or_else(|| input.saturating_add(output));
    if total == 0 {
        return None;
    }
    let cached_read = cached_read.min(input);
    let cached_write = cached_write.min(input.saturating_sub(cached_read));
    let thought = thought.min(output);
    let counts = TokenCounts {
        total_tokens: total,
        input_tokens: Some(input),
        output_tokens: Some(output),
        cached_read_tokens: Some(cached_read),
        cached_write_tokens: Some(cached_write),
        thought_tokens: Some(thought),
    };
    counts.valid().then_some(counts)
}

fn extract_openai_responses_usage(body: &Value) -> (Option<TokenCounts>, Option<f64>) {
    let Some(usage) = body.get("usage") else {
        return (None, None);
    };
    let input = usage
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = usage.get("total_tokens").and_then(Value::as_u64);
    let cached_read = usage
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thought = usage
        .get("output_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost = usage.get("cost").and_then(Value::as_f64);
    (
        build_token_counts(input, output, total, cached_read, 0, thought),
        cost,
    )
}

fn extract_openai_chat_usage(body: &Value) -> (Option<TokenCounts>, Option<f64>) {
    let Some(usage) = body.get("usage") else {
        return (None, None);
    };
    let input = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = usage.get("total_tokens").and_then(Value::as_u64);
    let cached_read = usage
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64))
        .unwrap_or(0);
    let thought = usage
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost = usage.get("cost").and_then(Value::as_f64);
    (
        build_token_counts(input, output, total, cached_read, 0, thought),
        cost,
    )
}

fn extract_gemini_usage(body: &Value) -> Option<TokenCounts> {
    let meta = body.get("usageMetadata")?;
    let input = meta
        .get("promptTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let candidates = meta
        .get("candidatesTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thought = meta
        .get("thoughtsTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // Gemini's `candidatesTokenCount` excludes `thoughtsTokenCount`, whereas
    // Coranto's `TokenCounts.output_tokens` includes reasoning/thought tokens.
    let output = candidates.saturating_add(thought);
    let total = meta.get("totalTokenCount").and_then(Value::as_u64);
    let cached_read = meta
        .get("cachedContentTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    build_token_counts(input, output, total, cached_read, 0, thought)
}

async fn translate_via_openai_responses(
    client: &reqwest::Client,
    cfg: &StoredApiProviderConfig,
    system_prompt: &str,
    user_prompt: &str,
    timeout: Duration,
) -> Result<TranslationCallResult, HttpError> {
    let vendor_name = TranslationVendor::Openai.display_name();
    let base = validate_base_url(
        &cfg.effective_base_url(TranslationVendor::Openai),
        "OpenAI base_url",
    )?;
    let model = validate_model_name(
        &cfg.effective_model(TranslationVendor::Openai),
        "OpenAI model",
    )?;
    let api_key = cfg.api_key.trim();
    if api_key.is_empty() {
        return Err(HttpError::bad_request(
            "translation_missing_api_key",
            "OpenAI API key is not configured",
        ));
    }

    let endpoint = if base.ends_with("/responses") {
        base
    } else {
        format!("{base}/responses")
    };

    let mut body_json = json!({
        "model": model,
        "instructions": system_prompt,
        "input": user_prompt,
        "store": false
    });
    let effort = cfg.reasoning_effort.trim();
    if !effort.is_empty() {
        if let Some(obj) = body_json.as_object_mut() {
            obj.insert("reasoning".to_owned(), json!({ "effort": effort }));
        }
    }
    let payload = serde_json::to_vec(&body_json)
        .map_err(|_| HttpError::internal("translation_http", "Failed to serialize request"))?;

    let resp = client
        .post(&endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .bearer_auth(api_key)
        .body(payload)
        .send()
        .await
        .map_err(|err| map_reqwest_error(vendor_name, &err))?;
    if !resp.status().is_success() {
        return Err(map_upstream_status(vendor_name, resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| map_reqwest_error(vendor_name, &err))?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| {
        HttpError::service_unavailable("translation_provider_error", "OpenAI returned invalid JSON")
    })?;
    let text = extract_openai_responses_text(&body).ok_or_else(|| {
        HttpError::service_unavailable(
            "translation_provider_error",
            "OpenAI returned an empty translation",
        )
    })?;
    let (usage_counts, reported_usd) = extract_openai_responses_usage(&body);
    Ok(TranslationCallResult {
        text,
        provider_label: format!("{vendor_name} · {model}"),
        usage_provider: TranslationVendor::Openai.as_str().to_owned(),
        usage_model: Some(model),
        usage_counts,
        reported_usd,
    })
}

async fn translate_via_openai_compatible(
    client: &reqwest::Client,
    vendor: TranslationVendor,
    cfg: &StoredApiProviderConfig,
    system_prompt: &str,
    user_prompt: &str,
    timeout: Duration,
) -> Result<TranslationCallResult, HttpError> {
    let vendor_name = vendor.display_name();
    let base = validate_base_url(
        &cfg.effective_base_url(vendor),
        &format!("{vendor_name} base_url"),
    )?;
    let model = validate_model_name(
        &cfg.effective_model(vendor),
        &format!("{vendor_name} model"),
    )?;
    let api_key = cfg.api_key.trim();
    if vendor.requires_api_key() && api_key.is_empty() {
        return Err(HttpError::bad_request(
            "translation_missing_api_key",
            format!("{vendor_name} API key is not configured"),
        ));
    }

    let endpoint = if base.ends_with("/chat/completions") {
        base
    } else {
        format!("{base}/chat/completions")
    };

    let mut body_json = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ]
    });
    let effort = cfg.reasoning_effort.trim();
    if !effort.is_empty() {
        if let Some(obj) = body_json.as_object_mut() {
            obj.insert(
                "reasoning_effort".to_owned(),
                Value::String(effort.to_owned()),
            );
        }
    }
    // OpenAI reasoning models reject `temperature` unless reasoning is off, so omit
    // `temperature` for OpenAI or whenever a non-none reasoning_effort is set.
    let include_temperature =
        vendor != TranslationVendor::Openai && (effort.is_empty() || effort == "none");
    if include_temperature {
        if let Some(obj) = body_json.as_object_mut() {
            obj.insert("temperature".to_owned(), json!(0.2));
        }
    }
    let payload = serde_json::to_vec(&body_json)
        .map_err(|_| HttpError::internal("translation_http", "Failed to serialize request"))?;

    let mut req = client
        .post(&endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }

    let resp = req
        .send()
        .await
        .map_err(|err| map_reqwest_error(vendor_name, &err))?;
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
            format!("{vendor_name} returned invalid JSON"),
        )
    })?;
    let text = extract_openai_text(&body).ok_or_else(|| {
        HttpError::service_unavailable(
            "translation_provider_error",
            format!("{vendor_name} returned an empty translation"),
        )
    })?;
    let (usage_counts, reported_usd) = extract_openai_chat_usage(&body);
    Ok(TranslationCallResult {
        text,
        provider_label: format!("{vendor_name} · {model}"),
        usage_provider: vendor.as_str().to_owned(),
        usage_model: Some(model),
        usage_counts,
        reported_usd,
    })
}

fn build_gemini_thinking_config(model: &str, effort: &str) -> Option<Value> {
    let level = effort.trim().to_ascii_lowercase();
    if level.is_empty() {
        return None;
    }
    let lower_model = model.to_ascii_lowercase();
    // Gemini 3+ models use `thinkingLevel`; Gemini 2.5 models use `thinkingBudget`.
    let is_gemini_3_or_newer = lower_model.starts_with("gemini-3")
        || lower_model.starts_with("gemini-4")
        || lower_model.starts_with("gemini-5");
    if is_gemini_3_or_newer {
        let mapped = match level.as_str() {
            "none" | "minimal" => "MINIMAL",
            "low" => "LOW",
            "medium" => "MEDIUM",
            "high" => "HIGH",
            _ => return None,
        };
        Some(json!({ "thinkingLevel": mapped }))
    } else {
        let budget = match level.as_str() {
            "none" => 0,
            "minimal" => 256,
            "low" => 1024,
            "medium" => 4096,
            "high" => 16384,
            _ => return None,
        };
        Some(json!({ "thinkingBudget": budget }))
    }
}

fn extract_gemini_text(body: &Value) -> Option<String> {
    let parts = body
        .get("candidates")?
        .as_array()?
        .first()?
        .get("content")?
        .get("parts")?
        .as_array()?;
    let joined: String = parts
        .iter()
        .filter(|part| part.get("thought").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();
    if joined.trim().is_empty() {
        None
    } else {
        Some(joined)
    }
}

async fn translate_via_gemini(
    client: &reqwest::Client,
    cfg: &StoredApiProviderConfig,
    system_prompt: &str,
    user_prompt: &str,
    timeout: Duration,
) -> Result<TranslationCallResult, HttpError> {
    let base = validate_base_url(
        &cfg.effective_base_url(TranslationVendor::Gemini),
        "Gemini base_url",
    )?;
    let model = validate_model_name(
        &cfg.effective_model(TranslationVendor::Gemini),
        "Gemini model",
    )?;
    let api_key = cfg.api_key.trim();
    if api_key.is_empty() {
        return Err(HttpError::bad_request(
            "translation_missing_api_key",
            "Google Gemini API key is not configured",
        ));
    }
    let model_segment = model.strip_prefix("models/").unwrap_or(&model);
    let endpoint = if base.ends_with("/v1beta") || base.ends_with("/v1") {
        format!("{base}/models/{model_segment}:generateContent")
    } else {
        format!("{base}/v1beta/models/{model_segment}:generateContent")
    };

    let mut generation_config = json!({
        "temperature": 0.2
    });
    if let Some(thinking_cfg) = build_gemini_thinking_config(model_segment, &cfg.reasoning_effort) {
        if let Some(obj) = generation_config.as_object_mut() {
            obj.insert("thinkingConfig".to_owned(), thinking_cfg);
        }
    }

    let payload = serde_json::to_vec(&json!({
        "systemInstruction": {
            "parts": [{ "text": system_prompt }]
        },
        "contents": [{
            "role": "user",
            "parts": [{ "text": user_prompt }]
        }],
        "generationConfig": generation_config
    }))
    .map_err(|_| HttpError::internal("translation_http", "Failed to serialize request"))?;

    let resp = client
        .post(&endpoint)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header("x-goog-api-key", api_key)
        .body(payload)
        .send()
        .await
        .map_err(|err| map_reqwest_error("Google Gemini", &err))?;
    if !resp.status().is_success() {
        return Err(map_upstream_status("Google Gemini", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| map_reqwest_error("Google Gemini", &err))?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| {
        HttpError::service_unavailable(
            "translation_provider_error",
            "Google Gemini returned invalid JSON",
        )
    })?;
    let text = extract_gemini_text(&body).ok_or_else(|| {
        HttpError::service_unavailable(
            "translation_provider_error",
            "Google Gemini returned an empty translation",
        )
    })?;
    let usage_counts = extract_gemini_usage(&body);
    Ok(TranslationCallResult {
        text,
        provider_label: format!("Google Gemini · {model_segment}"),
        usage_provider: TranslationVendor::Gemini.as_str().to_owned(),
        usage_model: Some(model_segment.to_owned()),
        usage_counts,
        reported_usd: None,
    })
}

fn map_acp_translation_error(stage: &'static str, err: AcpError) -> HttpError {
    let msg = match err {
        AcpError::Timeout { .. } => "timeout",
        AcpError::RpcError { code: -32000, .. } => "authentication required",
        AcpError::RpcError { .. } => "request rejected",
        AcpError::UnexpectedEof { .. } | AcpError::Closed => "adapter exited",
        AcpError::Protocol(_) => "unsupported configuration",
        _ => "transport error",
    };
    HttpError::service_unavailable(
        "translation_provider_error",
        format!("Agent translation {stage} · {msg}"),
    )
}

async fn collect_acp_prompt_events<F, T, E>(
    session_id: &str,
    rx: &mut tokio::sync::mpsc::Receiver<AcpSessionEvent>,
    prompt_fut: F,
) -> Result<(T, String, Option<String>, Option<TokenCounts>), E>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    let mut reply = String::new();
    let mut usage_counts: Option<TokenCounts> = None;
    let mut usage_model: Option<String> = None;
    let mut record_event = |event: AcpSessionEvent| match event {
        AcpSessionEvent::TextChunk {
            session_id: ev_session_id,
            text,
            is_thought: false,
        } if ev_session_id == session_id => {
            reply.push_str(&text);
        }
        AcpSessionEvent::TokenUsage {
            session_id: ev_session_id,
            model,
            counts,
        } if ev_session_id == session_id => {
            if counts.valid() {
                usage_counts = Some(counts);
            }
            if model.is_some() {
                usage_model = model;
            }
        }
        _ => {}
    };

    tokio::pin!(prompt_fut);
    let mut rx_open = true;
    let prompt_result = loop {
        tokio::select! {
            biased;
            maybe_event = rx.recv(), if rx_open => {
                match maybe_event {
                    Some(event) => record_event(event),
                    None => rx_open = false,
                }
            }
            res = &mut prompt_fut => break res,
        }
    };
    let output = prompt_result?;

    while let Ok(event) = rx.try_recv() {
        record_event(event);
    }

    Ok((output, reply, usage_model, usage_counts))
}

async fn translate_via_agent(
    state: &AppState,
    cfg: &AgentTranslationConfigDto,
    system_prompt: &str,
    user_prompt: &str,
    timeout: Duration,
) -> Result<TranslationCallResult, HttpError> {
    let provider_prefs = providers::load(&state.sandbox_config).await?;
    let provider_kind = cfg.provider.unwrap_or(provider_prefs.primary);
    providers::check_enabled(state, provider_kind.as_str()).await?;

    let selection: Option<AgentModelSelection> = cfg
        .model
        .clone()
        .or_else(|| provider_prefs.models.get(&provider_kind).cloned());

    let choice = match provider_kind {
        ProviderKind::Codex => AgentProviderChoice::Codex,
        ProviderKind::Agy => AgentProviderChoice::Agy,
        ProviderKind::Omp => AgentProviderChoice::Omp,
        ProviderKind::GenericAcp => AgentProviderChoice::GenericAcp,
    };

    let root = tempfile::tempdir().map_err(|_| storage_error())?;
    let path = root.path().join("translate");
    tokio::fs::create_dir(&path)
        .await
        .map_err(|_| storage_error())?;

    let mut conn = state
        .provider_transport
        .connect_workspace(choice, &path, "native-translate", true, &state.shutdown)
        .await
        .map_err(|_| {
            HttpError::service_unavailable(
                "translation_provider_error",
                "Cannot launch isolated ACP adapter for translation",
            )
        })?;

    let full_prompt = format!("{system_prompt}\n\n{user_prompt}");
    let cwd = path.display().to_string();
    let run = async {
        let mut rx = conn
            .client
            .take_event_receiver()
            .ok_or_else(storage_error)?;
        conn.client
            .initialize("coranto", env!("CARGO_PKG_VERSION"))
            .await
            .map_err(|e| map_acp_translation_error("initialize", e))?;
        let session = conn
            .client
            .session_new(SessionNewParams {
                cwd,
                mcp_servers: Vec::new(),
                model: None,
            })
            .await
            .map_err(|e| map_acp_translation_error("session/new", e))?;
        if let Some(model_sel) = &selection {
            if providers::valid(model_sel) {
                conn.client
                    .configure_model(&session.session_id, model_sel)
                    .await
                    .map_err(|e| map_acp_translation_error("session/set_config_option", e))?;
            }
        }
        let (_, reply, usage_model, usage_counts) = collect_acp_prompt_events(
            &session.session_id,
            &mut rx,
            conn.client
                .session_prompt(SessionPromptParams::text(&session.session_id, full_prompt)),
        )
        .await
        .map_err(|e| map_acp_translation_error("session/prompt", e))?;
        if reply.trim().is_empty() {
            return Err(HttpError::service_unavailable(
                "translation_provider_error",
                "Agent returned an empty translation",
            ));
        }
        Ok((reply, usage_model, usage_counts))
    };

    let outcome = tokio::select! {
        _ = state.shutdown.cancelled() => Err(HttpError::service_unavailable("translation_stop", "Shutting down")),
        res = tokio::time::timeout(timeout, run) => res.unwrap_or_else(|_| {
            Err(HttpError::service_unavailable("translation_timeout", "Agent translation timed out"))
        }),
    };
    conn.client.shutdown().await;

    let label = match &selection {
        Some(sel) => format!("Agent ({}) · {}", provider_kind.as_str(), sel.model),
        None => format!("Agent ({})", provider_kind.as_str()),
    };
    let fallback_model = selection.as_ref().map(|s| s.model.clone());
    outcome.map(
        |(text, reported_model, usage_counts)| TranslationCallResult {
            text,
            provider_label: label,
            usage_provider: provider_kind.as_str().to_owned(),
            usage_model: reported_model.or(fallback_model),
            usage_counts,
            reported_usd: None,
        },
    )
}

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

    let client = state.translation_settings.http_client();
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
    headers: HeaderMap,
    Json(req): Json<TranslateTextRequest>,
) -> Result<Json<TranslateTextResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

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
    headers: HeaderMap,
    Json(req): Json<TranslationProbeRequest>,
) -> Result<Json<TranslationProbeResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_api_keys_safely() {
        assert_eq!(mask_api_key(""), None);
        assert_eq!(mask_api_key("   "), None);
        assert_eq!(mask_api_key("short"), Some("••••".to_owned()));
        assert_eq!(
            mask_api_key("sk-proj-1234567890abcd"),
            Some("sk-•••abcd".to_owned())
        );
    }

    #[test]
    fn validates_base_urls_and_rejects_credentials() {
        assert_eq!(
            validate_base_url("https://api.openai.com/v1/", "base_url").unwrap(),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            validate_base_url("http://127.0.0.1:11434/v1", "base_url").unwrap(),
            "http://127.0.0.1:11434/v1"
        );
        assert!(validate_base_url("ftp://example.com", "base_url").is_err());
        assert!(validate_base_url("https://user:pass@api.openai.com/v1", "base_url").is_err());
        assert!(validate_base_url("https://api.openai.com/v1?key=abc", "base_url").is_err());
    }

    #[test]
    fn extracts_openai_and_gemini_models() {
        let openai = json!({
            "data": [
                { "id": "gpt-4o-mini" },
                { "id": "gpt-4.1", "name": "GPT-4.1" },
                { "id": "gpt-4o-mini" }
            ]
        });
        let list = extract_openai_models(&openai);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "gpt-4.1");
        assert_eq!(list[0].name, "GPT-4.1");
        assert_eq!(list[1].id, "gpt-4o-mini");

        let gemini = json!({
            "models": [
                {
                    "name": "models/gemini-2.5-flash",
                    "displayName": "Gemini 2.5 Flash",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/text-embedding-004",
                    "displayName": "Text Embedding",
                    "supportedGenerationMethods": ["embedContent"]
                }
            ]
        });
        let g_list = extract_gemini_models(&gemini);
        assert_eq!(g_list.len(), 1);
        assert_eq!(g_list[0].id, "gemini-2.5-flash");
        assert_eq!(g_list[0].name, "Gemini 2.5 Flash (gemini-2.5-flash)");
    }

    #[test]
    fn model_cache_ttl_and_vendor_invalidation() {
        let now = 1_700_000_000;
        assert!(!is_cache_stale(now - 60, now));
        assert!(!is_cache_stale(now - (MODEL_CACHE_TTL_SECS - 1), now));
        assert!(is_cache_stale(now - MODEL_CACHE_TTL_SECS, now));

        let mut cache = TranslationModelCache::default();
        cache.vendors.insert(
            TranslationVendor::Openai,
            CachedVendorModels {
                base_url: "https://api.openai.com/v1".to_owned(),
                models: vec![],
                fetched_at: now,
            },
        );
        cache.efforts.insert(
            TranslationModelCache::effort_key(
                TranslationVendor::Openai,
                "https://api.openai.com/v1",
                "gpt-6-luna",
            ),
            CachedModelEfforts {
                efforts: vec!["low".to_owned(), "max".to_owned()],
                fetched_at: now,
            },
        );
        cache.efforts.insert(
            TranslationModelCache::effort_key(
                TranslationVendor::Gemini,
                "https://generativelanguage.googleapis.com",
                "gemini-2.5-flash",
            ),
            CachedModelEfforts {
                efforts: vec!["low".to_owned()],
                fetched_at: now,
            },
        );

        cache.invalidate_vendor(TranslationVendor::Openai);
        assert!(!cache.vendors.contains_key(&TranslationVendor::Openai));
        assert_eq!(cache.efforts.len(), 1);
        assert!(cache.efforts.keys().next().unwrap().starts_with("gemini:"));
    }

    #[test]
    fn parses_openai_reasoning_effort_validation_errors() {
        let supported = json!({
            "error": {
                "message": "Invalid value: '__coranto_probe__'. Supported values are: 'none', 'low', 'medium', 'high', 'xhigh', and 'max'."
            }
        });
        assert_eq!(
            parse_reasoning_efforts_from_error(&supported),
            Some(vec![
                "none".to_owned(),
                "low".to_owned(),
                "medium".to_owned(),
                "high".to_owned(),
                "xhigh".to_owned(),
                "max".to_owned(),
            ])
        );

        let unsupported = json!({
            "error": {
                "message": "Unsupported parameter: 'reasoning_effort' is not supported with this model."
            }
        });
        assert_eq!(
            parse_reasoning_efforts_from_error(&unsupported),
            Some(Vec::new())
        );
    }

    #[test]
    fn postprocess_strips_forbidden_trailers_on_writing_modes() {
        let raw = "Looks good to me.\n\nSigned-off-by: Bot <bot@example.com>";
        let (cleaned, stripped) = postprocess_translation(TranslateMode::GithubPrComment, raw);
        assert!(stripped);
        assert_eq!(cleaned, "Looks good to me.");

        let (reading, reading_stripped) = postprocess_translation(TranslateMode::Reading, raw);
        assert!(!reading_stripped);
        assert_eq!(reading, raw);
    }

    #[tokio::test]
    async fn collect_acp_prompt_events_drains_concurrently_without_dropping_chunks() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();

        let producer = tokio::spawn(async move {
            // Emit far more than the channel capacity (260 thought chunks + 50 text chunks + usage)
            // using non-blocking try_send just like AcpClient's reader loop.
            for idx in 0..260 {
                tx.try_send(AcpSessionEvent::TextChunk {
                    session_id: "sess-1".to_owned(),
                    text: format!("thought-{idx}"),
                    is_thought: true,
                })
                .expect("thought chunk should not overflow while collector is draining");
                if idx % 8 == 7 {
                    tokio::task::yield_now().await;
                }
            }
            for idx in 0..50 {
                tx.try_send(AcpSessionEvent::TextChunk {
                    session_id: "sess-1".to_owned(),
                    text: format!("[{idx}]"),
                    is_thought: false,
                })
                .expect("text chunk should not overflow while collector is draining");
                if idx % 8 == 7 {
                    tokio::task::yield_now().await;
                }
            }
            // Also send an event for another session that must be ignored.
            tx.try_send(AcpSessionEvent::TextChunk {
                session_id: "sess-other".to_owned(),
                text: "IGNORED".to_owned(),
                is_thought: false,
            })
            .expect("other session chunk should fit");
            // Queue final chunk + usage right before completing the prompt future to test tail drain.
            tx.try_send(AcpSessionEvent::TextChunk {
                session_id: "sess-1".to_owned(),
                text: "[tail]".to_owned(),
                is_thought: false,
            })
            .expect("tail chunk should fit");
            tx.try_send(AcpSessionEvent::TokenUsage {
                session_id: "sess-1".to_owned(),
                model: Some("codex-mini".to_owned()),
                counts: TokenCounts {
                    total_tokens: 420,
                    input_tokens: Some(300),
                    output_tokens: Some(120),
                    cached_read_tokens: Some(0),
                    cached_write_tokens: Some(0),
                    thought_tokens: Some(40),
                },
            })
            .expect("usage event should fit");
            let _ = done_tx.send(());
        });

        let ((), reply, model, counts) = collect_acp_prompt_events("sess-1", &mut rx, async move {
            done_rx.await.map_err(|_| "canceled")?;
            Ok::<(), &'static str>(())
        })
        .await
        .expect("prompt collection should succeed");

        producer.await.unwrap();

        let expected: String = (0..50)
            .map(|i| format!("[{i}]"))
            .chain(std::iter::once("[tail]".to_owned()))
            .collect();
        assert_eq!(reply, expected);
        assert_eq!(model.as_deref(), Some("codex-mini"));
        assert_eq!(counts.map(|c| c.total_tokens), Some(420));
    }

    async fn read_http_request(
        stream: &mut tokio::net::TcpStream,
        buf: &mut Vec<u8>,
    ) -> Option<String> {
        use tokio::io::AsyncReadExt;

        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        };

        let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let request_line = header_text.lines().next()?.to_owned();
        let content_length = header_text
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .next()
            .unwrap_or(0);
        let total_len = header_end + 4 + content_length;
        while buf.len() < total_len {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        buf.drain(..total_len);
        Some(request_line)
    }

    #[tokio::test]
    async fn shared_http_client_reuses_keep_alive_connection_and_disables_redirects() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_srv = Arc::clone(&accepted);

        let server = tokio::spawn(async move {
            let mut handlers = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                accepted_srv.fetch_add(1, Ordering::SeqCst);
                handlers.push(tokio::spawn(async move {
                    let mut buf = Vec::new();
                    while let Some(req_line) = read_http_request(&mut stream, &mut buf).await {
                        if req_line.contains("/redirect/") {
                            let resp = "HTTP/1.1 302 Found\r\nLocation: /v1/chat/completions\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes()).await;
                        } else {
                            let body = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                        }
                    }
                }));
            }
            for h in handlers {
                let _ = h.await;
            }
        });

        let store = TranslationSettingsStore::new().expect("init store");
        let client = store.http_client();
        let cfg = StoredApiProviderConfig {
            base_url: format!("http://{addr}/v1"),
            model: "local-model".to_owned(),
            reasoning_effort: String::new(),
            api_key: String::new(),
        };

        let first = translate_via_openai_compatible(
            client,
            TranslationVendor::Ollama,
            &cfg,
            "sys",
            "hi",
            Duration::from_secs(5),
        )
        .await
        .expect("first request");
        let second = translate_via_openai_compatible(
            client,
            TranslationVendor::Ollama,
            &cfg,
            "sys",
            "again",
            Duration::from_secs(5),
        )
        .await
        .expect("second request");
        assert_eq!(first.text, "ok");
        assert_eq!(second.text, "ok");

        let redirect_cfg = StoredApiProviderConfig {
            base_url: format!("http://{addr}/redirect/v1"),
            ..cfg
        };
        let err = translate_via_openai_compatible(
            client,
            TranslationVendor::Ollama,
            &redirect_cfg,
            "sys",
            "redirect",
            Duration::from_secs(5),
        )
        .await
        .err()
        .expect("redirect must not be followed");
        assert_eq!(err.code, "translation_provider_error");
        assert!(err.message.contains("302"), "{}", err.message);

        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "shared reqwest::Client must reuse the keep-alive TCP connection"
        );
        drop(store);
        server.abort();
    }

    #[tokio::test]
    async fn shared_http_client_applies_per_request_timeout_without_breaking_reuse() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;
        use tokio::sync::Notify;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let release = Arc::new(Notify::new());
        let release_srv = Arc::clone(&release);

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let release_conn = Arc::clone(&release_srv);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let Some(req_line) = read_http_request(&mut stream, &mut buf).await else {
                        return;
                    };
                    if req_line.contains("/slow/") {
                        release_conn.notified().await;
                        return;
                    }
                    let body = r#"{"output_text":"fast ok"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let store = TranslationSettingsStore::new().expect("init store");
        let client = store.http_client();
        let slow_cfg = StoredApiProviderConfig {
            base_url: format!("http://{addr}/slow/v1"),
            model: "gpt-test".to_owned(),
            reasoning_effort: String::new(),
            api_key: "sk-test-1234".to_owned(),
        };

        let err = translate_via_openai_responses(
            client,
            &slow_cfg,
            "sys",
            "hi",
            Duration::from_millis(80),
        )
        .await
        .err()
        .expect("slow request must time out");
        assert_eq!(err.code, "translation_provider_error");
        assert_eq!(err.message, "OpenAI request timed out");

        let fast_cfg = StoredApiProviderConfig {
            base_url: format!("http://{addr}/fast/v1"),
            ..slow_cfg
        };
        let ok =
            translate_via_openai_responses(client, &fast_cfg, "sys", "hi", Duration::from_secs(5))
                .await
                .expect("fast request must succeed on same client");
        assert_eq!(ok.text, "fast ok");

        release.notify_waiters();
        server.await.expect("join server");
    }
}
