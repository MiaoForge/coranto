use std::time::Duration;

use coranto_core::{usage::TokenCounts, TranslationVendor};
use serde_json::{json, Value};

use crate::error::HttpError;

use super::settings::{validate_base_url, validate_model_name, StoredApiProviderConfig};

pub(super) fn build_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

pub(super) fn map_upstream_status(provider: &str, status: reqwest::StatusCode) -> HttpError {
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

pub(super) fn map_reqwest_error(provider: &str, err: &reqwest::Error) -> HttpError {
    let detail = if err.is_timeout() {
        format!("{provider} request timed out")
    } else if err.is_connect() {
        format!("Cannot connect to {provider} endpoint")
    } else {
        format!("{provider} request failed")
    };
    HttpError::service_unavailable("translation_provider_error", detail)
}

pub(super) fn extract_openai_text(body: &Value) -> Option<String> {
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

pub(super) fn extract_openai_responses_text(body: &Value) -> Option<String> {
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

pub(super) struct TranslationCallResult {
    pub(super) text: String,
    pub(super) provider_label: String,
    pub(super) usage_provider: String,
    pub(super) usage_model: Option<String>,
    pub(super) usage_counts: Option<TokenCounts>,
    pub(super) reported_usd: Option<f64>,
}

pub(super) fn build_token_counts(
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

pub(super) fn extract_openai_responses_usage(body: &Value) -> (Option<TokenCounts>, Option<f64>) {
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

pub(super) fn extract_openai_chat_usage(body: &Value) -> (Option<TokenCounts>, Option<f64>) {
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

pub(super) fn extract_gemini_usage(body: &Value) -> Option<TokenCounts> {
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

pub(super) async fn translate_via_openai_responses(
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

pub(super) async fn translate_via_openai_compatible(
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

pub(super) fn build_gemini_thinking_config(model: &str, effort: &str) -> Option<Value> {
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

pub(super) fn extract_gemini_text(body: &Value) -> Option<String> {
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

pub(super) async fn translate_via_gemini(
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
