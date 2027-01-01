use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use coranto_acp::{MockAcpTransport, MockPromptStep};
use coranto_core::{
    AgentTranslationConfigDto, ApiProviderConfigUpdate, CreateSessionRequest,
    ListTranslationModelsRequest, ListTranslationModelsResponse, ProviderKind,
    SaveTranslationSettingsRequest, SessionInfo, TranslateMode, TranslateTextRequest,
    TranslateTextResponse, TranslationProbeRequest, TranslationProbeResponse,
    TranslationSettingsDto, TranslationVendor,
};
use coranto_mcp::MockAgentTransportFactory;
use corantod::{start_server, DaemonConfig, DaemonHandle};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

type CapturedRequests = Arc<Mutex<Vec<(String, Value)>>>;

struct TestSession {
    handle: DaemonHandle,
    client: reqwest::Client,
    base_url: String,
    cookie: String,
    csrf: String,
}

async fn start_test_daemon(
    db_path: std::path::PathBuf,
    agent_factory: Option<Arc<dyn coranto_mcp::AgentTransportFactory>>,
) -> TestSession {
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path),
        agent_transport_factory: agent_factory,
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start daemon");
    let addr = handle.addr();
    let base_url = format!("http://{addr}");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let resp = client
        .post(format!("{base_url}/api/v1/auth/session"))
        .header("Origin", &base_url)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&CreateSessionRequest {
                bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
            })
            .unwrap(),
        )
        .send()
        .await
        .expect("create session");
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let session: SessionInfo = serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap();

    TestSession {
        handle,
        client,
        base_url,
        cookie,
        csrf: session.csrf_token,
    }
}

async fn spawn_mock_upstream(
    captured_auth: CapturedRequests,
) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert_eq!(auth, "Bearer sk-secret-openai-9999");
                Json(json!({
                    "data": [
                        { "id": "gpt-4o-mini" },
                        { "id": "gpt-4.1-mini" }
                    ]
                }))
            }),
        )
        .route(
            "/v1/responses",
            post(
                |State(log): State<CapturedRequests>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    log.lock().await.push((auth, body));
                    Json(json!({
                        "output": [{
                            "type": "message",
                            "content": [{
                                "type": "output_text",
                                "text": "修复会话过期时的空指针解引用。\n\nSigned-off-by: Rogue <rogue@example.com>"
                            }]
                        }],
                        "usage": {
                            "input_tokens": 120,
                            "output_tokens": 45,
                            "total_tokens": 165,
                            "input_tokens_details": { "cached_tokens": 20 },
                            "output_tokens_details": { "reasoning_tokens": 10 }
                        }
                    }))
                },
            ),
        )
        .route(
            "/v1/chat/completions",
            post(
                |State(log): State<CapturedRequests>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    log.lock().await.push((auth, body));
                    Json(json!({
                        "choices": [{
                            "message": {
                                "content": "修复会话过期时的空指针解引用。\n\nSigned-off-by: Rogue <rogue@example.com>"
                            }
                        }]
                    }))
                },
            ),
        )
        .route(
            "/v1beta/models",
            get(|headers: HeaderMap| async move {
                let key = headers
                    .get("x-goog-api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert_eq!(key, "AIza-secret-gemini-8888");
                Json(json!({
                    "models": [
                        {
                            "name": "models/gemini-2.5-flash",
                            "displayName": "Gemini 2.5 Flash",
                            "thinking": true,
                            "supportedGenerationMethods": ["generateContent"]
                        },
                        {
                            "name": "models/gemini-2.0-flash",
                            "displayName": "Gemini 2.0 Flash",
                            "thinking": false,
                            "supportedGenerationMethods": ["generateContent"]
                        },
                        {
                            "name": "models/text-embedding-004",
                            "displayName": "Embedding",
                            "supportedGenerationMethods": ["embedContent"]
                        }
                    ]
                }))
            }),
        )
        .route(
            "/v1beta/models/gemini-2.5-flash:generateContent",
            post(
                |State(log): State<CapturedRequests>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let key = headers
                        .get("x-goog-api-key")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    log.lock().await.push((key, body));
                    Json(json!({
                        "candidates": [{
                            "content": {
                                "parts": [
                                    { "text": "internal thought", "thought": true },
                                    { "text": "Looks good to me.\n\nSigned-off-by: Bot <bot@example.com>" }
                                ]
                            }
                        }],
                        "usageMetadata": {
                            "promptTokenCount": 80,
                            "candidatesTokenCount": 25,
                            "thoughtsTokenCount": 15,
                            "totalTokenCount": 120
                        }
                    }))
                },
            ),
        )
        .with_state(captured_auth);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), task)
}

#[tokio::test]
async fn translation_vendors_list_models_persist_masked_keys_and_route_requests() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("coranto.db");

    let agent_factory = Arc::new(MockAgentTransportFactory::new(|_| {
        MockAcpTransport::new("translate-agent").with_steps(vec![MockPromptStep::TextChunk {
            text: "Translated by local agent.".to_owned(),
            is_thought: false,
        }])
    }));

    let test = start_test_daemon(db_path, Some(agent_factory)).await;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let (mock_base, mock_task) = spawn_mock_upstream(Arc::clone(&captured)).await;

    // 1. Default settings should be Agent with all 6 API vendor entries present.
    let get_resp = test
        .client
        .get(format!("{}/api/v1/translation/settings", test.base_url))
        .header("Cookie", &test.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let initial: TranslationSettingsDto =
        serde_json::from_slice(&get_resp.bytes().await.unwrap()).unwrap();
    assert_eq!(initial.vendor, TranslationVendor::Agent);
    assert!(!initial.providers[&TranslationVendor::Openai].has_api_key);
    assert!(!initial.providers[&TranslationVendor::Gemini].has_api_key);

    // 2. Discover models directly with an unsaved API key (OpenAI & Gemini).
    let list_openai = test
        .client
        .post(format!("{}/api/v1/translation/models", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&ListTranslationModelsRequest {
                vendor: TranslationVendor::Openai,
                base_url: Some(format!("{mock_base}/v1")),
                api_key: Some("sk-secret-openai-9999".to_owned()),
                clear_api_key: false,
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(list_openai.status(), StatusCode::OK);
    let openai_models: ListTranslationModelsResponse =
        serde_json::from_slice(&list_openai.bytes().await.unwrap()).unwrap();
    assert_eq!(openai_models.models.len(), 2);
    assert_eq!(openai_models.models[0].id, "gpt-4.1-mini");

    let list_gemini = test
        .client
        .post(format!("{}/api/v1/translation/models", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&ListTranslationModelsRequest {
                vendor: TranslationVendor::Gemini,
                base_url: Some(mock_base.clone()),
                api_key: Some("AIza-secret-gemini-8888".to_owned()),
                clear_api_key: false,
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(list_gemini.status(), StatusCode::OK);
    let gemini_models: ListTranslationModelsResponse =
        serde_json::from_slice(&list_gemini.bytes().await.unwrap()).unwrap();
    assert_eq!(gemini_models.models.len(), 2);
    assert_eq!(gemini_models.models[0].id, "gemini-2.0-flash");
    assert!(gemini_models.models[0].efforts.is_empty());
    assert_eq!(gemini_models.models[1].id, "gemini-2.5-flash");
    assert!(!gemini_models.models[1].efforts.is_empty());

    // 3. Save OpenAI & Gemini settings; verify keys are masked and never returned raw.
    let mut providers = BTreeMap::new();
    providers.insert(
        TranslationVendor::Openai,
        ApiProviderConfigUpdate {
            base_url: Some(format!("{mock_base}/v1")),
            model: "gpt-4o-mini".to_owned(),
            reasoning_effort: Some("low".to_owned()),
            api_key: Some("sk-secret-openai-9999".to_owned()),
            clear_api_key: false,
        },
    );
    providers.insert(
        TranslationVendor::Gemini,
        ApiProviderConfigUpdate {
            base_url: Some(mock_base.clone()),
            model: "gemini-2.5-flash".to_owned(),
            reasoning_effort: Some("none".to_owned()),
            api_key: Some("AIza-secret-gemini-8888".to_owned()),
            clear_api_key: false,
        },
    );
    let save_resp = test
        .client
        .put(format!("{}/api/v1/translation/settings", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&SaveTranslationSettingsRequest {
                vendor: TranslationVendor::Openai,
                reading_target_language: "zh-CN".to_owned(),
                providers,
                agent: AgentTranslationConfigDto {
                    provider: Some(ProviderKind::Codex),
                    model: None,
                },
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(save_resp.status(), StatusCode::OK);
    let raw_save_body = String::from_utf8(save_resp.bytes().await.unwrap().to_vec()).unwrap();
    assert!(!raw_save_body.contains("sk-secret-openai-9999"));
    assert!(!raw_save_body.contains("AIza-secret-gemini-8888"));
    let saved: TranslationSettingsDto = serde_json::from_str(&raw_save_body).unwrap();
    assert_eq!(saved.vendor, TranslationVendor::Openai);
    assert_eq!(
        saved.providers[&TranslationVendor::Openai]
            .api_key_hint
            .as_deref(),
        Some("sk-•••9999")
    );
    assert_eq!(
        saved.providers[&TranslationVendor::Gemini]
            .api_key_hint
            .as_deref(),
        Some("AIz•••8888")
    );

    // 4. Reading translation via OpenAI.
    let read_resp = test
        .client
        .post(format!("{}/api/v1/translate", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&TranslateTextRequest {
                mode: TranslateMode::Reading,
                source_text: "Fix null pointer dereference.".to_owned(),
                target_language: Some("zh-CN".to_owned()),
                context_hint: None,
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(read_resp.status(), StatusCode::OK);
    let read_dto: TranslateTextResponse =
        serde_json::from_slice(&read_resp.bytes().await.unwrap()).unwrap();
    assert_eq!(read_dto.vendor, TranslationVendor::Openai);
    assert_eq!(read_dto.provider_label, "OpenAI · gpt-4o-mini");
    assert!(read_dto
        .translated_text
        .contains("修复会话过期时的空指针解引用。"));

    // 5. Switch active vendor to Gemini without re-sending keys; verify Gemini key preserved & trailer stripped.
    let save_gemini = test
        .client
        .put(format!("{}/api/v1/translation/settings", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&SaveTranslationSettingsRequest {
                vendor: TranslationVendor::Gemini,
                reading_target_language: "zh-CN".to_owned(),
                providers: BTreeMap::new(),
                agent: AgentTranslationConfigDto {
                    provider: Some(ProviderKind::Codex),
                    model: None,
                },
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(save_gemini.status(), StatusCode::OK);

    let write_resp = test
        .client
        .post(format!("{}/api/v1/translate", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&TranslateTextRequest {
                mode: TranslateMode::GithubPrComment,
                source_text: "看起来不错。".to_owned(),
                target_language: None,
                context_hint: None,
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(write_resp.status(), StatusCode::OK);
    let write_dto: TranslateTextResponse =
        serde_json::from_slice(&write_resp.bytes().await.unwrap()).unwrap();
    assert_eq!(write_dto.vendor, TranslationVendor::Gemini);
    assert_eq!(write_dto.translated_text, "Looks good to me.");
    assert!(write_dto.stripped_forbidden_trailers);

    // 6. Probe Agent backend without changing default.
    let probe_resp = test
        .client
        .post(format!("{}/api/v1/translation/probe", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_vec(&TranslationProbeRequest {
                vendor: TranslationVendor::Agent,
                target_language: Some("en".to_owned()),
                provider: None,
                agent: Some(AgentTranslationConfigDto {
                    provider: Some(ProviderKind::Codex),
                    model: None,
                }),
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(probe_resp.status(), StatusCode::OK);
    let probe_dto: TranslationProbeResponse =
        serde_json::from_slice(&probe_resp.bytes().await.unwrap()).unwrap();
    assert!(probe_dto.ok);
    assert_eq!(probe_dto.vendor, TranslationVendor::Agent);
    assert_eq!(probe_dto.translated_sample, "Translated by local agent.");

    // 7. Verify both OpenAI and Gemini translation token usages were recorded into Coranto AI Usage.
    let usage_resp = test
        .client
        .post(format!("{}/api/v1/agent/usage", test.base_url))
        .header("Cookie", &test.cookie)
        .header("Origin", &test.base_url)
        .header("X-Coranto-Csrf", &test.csrf)
        .header("Content-Type", "application/json")
        .body(serde_json::to_vec(&json!({ "source": "coranto", "scope": "tokens" })).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(usage_resp.status(), StatusCode::OK);
    let usage_report: coranto_core::usage::UsageReport =
        serde_json::from_slice(&usage_resp.bytes().await.unwrap()).unwrap();
    assert_eq!(usage_report.records.len(), 2);
    let openai_rec = usage_report
        .records
        .iter()
        .find(|r| r.provider == "openai")
        .expect("openai usage record");
    assert_eq!(openai_rec.sample.counts.total_tokens, 165);
    assert_eq!(openai_rec.sample.counts.cached_read_tokens, Some(20));
    assert_eq!(openai_rec.sample.counts.thought_tokens, Some(10));
    let gemini_rec = usage_report
        .records
        .iter()
        .find(|r| r.provider == "gemini")
        .expect("gemini usage record");
    assert_eq!(gemini_rec.sample.counts.total_tokens, 120);
    assert_eq!(gemini_rec.sample.counts.thought_tokens, Some(15));

    mock_task.abort();
    test.handle.shutdown().await.expect("shutdown");
}
