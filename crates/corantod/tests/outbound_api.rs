use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use coranto_approval::{
    canonical_payload_sha256, execute_with_approval, ApprovalError, ApprovalTokenStore,
    FakeOutboundSender,
};
use coranto_core::{
    AuditEventKind, CreateSessionRequest, GithubDiffSide, GithubInlineCommentDto,
    GithubReviewDecision, IssueApprovalTokenRequest, IssueApprovalTokenResponse, ItemRole,
    MailTrailer, OutboundPayloadDto, PreSendCheckRequest, PreSendCheckResponse,
    PreSendValidationOptionsDto, ProtocolKind, SessionInfo, TriageState,
};
use coranto_db::sha256_hex;
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{ItemRecord, RepositoryRecord};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use sqlx::Row;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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
        let pair = set_cookie.split(';').next()?.trim();
        Some(pair.to_owned())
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

    stream.write_all(req.as_bytes()).await.expect("write head");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }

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

async fn start_daemon() -> (tempfile::TempDir, DaemonHandle) {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: dir.path().join("missing-static"),
        bootstrap_secret: Some("test-outbound-secret".to_owned()),
        session_ttl: Duration::from_secs(300),
        db_path: Some(dir.path().join("coranto.db")),
        trusted_origins: Vec::new(),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start server");

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux RISC-V".to_owned(),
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
            id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: fix fence".to_owned(),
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
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh-1".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::ToReview,
            title: "Tighten outbound gate".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh item");
    tx.commit().await.expect("commit");

    (dir, handle)
}

async fn login(addr: SocketAddr, secret: &str) -> (String, String) {
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(secret.to_owned()),
    })
    .expect("serialize login");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 200);
    let cookie = resp.cookie_pair().expect("session cookie");
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("parse session info");
    (cookie, info.csrf_token)
}

fn sample_ml_reply() -> OutboundPayloadDto {
    OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH v2] riscv: fix fence".to_owned(),
        in_reply_to: Some("<cover.v2@example.org>".to_owned()),
        references: vec!["<root@example.org>".to_owned()],
        to: vec!["alice@example.org".to_owned()],
        cc: vec!["linux-riscv@lists.infradead.org".to_owned()],
        body_72col: "> +    fence();\n\nLooks good to me.\n".to_owned(),
        trailers: vec![MailTrailer {
            key: "Reviewed-by".to_owned(),
            value: "Reviewer <rev@example.org>".to_owned(),
        }],
        target_revision: Some("v2".to_owned()),
    }
}

fn sample_gh_review() -> OutboundPayloadDto {
    OutboundPayloadDto::GithubPrReview {
        item_id: "item-gh-1".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 7,
        head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
        decision: GithubReviewDecision::RequestChanges,
        summary: "Please tighten validation.".to_owned(),
        inline_comments: vec![GithubInlineCommentDto {
            file_path: "crates/corantod/src/handlers_outbound.rs".to_owned(),
            diff_side: GithubDiffSide::Right,
            start_line: 1,
            end_line: None,
            body: "Check error code mapping.".to_owned(),
        }],
    }
}

#[tokio::test]
async fn outbound_endpoints_enforce_auth_csrf_origin_human_confirmation_and_hash_binding() {
    let (_dir, handle) = start_daemon().await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = login(addr, handle.bootstrap_secret()).await;
    let raw_session_id = cookie
        .strip_prefix("coranto_session=")
        .expect("cookie prefix")
        .to_owned();

    let payload = sample_ml_reply();
    let dry_run_body = serde_json::to_string(&PreSendCheckRequest {
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("dry run json");

    // 1. Unauthenticated / missing CSRF / cross-origin / invalid Host rejected.
    let unauth = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[("Origin", &origin), ("X-Coranto-Csrf", &csrf)],
        Some(&dry_run_body),
    )
    .await;
    assert_eq!(unauth.status, 401);

    let no_csrf = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[("Origin", &origin), ("Cookie", &cookie)],
        Some(&dry_run_body),
    )
    .await;
    assert_eq!(no_csrf.status, 403);

    let cross_origin = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", "http://127.0.0.1:9999"),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&dry_run_body),
    )
    .await;
    assert_eq!(cross_origin.status, 403);

    let bad_host = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Host", "evil.example"),
            ("Origin", "http://evil.example"),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&dry_run_body),
    )
    .await;
    assert_eq!(bad_host.status, 403);

    // 2. Valid dry-run writes immutable audit_log snapshot.
    let dr_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&dry_run_body),
    )
    .await;
    assert_eq!(dr_resp.status, 200);
    let dr: PreSendCheckResponse = serde_json::from_str(&dr_resp.body).expect("parse dry run");
    assert!(dr.ok);
    assert_eq!(dr.protocol, ProtocolKind::MailingList);

    // 3. Approve endpoint enforces auth, Origin, CSRF, human_confirmed=true, hash match, and dry_run audit binding.
    let approve_req = IssueApprovalTokenRequest {
        payload: payload.clone(),
        expected_payload_sha256: dr.payload_sha256.clone(),
        options: PreSendValidationOptionsDto::default(),
        dry_run_audit_id: Some(dr.dry_run_audit_id),
        ttl_secs: Some(300),
        human_confirmed: true,
    };
    let approve_body = serde_json::to_string(&approve_req).expect("approve json");

    let approve_cross_origin = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", "http://localhost:5173"),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&approve_body),
    )
    .await;
    assert_eq!(approve_cross_origin.status, 403);

    let approve_unauth = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[("Origin", &origin), ("X-Coranto-Csrf", &csrf)],
        Some(&approve_body),
    )
    .await;
    assert_eq!(approve_unauth.status, 401);

    let approve_no_csrf = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[("Origin", &origin), ("Cookie", &cookie)],
        Some(&approve_body),
    )
    .await;
    assert_eq!(approve_no_csrf.status, 403);

    let mut not_confirmed = approve_req.clone();
    not_confirmed.human_confirmed = false;
    let resp_not_confirmed = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&not_confirmed).expect("json")),
    )
    .await;
    assert_eq!(resp_not_confirmed.status, 403);

    let mut wrong_sha = approve_req.clone();
    wrong_sha.expected_payload_sha256 = "0".repeat(64);
    let resp_wrong_sha = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&wrong_sha).expect("json")),
    )
    .await;
    assert_eq!(resp_wrong_sha.status, 409);

    // Spoofed/nonexistent dry_run_audit_id rejected.
    let mut bad_audit = approve_req.clone();
    bad_audit.dry_run_audit_id = Some(999_999);
    let resp_bad_audit = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&bad_audit).expect("json")),
    )
    .await;
    assert_eq!(resp_bad_audit.status, 409);

    // Failed dry-run snapshot cannot authorize approval.
    let mut invalid_ml = payload.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut invalid_ml {
        to.clear();
    }
    let bad_dr_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: invalid_ml,
                options: PreSendValidationOptionsDto::default(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(bad_dr_resp.status, 200);
    let bad_dr: PreSendCheckResponse = serde_json::from_str(&bad_dr_resp.body).expect("bad dr");
    assert!(!bad_dr.ok);

    let mut failed_audit_ref = approve_req.clone();
    failed_audit_ref.dry_run_audit_id = Some(bad_dr.dry_run_audit_id);
    let resp_failed_audit = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&failed_audit_ref).expect("json")),
    )
    .await;
    assert_eq!(resp_failed_audit.status, 409);

    // Dry-run audit belonging to a different item/payload rejected.
    let gh_dr_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: sample_gh_review(),
                options: PreSendValidationOptionsDto::default(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(gh_dr_resp.status, 200);
    let gh_dr: PreSendCheckResponse = serde_json::from_str(&gh_dr_resp.body).expect("gh dr");
    let mut wrong_item_audit = approve_req.clone();
    wrong_item_audit.dry_run_audit_id = Some(gh_dr.dry_run_audit_id);
    let resp_wrong_item_audit = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&wrong_item_audit).expect("json")),
    )
    .await;
    assert_eq!(resp_wrong_item_audit.status, 409);

    // Protocol mismatch between payload and item rejected.
    let mut wrong_proto = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview { item_id, .. } = &mut wrong_proto {
        *item_id = "item-ml-1".to_owned();
    }
    let resp_wrong_proto = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: wrong_proto,
                options: PreSendValidationOptionsDto::default(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(resp_wrong_proto.status, 400);

    // GitHub PR repo_slug and pr_number mismatch against linked item rejected.
    let mut wrong_repo_slug = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview { repo_slug, .. } = &mut wrong_repo_slug {
        *repo_slug = "evil/repo".to_owned();
    }
    let resp_wrong_slug = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: wrong_repo_slug,
                options: PreSendValidationOptionsDto::default(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(resp_wrong_slug.status, 400);
    assert!(resp_wrong_slug.body.contains("repo_slug_mismatch"));

    let mut wrong_pr_num = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview { pr_number, .. } = &mut wrong_pr_num {
        *pr_number = 999;
    }
    let resp_wrong_pr = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: wrong_pr_num,
                options: PreSendValidationOptionsDto::default(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(resp_wrong_pr.status, 400);
    assert!(resp_wrong_pr.body.contains("pr_number_mismatch"));

    // Case-insensitive matching GitHub repo_slug succeeds.
    let mut upper_slug = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview { repo_slug, .. } = &mut upper_slug {
        *repo_slug = "ORG/CORANTO".to_owned();
    }
    let resp_upper_slug = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: upper_slug,
                options: PreSendValidationOptionsDto::default(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(resp_upper_slug.status, 200);

    // 4. Valid approval succeeds and stores only SHA-256 hashes of token and session ID.
    let approve_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&approve_body),
    )
    .await;
    assert_eq!(approve_resp.status, 201);
    let issued: IssueApprovalTokenResponse =
        serde_json::from_str(&approve_resp.body).expect("parse issued token");
    assert_eq!(issued.payload_sha256, dr.payload_sha256);
    assert_eq!(issued.dry_run_audit_id, Some(dr.dry_run_audit_id));

    let row =
        sqlx::query("SELECT token_hash, created_by_session_id FROM approval_tokens WHERE id = ?1")
            .bind(&issued.token_id)
            .fetch_one(handle.db().pool())
            .await
            .expect("query approval_tokens");
    let stored_token_hash: String = row.try_get("token_hash").expect("token_hash");
    let stored_session_hash: String = row
        .try_get("created_by_session_id")
        .expect("created_by_session_id");
    assert_eq!(stored_token_hash, sha256_hex(&issued.approval_token));
    assert_ne!(stored_token_hash, issued.approval_token);
    assert_eq!(stored_session_hash, sha256_hex(&raw_session_id));
    assert_ne!(stored_session_hash, raw_session_id);

    // 5. Token issued by daemon works with FakeOutboundSender and cannot be replayed.
    let sender = FakeOutboundSender::new();
    let store = ApprovalTokenStore::new(handle.db().clone());
    let send_res = execute_with_approval(
        &store,
        &issued.approval_token,
        &payload,
        PreSendValidationOptionsDto::default(),
        None,
        issued.created_at + 1,
        "human",
        &sender,
    )
    .await
    .expect("fake send");
    assert_eq!(send_res.receipt_id, "fake-msg-1");
    assert!(matches!(
        execute_with_approval(
            &store,
            &issued.approval_token,
            &payload,
            PreSendValidationOptionsDto::default(),
            None,
            issued.created_at + 2,
            "human",
            &sender,
        )
        .await,
        Err(ApprovalError::AlreadyConsumed)
    ));

    // 6. Client `allow_human_tested_by: true` MUST NOT bypass missing local build evidence.
    let mut tested_by_trailer = payload.clone();
    if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut tested_by_trailer {
        trailers.push(MailTrailer {
            key: "Tested-by".to_owned(),
            value: "Reviewer <rev@example.org>".to_owned(),
        });
    }
    let allow_tested_opts = PreSendValidationOptionsDto {
        allow_human_signed_off_by: false,
        allow_human_tested_by: true,
    };

    let tested_dr_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: tested_by_trailer.clone(),
                options: allow_tested_opts,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(tested_dr_resp.status, 200);
    let tested_dr: PreSendCheckResponse =
        serde_json::from_str(&tested_dr_resp.body).expect("parse tested dry run");
    assert!(!tested_dr.ok);
    assert!(tested_dr
        .errors
        .iter()
        .any(|e| e.code == "unverified_tested_by"));

    let tested_approve_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&IssueApprovalTokenRequest {
                payload: tested_by_trailer.clone(),
                expected_payload_sha256: canonical_payload_sha256(&tested_by_trailer),
                options: allow_tested_opts,
                dry_run_audit_id: None,
                ttl_secs: Some(300),
                human_confirmed: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(tested_approve_resp.status, 400);
    assert!(tested_approve_resp
        .body
        .contains("pre_send_validation_failed"));

    // Same rejection applies to unquoted Tested-by: injected into body_72col.
    let mut tested_by_body = payload.clone();
    if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut tested_by_body {
        body_72col.push_str("\nTested-by: Reviewer <rev@example.org>\n");
    }
    let tested_body_dr = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&PreSendCheckRequest {
                payload: tested_by_body,
                options: allow_tested_opts,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(tested_body_dr.status, 200);
    let tested_body_parsed: PreSendCheckResponse =
        serde_json::from_str(&tested_body_dr.body).expect("parse tested body dry run");
    assert!(!tested_body_parsed.ok);
    assert!(tested_body_parsed
        .errors
        .iter()
        .any(|e| e.code == "unverified_tested_by"));

    let logs = handle.db().list_audit_logs().await.expect("list logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::DryRunSnapshot.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::ApprovalTokenIssued.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundSendApproved.as_str()));

    handle.shutdown().await.expect("shutdown");
}
