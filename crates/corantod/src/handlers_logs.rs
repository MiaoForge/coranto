use std::collections::BTreeMap;
use std::str::FromStr;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use coranto_core::{
    DiagnosticLogBundleDto, FrontendLogEventRequest, FrontendLogEventResponse, LogEntryDto,
    LogLevel, LogListResponse, API_VERSION,
};
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::logging::{unix_ms_now, FRONTEND_TRACING_TARGET};
use crate::server::AppState;

/// Maximum UTF-8 byte length allowed for frontend `component`.
pub const MAX_FRONTEND_COMPONENT_BYTES: usize = 128;
/// Maximum UTF-8 byte length allowed for frontend `message`.
pub const MAX_FRONTEND_MESSAGE_BYTES: usize = 4096;
/// Maximum number of structured `fields` allowed in a single frontend log event.
pub const MAX_FRONTEND_FIELDS_COUNT: usize = 24;
/// Maximum UTF-8 byte length allowed for a frontend field key.
pub const MAX_FRONTEND_FIELD_KEY_BYTES: usize = 64;
/// Maximum UTF-8 byte length allowed for a frontend field value.
pub const MAX_FRONTEND_FIELD_VALUE_BYTES: usize = 1024;

/// Query parameters accepted by `GET /api/v1/logs`.
#[derive(Debug, Default, Deserialize)]
pub struct LogsQuery {
    pub level: Option<String>,
    pub component: Option<String>,
    pub q: Option<String>,
    pub limit: Option<usize>,
}

/// `GET /api/v1/logs?level=&component=&q=&limit=`
///
/// Requires an active authenticated session and returns filtered redacted entries.
pub async fn list_logs_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LogsQuery>,
) -> Result<Json<LogListResponse>, HttpError> {
    require_session(&state, &headers)?;

    let min_level = match query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) if raw.eq_ignore_ascii_case("all") => None,
        Some(raw) => Some(
            LogLevel::from_str(raw)
                .map_err(|msg| HttpError::bad_request("invalid_log_level", msg))?,
        ),
        None => None,
    };

    let response = state.log_hub.query(
        min_level,
        query.component.as_deref(),
        query.q.as_deref(),
        query.limit,
    );
    Ok(Json(response))
}

/// `POST /api/v1/logs/frontend`
///
/// Requires full mutation authentication (`Origin` + session cookie + CSRF token),
/// enforces strict payload bounds, redacts secrets/sensitive keys, records the
/// entry in `LogHub`, and emits a structured `tracing` event with `source = "frontend"`.
pub async fn ingest_frontend_log_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<FrontendLogEventRequest>,
) -> Result<Json<FrontendLogEventResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let component = req.component.trim();
    if component.is_empty() || component.len() > MAX_FRONTEND_COMPONENT_BYTES {
        return Err(HttpError::bad_request(
            "invalid_log_event",
            format!("component must be 1..={MAX_FRONTEND_COMPONENT_BYTES} bytes"),
        ));
    }

    let message = req.message.trim();
    if message.is_empty() || message.len() > MAX_FRONTEND_MESSAGE_BYTES {
        return Err(HttpError::bad_request(
            "invalid_log_event",
            format!("message must be 1..={MAX_FRONTEND_MESSAGE_BYTES} bytes"),
        ));
    }

    let fields = match req.fields {
        Some(map) => {
            if map.len() > MAX_FRONTEND_FIELDS_COUNT {
                return Err(HttpError::bad_request(
                    "invalid_log_event",
                    format!("fields must contain at most {MAX_FRONTEND_FIELDS_COUNT} entries"),
                ));
            }
            let mut validated = BTreeMap::new();
            for (k, v) in map {
                let key = k.trim();
                if key.is_empty() || key.len() > MAX_FRONTEND_FIELD_KEY_BYTES {
                    return Err(HttpError::bad_request(
                        "invalid_log_event",
                        format!("field keys must be 1..={MAX_FRONTEND_FIELD_KEY_BYTES} bytes"),
                    ));
                }
                if v.len() > MAX_FRONTEND_FIELD_VALUE_BYTES {
                    return Err(HttpError::bad_request(
                        "invalid_log_event",
                        format!(
                            "field values must be at most {MAX_FRONTEND_FIELD_VALUE_BYTES} bytes"
                        ),
                    ));
                }
                validated.insert(key.to_owned(), v);
            }
            if validated.is_empty() {
                None
            } else {
                Some(validated)
            }
        }
        None => None,
    };

    let entry = LogEntryDto {
        timestamp_unix_ms: unix_ms_now(),
        level: req.level,
        source: "frontend".to_owned(),
        component: component.to_owned(),
        message: message.to_owned(),
        fields,
    };

    let redacted = state.log_hub.record(entry);
    emit_frontend_tracing_event(&redacted);

    Ok(Json(FrontendLogEventResponse { accepted: true }))
}

fn emit_frontend_tracing_event(entry: &LogEntryDto) {
    let fields_summary = entry
        .fields
        .as_ref()
        .and_then(|map| serde_json::to_string(map).ok());
    match entry.level {
        LogLevel::Trace => {
            tracing::trace!(
                target: FRONTEND_TRACING_TARGET,
                source = "frontend",
                component = %entry.component,
                fields = fields_summary.as_deref().unwrap_or(""),
                "{}",
                entry.message
            );
        }
        LogLevel::Debug => {
            tracing::debug!(
                target: FRONTEND_TRACING_TARGET,
                source = "frontend",
                component = %entry.component,
                fields = fields_summary.as_deref().unwrap_or(""),
                "{}",
                entry.message
            );
        }
        LogLevel::Info => {
            tracing::info!(
                target: FRONTEND_TRACING_TARGET,
                source = "frontend",
                component = %entry.component,
                fields = fields_summary.as_deref().unwrap_or(""),
                "{}",
                entry.message
            );
        }
        LogLevel::Warn => {
            tracing::warn!(
                target: FRONTEND_TRACING_TARGET,
                source = "frontend",
                component = %entry.component,
                fields = fields_summary.as_deref().unwrap_or(""),
                "{}",
                entry.message
            );
        }
        LogLevel::Error => {
            tracing::error!(
                target: FRONTEND_TRACING_TARGET,
                source = "frontend",
                component = %entry.component,
                fields = fields_summary.as_deref().unwrap_or(""),
                "{}",
                entry.message
            );
        }
    }
}

/// `GET /api/v1/logs/export`
///
/// Requires an active authenticated session and returns a redacted diagnostic bundle.
pub async fn export_logs_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<DiagnosticLogBundleDto>, HttpError> {
    require_session(&state, &headers)?;
    Ok(Json(
        state
            .log_hub
            .export_bundle(env!("CARGO_PKG_VERSION"), API_VERSION),
    ))
}
