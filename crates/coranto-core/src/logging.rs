use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Structured log severity shared across `corantod`, desktop shell, and frontend.
///
/// Variant ordering matches ascending severity so `level >= min_level` filters
/// naturally.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS,
)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LogLevel {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "trace" => Ok(Self::Trace),
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" | "warning" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            other => Err(format!(
                "invalid log level `{other}` (expected trace, debug, info, warn, or error)"
            )),
        }
    }
}

/// Output format used for stderr logging in `corantod`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

impl LogFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

impl fmt::Display for LogFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LogFormat {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            other => Err(format!(
                "invalid log format `{other}` (expected text or json)"
            )),
        }
    }
}

/// Single redacted structured log entry persisted in rolling JSONL files and
/// served by `GET /api/v1/logs` and `GET /api/v1/logs/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LogEntryDto {
    #[ts(type = "number")]
    pub timestamp_unix_ms: u64,
    pub level: LogLevel,
    pub source: String,
    pub component: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fields: Option<BTreeMap<String, String>>,
}

/// Filtered list of redacted runtime log entries returned by `GET /api/v1/logs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LogListResponse {
    pub entries: Vec<LogEntryDto>,
    pub log_dir: String,
    pub log_level: LogLevel,
    pub log_format: LogFormat,
    #[ts(type = "number")]
    pub total_retained: usize,
}

/// Client-reported diagnostic log payload accepted by `POST /api/v1/logs/frontend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FrontendLogEventRequest {
    pub level: LogLevel,
    pub component: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fields: Option<BTreeMap<String, String>>,
}

/// Response returned by `POST /api/v1/logs/frontend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FrontendLogEventResponse {
    pub accepted: bool,
}

/// Redacted diagnostic bundle returned by `GET /api/v1/logs/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiagnosticLogBundleDto {
    #[ts(type = "number")]
    pub exported_at: u64,
    pub daemon_version: String,
    pub api_version: String,
    pub log_level: LogLevel,
    pub log_format: LogFormat,
    pub redacted: bool,
    pub entries: Vec<LogEntryDto>,
}
