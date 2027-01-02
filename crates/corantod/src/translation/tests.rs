use super::acp::*;
use super::models::*;
use super::prompts::*;
use super::providers::*;
use super::settings::*;
use super::*;

use std::sync::Arc;
use std::time::Duration;

use coranto_core::{usage::TokenCounts, AcpSessionEvent, TranslateMode, TranslationVendor};
use serde_json::json;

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

    let err =
        translate_via_openai_responses(client, &slow_cfg, "sys", "hi", Duration::from_millis(80))
            .await
            .err()
            .expect("slow request must time out");
    assert_eq!(err.code, "translation_provider_error");
    assert_eq!(err.message, "OpenAI request timed out");

    let fast_cfg = StoredApiProviderConfig {
        base_url: format!("http://{addr}/fast/v1"),
        ..slow_cfg
    };
    let ok = translate_via_openai_responses(client, &fast_cfg, "sys", "hi", Duration::from_secs(5))
        .await
        .expect("fast request must succeed on same client");
    assert_eq!(ok.text, "fast ok");

    release.notify_waiters();
    server.await.expect("join server");
}
