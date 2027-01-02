use std::collections::BTreeMap;
use std::sync::Arc;

use axum::{extract::State, Json};
use coranto_core::{
    AgentTranslationConfigDto, ApiProviderConfigDto, ApiProviderConfigUpdate,
    SaveTranslationSettingsRequest, TranslationSettingsDto, TranslationVendor,
};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::{error::HttpError, providers, secret_file::write_secret_file, server::AppState};

use super::models::{invalidate_vendor_model_cache, TranslationModelCache};
use super::providers::build_http_client;
use super::{MAX_API_KEY_LEN, MAX_MODEL_LEN, MAX_URL_LEN, TRANSLATION_SETTINGS_FILE};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct StoredApiProviderConfig {
    #[serde(default)]
    pub(super) base_url: String,
    #[serde(default)]
    pub(super) model: String,
    #[serde(default)]
    pub(super) reasoning_effort: String,
    #[serde(default)]
    pub(super) api_key: String,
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

    pub(super) fn effective_base_url(&self, vendor: TranslationVendor) -> String {
        let trimmed = self.base_url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            vendor.default_base_url().to_owned()
        }
    }

    pub(super) fn effective_model(&self, vendor: TranslationVendor) -> String {
        let trimmed = self.model.trim();
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            vendor.default_model().to_owned()
        }
    }

    pub(super) fn to_dto(&self, vendor: TranslationVendor) -> ApiProviderConfigDto {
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
    pub(super) vendor: TranslationVendor,
    #[serde(default)]
    pub(super) reading_target_language: String,
    #[serde(default)]
    pub(super) providers: BTreeMap<TranslationVendor, StoredApiProviderConfig>,
    #[serde(default)]
    pub(super) agent: AgentTranslationConfigDto,
}

#[derive(Clone)]
pub(crate) struct TranslationSettingsStore {
    memory: Arc<RwLock<StoredTranslationSettings>>,
    pub(super) model_cache: Arc<RwLock<Option<TranslationModelCache>>>,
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

pub(super) fn storage_error() -> HttpError {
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
    pub(super) fn provider_cfg(&self, vendor: TranslationVendor) -> StoredApiProviderConfig {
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

pub(super) fn validate_base_url(raw: &str, field: &str) -> Result<String, HttpError> {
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

pub(super) fn validate_model_name(raw: &str, field: &str) -> Result<String, HttpError> {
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

pub(super) fn validate_api_key_input(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.len() > MAX_API_KEY_LEN || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Invalid API key format",
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_reasoning_effort(raw: &str) -> Result<String, HttpError> {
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

pub(super) fn validate_language_tag(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.len() > 32 || trimmed.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_translation_settings",
            "Invalid target language",
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn merge_api_provider_config(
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

pub(super) fn validate_agent_config(cfg: &AgentTranslationConfigDto) -> Result<(), HttpError> {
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

pub(crate) async fn load_stored(state: &AppState) -> Result<StoredTranslationSettings, HttpError> {
    let Some(dir) = &state.runtime.sandbox_config.coranto_home else {
        return Ok(state
            .services
            .translation_settings
            .memory
            .read()
            .await
            .clone());
    };
    match tokio::fs::read(dir.join(TRANSLATION_SETTINGS_FILE)).await {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| storage_error()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(_) => Err(storage_error()),
    }
}

pub(super) async fn persist_stored(
    state: &AppState,
    settings: &StoredTranslationSettings,
) -> Result<(), HttpError> {
    let Some(dir) = &state.runtime.sandbox_config.coranto_home else {
        *state.services.translation_settings.memory.write().await = settings.clone();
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
) -> Result<Json<TranslationSettingsDto>, HttpError> {
    let stored = load_stored(&state).await?;
    Ok(Json(stored.to_dto()))
}

/// `PUT /api/v1/translation/settings`
pub(crate) async fn save_settings(
    State(state): State<AppState>,
    Json(req): Json<SaveTranslationSettingsRequest>,
) -> Result<Json<TranslationSettingsDto>, HttpError> {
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
