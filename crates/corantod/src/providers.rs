//! Local provider preferences and explicit, isolated ACP connection checks.
use crate::{error::HttpError, server::AppState};
use axum::{extract::State, Json};
use coranto_acp::{AcpClient, AcpError, SessionNewParams, SessionNewResult, SessionPromptParams};
use coranto_core::{
    mcp::{ProviderPreferences, ProviderProbe, ProviderProbeResult},
    AcpSessionEvent, AgentModelDto, AgentModelSelection, AgentProviderChoice, ProviderAuthState,
    ProviderKind, ProviderStatusDto,
};
use coranto_sandbox::SandboxConfig;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const MODEL_CACHE_FILE: &str = "provider_models_cache.json";
/// Refresh cached ACP provider model catalogs once per week (stale-while-revalidate).
const MODEL_CACHE_TTL_SECS: i64 = 7 * 24 * 60 * 60;
/// Short TTL for cached unauthenticated probe results so newly logged-in CLIs recover quickly.
const UNAUTH_CACHE_TTL_SECS: i64 = 60;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct ProviderModelCache {
    #[serde(default)]
    entries: HashMap<String, CachedProviderCatalog>,
}

fn default_cached_auth_state() -> ProviderAuthState {
    ProviderAuthState::Authenticated
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedProviderCatalog {
    fetched_at: i64,
    #[serde(default = "default_cached_auth_state")]
    auth_state: ProviderAuthState,
    models: Vec<AgentModelDto>,
    #[serde(default)]
    current: Option<AgentModelSelection>,
}

fn is_cache_stale(fetched_at: i64, now: i64) -> bool {
    now.saturating_sub(fetched_at) >= MODEL_CACHE_TTL_SECS
}

fn is_entry_stale(entry: &CachedProviderCatalog, now: i64) -> bool {
    let ttl = match entry.auth_state {
        ProviderAuthState::Unauthenticated => UNAUTH_CACHE_TTL_SECS,
        _ => MODEL_CACHE_TTL_SECS,
    };
    now.saturating_sub(entry.fetched_at) >= ttl
}

fn in_flight_refreshes() -> &'static Mutex<HashSet<String>> {
    static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

async fn load_model_cache(dir: &Path) -> ProviderModelCache {
    match tokio::fs::read(dir.join(MODEL_CACHE_FILE)).await {
        Ok(data) => serde_json::from_slice(&data).unwrap_or_default(),
        Err(_) => ProviderModelCache::default(),
    }
}

async fn save_model_cache_entry(
    dir: &Path,
    provider_key: &str,
    auth_state: ProviderAuthState,
    result: &ProviderProbeResult,
    now: i64,
) {
    if auth_state == ProviderAuthState::Authenticated && result.models.is_empty() {
        return;
    }
    let mut cache = load_model_cache(dir).await;
    cache.entries.insert(
        provider_key.to_owned(),
        CachedProviderCatalog {
            fetched_at: now,
            auth_state,
            models: result.models.clone(),
            current: result.current.clone(),
        },
    );
    let Ok(bytes) = serde_json::to_vec(&cache) else {
        return;
    };
    let dir = dir.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(file) = tempfile::NamedTempFile::new_in(&dir) else {
            return;
        };
        if std::io::Write::write_all(&mut file.as_file(), &bytes).is_ok() {
            let _ = file.persist(dir.join(MODEL_CACHE_FILE));
        }
    })
    .await;
}

fn spawn_background_probe(state: &AppState, dir: &Path, kind: ProviderKind) {
    let key = kind.as_str().to_owned();
    let should_spawn = in_flight_refreshes()
        .lock()
        .map(|mut set| set.insert(key.clone()))
        .unwrap_or(false);
    if !should_spawn {
        return;
    }
    let bg_state = state.clone();
    let bg_dir = dir.to_path_buf();
    let bg_req = ProviderProbe {
        provider: kind,
        test: false,
        selection: None,
    };
    tokio::spawn(async move {
        let refreshed_at = crate::session::unix_secs_now() as i64;
        match probe_live(&bg_state, bg_req).await {
            Ok(fresh) => {
                save_model_cache_entry(
                    &bg_dir,
                    &key,
                    ProviderAuthState::Authenticated,
                    &fresh,
                    refreshed_at,
                )
                .await;
            }
            Err(err) if err.message.contains("authentication required") => {
                save_model_cache_entry(
                    &bg_dir,
                    &key,
                    ProviderAuthState::Unauthenticated,
                    &ProviderProbeResult {
                        models: Vec::new(),
                        current: None,
                        reply: None,
                    },
                    refreshed_at,
                )
                .await;
            }
            Err(_) => {}
        }
        if let Ok(mut set) = in_flight_refreshes().lock() {
            set.remove(&key);
        }
    });
}

/// Applies cached ACP probe auth status to discovered providers whose CLI lacks
/// an `auth status` subcommand (such as AGY and OMP) and triggers a background
/// probe when no fresh cached entry exists.
pub(crate) async fn enrich_discovered_providers(
    state: &AppState,
    providers: &mut [ProviderStatusDto],
    prefs: &ProviderPreferences,
) {
    let Some(dir) = state.runtime.sandbox_config.coranto_home.as_deref() else {
        return;
    };
    let cache = load_model_cache(dir).await;
    let now = crate::session::unix_secs_now() as i64;
    for status in providers.iter_mut() {
        if !status.installed
            || !status.acp_capable
            || status.auth_state != ProviderAuthState::Unknown
        {
            continue;
        }
        let key = status.kind.as_str();
        let entry = cache.entries.get(key);
        if let Some(cached) = entry {
            if cached.auth_state != ProviderAuthState::Unknown && !is_entry_stale(cached, now) {
                status.auth_state = cached.auth_state;
                status.auth_hint = None;
                continue;
            }
            if cached.auth_state == ProviderAuthState::Authenticated && !cached.models.is_empty() {
                status.auth_state = ProviderAuthState::Authenticated;
                status.auth_hint = None;
            }
        }
        if !prefs.disabled.contains(&status.kind)
            && matches!(status.kind, ProviderKind::Agy | ProviderKind::Omp)
        {
            spawn_background_probe(state, dir, status.kind);
        }
    }
}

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
    if load(&state.runtime.sandbox_config)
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
    Json(prefs): Json<ProviderPreferences>,
) -> Result<Json<ProviderPreferences>, HttpError> {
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
        .runtime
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

async fn probe_live(
    state: &AppState,
    req: ProviderProbe,
) -> Result<ProviderProbeResult, HttpError> {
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
        .agent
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
    result
}

pub(crate) async fn probe(
    State(state): State<AppState>,
    Json(req): Json<ProviderProbe>,
) -> Result<Json<ProviderProbeResult>, HttpError> {
    check_enabled(&state, req.provider.as_str()).await?;
    let cache_dir = state.runtime.sandbox_config.coranto_home.clone();
    let provider_key = req.provider.as_str().to_owned();
    let now = crate::session::unix_secs_now() as i64;

    if !req.test {
        if let Some(dir) = cache_dir.as_deref() {
            let cache = load_model_cache(dir).await;
            if let Some(entry) = cache
                .entries
                .get(&provider_key)
                .filter(|e| !e.models.is_empty())
            {
                if is_cache_stale(entry.fetched_at, now) {
                    spawn_background_probe(&state, dir, req.provider);
                }
                return Ok(Json(ProviderProbeResult {
                    models: entry.models.clone(),
                    current: entry.current.clone(),
                    reply: None,
                }));
            }
        }
    }

    let result = match probe_live(&state, req).await {
        Ok(res) => res,
        Err(err) => {
            if let Some(dir) = cache_dir.as_deref() {
                if err.message.contains("authentication required") {
                    save_model_cache_entry(
                        dir,
                        &provider_key,
                        ProviderAuthState::Unauthenticated,
                        &ProviderProbeResult {
                            models: Vec::new(),
                            current: None,
                            reply: None,
                        },
                        now,
                    )
                    .await;
                }
            }
            return Err(err);
        }
    };
    if let Some(dir) = cache_dir.as_deref() {
        save_model_cache_entry(
            dir,
            &provider_key,
            ProviderAuthState::Authenticated,
            &result,
            now,
        )
        .await;
    }
    Ok(Json(result))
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

    #[tokio::test]
    async fn model_cache_persists_entries_and_expires_after_seven_days() {
        let dir = tempfile::tempdir().unwrap();
        let now: i64 = 1_800_000_000;
        let sample = ProviderProbeResult {
            models: vec![AgentModelDto {
                id: "gemini-neon".into(),
                name: "Gemini Neon".into(),
                efforts: vec!["medium".into(), "high".into()],
                default_effort: "medium".into(),
            }],
            current: Some(AgentModelSelection {
                model: "gemini-neon".into(),
                reasoning_effort: "medium".into(),
            }),
            reply: None,
        };
        save_model_cache_entry(
            dir.path(),
            "agy",
            ProviderAuthState::Authenticated,
            &sample,
            now,
        )
        .await;

        let loaded = load_model_cache(dir.path()).await;
        let entry = loaded.entries.get("agy").expect("cached agy entry");
        assert_eq!(entry.auth_state, ProviderAuthState::Authenticated);
        assert_eq!(entry.models.len(), 1);
        assert_eq!(entry.models[0].id, "gemini-neon");
        assert!(!is_cache_stale(
            entry.fetched_at,
            now + MODEL_CACHE_TTL_SECS - 1
        ));
        assert!(is_cache_stale(entry.fetched_at, now + MODEL_CACHE_TTL_SECS));
    }
}
