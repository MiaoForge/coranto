use std::time::Duration;

use coranto_acp::{AcpError, SessionNewParams, SessionPromptParams};
use coranto_core::{
    usage::TokenCounts, AcpSessionEvent, AgentModelSelection, AgentProviderChoice,
    AgentTranslationConfigDto, ProviderKind,
};

use crate::{error::HttpError, providers, server::AppState};

use super::providers::TranslationCallResult;
use super::settings::storage_error;

pub(super) fn map_acp_translation_error(stage: &'static str, err: AcpError) -> HttpError {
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

pub(super) async fn collect_acp_prompt_events<F, T, E>(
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
                None => rx_open = false }
        }
        res = &mut prompt_fut => break res }
    };
    let output = prompt_result?;

    while let Ok(event) = rx.try_recv() {
        record_event(event);
    }

    Ok((output, reply, usage_model, usage_counts))
}

pub(super) async fn translate_via_agent(
    state: &AppState,
    cfg: &AgentTranslationConfigDto,
    system_prompt: &str,
    user_prompt: &str,
    timeout: Duration,
) -> Result<TranslationCallResult, HttpError> {
    let provider_prefs = providers::load(&state.runtime.sandbox_config).await?;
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
        .agent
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
    }) };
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
