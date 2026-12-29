use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use coranto_core::{
    AuditEventKind, CreateSessionRequest, DeleteReplyDraftResponse, DraftDryRunRequest,
    DraftDryRunResponse, DraftInlineCommentDto, GetReplyDraftResponse, GithubDiffSide,
    GithubReviewDecision, ItemRole, MailTrailer, PreSendValidationOptionsDto, ProtocolKind,
    SaveReplyDraftRequest, SaveReplyDraftResponse, SessionInfo, TriageState,
};
use coranto_db::store::{
    upsert_item_tx, upsert_mail_message_tx, upsert_pr_record_tx, upsert_repository_tx,
};
use coranto_db::{ItemRecord, MailMessageRecord, PrRecord, RepositoryRecord};
use corantod::{start_server, DaemonConfig, DaemonHandle};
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

    let mut headers_map: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers_map
                .entry(k.trim().to_ascii_lowercase())
                .or_default()
                .push(v.trim().to_owned());
        }
    }

    HttpResponse {
        status,
        headers: headers_map,
        body: body_part.to_owned(),
    }
}

async fn start_daemon(db_path: &Path) -> DaemonHandle {
    let gh_bin = db_path.with_extension("mock-gh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&gh_bin, "#!/bin/sh\necho reviewer\n").expect("write mock");
        std::fs::set_permissions(&gh_bin, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    let cfg = DaemonConfig {
        gh_bin,
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        db_path: Some(db_path.to_path_buf()),
        bootstrap_secret: Some("reply-test-secret".to_owned()),
        cli_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    start_server(cfg).await.expect("start daemon")
}

async fn authenticate(addr: SocketAddr, secret: &str) -> (String, String, String) {
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(secret.to_owned()),
    })
    .expect("serialize session req");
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
    (cookie, info.csrf_token, origin)
}

async fn seed_fixtures(daemon: &DaemonHandle) {
    let mut tx = daemon.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "linux-riscv".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed ml repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tlb".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v2 1/1] riscv: guard empty tlb range".to_owned(),
            author_name: "Ada Lovelace".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("seed ml item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-1".to_owned(),
            item_id: "item-ml".to_owned(),
            message_id: "patch-1@example.org".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Ada Lovelace".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[\"linux-riscv@example.org\"]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 1/1] riscv: guard empty tlb range".to_owned(),
            body_text: "Guard against end <= start.".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 150,
            created_at: 150,
        },
    )
    .await
    .expect("seed ml patch");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-2".to_owned(),
            item_id: "item-ml".to_owned(),
            message_id: "review-bob@example.org".to_owned(),
            in_reply_to: Some("patch-1@example.org".to_owned()),
            references_json: "[\"patch-1@example.org\"]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Bob Reviewer".to_owned(),
            from_addr: "bob@example.org".to_owned(),
            to_json: "[\"ada@example.org\"]".to_owned(),
            cc_json: "[\"linux-riscv@example.org\"]".to_owned(),
            subject: "Re: [PATCH v2 1/1] riscv: guard empty tlb range".to_owned(),
            body_text: "Looks good, keep the hot path silent.".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 180,
            created_at: 180,
        },
    )
    .await
    .expect("seed ml review");

    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-pr".to_owned(),
            slug: "example/coranto".to_owned(),
            display_name: "coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed pr repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr".to_owned(),
            repo_id: "repo-pr".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::ToReview,
            title: "Add reply composer".to_owned(),
            author_name: "grace".to_owned(),
            author_email: None,
            latest_revision: "abcdef1234567890abcdef1234567890abcdef12".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("seed pr item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-pr".to_owned(),
            pr_number: 42,
            author_login: "grace".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "0000000abcdef".to_owned(),
            head_ref: "feat/reply".to_owned(),
            head_sha: "abcdef1234567890abcdef1234567890abcdef12".to_owned(),
            mergeable_state: Some("MERGEABLE".to_owned()),
            ci_summary: Some("SUCCESS".to_owned()),
            body_markdown: "Initial PR body".to_owned(),
            updated_at: 200,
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
    .expect("seed pr record");
    tx.commit().await.expect("commit fixtures");
}

#[tokio::test]
async fn mailing_list_draft_persists_across_restart_and_audits_dry_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.sqlite");

    let daemon = start_daemon(&db_path).await;
    seed_fixtures(&daemon).await;
    let addr = daemon.addr();
    let (cookie, csrf, origin) = authenticate(addr, daemon.bootstrap_secret()).await;

    // Empty initially.
    let get_empty = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml/draft",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(get_empty.status, 200);
    let empty_resp: GetReplyDraftResponse =
        serde_json::from_str(&get_empty.body).expect("parse empty");
    assert!(empty_resp.draft.is_none());

    // Reject cross-protocol field (`review_decision` on Mailing List).
    let invalid_body = serde_json::to_string(&SaveReplyDraftRequest {
        review_decision: Some(GithubReviewDecision::Approve),
        ..Default::default()
    })
    .expect("serialize invalid");
    let bad = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&invalid_body),
    )
    .await;
    assert_eq!(bad.status, 400);

    // Save targeted Mailing List reply draft (In-Reply-To Bob, To Bob, `[...]` trimmed, no `@Author:`).
    let ml_body_text = "> Looks good, keep the hot path silent.\n>\n[...]\n\nAgreed, I will keep the hot path silent and avoid extra logging.";
    let save_req = SaveReplyDraftRequest {
        target_revision: Some("v2".to_owned()),
        target_message_id: Some("review-bob@example.org".to_owned()),
        reply_to_addr: Some("bob@example.org".to_owned()),
        subject: Some("[PATCH v2 1/1] riscv: guard empty tlb range".to_owned()),
        to: vec!["bob@example.org".to_owned()],
        cc: vec![
            "ada@example.org".to_owned(),
            "linux-riscv@example.org".to_owned(),
        ],
        review_decision: None,
        body_text: ml_body_text.to_owned(),
        quote_block: Some("> Looks good, keep the hot path silent.".to_owned()),
        manual_body: Some(
            "Agreed, I will keep the hot path silent and avoid extra logging.".to_owned(),
        ),
        closing_note: Some("Thanks for reviewing.".to_owned()),
        inline_comments: vec![],
        dismissed_inline_ids: vec![],
        trim_context: true,
        trailers: vec![MailTrailer {
            key: "Reviewed-by".to_owned(),
            value: "Jane Reviewer <jane@example.org>".to_owned(),
        }],
    };
    let save_resp_raw = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&save_req).expect("serialize ml draft")),
    )
    .await;
    assert_eq!(
        save_resp_raw.status, 200,
        "save failed: {}",
        save_resp_raw.body
    );
    let save_resp: SaveReplyDraftResponse =
        serde_json::from_str(&save_resp_raw.body).expect("parse save");
    assert_eq!(save_resp.draft.protocol, ProtocolKind::MailingList);
    assert!(save_resp.audit_id > 0);

    // Run dry-run on saved draft.
    let dr_raw = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&DraftDryRunRequest::default()).expect("serialize dry-run")),
    )
    .await;
    assert_eq!(dr_raw.status, 200, "dry-run failed: {}", dr_raw.body);
    let dr: DraftDryRunResponse = serde_json::from_str(&dr_raw.body).expect("parse dry-run");
    assert!(dr.ok, "expected clean ML dry-run, errors: {:?}", dr.errors);
    assert_eq!(dr.payload_sha256.len(), 64);
    assert!(dr
        .preview_text
        .contains("Subject: Re: [PATCH v2 1/1] riscv: guard empty tlb range"));
    assert!(dr
        .preview_text
        .contains("In-Reply-To: <review-bob@example.org>"));
    assert!(dr.preview_text.contains("To: bob@example.org"));
    assert!(dr.preview_text.contains("[...]"));
    assert!(dr
        .preview_text
        .contains("Reviewed-by: Jane Reviewer <jane@example.org>"));
    assert!(!dr.preview_text.contains("@Bob"));
    assert!(dr.read_only_notice.is_ascii());
    assert!(dr.read_only_notice.to_ascii_lowercase().contains("dry-run"));

    // Gate 2: BOTH Tested-by AND Signed-off-by stay blocked in M1.7 even if client sends `true`.
    let mut blocked_draft = save_req.clone();
    blocked_draft.trailers.push(MailTrailer {
        key: "Tested-by".to_owned(),
        value: "Jane Reviewer <jane@example.org>".to_owned(),
    });
    blocked_draft.trailers.push(MailTrailer {
        key: "Signed-off-by".to_owned(),
        value: "Jane Reviewer <jane@example.org>".to_owned(),
    });
    // Default options block both Signed-off-by and Tested-by trailers.
    let dr_default_raw = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                options: PreSendValidationOptionsDto::default(),
                draft: Some(blocked_draft.clone()),
            })
            .expect("serialize default blocked dry-run"),
        ),
    )
    .await;
    assert_eq!(dr_default_raw.status, 200);
    let dr_default: DraftDryRunResponse =
        serde_json::from_str(&dr_default_raw.body).expect("parse default blocked");
    assert!(!dr_default.ok);
    assert!(dr_default
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_tested_by"));
    assert!(dr_default
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_signed_off_by"));

    // Explicit human options honor `allow_human_signed_off_by`, while
    // `allow_human_tested_by` still requires daemon-verified build evidence.
    let dr_blocked_raw = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                options: PreSendValidationOptionsDto {
                    allow_human_signed_off_by: true,
                    allow_human_tested_by: true,
                },
                draft: Some(blocked_draft),
            })
            .expect("serialize blocked dry-run"),
        ),
    )
    .await;
    assert_eq!(dr_blocked_raw.status, 200);
    let dr_blocked: DraftDryRunResponse =
        serde_json::from_str(&dr_blocked_raw.body).expect("parse blocked");
    assert!(!dr_blocked.ok);
    assert!(dr_blocked
        .errors
        .iter()
        .any(|e| e.code == "unverified_tested_by"));
    assert!(!dr_blocked
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_signed_off_by"));

    // Reject stale revision on dry-run (never silently redirect).
    let mut stale_ml = save_req.clone();
    stale_ml.target_revision = Some("v1".to_owned());
    let dr_stale = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                draft: Some(stale_ml),
                ..Default::default()
            })
            .expect("ser"),
        ),
    )
    .await;
    assert_eq!(dr_stale.status, 409);

    // Reject nonexistent explicit target_message_id (never silently fall back to messages.last()).
    let mut bad_mid = save_req.clone();
    bad_mid.target_message_id = Some("nonexistent@example.org".to_owned());
    let dr_bad_mid = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                draft: Some(bad_mid),
                ..Default::default()
            })
            .expect("ser"),
        ),
    )
    .await;
    assert_eq!(dr_bad_mid.status, 404);

    // Top-level draft without target_message_id selects true root patch (`patch-1@example.org`), NOT `messages.last()`.
    let root_draft = SaveReplyDraftRequest {
        target_revision: Some("v2".to_owned()),
        target_message_id: None,
        subject: Some("[PATCH v2 1/1] riscv: guard empty tlb range".to_owned()),
        to: vec!["ada@example.org".to_owned()],
        body_text: "Overall patch looks clean.".to_owned(),
        ..Default::default()
    };
    let dr_root_raw = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                draft: Some(root_draft),
                ..Default::default()
            })
            .expect("ser"),
        ),
    )
    .await;
    assert_eq!(dr_root_raw.status, 200);
    let dr_root: DraftDryRunResponse = serde_json::from_str(&dr_root_raw.body).expect("parse root");
    assert!(dr_root
        .preview_text
        .contains("In-Reply-To: <patch-1@example.org>"));
    assert!(!dr_root.preview_text.contains("review-bob@example.org"));

    // Reject PR-only `inline_comments` on Mailing List.
    let mut bad_ml_inline = save_req.clone();
    bad_ml_inline.inline_comments.push(DraftInlineCommentDto {
        id: Some("c1".to_owned()),
        file_path: "src/tlb.rs".to_owned(),
        diff_side: GithubDiffSide::Right,
        start_line: 11,
        end_line: None,
        body: "nope".to_owned(),
        origin: None,
        source_label: None,
        source_suggestion_id: None,
        thread_id: None,
        patch_index: None,
        message_id: None,
        user_edited: None,
        code_context: None,
    });
    let bad_ml_resp = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&bad_ml_inline).expect("ser")),
    )
    .await;
    assert_eq!(bad_ml_resp.status, 400);

    // Reject PR-only `dismissed_inline_ids` on Mailing List.
    let mut bad_ml_dismissed = save_req.clone();
    bad_ml_dismissed.dismissed_inline_ids = vec!["manual-1".to_owned()];
    let bad_ml_dismissed_resp = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&bad_ml_dismissed).expect("ser")),
    )
    .await;
    assert_eq!(bad_ml_dismissed_resp.status, 400);

    // Verify audit log entries persisted (`human_draft_edit` + `dry_run_snapshot`).
    let audits = daemon.db().list_audit_logs().await.expect("list audits");
    assert!(audits
        .iter()
        .any(|a| a.event_type == AuditEventKind::HumanDraftEdit.as_str()));
    assert!(audits
        .iter()
        .any(|a| a.event_type == AuditEventKind::DryRunSnapshot.as_str()));

    // Restart daemon and confirm draft survives cleanly.
    daemon.shutdown().await.expect("shutdown");
    let daemon2 = start_daemon(&db_path).await;
    let addr2 = daemon2.addr();
    let (cookie2, csrf2, origin2) = authenticate(addr2, daemon2.bootstrap_secret()).await;
    let restored_raw = send_http(
        addr2,
        "GET",
        "/api/v1/items/item-ml/draft",
        &[("Cookie", &cookie2)],
        None,
    )
    .await;
    assert_eq!(restored_raw.status, 200);
    let restored: GetReplyDraftResponse =
        serde_json::from_str(&restored_raw.body).expect("parse restored");
    let draft = restored.draft.expect("draft restored after restart");
    assert_eq!(
        draft.target_message_id.as_deref(),
        Some("review-bob@example.org")
    );
    assert_eq!(draft.reply_to_addr.as_deref(), Some("bob@example.org"));
    assert_eq!(
        draft.quote_block.as_deref(),
        Some("> Looks good, keep the hot path silent.")
    );
    assert_eq!(
        draft.manual_body.as_deref(),
        Some("Agreed, I will keep the hot path silent and avoid extra logging.")
    );
    assert_eq!(draft.closing_note.as_deref(), Some("Thanks for reviewing."));
    assert!(draft.trim_context);
    assert_eq!(draft.trailers.len(), 1);

    // Delete draft records `human_draft_edit`.
    let del_raw = send_http(
        addr2,
        "DELETE",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie2),
            ("Origin", &origin2),
            ("X-Coranto-Csrf", &csrf2),
        ],
        None,
    )
    .await;
    assert_eq!(del_raw.status, 200);
    let del: DeleteReplyDraftResponse = serde_json::from_str(&del_raw.body).expect("parse delete");
    assert!(del.deleted);
    assert!(del.audit_id.is_some());

    daemon2.shutdown().await.expect("shutdown2");
}

#[tokio::test]
async fn github_pr_draft_dry_run_and_auth_guards() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.sqlite");
    let daemon = start_daemon(&db_path).await;
    seed_fixtures(&daemon).await;
    let addr = daemon.addr();

    // Unauthenticated requests are rejected.
    let unauth_get = send_http(addr, "GET", "/api/v1/items/item-pr/draft", &[], None).await;
    assert_eq!(unauth_get.status, 401);

    let (cookie, csrf, origin) = authenticate(addr, daemon.bootstrap_secret()).await;

    // Missing CSRF header is rejected on PUT / DELETE / dry-run.
    let no_csrf = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-pr/draft",
        &[("Cookie", &cookie), ("Origin", &origin)],
        Some("{}"),
    )
    .await;
    assert_eq!(no_csrf.status, 403);

    // Cross-protocol ML fields rejected on PR.
    for bad_req in [
        SaveReplyDraftRequest {
            trim_context: true,
            ..Default::default()
        },
        SaveReplyDraftRequest {
            subject: Some("Re: foo".to_owned()),
            ..Default::default()
        },
        SaveReplyDraftRequest {
            to: vec!["a@example.org".to_owned()],
            ..Default::default()
        },
        SaveReplyDraftRequest {
            target_message_id: Some("m@example.org".to_owned()),
            ..Default::default()
        },
        SaveReplyDraftRequest {
            trailers: vec![MailTrailer {
                key: "Acked-by".to_owned(),
                value: "A <a@b.c>".to_owned(),
            }],
            ..Default::default()
        },
        SaveReplyDraftRequest {
            quote_block: Some("> diff".to_owned()),
            ..Default::default()
        },
        SaveReplyDraftRequest {
            manual_body: Some("note".to_owned()),
            ..Default::default()
        },
        SaveReplyDraftRequest {
            closing_note: Some("bye".to_owned()),
            ..Default::default()
        },
    ] {
        let bad_pr = send_http(
            addr,
            "PUT",
            "/api/v1/items/item-pr/draft",
            &[
                ("Cookie", &cookie),
                ("Origin", &origin),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&serde_json::to_string(&bad_req).expect("serialize")),
        )
        .await;
        assert_eq!(bad_pr.status, 400, "expected 400 for {:?}", bad_req);
    }

    // Stale head SHA on PR dry-run must return 409 Conflict.
    let stale_pr_dr = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                draft: Some(SaveReplyDraftRequest {
                    target_revision: Some("0000000oldsha".to_owned()),
                    review_decision: Some(GithubReviewDecision::Approve),
                    body_text: "LGTM".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("serialize stale pr"),
        ),
    )
    .await;
    assert_eq!(stale_pr_dr.status, 409);

    // Save batched GitHub PR review draft with `@mention`.
    let save_req = SaveReplyDraftRequest {
        target_revision: Some("abcdef1234567890abcdef1234567890abcdef12".to_owned()),
        review_decision: Some(GithubReviewDecision::RequestChanges),
        body_text: "Please address the inline notes before merging.".to_owned(),
        inline_comments: vec![GithubInlineCommentDtoLike {
            file_path: "src/reply.ts".to_owned(),
            diff_side: GithubDiffSide::Right,
            start_line: 42,
            end_line: Some(45),
            body: "@grace Please guard empty recipient lists here.".to_owned(),
        }
        .into()],
        dismissed_inline_ids: vec!["manual-dismissed-1".to_owned()],
        ..Default::default()
    };
    let saved = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-pr/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&save_req).expect("serialize pr draft")),
    )
    .await;
    assert_eq!(saved.status, 200, "save pr draft failed: {}", saved.body);

    let got_pr_raw = send_http(
        addr,
        "GET",
        "/api/v1/items/item-pr/draft",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(got_pr_raw.status, 200);
    let got_pr: GetReplyDraftResponse = serde_json::from_str(&got_pr_raw.body).expect("parse");
    let pr_draft = got_pr.draft.expect("saved pr draft");
    assert_eq!(
        pr_draft.dismissed_inline_ids,
        vec!["manual-dismissed-1".to_owned()]
    );
    assert_eq!(pr_draft.inline_comments[0].user_edited, Some(true));

    let dr_raw = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&DraftDryRunRequest::default()).expect("serialize")),
    )
    .await;
    assert_eq!(dr_raw.status, 200, "pr dry-run failed: {}", dr_raw.body);
    let dr: DraftDryRunResponse = serde_json::from_str(&dr_raw.body).expect("parse pr dr");
    assert!(dr.ok, "expected valid PR dry-run, errors: {:?}", dr.errors);
    assert!(dr
        .preview_text
        .contains("\"decision\": \"request_changes\""));
    assert!(dr
        .preview_text
        .contains("@grace Please guard empty recipient lists here."));
    assert!(dr.preview_text.contains("\"start_line\": 42"));
    assert!(dr.preview_text.contains("\"end_line\": 45"));

    #[cfg(unix)]
    {
        std::fs::write(db_path.with_extension("mock-gh"), "#!/bin/sh\necho GrAcE\n")
            .expect("switch identity");
        let dr_raw = send_http(
            addr,
            "POST",
            "/api/v1/items/item-pr/draft/dry-run",
            &[
                ("Cookie", &cookie),
                ("Origin", &origin),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&serde_json::to_string(&DraftDryRunRequest::default()).expect("serialize")),
        )
        .await;
        assert_eq!(dr_raw.status, 400);
        assert!(dr_raw.body.contains("github_self_review"));
    }
    daemon.shutdown().await.expect("shutdown");
}

struct GithubInlineCommentDtoLike {
    file_path: String,
    diff_side: GithubDiffSide,
    start_line: u32,
    end_line: Option<u32>,
    body: String,
}

impl From<GithubInlineCommentDtoLike> for DraftInlineCommentDto {
    fn from(v: GithubInlineCommentDtoLike) -> Self {
        Self {
            id: Some("pr-ic-1".to_owned()),
            file_path: v.file_path,
            diff_side: v.diff_side,
            start_line: v.start_line,
            end_line: v.end_line,
            body: v.body,
            origin: Some("manual".to_owned()),
            source_label: None,
            source_suggestion_id: None,
            thread_id: Some("thread-42".to_owned()),
            patch_index: None,
            message_id: None,
            user_edited: Some(true),
            code_context: None,
        }
    }
}

#[tokio::test]
async fn mailing_list_multiversion_root_selection_and_revision_validation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.sqlite");
    let daemon = start_daemon(&db_path).await;
    let addr = daemon.addr();
    let (cookie, csrf, origin) = authenticate(addr, daemon.bootstrap_secret()).await;

    let mut tx = daemon.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-mv".to_owned(),
            slug: "linux-mm".to_owned(),
            display_name: "linux-mm".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-mv".to_owned(),
            repo_id: "repo-mv".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:mv".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v2 0/1] mm: updated title".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 300,
        },
    )
    .await
    .expect("seed item");
    // Earlier v1 cover.
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "mv-v1-cover".to_owned(),
            item_id: "item-mv".to_owned(),
            message_id: "cover-v1@example.org".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(0),
            patch_total: Some(1),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v1 0/1] mm: old title".to_owned(),
            body_text: "v1 cover".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("seed v1 cover");
    // Later v2 cover (reroll replying to v1 cover).
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "mv-v2-cover".to_owned(),
            item_id: "item-mv".to_owned(),
            message_id: "cover-v2@example.org".to_owned(),
            in_reply_to: Some("cover-v1@example.org".to_owned()),
            references_json: "[\"cover-v1@example.org\"]".to_owned(),
            series_version: Some(2),
            patch_index: Some(0),
            patch_total: Some(1),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 0/1] mm: updated title".to_owned(),
            body_text: "v2 cover".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 200,
            created_at: 200,
        },
    )
    .await
    .expect("seed v2 cover");
    tx.commit().await.expect("commit");

    // Default dry-run without explicit target_message_id MUST pick v2 cover, not v1.
    let dr_default_raw = send_http(
        addr,
        "POST",
        "/api/v1/items/item-mv/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                draft: Some(SaveReplyDraftRequest {
                    target_revision: Some("v2".to_owned()),
                    body_text: "Looks good for v2.".to_owned(),
                    to: vec!["ada@example.org".to_owned()],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("ser"),
        ),
    )
    .await;
    assert_eq!(dr_default_raw.status, 200, "{}", dr_default_raw.body);
    let dr_default: DraftDryRunResponse =
        serde_json::from_str(&dr_default_raw.body).expect("parse");
    assert!(dr_default
        .preview_text
        .contains("In-Reply-To: <cover-v2@example.org>"));
    assert!(dr_default
        .preview_text
        .contains("Subject: Re: [PATCH v2 0/1] mm: updated title"));

    // Explicit v1 message ID under target_revision="v2" MUST be rejected with 409.
    let dr_mismatch = send_http(
        addr,
        "POST",
        "/api/v1/items/item-mv/draft/dry-run",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&DraftDryRunRequest {
                draft: Some(SaveReplyDraftRequest {
                    target_revision: Some("v2".to_owned()),
                    target_message_id: Some("cover-v1@example.org".to_owned()),
                    body_text: "Cross-version stale id.".to_owned(),
                    to: vec!["ada@example.org".to_owned()],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("ser"),
        ),
    )
    .await;
    assert_eq!(dr_mismatch.status, 409);

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn delete_reply_draft_removes_only_latest_and_preserves_older_merged_draft() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.sqlite");
    let daemon = start_daemon(&db_path).await;
    seed_fixtures(&daemon).await;
    let addr = daemon.addr();
    let (cookie, csrf, origin) = authenticate(addr, "reply-test-secret").await;

    // Seed two drafts on `item-ml` as left behind after merging two mailing-list items.
    let mut tx = daemon.db().begin_immediate().await.expect("begin tx");
    coranto_db::store::upsert_draft_tx(
        &mut tx,
        &coranto_db::DraftRecord {
            id: "draft-older".to_owned(),
            item_id: "item-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v2".to_owned()),
            target_message_id: Some("patch-1@example.org".to_owned()),
            reply_to_addr: Some("ada@example.org".to_owned()),
            subject: Some("Re: [PATCH v2 1/1] riscv: guard empty tlb range".to_owned()),
            to_json: "[\"ada@example.org\"]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Older merged draft body".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 100,
        },
    )
    .await
    .expect("seed older draft");
    coranto_db::store::upsert_draft_tx(
        &mut tx,
        &coranto_db::DraftRecord {
            id: "draft-newer".to_owned(),
            item_id: "item-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v2".to_owned()),
            target_message_id: Some("review-bob@example.org".to_owned()),
            reply_to_addr: Some("bob@example.org".to_owned()),
            subject: Some("Re: [PATCH v2 1/1] riscv: guard empty tlb range".to_owned()),
            to_json: "[\"bob@example.org\"]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Newer visible draft body".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 200,
        },
    )
    .await
    .expect("seed newer draft");
    tx.commit().await.expect("commit drafts");

    // GET shows the newer draft.
    let get1_raw = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml/draft",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(get1_raw.status, 200);
    let get1: GetReplyDraftResponse = serde_json::from_str(&get1_raw.body).expect("parse get1");
    assert_eq!(get1.draft.expect("newer").id, "draft-newer");

    // First DELETE removes ONLY `draft-newer`.
    let del1_raw = send_http(
        addr,
        "DELETE",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del1_raw.status, 200);
    let del1: DeleteReplyDraftResponse = serde_json::from_str(&del1_raw.body).expect("parse del1");
    assert!(del1.deleted);
    assert!(del1.audit_id.is_some());

    // Audit log identifies the exact deleted draft id.
    let audits = daemon.db().list_audit_logs().await.expect("audits");
    let del1_audit = audits
        .iter()
        .find(|a| Some(a.id) == del1.audit_id)
        .expect("audit row");
    assert_eq!(
        del1_audit.event_type,
        AuditEventKind::HumanDraftEdit.as_str()
    );
    assert!(del1_audit.payload_json.contains("\"draft-newer\""));

    // Subsequent GET surfaces the older merged draft intact.
    let get2_raw = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml/draft",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(get2_raw.status, 200);
    let get2: GetReplyDraftResponse = serde_json::from_str(&get2_raw.body).expect("parse get2");
    let older = get2.draft.expect("older merged draft must remain");
    assert_eq!(older.id, "draft-older");
    assert_eq!(older.body_text, "Older merged draft body");

    // Second DELETE removes `draft-older`.
    let del2_raw = send_http(
        addr,
        "DELETE",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del2_raw.status, 200);
    let del2: DeleteReplyDraftResponse = serde_json::from_str(&del2_raw.body).expect("parse del2");
    assert!(del2.deleted);

    let get3_raw = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml/draft",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(get3_raw.status, 200);
    let get3: GetReplyDraftResponse = serde_json::from_str(&get3_raw.body).expect("parse get3");
    assert!(get3.draft.is_none());

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn reply_cover_letter_and_author_drafts_are_isolated_and_export_preserves_structured_fields()
{
    use coranto_core::{
        SaveCoverLetterRequest, SeriesChangelogEntryDto, SeriesPrepResponse, StateExportDto,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.sqlite");
    let daemon = start_daemon(&db_path).await;
    seed_fixtures(&daemon).await;
    let addr = daemon.addr();
    let (cookie, csrf, origin) = authenticate(addr, "reply-test-secret").await;

    // 1. Save a structured Mailing List reply draft.
    let ml_save = SaveReplyDraftRequest {
        target_revision: Some("v2".to_owned()),
        target_message_id: Some("patch-1@example.org".to_owned()),
        reply_to_addr: Some("ada@example.org".to_owned()),
        subject: Some("Re: [PATCH v2 1/1] riscv: guard empty tlb range".to_owned()),
        to: vec!["ada@example.org".to_owned()],
        cc: vec!["linux-riscv@lists.infradead.org".to_owned()],
        review_decision: None,
        body_text: "> old line\n\nPlease guard start == end.\n\nThanks!".to_owned(),
        quote_block: Some("> old line".to_owned()),
        manual_body: Some("Please guard start == end.".to_owned()),
        closing_note: Some("Thanks!".to_owned()),
        inline_comments: Vec::new(),
        dismissed_inline_ids: Vec::new(),
        trim_context: true,
        trailers: Vec::new(),
    };
    let put_ml = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&ml_save).expect("ml json")),
    )
    .await;
    assert_eq!(put_ml.status, 200, "{}", put_ml.body);

    // 2. Save a cover letter on the SAME mailing list item.
    let cover_req = SaveCoverLetterRequest {
        subject: "[PATCH v3 0/1] riscv: guard empty tlb range".to_owned(),
        version: 3,
        body_72col: "Fix empty range handling in flush_tlb_range.".to_owned(),
        changelog: vec![SeriesChangelogEntryDto {
            version: "v3".to_owned(),
            notes: "Add explicit start >= end guard".to_owned(),
        }],
        to: vec!["ada@example.org".to_owned()],
        cc: Vec::new(),
        trailers: Vec::new(),
        base_ref: Some("v6.12".to_owned()),
    };
    let put_cover = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-ml/series/cover-letter",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&cover_req).expect("cover json")),
    )
    .await;
    assert_eq!(put_cover.status, 200, "{}", put_cover.body);

    // 3. Persist an author iteration draft on the SAME mailing list item with a newer timestamp.
    let mut tx = daemon.db().begin_immediate().await.expect("tx");
    coranto_db::store::upsert_draft_tx(
        &mut tx,
        &coranto_db::DraftRecord {
            id: "draft-author-item-ml".to_owned(),
            item_id: "item-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::AuthorIteration,
            target_revision: Some("v4".to_owned()),
            target_message_id: None,
            reply_to_addr: None,
            subject: Some("[PATCH v4] riscv: guard empty tlb range".to_owned()),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Author changelog v4".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 9_999_999_999,
        },
    )
    .await
    .expect("seed author draft");
    tx.commit().await.expect("commit author draft");

    // 4. Save a GitHub PR reply draft with dismissed_inline_ids for export verification.
    let pr_save = SaveReplyDraftRequest {
        target_revision: Some("head-sha-1".to_owned()),
        target_message_id: None,
        reply_to_addr: None,
        subject: None,
        to: Vec::new(),
        cc: Vec::new(),
        review_decision: Some(GithubReviewDecision::Comment),
        body_text: "PR review body".to_owned(),
        quote_block: None,
        manual_body: None,
        closing_note: None,
        inline_comments: Vec::new(),
        dismissed_inline_ids: vec!["thread:T-dismissed-1".to_owned()],
        trim_context: false,
        trailers: Vec::new(),
    };
    let put_pr = send_http(
        addr,
        "PUT",
        "/api/v1/items/item-pr/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&pr_save).expect("pr json")),
    )
    .await;
    assert_eq!(put_pr.status, 200, "{}", put_pr.body);

    // GET /draft still returns the reply draft (NOT cover letter or author draft).
    let get_reply = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml/draft",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(get_reply.status, 200);
    let reply_parsed: GetReplyDraftResponse =
        serde_json::from_str(&get_reply.body).expect("reply parsed");
    let reply_dto = reply_parsed.draft.expect("reply draft present");
    assert_eq!(reply_dto.id, "reply-draft:item-ml");
    assert_eq!(reply_dto.quote_block.as_deref(), Some("> old line"));
    assert_eq!(
        reply_dto.manual_body.as_deref(),
        Some("Please guard start == end.")
    );
    assert_eq!(reply_dto.closing_note.as_deref(), Some("Thanks!"));

    // GET /series/prep preserves cover letter metadata.
    let get_prep = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml/series/prep",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(get_prep.status, 200, "{}", get_prep.body);
    let prep: SeriesPrepResponse = serde_json::from_str(&get_prep.body).expect("prep parsed");
    assert_eq!(prep.cover_letter.version, 3);
    assert_eq!(prep.cover_letter.base_ref.as_deref(), Some("v6.12"));
    assert_eq!(prep.cover_letter.changelog.len(), 1);
    assert_eq!(
        prep.cover_letter.changelog[0].notes,
        "Add explicit start >= end guard"
    );

    // GET /export preserves structured reply fields and dismissed_inline_ids,
    // without failing on cover letter's incompatible inline_comments_json.
    let export_raw = send_http(
        addr,
        "GET",
        "/api/v1/export",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(export_raw.status, 200, "{}", export_raw.body);
    let exported: StateExportDto = serde_json::from_str(&export_raw.body).expect("export parsed");
    let exported_ml = exported
        .drafts
        .iter()
        .find(|d| d.id == "reply-draft:item-ml")
        .expect("exported ml reply draft");
    assert_eq!(exported_ml.quote_block, "> old line");
    assert_eq!(exported_ml.manual_body, "Please guard start == end.");
    assert_eq!(exported_ml.closing_note, "Thanks!");
    assert!(exported_ml.dismissed_inline_ids.is_empty());

    let exported_pr = exported
        .drafts
        .iter()
        .find(|d| d.id == "reply-draft:item-pr")
        .expect("exported pr reply draft");
    assert_eq!(
        exported_pr.dismissed_inline_ids,
        vec!["thread:T-dismissed-1".to_owned()]
    );

    // DELETE /draft deletes ONLY the reply draft; cover letter and author draft survive.
    let del = send_http(
        addr,
        "DELETE",
        "/api/v1/items/item-ml/draft",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del.status, 200);
    let del_parsed: DeleteReplyDraftResponse = serde_json::from_str(&del.body).expect("del parsed");
    assert!(del_parsed.deleted);

    let after_reply: GetReplyDraftResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/item-ml/draft",
            &[("Cookie", &cookie), ("Origin", &origin)],
            None,
        )
        .await
        .body,
    )
    .expect("after reply");
    assert!(after_reply.draft.is_none());

    let after_prep: SeriesPrepResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/item-ml/series/prep",
            &[("Cookie", &cookie), ("Origin", &origin)],
            None,
        )
        .await
        .body,
    )
    .expect("after prep");
    assert_eq!(after_prep.cover_letter.version, 3);
    assert_eq!(after_prep.cover_letter.base_ref.as_deref(), Some("v6.12"));

    assert!(daemon
        .db()
        .get_draft("draft-author-item-ml")
        .await
        .expect("get author")
        .is_some());

    daemon.shutdown().await.expect("shutdown");
}
