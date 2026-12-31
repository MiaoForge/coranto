//! Local provider preferences and explicit, isolated ACP connection checks.
use crate::{error::HttpError, handlers::require_mutation_auth, server::AppState};
use axum::{extract::State, http::HeaderMap, Json};
use coranto_acp::{AcpClient, AcpError, SessionNewParams, SessionNewResult, SessionPromptParams};
use coranto_core::{
    mcp::{ProviderPreferences, ProviderProbe, ProviderProbeResult},
    AcpSessionEvent, AgentModelDto, AgentModelSelection, AgentProviderChoice, ProviderKind,
};
use coranto_sandbox::SandboxConfig;
use std::time::Duration;

fn storage_error() -> HttpError {
    HttpError::internal("provider_settings", "Cannot access provider preferences")
}

pub(crate) async fn load(config: &SandboxConfig) -> Result<ProviderPreferences, HttpError> {
    let Some(dir) = &config.coranto_home else {
        return Ok(Default::default());
    };
    match tokio::fs::read(dir.join("providers.json")).await {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| storage_error()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(_) => Err(storage_error()),
    }
}

pub(crate) async fn check_enabled(state: &AppState, id: &str) -> Result<(), HttpError> {
    if load(&state.sandbox_config)
        .await?
        .disabled
        .iter()
        .any(|k| k.as_str() == id)
    {
        return Err(HttpError::conflict(
            "provider_disabled",
            "Provider disabled in settings",
        ));
    }
    Ok(())
}

pub(crate) fn valid(choice: &AgentModelSelection) -> bool {
    !choice.model.trim().is_empty()
        && choice.model.len() <= 256
        && choice.reasoning_effort.len() <= 64
        && !choice
            .model
            .chars()
            .chain(choice.reasoning_effort.chars())
            .any(char::is_control)
}

pub(crate) async fn save(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(prefs): Json<ProviderPreferences>,
) -> Result<Json<ProviderPreferences>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    if prefs.disabled.contains(&prefs.primary)
        || prefs.disabled.len() > 3
        || !prefs.models.values().all(valid)
    {
        return Err(HttpError::bad_request(
            "provider_settings",
            "Invalid provider preferences",
        ));
    }
    let dir = state
        .sandbox_config
        .coranto_home
        .as_ref()
        .ok_or_else(storage_error)?;
    let file = tempfile::NamedTempFile::new_in(dir).map_err(|_| storage_error())?;
    serde_json::to_writer(file.as_file(), &prefs).map_err(|_| storage_error())?;
    file.persist(dir.join("providers.json"))
        .map_err(|_| storage_error())?;
    Ok(Json(prefs))
}

fn catalog(session: &SessionNewResult) -> ProviderProbeResult {
    let options = &session.config_options;
    let field = |key: &str| options.iter().find(|o| o["id"] == key);
    let model = field("model");
    let effort = coranto_acp::client::effort_key(options).and_then(field);
    let level = effort
        .and_then(|e| e["currentValue"].as_str())
        .unwrap_or_default();
    let selected = model.and_then(|m| m["currentValue"].as_str());
    let levels: Vec<String> = effort
        .and_then(|e| e["options"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|x| x["value"].as_str().map(String::from))
        .collect();
    let variants = session.models["availableModels"].as_array();
    let models = model
        .and_then(|m| m["options"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let id = o["value"].as_str()?;
            let name = o["name"].as_str().unwrap_or(id);
            if id.len() > 256 || name.len() > 256 || id.is_empty() {
                return None;
            }
            let mut efforts = levels.clone();
            // AGY also advertises flattened model/effort pairs. Some families
            // have no thought level, while others accept only a subset.
            if effort.is_some_and(|e| e["id"] == "thought_level") {
                if let Some(all) = variants {
                    efforts = all
                        .iter()
                        .filter_map(|v| {
                            v["modelId"]
                                .as_str()?
                                .strip_prefix(id)?
                                .strip_prefix('-')
                                .map(String::from)
                        })
                        .collect();
                }
            }
            let default_effort = efforts
                .iter()
                .find(|s| s.as_str() == level)
                .or(efforts.first())
                .cloned()
                .unwrap_or_default();
            Some(AgentModelDto {
                id: id.into(),
                name: name.into(),
                efforts,
                default_effort,
            })
        })
        .take(512)
        .collect();
    ProviderProbeResult {
        models,
        current: selected.map(|id| AgentModelSelection {
            model: id.into(),
            reasoning_effort: level.into(),
        }),
        reply: None,
    }
}

fn failed(stage: &'static str, err: AcpError) -> HttpError {
    // Never send provider stderr or raw RPC data to the browser.
    let msg = match err {
        AcpError::Timeout { .. } => "timeout",
        AcpError::RpcError { code: -32000, .. } => "authentication required",
        AcpError::RpcError { .. } => "request rejected",
        AcpError::UnexpectedEof { .. } | AcpError::Closed => "adapter exited",
        AcpError::Protocol(_) => "unsupported configuration",
        _ => "transport error",
    };
    HttpError::service_unavailable("provider_probe", format!("{stage} · {msg}"))
}

async fn inspect(
    client: &mut AcpClient,
    cwd: String,
    req: ProviderProbe,
) -> Result<ProviderProbeResult, HttpError> {
    let mut rx = client.take_event_receiver().ok_or_else(storage_error)?;
    client
        .initialize("coranto", env!("CARGO_PKG_VERSION"))
        .await
        .map_err(|e| failed("initialize", e))?;
    let session = client
        .session_new(SessionNewParams {
            cwd,
            mcp_servers: vec![],
            model: None,
        })
        .await
        .map_err(|e| failed("session/new", e))?;
    let mut result = catalog(&session);
    if req.provider == ProviderKind::Codex {
        let visible = crate::agent_models::catalog().await;
        if !visible.is_empty() {
            result.models = visible;
        }
    }
    if !req.test {
        return Ok(result);
    }
    if let Some(choice) = req.selection {
        if !valid(&choice) {
            return Err(HttpError::bad_request(
                "invalid_model_selection",
                "Invalid model",
            ));
        }
        client
            .configure_model(&session.session_id, &choice)
            .await
            .map_err(|e| failed("session/set_config_option", e))?;
        result.current = Some(choice);
    }
    let prompt = SessionPromptParams::text(&session.session_id,
        "Connection check. Do not use tools or read files. Reply with exactly CORANTO_OK and nothing else.");
    let response = client
        .session_prompt(prompt)
        .await
        .map_err(|e| failed("session/prompt", e))?;
    let mut reply = String::new();
    while let Ok(event) = rx.try_recv() {
        if let AcpSessionEvent::TextChunk {
            session_id,
            text,
            is_thought: false,
        } = event
        {
            if session_id == session.session_id && reply.len() < 256 {
                reply.extend(text.chars().take(256));
            }
        }
    }
    if reply.trim() != "CORANTO_OK" || response.stop_reason != "end_turn" {
        return Err(HttpError::service_unavailable(
            "provider_reply",
            "Agent did not return the expected reply",
        ));
    }
    result.reply = Some(reply.trim().into());
    Ok(result)
}

pub(crate) async fn probe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ProviderProbe>,
) -> Result<Json<ProviderProbeResult>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    check_enabled(&state, req.provider.as_str()).await?;
    let provider = match req.provider {
        ProviderKind::Codex => AgentProviderChoice::Codex,
        ProviderKind::Agy => AgentProviderChoice::Agy,
        ProviderKind::Omp => AgentProviderChoice::Omp,
        ProviderKind::GenericAcp => AgentProviderChoice::GenericAcp,
    };
    let root = tempfile::tempdir().map_err(|_| storage_error())?;
    let path = root.path().join("probe");
    tokio::fs::create_dir(&path)
        .await
        .map_err(|_| storage_error())?;
    let mut conn = state
        .provider_transport
        .connect_workspace(provider, &path, "provider-probe", true, &state.shutdown)
        .await
        .map_err(|_| {
            HttpError::service_unavailable("provider_launch", "Cannot launch isolated ACP adapter")
        })?;
    let result = tokio::select! {
        _=state.shutdown.cancelled()=>Err(HttpError::service_unavailable("provider_stop","Shutting down")),
        res=tokio::time::timeout(Duration::from_secs(60),inspect(&mut conn.client,path.display().to_string(),req))=>res.unwrap_or_else(|_|Err(HttpError::service_unavailable("provider_timeout","ACP timeout"))),
    };
    conn.client.shutdown().await;
    result.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use coranto_acp::{MockAcpTransport, MockPromptStep};
    use coranto_mcp::{AgentTransportFactory, MockAgentTransportFactory};
    use serde_json::json;

    #[test]
    fn provider_specific_efforts_follow_the_model() {
        for key in ["thinking", "thought_level"] {
            let session: SessionNewResult = serde_json::from_value(json!({
                "sessionId":"fixture",
                "configOptions":[
                    {"id":"model","currentValue":"one","options":[{"value":"one"},{"value":"two"}]},
                    {"id":key,"currentValue":"low","options":[{"value":"low"},{"value":"high"}]}
                ],
                "models":{"availableModels":[{"modelId":"one-low"},{"modelId":"two"}]}
            }))
            .unwrap();
            let result = catalog(&session);
            assert_eq!(result.current.unwrap().reasoning_effort, "low");
            assert_eq!(result.models[0].default_effort, "low");
            if key == "thought_level" {
                assert_eq!(result.models[0].efforts, ["low"]);
                assert!(result.models[1].efforts.is_empty());
            } else {
                assert_eq!(result.models[0].efforts, ["low", "high"]);
            }
        }
    }

    #[tokio::test]
    async fn probe_requires_a_visible_reply_only_when_requested() {
        for (test, thought) in [(false, true), (true, true), (true, false)] {
            let factory = MockAgentTransportFactory::new(move |_| {
                MockAcpTransport::new("fixture").with_steps(vec![MockPromptStep::TextChunk {
                    text: "CORANTO_OK".into(),
                    is_thought: thought,
                }])
            });
            let mut conn = factory
                .connect(AgentProviderChoice::Omp, None, &Default::default())
                .await
                .unwrap();
            let result = inspect(
                &mut conn.client,
                "/fixture".into(),
                ProviderProbe {
                    provider: ProviderKind::Omp,
                    test,
                    selection: None,
                },
            )
            .await;
            conn.client.shutdown().await;
            if test && thought {
                assert!(result.is_err());
            } else {
                assert_eq!(
                    result.unwrap().reply.as_deref(),
                    test.then_some("CORANTO_OK")
                );
            }
        }
    }
}
