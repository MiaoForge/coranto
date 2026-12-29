use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_core::{
    CreateSessionRequest, GithubDiffSide, GithubInlineCommentDto, GithubReviewDecision,
    GithubReviewSubmissionDto, GithubReviewSubmissionStatus, IssueApprovalTokenRequest,
    IssueApprovalTokenResponse, ItemRole, OutboundPayloadDto, PreSendCheckRequest,
    PreSendCheckResponse, PreSendValidationOptionsDto, ProtocolKind, SessionInfo,
    SubmitGithubPrReviewRequest, SubmitGithubPrReviewResponse, TriageState,
};
use coranto_db::store::{upsert_item_tx, upsert_pr_record_tx, upsert_repository_tx};
use coranto_db::{ItemRecord, PrRecord, RepositoryRecord};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const HEAD_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const NEW_HEAD_SHA: &str = "fedcba9876543210fedcba9876543210fedcba98";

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

fn write_mock_gh(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("mock-gh");
    fs::write(
        &path,
        format!("#!/usr/bin/env bash\nset -euo pipefail\nif [[ \"$*\" == \"api user --jq .login\" ]]; then echo reviewer; exit 0; fi\n{body}\n"),
    )
    .expect("write mock gh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
    }
    path
}

async fn start_daemon(dir: &Path, gh_bin: PathBuf) -> DaemonHandle {
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: dir.join("missing-static"),
        bootstrap_secret: Some("test-gh-outbound-secret".to_owned()),
        session_ttl: Duration::from_secs(300),
        db_path: Some(dir.join("coranto.db")),
        gh_bin,
        trusted_origins: Vec::new(),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start server");

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh-1".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::ToReview,
            title: "Batched PR review".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: HEAD_SHA.to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-gh-1".to_owned(),
            pr_number: 7,
            author_login: "bob".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            head_ref: "feat/review".to_owned(),
            head_sha: HEAD_SHA.to_owned(),
            mergeable_state: Some("MERGEABLE".to_owned()),
            ci_summary: Some("passed (2/2)".to_owned()),
            body_markdown: "body".to_owned(),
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

    handle
}

async fn login(addr: SocketAddr, secret: &str) -> (String, String) {
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(secret.to_owned()),
    })
    .expect("encode");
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
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("session info");
    (cookie, info.csrf_token)
}

fn sample_payload() -> OutboundPayloadDto {
    OutboundPayloadDto::GithubPrReview {
        item_id: "item-gh-1".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 7,
        head_sha: HEAD_SHA.to_owned(),
        decision: GithubReviewDecision::Approve,
        summary: "LGTM @bob".to_owned(),
        inline_comments: vec![GithubInlineCommentDto {
            file_path: "src/lib.rs".to_owned(),
            diff_side: GithubDiffSide::Right,
            start_line: 12,
            end_line: None,
            body: "@bob nice cleanup here!".to_owned(),
        }],
    }
}

async fn approve_payload(
    addr: SocketAddr,
    origin: &str,
    cookie: &str,
    csrf: &str,
    payload: &OutboundPayloadDto,
) -> String {
    let dry_body = serde_json::to_string(&PreSendCheckRequest {
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("dry run json");
    let dry_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", origin),
            ("Cookie", cookie),
            ("X-Coranto-Csrf", csrf),
        ],
        Some(&dry_body),
    )
    .await;
    assert_eq!(dry_resp.status, 200, "{}", dry_resp.body);
    let dry: PreSendCheckResponse = serde_json::from_str(&dry_resp.body).expect("dry resp");
    assert!(dry.ok);

    let approve_body = serde_json::to_string(&IssueApprovalTokenRequest {
        payload: payload.clone(),
        expected_payload_sha256: dry.payload_sha256,
        options: PreSendValidationOptionsDto::default(),
        dry_run_audit_id: Some(dry.dry_run_audit_id),
        ttl_secs: Some(300),
        human_confirmed: true,
    })
    .expect("approve json");
    let approve_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", origin),
            ("Cookie", cookie),
            ("X-Coranto-Csrf", csrf),
        ],
        Some(&approve_body),
    )
    .await;
    assert_eq!(approve_resp.status, 201, "{}", approve_resp.body);
    let approved: IssueApprovalTokenResponse =
        serde_json::from_str(&approve_resp.body).expect("approve resp");
    approved.approval_token
}

#[tokio::test]
async fn outbound_github_review_http_flow_duplicate_block_and_repo_delete_protection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let gh = write_mock_gh(
        dir.path(),
        &format!(
            r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  echo "{HEAD_SHA}"
  exit 0
fi
printf '%s\n' '{{"id":102030,"html_url":"https://github.com/org/coranto/pull/7#pullrequestreview-102030"}}'
exit 0
"#
        ),
    );
    let handle = start_daemon(dir.path(), gh).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = login(addr, "test-gh-outbound-secret").await;
    let payload = sample_payload();

    // Unauthenticated POST rejected with 401.
    let unauth_body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: "nope".to_owned(),
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("req json");
    let unauth = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[("Origin", &origin)],
        Some(&unauth_body),
    )
    .await;
    assert_eq!(unauth.status, 401);

    let headers = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let suggestion = serde_json::json!({
        "suggestion_id":"sug-1","session_id":"sess-1","item_id":"item-gh-1","revision":HEAD_SHA,
        "file_path":"src/lib.rs","line_start":12,"line_end":12,"side":"new","severity":"high",
        "category":"test","title":"Title","body":"Original","suggested_comment":"Before human edit",
        "provider":"codex","evidence_snippet":"code","status":"open","created_at":1
    });
    let mut tx = handle.db().begin().await.unwrap();
    coranto_db::store::append_audit_log_tx(
        &mut tx,
        &coranto_db::NewAuditLogEntry {
            created_at: 1,
            actor: "codex".into(),
            event_type: coranto_core::AuditEventKind::AiSuggestion,
            item_id: Some("item-gh-1".into()),
            payload_json: suggestion.to_string(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let decision_url = "/api/v1/agent/suggestions/sug-1/decision";
    let adopted = send_http(
        addr,
        "POST",
        decision_url,
        &headers,
        Some(r#"{"decision":"adopt"}"#),
    )
    .await;
    assert_eq!(adopted.status, 200, "{}", adopted.body);
    let draft = serde_json::json!({
        "target_revision":HEAD_SHA,"to":[],"cc":[],"review_decision":"approve",
        "body_text":"LGTM @bob","inline_comments":[{"id":"margin-1","origin":"ai","source_label":"codex","source_suggestion_id":"sug-1","file_path":"src/lib.rs","diff_side":"RIGHT","start_line":12,"body":"@bob nice cleanup here!"}],
        "dismissed_inline_ids":[],"trim_context":false,"trailers":[]
    });
    let saved = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-gh-1/draft",
        &headers,
        Some(&draft.to_string()),
    )
    .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    // Valid dry-run -> approve -> submit succeeds with 201.
    let token = approve_payload(addr, &origin, &cookie, &csrf, &payload).await;
    let submit_body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: token,
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("submit json");
    let submit_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&submit_body),
    )
    .await;
    assert_eq!(submit_resp.status, 201, "{}", submit_resp.body);
    let submitted: SubmitGithubPrReviewResponse =
        serde_json::from_str(&submit_resp.body).expect("submitted resp");
    assert_eq!(
        submitted.submission.status,
        GithubReviewSubmissionStatus::Submitted
    );
    assert_eq!(
        submitted.submission.github_review_id.as_deref(),
        Some("102030")
    );

    let list_url = "/api/v1/items/item-gh-1/agent/suggestions";
    let listed = send_http(addr, "GET", list_url, &headers, None).await;
    let result: coranto_core::AgentSuggestionsResponse =
        serde_json::from_str(&listed.body).unwrap();
    assert_eq!(
        result.comments[0].status,
        coranto_core::AgentSuggestionStatus::Submitted
    );
    assert_eq!(
        result.comments[0].submitted_body.as_deref(),
        Some("@bob nice cleanup here!")
    );
    assert_eq!(result.comments[0].suggested_comment, "Before human edit");
    assert_eq!(
        result.comments[0].submitted_url.as_deref(),
        Some("https://github.com/org/coranto/pull/7#pullrequestreview-102030")
    );
    assert_eq!(result.comments[0].submitted_author, None);
    assert_eq!(result.comments[0].submitted_at, None);
    let restore = send_http(
        addr,
        "POST",
        decision_url,
        &headers,
        Some(r#"{"decision":"restore"}"#),
    )
    .await;
    assert_eq!(restore.status, 409);
    sqlx::query("INSERT INTO pr_comments(id,item_id,external_comment_id,author_login,file_path,diff_side,start_line,end_line,body_markdown,created_at,updated_at,review_url,comment_url)
        VALUES ('row','item-gh-1','node','alice','src/lib.rs','RIGHT',12,12,'@bob nice cleanup here!',1,1,'https://github.com/org/coranto/pull/7#pullrequestreview-102030','https://github.com/org/coranto/pull/7#discussion_r5088858412')")
        .execute(handle.db().pool()).await.unwrap();
    let listed = send_http(addr, "GET", list_url, &headers, None).await;
    let result: coranto_core::AgentSuggestionsResponse =
        serde_json::from_str(&listed.body).unwrap();
    assert_eq!(
        result.comments[0].submitted_body.as_deref(),
        Some("@bob nice cleanup here!")
    );
    assert_eq!(result.comments[0].suggested_comment, "Before human edit");
    assert_eq!(
        result.comments[0].submitted_url.as_deref(),
        Some("https://github.com/org/coranto/pull/7#discussion_r5088858412")
    );
    assert_eq!(
        result.comments[0].submitted_author.as_deref(),
        Some("alice")
    );
    assert_eq!(result.comments[0].submitted_at, Some(1));
    // Retire only the exact submitted snapshot, including its margin draft id.
    let headers = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let draft_url = "/api/v1/items/item-gh-1/draft";
    for (summary, retired) in [("LGTM @bob", true), ("Revised", false)] {
        let draft = serde_json::json!({
            "target_revision":HEAD_SHA,"to":[],"cc":[],"review_decision":"approve",
            "body_text":summary,"inline_comments":[{"id":"margin-1","file_path":"src/lib.rs","diff_side":"RIGHT","start_line":12,"body":"@bob nice cleanup here!"}],
            "dismissed_inline_ids":[],"trim_context":false,"trailers":[]
        });
        let saved = send_http(addr, "PUT", draft_url, &headers, Some(&draft.to_string())).await;
        assert_eq!(saved.status, 200, "{}", saved.body);
        let loaded = send_http(addr, "GET", draft_url, &headers, None).await;
        let result: coranto_core::GetReplyDraftResponse =
            serde_json::from_str(&loaded.body).expect("draft response");
        assert_eq!(result.submitted_review_id.is_some(), retired);
        let current = result.draft.expect("draft");
        assert_eq!(current.inline_comments.is_empty(), retired);
        assert_eq!(
            current
                .dismissed_inline_ids
                .contains(&"margin-1".to_string()),
            retired
        );
        assert_eq!(current.body_text, if retired { "" } else { summary });
    }

    // GET submission history returns the persisted row.
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/item-gh-1/outbound/github/submissions",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: Vec<GithubReviewSubmissionDto> =
        serde_json::from_str(&list_resp.body).expect("list json");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, submitted.submission.id);

    // Unknown item returns 404.
    let missing_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/does-not-exist/outbound/github/submissions",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(missing_resp.status, 404);

    // Duplicate submission with a brand-new token returns 409 duplicate_review_submission_blocked.
    let token2 = approve_payload(addr, &origin, &cookie, &csrf, &payload).await;
    let dup_body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: token2,
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("dup json");
    let dup_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&dup_body),
    )
    .await;
    assert_eq!(dup_resp.status, 409, "{}", dup_resp.body);
    assert!(dup_resp
        .body
        .contains("duplicate_review_submission_blocked"));

    // Repo with submission history cannot be deleted via DELETE /api/v1/repos/:id.
    let del_resp = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-gh",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_resp.status, 409, "{}", del_resp.body);
    assert!(
        del_resp.body.contains("GitHub review submissions"),
        "expected submission history message in: {}",
        del_resp.body
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn outbound_github_review_http_stale_head_and_422_redaction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mode_file = dir.path().join("mode");
    fs::write(&mode_file, "stale").expect("write mode");
    let gh = write_mock_gh(
        dir.path(),
        &format!(
            r#"
mode="$(cat "{mode_file}")"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  if [[ "$mode" == "stale" ]]; then
    echo "{NEW_HEAD_SHA}"
  else
    echo "{HEAD_SHA}"
  fi
  exit 0
fi
echo 'GH_TOKEN=ghp_supersecret1234567890 gh: Unprocessable Entity (HTTP 422)' >&2
exit 1
"#,
            mode_file = mode_file.display()
        ),
    );
    let handle = start_daemon(dir.path(), gh).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = login(addr, "test-gh-outbound-secret").await;
    let payload = sample_payload();
    let token = approve_payload(addr, &origin, &cookie, &csrf, &payload).await;

    // 1. Live stale head SHA returns 409 stale_head_sha.
    let body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: token.clone(),
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let stale_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(stale_resp.status, 409, "{}", stale_resp.body);
    assert!(stale_resp.body.contains("stale_head_sha"));

    // 2. Once live head matches again, the unconsumed token proceeds and hits 422 (redacted).
    fs::write(&mode_file, "422").expect("write mode 422");
    let err_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(err_resp.status, 422, "{}", err_resp.body);
    assert!(err_resp.body.contains("github_review_unprocessable"));
    assert!(!err_resp.body.contains("ghp_supersecret"));

    // 3. Unknown item_id returns 404 item_not_found (never 500 FK error) and writes no audit row.
    let audit_before = handle
        .db()
        .list_audit_logs()
        .await
        .expect("audit before")
        .len();
    let unknown_body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: "unused-token".to_owned(),
        payload: OutboundPayloadDto::GithubPrReview {
            item_id: "does-not-exist".to_owned(),
            repo_slug: "org/coranto".to_owned(),
            pr_number: 7,
            head_sha: HEAD_SHA.to_owned(),
            decision: GithubReviewDecision::Comment,
            summary: "note".to_owned(),
            inline_comments: vec![],
        },
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("unknown json");
    let unknown_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&unknown_body),
    )
    .await;
    assert_eq!(unknown_resp.status, 404, "{}", unknown_resp.body);
    assert!(unknown_resp.body.contains("item_not_found"));
    let audit_after = handle
        .db()
        .list_audit_logs()
        .await
        .expect("audit after")
        .len();
    assert_eq!(audit_after, audit_before);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn outbound_github_review_returns_409_for_token_item_and_action_mismatch() {
    use coranto_approval::{ApprovalTokenStore, IssueTokenInput};
    use coranto_core::OutboundActionKind;

    let dir = tempfile::tempdir().expect("tempdir");
    let gh = write_mock_gh(dir.path(), "echo unexpected >&2; exit 1");
    let handle = start_daemon(dir.path(), gh).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = login(addr, "test-gh-outbound-secret").await;
    let payload = sample_payload();

    // Seed a second item so we can issue a valid token bound to a different item.
    let mut tx = handle.db().begin().await.expect("tx");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr-other".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:8".to_owned(),
            role: ItemRole::ToReview,
            title: "Other PR".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: HEAD_SHA.to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed other item");
    tx.commit().await.expect("commit");

    let other_payload = OutboundPayloadDto::GithubPrReview {
        item_id: "item-pr-other".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 8,
        head_sha: HEAD_SHA.to_owned(),
        decision: GithubReviewDecision::Comment,
        summary: "Other review".to_owned(),
        inline_comments: vec![],
    };
    let wrong_item_token = approve_payload(addr, &origin, &cookie, &csrf, &other_payload).await;

    // 1. Token bound to a different item_id -> 409 token_item_mismatch.
    let mismatch_item_body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: wrong_item_token,
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let item_mismatch_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&mismatch_item_body),
    )
    .await;
    assert_eq!(
        item_mismatch_resp.status, 409,
        "{}",
        item_mismatch_resp.body
    );
    let item_err: serde_json::Value = serde_json::from_str(&item_mismatch_resp.body).expect("json");
    assert_eq!(item_err["code"], "token_item_mismatch");

    // 2. Token bound to the same item_id but different action_kind -> 409 token_action_mismatch.
    let wrong_action_payload = OutboundPayloadDto::MailingListReply {
        item_id: "item-gh-1".to_owned(),
        subject: "Re: test".to_owned(),
        in_reply_to: None,
        references: vec![],
        to: vec!["ada@example.org".to_owned()],
        cc: vec![],
        body_72col: "Hello".to_owned(),
        trailers: vec![],
        target_revision: None,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let store = ApprovalTokenStore::new(handle.db().clone());
    let issued = store
        .issue_token(IssueTokenInput {
            payload: &wrong_action_payload,
            item_id_fk: Some("item-gh-1"),
            session_id_hash: "test-session",
            dry_run_audit_id: None,
            now_unix_secs: now,
            ttl_secs: 300,
        })
        .await
        .expect("issue wrong action token");
    assert_eq!(issued.action_kind, OutboundActionKind::MailingListReply);

    let mismatch_action_body = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: issued.raw_token,
        payload,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let action_mismatch_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/github/review",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&mismatch_action_body),
    )
    .await;
    assert_eq!(
        action_mismatch_resp.status, 409,
        "{}",
        action_mismatch_resp.body
    );
    let action_err: serde_json::Value =
        serde_json::from_str(&action_mismatch_resp.body).expect("json");
    assert_eq!(action_err["code"], "token_action_mismatch");

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn thread_actions_require_exact_single_use_approval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let gh = write_mock_gh(
        dir.path(),
        r#"
[[ "$*" == "api graphql --input -" ]]
input=$(cat)
if [[ "$input" == *headRefOid* ]]; then
 resolved=false
 if [[ -f "$0.resolved" ]]; then resolved=true; fi
 echo '{"data":{"node":{"isResolved":'"$resolved"',"viewerCanResolve":true,"viewerCanUnresolve":true,"pullRequest":{"headRefOid":"0123456789abcdef0123456789abcdef01234567","number":7,"repository":{"nameWithOwner":"org/coranto"}}}}}'
elif [[ "$input" == *result:resolveReviewThread* ]]; then
 touch "$0.resolved"
 echo '{"data":{"result":{"thread":{"id":"thread-a","isResolved":true}}}}'
elif [[ "$input" == *result:unresolveReviewThread* ]]; then
 rm "$0.resolved"
 echo '{"data":{"result":{"thread":{"id":"thread-a","isResolved":false}}}}'
else
 [[ "$input" == *addPullRequestReviewThreadReply* && "$input" == *"Thanks!"* ]]
 echo '{"data":{"result":{"comment":{"id":"reply-id"}}}}'
fi
"#,
    );
    let handle = start_daemon(dir.path(), gh).await;
    let mut tx = handle.db().begin().await.expect("tx");
    coranto_db::store::upsert_pr_comment_tx(
        &mut tx,
        &coranto_db::PrCommentRecord {
            id: "c".into(),
            external_comment_id: "cid".into(),
            item_id: "item-gh-1".into(),
            thread_id: Some("thread-a".into()),
            in_reply_to_id: None,
            author_login: "bob".into(),
            file_path: Some("file.rs".into()),
            diff_side: Some("RIGHT".into()),
            start_line: Some(1),
            end_line: Some(1),
            body_markdown: "original".into(),
            is_resolved: false,
            is_outdated: false,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("thread");
    coranto_db::store::upsert_pr_diff_tx(
        &mut tx,
        &coranto_db::PrDiffRecord {
            item_id: "item-gh-1".into(),
            head_sha: HEAD_SHA.into(),
            base_sha: "a".repeat(40),
            base_ref: "main".into(),
            raw_diff: "diff".into(),
            updated_at: 100,
        },
    )
    .await
    .expect("seed cache");
    tx.commit().await.expect("commit");
    let cached = handle
        .db()
        .list_cached_pr_sync_states_for_repo("repo-gh")
        .await
        .expect("cache");
    assert_eq!(cached[0].last_synced_at, Some(100));
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = login(addr, "test-gh-outbound-secret").await;
    use coranto_core::GithubThreadOperation::{Reopen, Reply, Resolve};
    for operation in [Reply, Resolve, Reopen] {
        let payload = OutboundPayloadDto::GithubReviewThread {
            item_id: "item-gh-1".into(),
            repo_slug: "org/coranto".into(),
            pr_number: 7,
            head_sha: HEAD_SHA.into(),
            thread_id: "thread-a".into(),
            operation,
            body: if operation == Reply {
                "Thanks!".into()
            } else {
                String::new()
            },
        };
        let token = approve_payload(addr, &origin, &cookie, &csrf, &payload).await;
        let request = serde_json::to_string(&SubmitGithubPrReviewRequest {
            approval_token: token,
            payload,
            options: Default::default(),
        })
        .expect("serialize");
        let mut cases = vec![];
        if operation == Reply {
            cases.push((request.replace("Thanks!", "Edited"), 409));
        }
        cases.extend([(request.clone(), 200), (request, 409)]);
        for (body, expected) in cases {
            let res = send_http(
                addr,
                "POST",
                "/api/v1/outbound/github/thread",
                &[
                    ("Origin", &origin),
                    ("Cookie", &cookie),
                    ("X-Coranto-Csrf", &csrf),
                ],
                Some(&body),
            )
            .await;
            assert_eq!(res.status, expected, "{}", res.body);
        }
        let res = send_http(
            addr,
            "GET",
            "/api/v1/items/item-gh-1/discussion",
            &[("Cookie", &cookie)],
            None,
        )
        .await;
        let discussion: coranto_core::ItemDiscussionResponse =
            serde_json::from_str(&res.body).expect("discussion");
        let root = discussion
            .messages
            .iter()
            .find(|m| m.id == "cid")
            .expect("thread root");
        assert_eq!(root.is_resolved, operation == Resolve);
    }
    let cached = handle
        .db()
        .list_cached_pr_sync_states_for_repo("repo-gh")
        .await
        .expect("cache");
    assert!(cached[0].has_current_diff);
    assert_eq!(cached[0].last_synced_at, None);
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn standalone_comment_uses_pr_node_and_does_not_submit_a_review() {
    let dir = tempfile::tempdir().expect("dir");
    let gh = write_mock_gh(
        dir.path(),
        r#"
[[ "$*" == "api graphql --input -" ]]
input=$(cat)
if [[ "$input" == *headRefOid* ]]; then
 echo '{"data":{"repository":{"pullRequest":{"headRefOid":"0123456789abcdef0123456789abcdef01234567","id":"PR_123"}}}}'
else
 [[ "$input" == *addComment* && "$input" == *PR_123* && "$input" == *"Regular comment"* ]]
 echo '{"data":{"addComment":{"commentEdge":{"node":{"id":"IC_456"}}}}}'
fi
"#,
    );
    let handle = start_daemon(dir.path(), gh).await;
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let (cookie, csrf) = login(addr, "test-gh-outbound-secret").await;
    let payload = OutboundPayloadDto::GithubPrComment {
        item_id: "item-gh-1".into(),
        repo_slug: "org/coranto".into(),
        pr_number: 7,
        head_sha: HEAD_SHA.into(),
        body: "Regular comment".into(),
    };
    let token = approve_payload(addr, &origin, &cookie, &csrf, &payload).await;
    let request = serde_json::to_string(&SubmitGithubPrReviewRequest {
        approval_token: token,
        payload,
        options: Default::default(),
    })
    .expect("serialize");
    for (body, expected) in [
        (request.replace("Regular comment", "Changed"), 409),
        (request.clone(), 200),
        (request, 409),
    ] {
        let res = send_http(
            addr,
            "POST",
            "/api/v1/outbound/github/comment",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&body),
        )
        .await;
        assert_eq!(res.status, expected, "{}", res.body);
    }
    let res = send_http(
        addr,
        "GET",
        "/api/v1/items/item-gh-1/outbound/github/submissions",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(res.body, "[]");
    handle.shutdown().await.expect("shutdown");
}
