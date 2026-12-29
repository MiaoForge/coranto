use std::net::SocketAddr;
use std::path::PathBuf;

use coranto_core::{
    CreateSessionRequest, FileLineRef, ItemDiscussionResponse, ItemRole, ProtocolKind, SessionInfo,
    TriageState,
};
use coranto_db::store::{
    upsert_item_tx, upsert_mail_message_tx, upsert_pr_comment_tx, upsert_pr_record_tx,
    upsert_repository_tx,
};
use coranto_db::{ItemRecord, MailMessageRecord, PrCommentRecord, PrRecord, RepositoryRecord};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn first_header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.expect("write req");
    if body.is_some() {
        stream.write_all(body_bytes).await.expect("write body");
    }

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read resp");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("http framing");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16 status");
    let resp_headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_owned(), v.trim().to_owned()))
        })
        .collect();
    HttpResponse {
        status,
        headers: resp_headers,
        body: resp_body.to_owned(),
    }
}

fn test_config(db_path: PathBuf) -> DaemonConfig {
    DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(db_path),
        bootstrap_secret: Some("disc-secret".to_owned()),
        static_dir: PathBuf::from("/nonexistent-coranto-static"),
        ..DaemonConfig::default()
    }
}

async fn login(handle: &DaemonHandle) -> String {
    let origin = format!("http://{}", handle.addr());
    let payload = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some("disc-secret".to_owned()),
    })
    .expect("json");
    let resp = send_http(
        handle.addr(),
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&payload),
    )
    .await;
    assert_eq!(resp.status, 200);
    let _info: SessionInfo = serde_json::from_str(&resp.body).expect("session");
    resp.first_header("set-cookie")
        .expect("cookie")
        .split(';')
        .next()
        .expect("kv")
        .to_owned()
}

#[tokio::test]
async fn discussion_endpoint_builds_mail_tree_breaks_cycles_and_extracts_file_refs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("disc.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let cookie = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "r-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");

    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-tree".to_owned(),
            repo_id: "r-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tree".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v2 1/1] tlbflush".to_owned(),
            author_name: "Ada".to_owned(),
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
    .expect("item");

    // Multi-level tree: root -> r1 -> r2, plus cyclic pair cyc-a <-> cyc-b.
    let msgs = [
        (
            "m-root",
            "root@e",
            None,
            "[]",
            "Ada",
            "ada@example.org",
            "[PATCH v2 1/1] tlbflush",
            "Touches arch/riscv/mm/tlbflush.c:42-48 cleanly.",
            r#"{"is_reply":false}"#,
            100,
        ),
        (
            "m-r1",
            "r1@e",
            Some("root@e"),
            r#"["root@e"]"#,
            "Palmer",
            "palmer@example.org",
            "Re: [PATCH v2 1/1] tlbflush",
            "Please check arch/riscv/mm/tlbflush.c:45.",
            r#"{"is_reply":true}"#,
            110,
        ),
        (
            "m-r2",
            "r2@e",
            Some("r1@e"),
            r#"["root@e","r1@e"]"#,
            "Ada",
            "ada@example.org",
            "Re: [PATCH v2 1/1] tlbflush",
            "Good catch, will update in v3.",
            r#"{"is_reply":true}"#,
            120,
        ),
        (
            "m-cyc-a",
            "cyc-a@e",
            Some("cyc-b@e"),
            r#"["cyc-b@e"]"#,
            "Bob",
            "bob@example.org",
            "Re: cycle a",
            "Cycle node A",
            r#"{"is_reply":true}"#,
            200,
        ),
        (
            "m-cyc-b",
            "cyc-b@e",
            Some("cyc-a@e"),
            r#"["cyc-a@e"]"#,
            "Carol",
            "carol@example.org",
            "Re: cycle b",
            "Cycle node B",
            r#"{"is_reply":true}"#,
            210,
        ),
    ];
    for (id, mid, irt, refs, name, addr_s, subj, body, hdr, ts) in msgs {
        upsert_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: id.to_owned(),
                item_id: "ml-tree".to_owned(),
                message_id: mid.to_owned(),
                in_reply_to: irt.map(str::to_owned),
                references_json: refs.to_owned(),
                series_version: Some(2),
                patch_index: if id == "m-root" { Some(1) } else { None },
                patch_total: Some(1),
                from_name: name.to_owned(),
                from_addr: addr_s.to_owned(),
                to_json: "[]".to_owned(),
                cc_json: "[]".to_owned(),
                subject: subj.to_owned(),
                body_text: body.to_owned(),
                raw_headers_json: hdr.to_owned(),
                sent_at: ts,
                created_at: ts,
            },
        )
        .await
        .expect("mail");
    }
    tx.commit().await.expect("commit");

    let resp = send_http(addr, "GET", "/api/v1/items/ml-tree/discussion", &auth, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let disc: ItemDiscussionResponse = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(disc.protocol, ProtocolKind::MailingList);
    assert_eq!(disc.messages.len(), 5);

    assert_eq!(disc.messages[0].id, "root@e");
    assert_eq!(disc.messages[0].depth, 0);
    assert_eq!(
        disc.messages[0].file_refs,
        vec![FileLineRef {
            path: "arch/riscv/mm/tlbflush.c".to_owned(),
            start_line: 42,
            end_line: Some(48),
        }]
    );

    assert_eq!(disc.messages[1].id, "r1@e");
    assert_eq!(disc.messages[1].parent_id.as_deref(), Some("root@e"));
    assert_eq!(disc.messages[1].depth, 1);
    assert_eq!(
        disc.messages[1].author_address.as_deref(),
        Some("palmer@example.org")
    );

    assert_eq!(disc.messages[2].id, "r2@e");
    assert_eq!(disc.messages[2].parent_id.as_deref(), Some("r1@e"));
    assert_eq!(disc.messages[2].depth, 2);

    // Cycle is broken deterministically: earliest node `cyc-a@e` becomes root, `cyc-b@e` its child.
    assert_eq!(disc.messages[3].id, "cyc-a@e");
    assert_eq!(disc.messages[3].depth, 0);
    assert_eq!(disc.messages[3].parent_id, None);
    assert_eq!(disc.messages[4].id, "cyc-b@e");
    assert_eq!(disc.messages[4].depth, 1);
    assert_eq!(disc.messages[4].parent_id.as_deref(), Some("cyc-a@e"));

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn discussion_endpoint_builds_github_pr_threads_and_enforces_guards() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("disc-pr.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let cookie = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "r-gh".to_owned(),
            slug: "example/repo".to_owned(),
            display_name: "Repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-1".to_owned(),
            repo_id: "r-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::Authored,
            title: "Tighten vector mask".to_owned(),
            author_name: "grace".to_owned(),
            author_email: None,
            latest_revision: "sha-head".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 300,
        },
    )
    .await
    .expect("item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "pr-1".to_owned(),
            pr_number: 1,
            author_login: "grace".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "sha-base".to_owned(),
            head_ref: "feat/mask".to_owned(),
            head_sha: "sha-head".to_owned(),
            mergeable_state: Some("clean".to_owned()),
            ci_summary: Some("failing".to_owned()),
            body_markdown: "Updates src/mask.rs:10.".to_owned(),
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
    .expect("pr rec");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-issue".to_owned(),
            item_id: "pr-1".to_owned(),
            external_comment_id: "ic-1".to_owned(),
            thread_id: None,
            in_reply_to_id: None,
            author_login: "alice".to_owned(),
            file_path: None,
            diff_side: None,
            start_line: None,
            end_line: None,
            body_markdown: "Top-level feedback.".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 120,
            updated_at: 120,
        },
    )
    .await
    .expect("ic");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-rev-1".to_owned(),
            item_id: "pr-1".to_owned(),
            external_comment_id: "rc-1".to_owned(),
            thread_id: Some("thread-1".to_owned()),
            in_reply_to_id: None,
            author_login: "bob".to_owned(),
            file_path: Some("src/mask.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(10),
            end_line: Some(14),
            body_markdown: "Check bounds near src/util.rs:7.".to_owned(),
            is_resolved: true,
            is_outdated: true,
            created_at: 150,
            updated_at: 150,
        },
    )
    .await
    .expect("rc1");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-rev-2".to_owned(),
            item_id: "pr-1".to_owned(),
            external_comment_id: "rc-2".to_owned(),
            thread_id: Some("thread-1".to_owned()),
            in_reply_to_id: Some("rc-1".to_owned()),
            author_login: "grace".to_owned(),
            file_path: Some("src/mask.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(10),
            end_line: Some(14),
            body_markdown: "Fixed in follow-up.".to_owned(),
            is_resolved: true,
            is_outdated: true,
            created_at: 160,
            updated_at: 160,
        },
    )
    .await
    .expect("rc2");
    tx.commit().await.expect("commit");

    // Auth / Host / Origin / 404 guards.
    assert_eq!(
        send_http(addr, "GET", "/api/v1/items/pr-1/discussion", &[], None)
            .await
            .status,
        401
    );
    assert_eq!(
        send_http(
            addr,
            "GET",
            "/api/v1/items/pr-1/discussion",
            &[("Host", "evil.example"), ("Cookie", &cookie)],
            None
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(
            addr,
            "GET",
            "/api/v1/items/pr-1/discussion",
            &[("Origin", "http://evil.example"), ("Cookie", &cookie)],
            None
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(addr, "GET", "/api/v1/items/missing/discussion", &auth, None)
            .await
            .status,
        404
    );

    let resp = send_http(addr, "GET", "/api/v1/items/pr-1/discussion", &auth, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let disc: ItemDiscussionResponse = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(disc.protocol, ProtocolKind::GithubPr);
    assert_eq!(disc.messages.len(), 4);

    assert_eq!(disc.messages[0].id, "pr-body:pr-1");
    assert_eq!(disc.messages[0].depth, 0);
    assert_eq!(disc.messages[0].file_refs.len(), 1);

    assert_eq!(disc.messages[1].id, "ic-1");
    assert_eq!(disc.messages[1].parent_id.as_deref(), Some("pr-body:pr-1"));
    assert_eq!(disc.messages[1].depth, 1);

    assert_eq!(disc.messages[2].id, "rc-1");
    assert_eq!(disc.messages[2].thread_id.as_deref(), Some("thread-1"));
    assert_eq!(disc.messages[2].file_path.as_deref(), Some("src/mask.rs"));
    assert_eq!(disc.messages[2].diff_side.as_deref(), Some("RIGHT"));
    assert_eq!(disc.messages[2].start_line, Some(10));
    assert_eq!(disc.messages[2].end_line, Some(14));
    assert!(disc.messages[2].is_resolved);
    assert!(disc.messages[2].is_outdated);
    assert_eq!(disc.messages[2].depth, 1);
    assert_eq!(disc.messages[2].file_refs.len(), 1);

    assert_eq!(disc.messages[3].id, "rc-2");
    assert_eq!(disc.messages[3].parent_id.as_deref(), Some("rc-1"));
    assert_eq!(disc.messages[3].depth, 2);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn github_thread_preserves_explicit_parent_on_same_timestamp_and_reads_atomically() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("disc-tx.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let cookie = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "r-tx".to_owned(),
            slug: "example/tx".to_owned(),
            display_name: "Tx".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-tx".to_owned(),
            repo_id: "r-tx".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:9".to_owned(),
            role: ItemRole::ToReview,
            title: "Atomic PR".to_owned(),
            author_name: "alice".to_owned(),
            author_email: None,
            latest_revision: "sha-v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 150,
        },
    )
    .await
    .expect("item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "pr-tx".to_owned(),
            pr_number: 9,
            author_login: "alice".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base-v1".to_owned(),
            head_ref: "feat".to_owned(),
            head_sha: "sha-v1".to_owned(),
            mergeable_state: None,
            ci_summary: None,
            body_markdown: "BODY_V1".to_owned(),
            updated_at: 150,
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
    .expect("pr rec");
    // Reply `A` and root `Z` share timestamp 150; `A` explicitly replies to `Z`.
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-a".to_owned(),
            item_id: "pr-tx".to_owned(),
            external_comment_id: "A".to_owned(),
            thread_id: Some("t-same-ts".to_owned()),
            in_reply_to_id: Some("Z".to_owned()),
            author_login: "bob".to_owned(),
            file_path: Some("lib.rs".to_owned()),
            diff_side: Some("LEFT".to_owned()),
            start_line: Some(5),
            end_line: None,
            body_markdown: "COMMENT_V1_A".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 150,
            updated_at: 150,
        },
    )
    .await
    .expect("c-a");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-z".to_owned(),
            item_id: "pr-tx".to_owned(),
            external_comment_id: "Z".to_owned(),
            thread_id: Some("t-same-ts".to_owned()),
            in_reply_to_id: None,
            author_login: "carol".to_owned(),
            file_path: Some("lib.rs".to_owned()),
            diff_side: Some("LEFT".to_owned()),
            start_line: Some(5),
            end_line: None,
            body_markdown: "COMMENT_V1_Z".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 150,
            updated_at: 150,
        },
    )
    .await
    .expect("c-z");
    tx.commit().await.expect("commit");

    // 1. Verify explicit parent `Z -> A` is preserved even though "A" < "Z".
    let resp = send_http(addr, "GET", "/api/v1/items/pr-tx/discussion", &auth, None).await;
    assert_eq!(resp.status, 200);
    let disc: ItemDiscussionResponse = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(disc.messages.len(), 3);
    assert_eq!(disc.messages[1].id, "Z");
    assert_eq!(disc.messages[1].depth, 1);
    assert_eq!(disc.messages[1].parent_id.as_deref(), Some("pr-body:pr-tx"));
    assert_eq!(disc.messages[2].id, "A");
    assert_eq!(disc.messages[2].depth, 2);
    assert_eq!(disc.messages[2].parent_id.as_deref(), Some("Z"));

    // 2. Concurrent atomic write (v1 -> v2) while reading discussion must never tear.
    let db_writer = handle.db().clone();
    let writer = tokio::spawn(async move {
        let mut wtx = db_writer.begin().await.expect("wtx");
        upsert_pr_record_tx(
            &mut wtx,
            &PrRecord {
                item_id: "pr-tx".to_owned(),
                pr_number: 9,
                author_login: "alice".to_owned(),
                base_ref: "main".to_owned(),
                base_sha: "base-v2".to_owned(),
                head_ref: "feat".to_owned(),
                head_sha: "sha-v2".to_owned(),
                mergeable_state: None,
                ci_summary: None,
                body_markdown: "BODY_V2".to_owned(),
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
        .expect("update body");
        upsert_pr_comment_tx(
            &mut wtx,
            &PrCommentRecord {
                id: "c-a".to_owned(),
                item_id: "pr-tx".to_owned(),
                external_comment_id: "A".to_owned(),
                thread_id: Some("t-same-ts".to_owned()),
                in_reply_to_id: Some("Z".to_owned()),
                author_login: "bob".to_owned(),
                file_path: Some("lib.rs".to_owned()),
                diff_side: Some("LEFT".to_owned()),
                start_line: Some(5),
                end_line: None,
                body_markdown: "COMMENT_V2_A".to_owned(),
                is_resolved: false,
                is_outdated: false,
                created_at: 150,
                updated_at: 200,
            },
        )
        .await
        .expect("update comment");
        wtx.commit().await.expect("commit wtx");
    });

    for _ in 0..5 {
        let r = send_http(addr, "GET", "/api/v1/items/pr-tx/discussion", &auth, None).await;
        assert_eq!(r.status, 200);
        let d: ItemDiscussionResponse = serde_json::from_str(&r.body).expect("json");
        let body = &d.messages[0].body;
        let comment_a = d
            .messages
            .iter()
            .find(|m| m.id == "A")
            .expect("comment A")
            .body
            .as_str();
        assert!(
            (body == "BODY_V1" && comment_a == "COMMENT_V1_A")
                || (body == "BODY_V2" && comment_a == "COMMENT_V2_A"),
            "torn snapshot detected: body={body}, comment_a={comment_a}"
        );
    }
    writer.await.expect("writer done");
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn github_discussion_groups_orphaned_thread_replies_under_thread_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("disc_orphan.db")))
        .await
        .expect("start server");
    let addr = handle.addr();
    let cookie = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];

    let mut tx = handle.db().begin().await.expect("tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "r-gh-o".to_owned(),
            slug: "org/orphan".to_owned(),
            display_name: "Orphan".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-o".to_owned(),
            repo_id: "r-gh-o".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:12".to_owned(),
            role: ItemRole::ToReview,
            title: "Orphaned replies PR".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: None,
            latest_revision: "sha-o".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "pr-o".to_owned(),
            pr_number: 12,
            author_login: "alice".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base-o".to_owned(),
            head_ref: "feat".to_owned(),
            head_sha: "sha-o".to_owned(),
            mergeable_state: None,
            ci_summary: None,
            body_markdown: "Root PR body".to_owned(),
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
    .expect("pr");

    // Thread 1: surviving root + orphaned reply whose parent was deleted + reply to orphan.
    // Thread 2: original root deleted, two surviving orphaned replies.
    let comments = [
        PrCommentRecord {
            id: "o-1".to_owned(),
            item_id: "pr-o".to_owned(),
            external_comment_id: "T1_root".to_owned(),
            thread_id: Some("thread-1".to_owned()),
            in_reply_to_id: None,
            author_login: "bob".to_owned(),
            file_path: Some("src/a.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(10),
            end_line: Some(10),
            body_markdown: "thread 1 root".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 110,
            updated_at: 110,
        },
        PrCommentRecord {
            id: "o-2".to_owned(),
            item_id: "pr-o".to_owned(),
            external_comment_id: "T1_orphan".to_owned(),
            thread_id: Some("thread-1".to_owned()),
            in_reply_to_id: Some("T1_deleted".to_owned()),
            author_login: "carol".to_owned(),
            file_path: Some("src/a.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(10),
            end_line: Some(10),
            body_markdown: "orphan reply".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 120,
            updated_at: 120,
        },
        PrCommentRecord {
            id: "o-3".to_owned(),
            item_id: "pr-o".to_owned(),
            external_comment_id: "T1_child".to_owned(),
            thread_id: Some("thread-1".to_owned()),
            in_reply_to_id: Some("T1_orphan".to_owned()),
            author_login: "dave".to_owned(),
            file_path: Some("src/a.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(10),
            end_line: Some(10),
            body_markdown: "reply to orphan".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 130,
            updated_at: 130,
        },
        PrCommentRecord {
            id: "o-4".to_owned(),
            item_id: "pr-o".to_owned(),
            external_comment_id: "T2_first".to_owned(),
            thread_id: Some("thread-2".to_owned()),
            in_reply_to_id: Some("T2_deleted_root".to_owned()),
            author_login: "eve".to_owned(),
            file_path: Some("src/b.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(20),
            end_line: Some(20),
            body_markdown: "first surviving".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 140,
            updated_at: 140,
        },
        PrCommentRecord {
            id: "o-5".to_owned(),
            item_id: "pr-o".to_owned(),
            external_comment_id: "T2_second".to_owned(),
            thread_id: Some("thread-2".to_owned()),
            in_reply_to_id: Some("T2_deleted_root".to_owned()),
            author_login: "frank".to_owned(),
            file_path: Some("src/b.rs".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(20),
            end_line: Some(20),
            body_markdown: "second surviving".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 150,
            updated_at: 150,
        },
    ];
    for c in &comments {
        upsert_pr_comment_tx(&mut tx, c).await.expect("comment");
    }
    tx.commit().await.expect("commit");

    let resp = send_http(addr, "GET", "/api/v1/items/pr-o/discussion", &auth, None).await;
    assert_eq!(resp.status, 200);
    let disc: ItemDiscussionResponse = serde_json::from_str(&resp.body).expect("json");
    let find = |id: &str| {
        disc.messages
            .iter()
            .find(|m| m.id == id)
            .expect("message present")
    };

    let t1_root = find("T1_root");
    assert_eq!(t1_root.parent_id.as_deref(), Some("pr-body:pr-o"));
    assert_eq!(t1_root.depth, 1);

    let t1_orphan = find("T1_orphan");
    assert_eq!(t1_orphan.parent_id.as_deref(), Some("T1_root"));
    assert_eq!(t1_orphan.depth, 2);

    let t1_child = find("T1_child");
    assert_eq!(t1_child.parent_id.as_deref(), Some("T1_orphan"));
    assert_eq!(t1_child.depth, 3);

    let t2_first = find("T2_first");
    assert_eq!(t2_first.parent_id.as_deref(), Some("pr-body:pr-o"));
    assert_eq!(t2_first.depth, 1);

    let t2_second = find("T2_second");
    assert_eq!(t2_second.parent_id.as_deref(), Some("T2_first"));
    assert_eq!(t2_second.depth, 2);

    handle.shutdown().await.expect("shutdown");
}
