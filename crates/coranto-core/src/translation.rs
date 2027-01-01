use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AgentModelSelection, ProviderKind};

pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-4o-mini";
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-2.5-flash";
pub const DEFAULT_DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com/v1";
pub const DEFAULT_DEEPSEEK_MODEL: &str = "deepseek-chat";
pub const DEFAULT_OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
pub const DEFAULT_OPENROUTER_MODEL: &str = "openai/gpt-4o-mini";
pub const DEFAULT_OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434/v1";
pub const DEFAULT_OLLAMA_MODEL: &str = "qwen2.5:7b";

/// Selected service vendor for native translation requests.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS,
)]
#[serde(rename_all = "snake_case")]
pub enum TranslationVendor {
    Openai,
    Gemini,
    Deepseek,
    Openrouter,
    Ollama,
    CustomOpenai,
    #[default]
    Agent,
}

impl TranslationVendor {
    pub const API_VENDORS: [Self; 6] = [
        Self::Openai,
        Self::Gemini,
        Self::Deepseek,
        Self::Openrouter,
        Self::Ollama,
        Self::CustomOpenai,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Gemini => "gemini",
            Self::Deepseek => "deepseek",
            Self::Openrouter => "openrouter",
            Self::Ollama => "ollama",
            Self::CustomOpenai => "custom_openai",
            Self::Agent => "agent",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Openai => "OpenAI",
            Self::Gemini => "Google Gemini",
            Self::Deepseek => "DeepSeek",
            Self::Openrouter => "OpenRouter",
            Self::Ollama => "Ollama",
            Self::CustomOpenai => "Custom API",
            Self::Agent => "Agent",
        }
    }

    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Openai => DEFAULT_OPENAI_BASE_URL,
            Self::Gemini => DEFAULT_GEMINI_BASE_URL,
            Self::Deepseek => DEFAULT_DEEPSEEK_BASE_URL,
            Self::Openrouter => DEFAULT_OPENROUTER_BASE_URL,
            Self::Ollama => DEFAULT_OLLAMA_BASE_URL,
            Self::CustomOpenai | Self::Agent => "",
        }
    }

    pub const fn default_model(self) -> &'static str {
        ""
    }

    pub const fn requires_api_key(self) -> bool {
        matches!(
            self,
            Self::Openai | Self::Gemini | Self::Deepseek | Self::Openrouter
        )
    }
}

/// Safe view of an API-key translation provider's settings returned to the UI.
///
/// Raw API keys are never returned to the browser.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ApiProviderConfigDto {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    pub has_api_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key_hint: Option<String>,
}

/// Update payload for an API-key translation provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ApiProviderConfigUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

/// Agent-provider translation settings (reusing local ACP coding agents).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentTranslationConfigDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<AgentModelSelection>,
}

/// Response payload for `GET /api/v1/translation/settings` and `PUT /api/v1/translation/settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslationSettingsDto {
    pub vendor: TranslationVendor,
    /// Empty string means follow the active UI locale.
    pub reading_target_language: String,
    pub providers: BTreeMap<TranslationVendor, ApiProviderConfigDto>,
    pub agent: AgentTranslationConfigDto,
}

/// Request payload for `PUT /api/v1/translation/settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SaveTranslationSettingsRequest {
    pub vendor: TranslationVendor,
    pub reading_target_language: String,
    #[serde(default)]
    pub providers: BTreeMap<TranslationVendor, ApiProviderConfigUpdate>,
    pub agent: AgentTranslationConfigDto,
}

/// Request payload for `POST /api/v1/translation/models`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ListTranslationModelsRequest {
    pub vendor: TranslationVendor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

/// A single model returned by a translation provider's model listing endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslationModelDto {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

/// Response payload for `POST /api/v1/translation/models`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ListTranslationModelsResponse {
    pub vendor: TranslationVendor,
    pub models: Vec<TranslationModelDto>,
}

/// Request payload for `POST /api/v1/translation/model-info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslationModelInfoRequest {
    pub vendor: TranslationVendor,
    pub model: String,
}

/// Response payload for `POST /api/v1/translation/model-info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslationModelInfoResponse {
    pub vendor: TranslationVendor,
    pub model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

/// Request payload for `POST /api/v1/translation/probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslationProbeRequest {
    pub vendor: TranslationVendor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<ApiProviderConfigUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent: Option<AgentTranslationConfigDto>,
}

/// Response payload for `POST /api/v1/translation/probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslationProbeResponse {
    pub ok: bool,
    pub vendor: TranslationVendor,
    pub provider_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    pub translated_sample: String,
    #[ts(type = "number")]
    pub elapsed_ms: u64,
}

/// Native translation mode covering both reading comprehension and outbound draft composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TranslateMode {
    Reading,
    GithubPrComment,
    GithubPrSummary,
    MailingList72Col,
}

/// Request payload for `POST /api/v1/translate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslateTextRequest {
    pub mode: TranslateMode,
    pub source_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context_hint: Option<String>,
}

/// Response payload for `POST /api/v1/translate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslateTextResponse {
    pub mode: TranslateMode,
    pub vendor: TranslationVendor,
    pub provider_label: String,
    pub translated_text: String,
    pub target_language: String,
    pub stripped_forbidden_trailers: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}
