use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use coranto_core::{
    AuditEventKind, CancelEnsembleRunResponse, CreateSessionRequest, EnsembleClusterDecisionKind,
    EnsembleClusterDecisionRequest, EnsembleClusterDecisionResponse, EnsembleClusterKind,
    EnsembleProviderStatus, EnsembleRunListResponse, EnsembleRunRecordDto, EnsembleRunStatus,
    EnsembleStance, ItemRole, ProtocolKind, SessionInfo, StartEnsembleRunRequest, TriageState,
};
use coranto_db::store::{
    upsert_item_tx, upsert_mail_message_tx, upsert_pr_record_tx, upsert_repository_tx,
};
use coranto_db::{Database, ItemRecord, MailMessageRecord, PrRecord, RepositoryRecord};
use coranto_ensemble::{
    BoxFuture, EnsembleProvider, EnsembleProviderError, EnsembleReviewRequest, RawEnsembleFinding,
};
use corantod::{start_server, DaemonConfig, DaemonHandle, EnsembleProviderRegistry};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;

struct HttpResponse {
    status: u16,
    headers: HashMap<String, Vec<String>>,
    body: String,
}

impl HttpResponse {
    fn first_header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }

    fn cookie_pair(&self) -> Option<String> {
        let set_cookie = self.first_header("set-cookie")?;
        Some(set_cookie.split(';').next()?.trim().to_owned())
    }
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to corantod");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    let mut has_host = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    // Auth rejection can close the connection before a separate body write
    // arrives. Send the complete request together to avoid a TCP reset.
    req.push_str(body.unwrap_or_default());
    stream
        .write_all(req.as_bytes())
        .await
        .expect("write request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let raw_str = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = raw_str
        .split_once("\r\n\r\n")
        .expect("HTTP response separator");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");

    let mut header_map: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            header_map
                .entry(k.trim().to_ascii_lowercase())
                .or_default()
                .push(v.trim().to_owned());
        }
    }

    HttpResponse {
        status,
        headers: header_map,
        body: body_part.to_owned(),
    }
}

struct MockProvider {
    name: &'static str,
    delay: Duration,
    timeout: Option<Duration>,
    findings: Vec<RawEnsembleFinding>,
}

impl EnsembleProvider for MockProvider {
    fn name(&self) -> &str {
        self.name
    }

    fn timeout_override(&self) -> Option<Duration> {
        self.timeout
    }

    fn review<'a>(
        &'a self,
        _request: &'a EnsembleReviewRequest,
    ) -> BoxFuture<'a, Result<Vec<RawEnsembleFinding>, EnsembleProviderError>> {
        let delay = self.delay;
        let findings = self.findings.clone();
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(findings)
        })
    }
}

async fn start_daemon(
    providers: Vec<Arc<dyn EnsembleProvider>>,
) -> (tempfile::TempDir, DaemonHandle) {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: dir.path().join("missing-static"),
        bootstrap_secret: Some("test-ensemble-secret".to_owned()),
        session_ttl: Duration::from_secs(300),
        db_path: Some(dir.path().join("coranto.db")),
        ensemble_providers: EnsembleProviderRegistry::from_providers(providers),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start server");

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-mm".to_owned(),
            display_name: "Linux MM".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:42".to_owned(),
            role: ItemRole::ToReview,
            title: "mm: guard TLB flush bounds".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-v2-1".to_owned(),
            item_id: "item-1".to_owned(),
            message_id: "<v2-1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Alice".to_owned(),
            from_addr: "alice@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2] mm: guard TLB flush bounds".to_owned(),
            body_text: "diff --git a/mm/tlb.c b/mm/tlb.c\n@@ -40,2 +40,3 @@\n".to_owned(),
            raw_headers_json: r#"{"is_reply":false,"has_diff_hunk":true}"#.to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("mail v2");

    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-pr".to_owned(),
            slug: "llvm/llvm-project".to_owned(),
            display_name: "LLVM".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr-1".to_owned(),
            repo_id: "repo-pr".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:99".to_owned(),
            role: ItemRole::ToReview,
            title: "clang: tighten bounds check".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "abc1234".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-pr-1".to_owned(),
            pr_number: 99,
            author_login: "bob".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base000".to_owned(),
            head_ref: "fix/bounds".to_owned(),
            head_sha: "abc1234".to_owned(),
            mergeable_state: Some("clean".to_owned()),
            ci_summary: Some("passing".to_owned()),
            body_markdown: "Fix bounds check".to_owned(),
            updated_at: 100,
            is_draft: false,
            mergeable: None,
            review_decision: None,
            additions: 0,
            deletions: 0,
            labels_json: "[]".to_owned(),
            approval_count: 0,
            review_requested_for_me: false,
        },
    )
    .await
    .expect("pr record");
    tx.commit().await.expect("commit");
    (dir, handle)
}

async fn authenticate(addr: SocketAddr, secret: &str) -> (String, String) {
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(secret.to_owned()),
    })
    .expect("serialize");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 200, "auth failed: {}", resp.body);
    let cookie = resp.cookie_pair().expect("session cookie");
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("session info");
    (cookie, info.csrf_token)
}

async fn connect_ws(
    addr: SocketAddr,
    origin: &str,
    cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let mut ws_req = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .expect("ws req");
    ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_str(origin).expect("origin"));
    ws_req
        .headers_mut()
        .insert("Cookie", HeaderValue::from_str(cookie).expect("cookie"));
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("ws connect");
    let _ready = ws.next().await.expect("ready msg").expect("ws ok");
    ws
}

async fn wait_for_ws_run_status(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    expected_run_id: &str,
    expected_status: &str,
) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(msg)) = ws.next().await {
            if let WsMessage::Text(text) = msg {
                let value: serde_json::Value = serde_json::from_str(&text).expect("valid ws json");
                if value.get("type").and_then(|v| v.as_str()) == Some("ensemble_run_updated") {
                    let payload = value.get("payload").expect("payload");
                    if payload.get("run_id").and_then(|v| v.as_str()) == Some(expected_run_id)
                        && payload.get("status").and_then(|v| v.as_str()) == Some(expected_status)
                    {
                        return;
                    }
                }
            }
        }
        panic!("ws closed before status `{expected_status}` for run `{expected_run_id}`");
    })
    .await
    .expect("timed out waiting for ws run status");
}

#[tokio::test]
async fn accepted_202_partial_timeout_clusters_and_persists_decision_audit() {
    let codex = Arc::new(MockProvider {
        name: "codex",
        delay: Duration::ZERO,
        timeout: None,
        findings: vec![
            RawEnsembleFinding {
                id: "codex-1".to_owned(),
                provider: "spoofed".to_owned(),
                file_path: "mm/tlb.c".to_owned(),
                hunk_index: 0,
                start_line: 42,
                end_line: 43,
                category: "correctness".to_owned(),
                severity: "high".to_owned(),
                stance: EnsembleStance::Defect,
                title: "Unsigned underflow".to_owned(),
                rationale: "end <= start underflows before shift.".to_owned(),
                evidence_snippet: Some("nr_pages = (end - start) >> PAGE_SHIFT;".to_owned()),
                evidence_symbol: None,
                suggested_patch: None,
            },
            RawEnsembleFinding {
                id: "codex-2".to_owned(),
                provider: "codex".to_owned(),
                file_path: "kernel/sched.c".to_owned(),
                hunk_index: 1,
                start_line: 120,
                end_line: 120,
                category: "concurrency".to_owned(),
                severity: "medium".to_owned(),
                stance: EnsembleStance::Defect,
                title: "Missing lock".to_owned(),
                rationale: "rq->curr read without lock".to_owned(),
                evidence_snippet: None,
                evidence_symbol: Some("rq->curr".to_owned()),
                suggested_patch: None,
            },
        ],
    });
    let omp = Arc::new(MockProvider {
        name: "omp",
        delay: Duration::ZERO,
        timeout: None,
        findings: vec![
            RawEnsembleFinding {
                id: "omp-1".to_owned(),
                provider: "omp".to_owned(),
                file_path: "mm/tlb.c".to_owned(),
                hunk_index: 0,
                start_line: 44,
                end_line: 45,
                category: "bug".to_owned(),
                severity: "p1".to_owned(),
                stance: EnsembleStance::Defect,
                title: "Inverted range".to_owned(),
                rationale: "Need end <= start check before subtracting.".to_owned(),
                evidence_snippet: None,
                evidence_symbol: Some("nr_pages".to_owned()),
                suggested_patch: None,
            },
            RawEnsembleFinding {
                id: "omp-2".to_owned(),
                provider: "omp".to_owned(),
                file_path: "kernel/sched.c".to_owned(),
                hunk_index: 1,
                start_line: 121,
                end_line: 121,
                category: "concurrency".to_owned(),
                severity: "low".to_owned(),
                stance: EnsembleStance::Safe,
                title: "RCU protected".to_owned(),
                rationale: "Protected by RCU read lock.".to_owned(),
                evidence_snippet: None,
                evidence_symbol: Some("rcu_read_lock".to_owned()),
                suggested_patch: None,
            },
        ],
    });
    let agy = Arc::new(MockProvider {
        name: "agy",
        delay: Duration::from_secs(5),
        timeout: Some(Duration::from_millis(60)),
        findings: Vec::new(),
    });

    let (_dir, handle) = start_daemon(vec![codex, omp, agy]).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;
    let mut ws = connect_ws(addr, &origin, &cookie).await;

    let run_req = serde_json::to_string(&StartEnsembleRunRequest {
        providers: vec![
            "Codex".to_owned(),
            "omp".to_owned(),
            "codex".to_owned(),
            "agy".to_owned(),
        ],
        revision: Some("v2".to_owned()),
        timeout_secs: Some(10),
    })
    .expect("serialize run req");

    let run_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&run_req),
    )
    .await;
    assert_eq!(
        run_resp.status, 202,
        "expected 202 Accepted: {}",
        run_resp.body
    );
    let accepted: EnsembleRunRecordDto =
        serde_json::from_str(&run_resp.body).expect("decode accepted run");
    assert_eq!(accepted.status, EnsembleRunStatus::Running);
    assert_eq!(accepted.revision, "v2");
    assert_eq!(accepted.providers, vec!["codex", "omp", "agy"]);

    wait_for_ws_run_status(&mut ws, &accepted.id, "partial").await;

    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/item-1/ensemble/runs?revision=v2",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200, "list failed: {}", list_resp.body);
    let list: EnsembleRunListResponse = serde_json::from_str(&list_resp.body).expect("decode list");
    assert_eq!(list.runs.len(), 1);
    let completed = &list.runs[0];
    assert_eq!(completed.id, accepted.id);
    assert_eq!(completed.status, EnsembleRunStatus::Partial);

    let result = completed.result.as_ref().expect("result present");
    assert!(result.partial_degradation);
    assert_eq!(result.consensus_count, 1);
    assert_eq!(result.disagreement_count, 1);
    assert_eq!(
        result
            .provider_outcomes
            .iter()
            .find(|o| o.provider == "agy")
            .expect("agy outcome")
            .status,
        EnsembleProviderStatus::TimedOut
    );

    let consensus = result
        .clusters
        .iter()
        .find(|c| c.kind == EnsembleClusterKind::Consensus)
        .expect("consensus cluster");
    assert_eq!(consensus.agreeing_providers, vec!["codex", "omp"]);

    let disagreement = result
        .clusters
        .iter()
        .find(|c| c.kind == EnsembleClusterKind::Disagreement)
        .expect("disagreement cluster");
    assert_eq!(disagreement.opposing_stances.len(), 2);

    // Persist Adopt and Return decisions into audit_log via the daemon endpoint.
    let adopt_body = serde_json::to_string(&EnsembleClusterDecisionRequest {
        decision: EnsembleClusterDecisionKind::Adopt,
        stance: None,
        note: Some("add end <= start guard".to_owned()),
    })
    .expect("adopt body");
    let adopt_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/ensemble/runs/{}/clusters/{}/decision",
            completed.id, consensus.cluster_id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&adopt_body),
    )
    .await;
    assert_eq!(adopt_resp.status, 200, "adopt failed: {}", adopt_resp.body);
    let adopt_dto: EnsembleClusterDecisionResponse =
        serde_json::from_str(&adopt_resp.body).expect("adopt dto");
    assert_eq!(adopt_dto.decision, EnsembleClusterDecisionKind::Adopt);

    let return_body = serde_json::to_string(&EnsembleClusterDecisionRequest {
        decision: EnsembleClusterDecisionKind::Return,
        stance: Some(EnsembleStance::Safe),
        note: None,
    })
    .expect("return body");
    let return_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/ensemble/runs/{}/clusters/{}/decision",
            completed.id, disagreement.cluster_id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&return_body),
    )
    .await;
    assert_eq!(
        return_resp.status, 200,
        "return failed: {}",
        return_resp.body
    );

    // Unknown run / cluster return 404.
    let missing_cluster = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/ensemble/runs/{}/clusters/no-such-cluster/decision",
            completed.id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&adopt_body),
    )
    .await;
    assert_eq!(missing_cluster.status, 404);

    let missing_run = send_http(
        addr,
        "POST",
        "/api/v1/ensemble/runs/ens-missing/clusters/cl-1/decision",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&adopt_body),
    )
    .await;
    assert_eq!(missing_run.status, 404);

    // Verify audit_log rows.
    let logs = handle.db().list_audit_logs().await.expect("audit logs");
    let count = |kind: AuditEventKind| {
        logs.iter()
            .filter(|l| l.event_type == kind.as_str())
            .count()
    };
    assert_eq!(count(AuditEventKind::EnsembleRunSummary), 1);
    assert_eq!(count(AuditEventKind::EnsembleVoteAdjudicated), 2);
    assert_eq!(count(AuditEventKind::EnsembleSuggestionAdopted), 1);
    assert_eq!(count(AuditEventKind::EnsembleSuggestionReturned), 1);

    let _ = ws.close(None).await;
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn cancels_in_flight_run_and_returns_accurate_terminal_status() {
    let slow_codex = Arc::new(MockProvider {
        name: "codex",
        delay: Duration::from_secs(30),
        timeout: None,
        findings: Vec::new(),
    });
    let slow_omp = Arc::new(MockProvider {
        name: "omp",
        delay: Duration::from_secs(30),
        timeout: None,
        findings: Vec::new(),
    });

    let (_dir, handle) = start_daemon(vec![slow_codex, slow_omp]).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;
    let mut ws = connect_ws(addr, &origin, &cookie).await;

    let run_body = serde_json::to_string(&StartEnsembleRunRequest {
        providers: vec!["codex".to_owned(), "omp".to_owned()],
        revision: Some("v2".to_owned()),
        timeout_secs: Some(60),
    })
    .expect("serialize");

    let run_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&run_body),
    )
    .await;
    assert_eq!(run_resp.status, 202);
    let accepted: EnsembleRunRecordDto = serde_json::from_str(&run_resp.body).expect("accepted");
    assert_eq!(accepted.status, EnsembleRunStatus::Running);

    let cancel_resp = send_http(
        addr,
        "POST",
        &format!("/api/v1/ensemble/runs/{}/cancel", accepted.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(
        cancel_resp.status, 200,
        "cancel failed: {}",
        cancel_resp.body
    );
    let cancel_dto: CancelEnsembleRunResponse =
        serde_json::from_str(&cancel_resp.body).expect("cancel dto");
    assert_eq!(cancel_dto.run_id, accepted.id);
    assert!(cancel_dto.cancelled);
    assert_eq!(cancel_dto.status, EnsembleRunStatus::Cancelled);

    wait_for_ws_run_status(&mut ws, &accepted.id, "cancelled").await;

    // Second cancel is idempotent and reports `cancelled: false`.
    let second_cancel = send_http(
        addr,
        "POST",
        &format!("/api/v1/ensemble/runs/{}/cancel", accepted.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(second_cancel.status, 200);
    let second_dto: CancelEnsembleRunResponse =
        serde_json::from_str(&second_cancel.body).expect("second cancel");
    assert!(!second_dto.cancelled);
    assert_eq!(second_dto.status, EnsembleRunStatus::Cancelled);

    let _ = ws.close(None).await;
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn daemon_shutdown_marks_in_flight_run_terminal_without_stuck_running_row() {
    let slow_codex = Arc::new(MockProvider {
        name: "codex",
        delay: Duration::from_secs(30),
        timeout: None,
        findings: Vec::new(),
    });
    let (dir, handle) = start_daemon(vec![slow_codex]).await;
    let db_path = dir.path().join("coranto.db");
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;

    let run_body = serde_json::to_string(&StartEnsembleRunRequest {
        providers: vec!["codex".to_owned()],
        revision: Some("v2".to_owned()),
        timeout_secs: Some(60),
    })
    .expect("serialize");
    let run_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&run_body),
    )
    .await;
    assert_eq!(run_resp.status, 202);
    let accepted: EnsembleRunRecordDto = serde_json::from_str(&run_resp.body).expect("accepted");
    assert_eq!(accepted.status, EnsembleRunStatus::Running);

    handle.shutdown().await.expect("shutdown");

    let db = Database::open(&db_path).await.expect("reopen db");
    let persisted = db
        .get_ensemble_run(&accepted.id)
        .await
        .expect("get run")
        .expect("persisted");
    assert_eq!(persisted.status, EnsembleRunStatus::Cancelled);
    assert!(persisted.completed_at.is_some());
    db.close().await;
}

#[tokio::test]
async fn enforces_auth_csrf_origin_and_strict_revision_validation() {
    let codex = Arc::new(MockProvider {
        name: "codex",
        delay: Duration::ZERO,
        timeout: None,
        findings: Vec::new(),
    });
    let (_dir, handle) = start_daemon(vec![codex]).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;

    let valid_body = r#"{"providers":["codex"],"timeout_secs":10}"#;

    assert_eq!(
        send_http(addr, "GET", "/api/v1/items/item-1/ensemble/runs", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[("Origin", &origin)],
            Some(valid_body),
        )
        .await
        .status,
        401
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[("Origin", &origin), ("Cookie", &cookie)],
            Some(valid_body),
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[
                ("Origin", "https://evil.example"),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(valid_body),
        )
        .await
        .status,
        403
    );

    // Invalid providers & timeout.
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(r#"{"providers":[]}"#),
        )
        .await
        .status,
        400
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(r#"{"providers":["not_a_provider"]}"#),
        )
        .await
        .status,
        400
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(r#"{"providers":["codex"],"timeout_secs":301}"#),
        )
        .await
        .status,
        400
    );

    // Strict revision validation: ML bogus, NUL byte, and PR bogus SHA rejected.
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(r#"{"providers":["codex"],"revision":"typo"}"#),
        )
        .await
        .status,
        404
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-1/ensemble/run",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(r#"{"providers":["codex"],"revision":"v2\u0000x"}"#),
        )
        .await
        .status,
        400
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-pr-1/ensemble/run",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(r#"{"providers":["codex"],"revision":"deadbeef"}"#),
        )
        .await
        .status,
        404
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn default_server_populates_all_four_canonical_acp_ensemble_providers() {
    let (_dir, handle) = start_daemon(Vec::new()).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;

    // With empty `DaemonConfig::ensemble_providers`, `start_server` wires the
    // default production ACP adapters (`codex`, `omp`, `agy`, `generic_acp`).
    // Requesting `codex` without a ready worktree fails closed inside the
    // provider (`202 Accepted` -> `failed`), NOT `503 provider_unavailable`!
    let run_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(r#"{"providers":["codex","omp","agy","generic_acp"],"revision":"v2"}"#),
    )
    .await;
    assert_eq!(
        run_resp.status, 202,
        "expected default ACP registry to accept all 4 providers: {}",
        run_resp.body
    );
    let accepted: EnsembleRunRecordDto = serde_json::from_str(&run_resp.body).expect("accepted");
    assert_eq!(
        accepted.providers,
        vec!["codex", "omp", "agy", "generic_acp"]
    );

    let mut ws = connect_ws(addr, &origin, &cookie).await;
    // Wait briefly or poll DB until the fail-closed worktree check finishes.
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(row) = handle
                .db()
                .get_ensemble_run(&accepted.id)
                .await
                .expect("get run")
            {
                if row.status.is_terminal() {
                    return row;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for fail-closed completion");
    assert_eq!(finished.status, EnsembleRunStatus::Failed);
    let err = finished.error_message.unwrap_or_default();
    assert!(
        err.contains("no ready isolated worktree"),
        "expected fail-closed worktree error, got: {err}"
    );

    let _ = ws.close(None).await;
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn startup_reconciles_interrupted_running_ensemble_runs() {
    use coranto_db::ensemble::insert_ensemble_run_tx;
    use coranto_db::EnsembleRunRecord;

    let (dir, handle1) = start_daemon(Vec::new()).await;
    let db_path = dir.path().join("coranto.db");

    let mut tx = handle1.db().begin().await.expect("begin");
    insert_ensemble_run_tx(
        &mut tx,
        &EnsembleRunRecord {
            id: "ens-stuck-empty".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            status: EnsembleRunStatus::Running,
            providers_json: r#"["codex"]"#.to_owned(),
            result_json: None,
            error_message: None,
            created_at: 100,
            completed_at: None,
        },
    )
    .await
    .expect("insert empty");
    insert_ensemble_run_tx(
        &mut tx,
        &EnsembleRunRecord {
            id: "ens-stuck-msg".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            status: EnsembleRunStatus::Running,
            providers_json: r#"["codex"]"#.to_owned(),
            result_json: None,
            error_message: Some("existing failure detail".to_owned()),
            created_at: 101,
            completed_at: None,
        },
    )
    .await
    .expect("insert msg");
    tx.commit().await.expect("commit");
    handle1.shutdown().await.expect("shutdown 1");

    let handle2 = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        static_dir: dir.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server 2");

    let r1 = handle2
        .db()
        .get_ensemble_run("ens-stuck-empty")
        .await
        .expect("get r1")
        .expect("r1");
    assert_eq!(r1.status, EnsembleRunStatus::Failed);
    assert!(r1.completed_at.is_some());
    assert_eq!(
        r1.error_message.as_deref(),
        Some("interrupted by daemon restart")
    );

    let r2 = handle2
        .db()
        .get_ensemble_run("ens-stuck-msg")
        .await
        .expect("get r2")
        .expect("r2");
    assert_eq!(r2.status, EnsembleRunStatus::Failed);
    assert!(r2.completed_at.is_some());
    assert_eq!(r2.error_message.as_deref(), Some("existing failure detail"));

    handle2.shutdown().await.expect("shutdown 2");
}

#[tokio::test]
async fn pr_revision_availability_aligns_and_rejects_missing_stored_diff() {
    use coranto_db::store::upsert_pr_diff_tx;
    use coranto_db::PrDiffRecord;

    let (dir, handle) = start_daemon(vec![Arc::new(MockProvider {
        name: "codex",
        delay: Duration::from_millis(0),
        timeout: None,
        findings: Vec::new(),
    })])
    .await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;

    // Seed a commit-history-only SHA (no pr_diffs row, not pr_record.head_sha).
    let mut tx = handle.db().begin().await.expect("begin");
    sqlx::query(
        r#"
        INSERT INTO pr_commits (item_id, commit_sha, position, author_name, message_headline, committed_at)
        VALUES ('item-pr-1', 'commitonly111', 0, 'Bob', 'intermediate commit', 101)
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("insert pr_commit");
    tx.commit().await.expect("commit");

    // Commit-only SHA must be rejected by ensemble review (matching individual review).
    let commit_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(r#"{"providers":["codex"],"revision":"commitonly111"}"#),
    )
    .await;
    assert_eq!(commit_resp.status, 404, "{}", commit_resp.body);

    // PR head_sha without a stored diff row must also be rejected instead of
    // launching with empty diff text.
    let no_diff_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(r#"{"providers":["codex"],"revision":"abc1234"}"#),
    )
    .await;
    assert_eq!(no_diff_resp.status, 404, "{}", no_diff_resp.body);
    assert!(no_diff_resp.body.contains("no stored diff"));

    // Once a non-empty diff is stored for `abc1234`, ensemble accepts the run.
    let mut tx2 = handle.db().begin().await.expect("begin 2");
    upsert_pr_diff_tx(
        &mut tx2,
        &PrDiffRecord {
            item_id: "item-pr-1".to_owned(),
            head_sha: "abc1234".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base000".to_owned(),
            raw_diff: "diff --git a/a.c b/a.c\n@@ -1,1 +1,1 @@\n+int x = 1;\n".to_owned(),
            updated_at: 102,
        },
    )
    .await
    .expect("upsert pr diff");
    tx2.commit().await.expect("commit 2");

    let ok_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/ensemble/run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(r#"{"providers":["codex"],"revision":"abc1234"}"#),
    )
    .await;
    assert_eq!(ok_resp.status, 202, "{}", ok_resp.body);
    let _ = dir;
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn ensemble_mcp_rpc_scopes_findings_and_accepts_generic_acp_without_polluting_suggestions() {
    let (_dir, handle) = start_daemon(Vec::new()).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = authenticate(addr, handle.bootstrap_secret()).await;

    let (token, guard) = handle
        .ensemble_mcp()
        .register_session(
            "ens-rpc-1",
            "item-1",
            "v2",
            coranto_core::ProviderKind::GenericAcp,
            handle.worktrees().root().join("wt-ens-rpc"),
        )
        .expect("register ensemble mcp");

    let call_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "emit_ensemble_finding",
            "arguments": {
                "item_id": "item-1",
                "revision": "v2",
                "id": "f-gen-1",
                "file_path": "mm/tlb.c",
                "hunk_index": 0,
                "start_line": 10,
                "end_line": 12,
                "category": "correctness",
                "severity": "high",
                "stance": "defect",
                "title": "Generic ACP finding",
                "rationale": "Emitted via authenticated loopback MCP.",
                "provider": "generic_acp"
            }
        }
    })
    .to_string();

    let auth_header = format!("Bearer {token}");
    let rpc_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &auth_header)],
        Some(&call_body),
    )
    .await;
    assert_eq!(rpc_resp.status, 200, "{}", rpc_resp.body);
    let rpc_json: serde_json::Value = serde_json::from_str(&rpc_resp.body).expect("json");
    assert!(
        rpc_json.get("error").is_none(),
        "unexpected error: {rpc_json}"
    );

    // Individual agent suggestions must NOT be polluted by ensemble MCP findings.
    let sug_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/item-1/agent/suggestions?revision=v2",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(sug_resp.status, 200, "{}", sug_resp.body);
    let sug_json: serde_json::Value = serde_json::from_str(&sug_resp.body).expect("json");
    assert_eq!(sug_json["comments"].as_array().expect("comments").len(), 0);

    let collected = guard.finish();
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].provider, "generic_acp");

    // Token must be revoked immediately after `finish()`.
    let late_resp = send_http(
        addr,
        "POST",
        "/api/v1/mcp/rpc",
        &[("Authorization", &auth_header)],
        Some(&call_body),
    )
    .await;
    assert_eq!(late_resp.status, 401, "{}", late_resp.body);

    handle.shutdown().await.expect("shutdown");
}
