use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use coranto_core::{
    AuthorFeedbackChecklistDto, AuthorFeedbackKind, CreateRepositoryRequest, CreateSessionRequest,
    CreateSubscriptionRequest, InboxListResponse, ItemDetailResponse, ItemRole,
    PinnedRepoTilesResponse, ProtocolKind, RepositoryDto, SessionInfo, StateExportDto,
    SubscriptionDto, SubscriptionKind, SyncRunResultDto, SyncStatus, TriageAction,
    TriageActionRequest, TriageMutationResponse, TriageState, UpdateRepositoryRequest,
    UpdateSubscriptionRequest, WsServerEvent,
};
use coranto_db::store::{
    set_file_viewed_tx, upsert_draft_tx, upsert_item_tx, upsert_mail_message_tx,
    upsert_pr_check_tx, upsert_pr_comment_tx, upsert_pr_record_tx,
};
use coranto_db::{
    DraftRecord, FileViewedStateRecord, ItemRecord, MailMessageRecord, PrCheckRecord,
    PrCommentRecord, PrRecord,
};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{COOKIE, HOST, ORIGIN};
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

async fn login(handle: &DaemonHandle) -> (String, String, String) {
    let addr = handle.addr();
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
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
    assert_eq!(resp.status, 200, "login failed: {}", resp.body);
    let cookie = resp.cookie_pair().expect("session cookie");
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("session info");
    (origin, cookie, info.csrf_token)
}

async fn open_ws(
    addr: SocketAddr,
    origin: &str,
    cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let url = format!("ws://{addr}/api/v1/ws");
    let mut req = url.into_client_request().expect("ws request");
    req.headers_mut().insert(
        HOST,
        HeaderValue::from_str(&addr.to_string()).expect("host"),
    );
    req.headers_mut()
        .insert(ORIGIN, HeaderValue::from_str(origin).expect("origin"));
    req.headers_mut()
        .insert(COOKIE, HeaderValue::from_str(cookie).expect("cookie"));
    let (mut ws, _resp) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect ws");
    let first = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .expect("ready timeout")
        .expect("ready frame")
        .expect("ws ok");
    let WsMessage::Text(text) = first else {
        panic!("expected Ready text frame, got {first:?}");
    };
    let ev: WsServerEvent = serde_json::from_str(&text).expect("parse Ready");
    assert!(matches!(ev, WsServerEvent::Ready { .. }));
    ws
}

async fn next_ws_event(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
) -> WsServerEvent {
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("ws event timeout")
        .expect("ws stream open")
        .expect("ws message ok");
    let WsMessage::Text(text) = frame else {
        panic!("expected text frame, got {frame:?}");
    };
    serde_json::from_str(&text).expect("parse WsServerEvent")
}

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // Write and chmod in a short-lived child process so the parent test binary
    // never holds a writable fd to `path`, avoiding Linux `ETXTBSY` races when
    // sibling tests fork concurrently.
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn mock script writer");
    child
        .stdin
        .take()
        .expect("writer stdin")
        .write_all(body.as_bytes())
        .expect("write mock script body");
    let status = child.wait().expect("wait mock script writer");
    assert!(status.success(), "mock script writer failed: {status}");
}

fn test_config(db_path: std::path::PathBuf) -> DaemonConfig {
    DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        bootstrap_secret: Some("synthetic-test-bootstrap-secret".to_owned()),
        db_path: Some(db_path),
        static_dir: std::path::PathBuf::from("/nonexistent-coranto-static"),
        ..DaemonConfig::default()
    }
}

#[tokio::test]
async fn inbox_interleaves_protocols_filters_searches_and_aggregates_author_checklists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("coranto.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];

    // Create two pinned repositories (one mailing_list, one github_pr).
    let ml_repo_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateRepositoryRequest {
                managed: None,
                slug: "linux-riscv".to_owned(),
                display_name: "Linux RISC-V".to_owned(),
                protocol: ProtocolKind::MailingList,
                local_git_path: Some("/src/linux".to_owned()),
                pinned_slot: Some(0),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(ml_repo_resp.status, 201, "{}", ml_repo_resp.body);
    let ml_repo: RepositoryDto = serde_json::from_str(&ml_repo_resp.body).expect("ml repo");

    let gh_repo_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateRepositoryRequest {
                managed: None,
                slug: "llvm/llvm-project".to_owned(),
                display_name: "LLVM".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: Some(1),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(gh_repo_resp.status, 201, "{}", gh_repo_resp.body);
    let gh_repo: RepositoryDto = serde_json::from_str(&gh_repo_resp.body).expect("gh repo");

    // Seed interleaved items (to_review, authored, expired-snoozed, archived) directly via DB.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let mut tx = handle.db().begin().await.expect("begin");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-authored".to_owned(),
            repo_id: ml_repo.id.clone(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tlbflush".to_owned(),
            role: ItemRole::Authored,
            title: "[PATCH v2 0/2] riscv: tlbflush optimization".to_owned(),
            author_name: "Ada Lovelace".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: now - 300,
            updated_at: now - 10,
        },
    )
    .await
    .expect("ml-authored");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "m-1".to_owned(),
            item_id: "ml-authored".to_owned(),
            message_id: "cover@example.org".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(0),
            patch_total: Some(2),
            from_name: "Ada Lovelace".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 0/2] riscv: tlbflush optimization".to_owned(),
            body_text: "Cover letter mentioning unique_ml_fts_token.".to_owned(),
            raw_headers_json: r#"{"is_reply":false,"file_line_refs":[]}"#.to_owned(),
            sent_at: now - 300,
            created_at: now - 300,
        },
    )
    .await
    .expect("m-1");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "m-2".to_owned(),
            item_id: "ml-authored".to_owned(),
            message_id: "reply@example.org".to_owned(),
            in_reply_to: Some("cover@example.org".to_owned()),
            references_json: r#"["cover@example.org"]"#.to_owned(),
            series_version: Some(2),
            patch_index: None,
            patch_total: None,
            from_name: "Palmer Dabbelt".to_owned(),
            from_addr: "palmer@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "Re: [PATCH v2 0/2] riscv: tlbflush optimization".to_owned(),
            body_text: "Please guard flush at arch/riscv/mm/tlbflush.c:142-148.".to_owned(),
            raw_headers_json: r#"{"is_reply":true,"file_line_refs":[{"path":"arch/riscv/mm/tlbflush.c","start_line":142,"end_line":148}]}"#.to_owned(),
            sent_at: now - 50,
            created_at: now - 50,
        },
    )
    .await
    .expect("m-2");

    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "gh-authored".to_owned(),
            repo_id: gh_repo.id.clone(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:101".to_owned(),
            role: ItemRole::Authored,
            title: "RISCV: fix vector spill alignment".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: "head-101".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Snoozed,
            snooze_until: Some(now - 5), // expired snooze -> must resurface in `active`
            created_at: now - 400,
            updated_at: now - 20,
        },
    )
    .await
    .expect("gh-authored");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "gh-authored".to_owned(),
            pr_number: 101,
            author_login: "ada".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base-101".to_owned(),
            head_ref: "fix/vec-align".to_owned(),
            head_sha: "head-101".to_owned(),
            mergeable_state: Some("MERGEABLE".to_owned()),
            ci_summary: Some("failed (1 failed, 1 passed, 0 pending)".to_owned()),
            body_markdown: "Fixes vector spill unique_gh_fts_token.".to_owned(),
            updated_at: now - 20,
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
    .expect("pr-rec");
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-fail".to_owned(),
            item_id: "gh-authored".to_owned(),
            external_check_id: "ext-chk-1".to_owned(),
            name: "lit-riscv".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("failure".to_owned()),
            details_url: Some("https://ci.example.org/lit".to_owned()),
            updated_at: now - 15,
        },
    )
    .await
    .expect("chk-fail");
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-pass".to_owned(),
            item_id: "gh-authored".to_owned(),
            external_check_id: "ext-chk-2".to_owned(),
            name: "clang-format".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("success".to_owned()),
            details_url: None,
            updated_at: now - 15,
        },
    )
    .await
    .expect("chk-pass");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "prc-open".to_owned(),
            item_id: "gh-authored".to_owned(),
            external_comment_id: "ext-c-1".to_owned(),
            thread_id: Some("t-1".to_owned()),
            in_reply_to_id: None,
            author_login: "reviewer".to_owned(),
            file_path: Some("llvm/lib/Target/RISCV/RISCVFrameLowering.cpp".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(88),
            end_line: Some(90),
            body_markdown: "Please preserve stack alignment.".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: now - 12,
            updated_at: now - 12,
        },
    )
    .await
    .expect("prc-open");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "prc-resolved".to_owned(),
            item_id: "gh-authored".to_owned(),
            external_comment_id: "ext-c-2".to_owned(),
            thread_id: Some("t-2".to_owned()),
            in_reply_to_id: None,
            author_login: "reviewer".to_owned(),
            file_path: None,
            diff_side: None,
            start_line: None,
            end_line: None,
            body_markdown: "Already resolved nit.".to_owned(),
            is_resolved: true,
            is_outdated: false,
            created_at: now - 14,
            updated_at: now - 14,
        },
    )
    .await
    .expect("prc-resolved");

    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "gh-review".to_owned(),
            repo_id: gh_repo.id.clone(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:202".to_owned(),
            role: ItemRole::ToReview,
            title: "Docs: clarify build flags".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "head-202".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: now - 200,
            updated_at: now - 5,
        },
    )
    .await
    .expect("gh-review");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-archived".to_owned(),
            repo_id: ml_repo.id.clone(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:old".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH] old cleanup".to_owned(),
            author_name: "Carol".to_owned(),
            author_email: Some("carol@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Archived,
            snooze_until: None,
            created_at: now - 500,
            updated_at: now - 500,
        },
    )
    .await
    .expect("ml-archived");
    tx.commit().await.expect("commit");

    // 1. Default `active` interleaved inbox: gh-review, ml-authored, gh-authored (expired snooze resurfaced).
    let list_resp = send_http(addr, "GET", "/api/v1/inbox", &auth, None).await;
    assert_eq!(list_resp.status, 200, "{}", list_resp.body);
    let list: InboxListResponse = serde_json::from_str(&list_resp.body).expect("inbox");
    assert_eq!(list.total, 3);
    assert_eq!(
        list.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        vec!["gh-review", "ml-authored", "gh-authored"]
    );

    // Pagination
    let page_resp = send_http(addr, "GET", "/api/v1/inbox?limit=2&offset=0", &auth, None).await;
    let page: InboxListResponse = serde_json::from_str(&page_resp.body).expect("page");
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.total, 3);
    assert!(page.has_more);

    // View filter: authored
    let auth_resp = send_http(addr, "GET", "/api/v1/inbox?view=authored", &auth, None).await;
    let authored: InboxListResponse = serde_json::from_str(&auth_resp.body).expect("authored");
    assert_eq!(authored.total, 2);

    // Repo filter
    let repo_resp = send_http(
        addr,
        "GET",
        &format!("/api/v1/inbox?repo_id={}&triage=all", ml_repo.id),
        &auth,
        None,
    )
    .await;
    let ml_all: InboxListResponse = serde_json::from_str(&repo_resp.body).expect("ml all");
    assert_eq!(ml_all.total, 2);

    // Archived filter
    let arch_resp = send_http(addr, "GET", "/api/v1/inbox?triage=archived", &auth, None).await;
    let archived: InboxListResponse = serde_json::from_str(&arch_resp.body).expect("archived");
    assert_eq!(archived.total, 1);
    assert_eq!(archived.items[0].id, "ml-archived");

    // FTS5 search across ML and GH + punctuation-only query safety
    let fts_ml: InboxListResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/inbox?q=unique_ml_fts_token",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("fts ml");
    assert_eq!(fts_ml.total, 1);
    assert_eq!(fts_ml.items[0].id, "ml-authored");
    assert!(fts_ml.items[0].search_snippet.is_some());

    let fts_gh: InboxListResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/inbox?q=unique_gh_fts_token",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("fts gh");
    assert_eq!(fts_gh.total, 1);
    assert_eq!(fts_gh.items[0].id, "gh-authored");

    // Title and author FTS queries must yield highlighted non-empty snippets (#136).
    let ml_title_q = fts_ml.items[0]
        .title
        .split_whitespace()
        .find(|w| w.len() >= 4 && w.bytes().all(|b| b.is_ascii_alphabetic()))
        .expect("ml title token")
        .to_owned();
    let fts_title: InboxListResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!("/api/v1/inbox?q={ml_title_q}"),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("fts title");
    let title_row = fts_title
        .items
        .iter()
        .find(|i| i.id == "ml-authored")
        .expect("ml-authored title match");
    let title_snip = title_row.search_snippet.as_deref().unwrap_or("");
    assert!(
        !title_snip.is_empty() && title_snip.contains('['),
        "expected highlighted title snippet, got {title_snip:?}"
    );

    let ml_author_q = fts_ml.items[0]
        .author_name
        .split_whitespace()
        .find(|w| w.len() >= 3 && w.bytes().all(|b| b.is_ascii_alphabetic()))
        .expect("ml author token")
        .to_owned();
    let fts_author: InboxListResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!("/api/v1/inbox?q={ml_author_q}"),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("fts author");
    let author_row = fts_author
        .items
        .iter()
        .find(|i| i.id == "ml-authored")
        .expect("ml-authored author match");
    let author_snip = author_row.search_snippet.as_deref().unwrap_or("");
    assert!(
        !author_snip.is_empty() && author_snip.contains('['),
        "expected highlighted author snippet, got {author_snip:?}"
    );

    let fts_punct: InboxListResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/inbox?q=!!!%20%22*", &auth, None)
            .await
            .body,
    )
    .expect("fts punct");
    assert_eq!(fts_punct.total, 0);

    let storage = send_http(addr, "GET", "/api/v1/storage", &auth, None).await;
    assert_eq!(storage.status, 200, "{}", storage.body);
    let usage: Vec<coranto_core::inbox::ProjectStorageDto> =
        serde_json::from_str(&storage.body).unwrap();
    assert_eq!(usage.len(), 2);
    assert!(usage
        .iter()
        .all(|r| r.metadata_bytes > 0 && r.git_bytes == 0 && r.measured_at > 0));
    assert_eq!(
        storage.body,
        send_http(addr, "GET", "/api/v1/storage", &auth, None)
            .await
            .body
    );
    // 2. Pinned repo tiles summary
    let tiles_resp = send_http(addr, "GET", "/api/v1/repos/pinned", &auth, None).await;
    assert_eq!(tiles_resp.status, 200, "{}", tiles_resp.body);
    let tiles: PinnedRepoTilesResponse = serde_json::from_str(&tiles_resp.body).expect("tiles");
    assert_eq!(tiles.tiles.len(), 2);
    assert_eq!(tiles.tiles[0].slot, 0);
    assert_eq!(tiles.tiles[0].active_count, 1);
    assert_eq!(tiles.tiles[0].authored_count, 1);
    assert_eq!(tiles.tiles[0].archived_count, 1);
    assert_eq!(tiles.tiles[1].slot, 1);
    assert_eq!(tiles.tiles[1].active_count, 2);
    assert_eq!(tiles.tiles[1].to_review_count, 1);
    assert_eq!(tiles.tiles[1].authored_count, 1);
    assert_eq!(tiles.tiles[1].failing_checks_count, 1);
    assert_eq!(tiles.tiles[1].sync_status, SyncStatus::Idle);

    // 3. Item detail + Author Feedback Checklist for both protocols
    let gh_detail: ItemDetailResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/gh-authored", &auth, None)
            .await
            .body,
    )
    .expect("gh detail");
    let gh_cl = gh_detail.author_checklist.expect("gh checklist");
    assert_eq!(gh_cl.failing_check_count, 1);
    assert_eq!(gh_cl.feedback_comment_count, 1);
    assert_eq!(gh_cl.entries.len(), 2);
    assert_eq!(gh_cl.entries[0].kind, AuthorFeedbackKind::FailingCheck);
    assert_eq!(gh_cl.entries[1].kind, AuthorFeedbackKind::ReviewerComment);
    assert_eq!(
        gh_cl.entries[1].file_path.as_deref(),
        Some("llvm/lib/Target/RISCV/RISCVFrameLowering.cpp")
    );

    let ml_cl: AuthorFeedbackChecklistDto = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-authored/checklist",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("ml checklist");
    assert_eq!(ml_cl.failing_check_count, 0);
    assert_eq!(ml_cl.feedback_comment_count, 1);
    assert_eq!(ml_cl.entries[0].kind, AuthorFeedbackKind::ReviewerReply);
    assert_eq!(ml_cl.entries[0].file_refs.len(), 1);
    assert_eq!(
        ml_cl.entries[0].file_refs[0].path,
        "arch/riscv/mm/tlbflush.c"
    );
    assert_eq!(ml_cl.entries[0].file_refs[0].start_line, 142);
    assert_eq!(ml_cl.entries[0].file_refs[0].end_line, Some(148));

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[cfg(unix)]
async fn repo_subscription_crud_and_manual_read_only_sync_emit_ws_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock_lei = dir.path().join("mock-lei");
    write_exec_script(
        &mock_lei,
        r#"#!/bin/sh
# Assert strictly read-only flags are passed.
case "$*" in
  *--no-import-remote*--no-save*) ;;
  *) echo "missing read-only lei flags: $*" >&2; exit 9 ;;
esac
cat <<'MBOX'
From ada@example.org Mon Dec 28 01:00:00 2026
Message-ID: <sync-cover@example.org>
From: Ada Lovelace <ada@example.org>
To: linux-riscv@lists.infradead.org
Subject: [PATCH 0/1] riscv: sync fixture
Date: Mon, 28 Dec 2026 01:00:00 +0000

Synced via mock lei.
MBOX
"#,
    );
    let mock_gh = dir.path().join("mock-gh");
    write_exec_script(
        &mock_gh,
        r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff --git a/a.c b/a.c'
  exit 0
fi
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":55,"title":"Synced PR #55","body":"body","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"base55","headRefName":"h","headRefOid":"sha55","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:05:00Z","author":{"login":"ada","name":"Ada"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#,
    );

    let mut cfg = test_config(dir.path().join("coranto.db"));
    cfg.lei_bin = mock_lei;
    cfg.gh_bin = mock_gh;
    let handle = start_server(cfg).await.expect("start");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let auth = [("Cookie", cookie.as_str())];
    let mut ws = open_ws(addr, &origin, &cookie).await;

    // Create mailing_list repo at slot 0.
    let ml_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateRepositoryRequest {
                    managed: None,
                    slug: "linux-riscv".to_owned(),
                    display_name: "Linux RISC-V".to_owned(),
                    protocol: ProtocolKind::MailingList,
                    local_git_path: None,
                    pinned_slot: Some(0),
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("ml repo");
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::RepoUpdated { action, .. } if action == "created"
    ));

    // Duplicate slug -> 409 Conflict.
    let dup = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateRepositoryRequest {
                managed: None,
                slug: "linux-riscv".to_owned(),
                display_name: "Dup".to_owned(),
                protocol: ProtocolKind::MailingList,
                local_git_path: None,
                pinned_slot: None,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(dup.status, 409);

    // Create github_pr repo colliding on pinned_slot 0 -> 409 Conflict.
    let slot_conflict = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateRepositoryRequest {
                managed: None,
                slug: "example/coranto".to_owned(),
                display_name: "Coranto".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: Some(0),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(slot_conflict.status, 409);

    // Create github_pr repo at slot 1 and update display name.
    let gh_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateRepositoryRequest {
                    managed: None,
                    slug: "example/coranto".to_owned(),
                    display_name: "Coranto".to_owned(),
                    protocol: ProtocolKind::GithubPr,
                    local_git_path: None,
                    pinned_slot: Some(1),
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("gh repo");
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::RepoUpdated { .. }
    ));

    let patched_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            &format!("/api/v1/repos/{}", gh_repo.id),
            &mut_auth,
            Some(
                &serde_json::to_string(&UpdateRepositoryRequest {
                    display_name: Some("Coranto Repo".to_owned()),
                    ..UpdateRepositoryRequest::default()
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("patched repo");
    assert_eq!(patched_repo.display_name, "Coranto Repo");
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::RepoUpdated { action, .. } if action == "updated"
    ));

    // Subscription protocol mismatch -> 400.
    let bad_sub = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateSubscriptionRequest {
                repo_id: gh_repo.id.clone(),
                kind: SubscriptionKind::LeiQuery,
                query: "l:linux-riscv".to_owned(),
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(bad_sub.status, 400);

    // Create lei_query and github_pr_number subscriptions.
    let ml_sub: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: ml_repo.id.clone(),
                    kind: SubscriptionKind::LeiQuery,
                    query: "l:linux-riscv.lists.infradead.org AND s:tlbflush".to_owned(),
                    enabled: true,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("ml sub");
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::SubscriptionUpdated { action, .. } if action == "created"
    ));

    let gh_sub: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: gh_repo.id.clone(),
                    kind: SubscriptionKind::GithubPrNumber,
                    query: "55".to_owned(),
                    enabled: true,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("gh sub");
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::SubscriptionUpdated { action, .. } if action == "created"
    ));

    // Trigger manual read-only sync on mailing list repo.
    let ml_sync: SyncRunResultDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            &format!("/api/v1/repos/{}/sync", ml_repo.id),
            &mut_auth,
            None,
        )
        .await
        .body,
    )
    .expect("ml sync");
    assert_eq!(ml_sync.status, SyncStatus::Succeeded);
    assert_eq!(ml_sync.items_touched, 1);

    let mut saw_progress = false;
    let mut saw_completed = false;
    for _ in 0..4 {
        match next_ws_event(&mut ws).await {
            WsServerEvent::SyncProgress { .. } => saw_progress = true,
            WsServerEvent::SyncCompleted { status, .. } => {
                assert_eq!(status, SyncStatus::Succeeded);
                saw_completed = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_progress && saw_completed);

    // Trigger manual read-only sync on GitHub PR subscription.
    let gh_sync: SyncRunResultDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            &format!("/api/v1/subscriptions/{}/sync", gh_sub.id),
            &mut_auth,
            None,
        )
        .await
        .body,
    )
    .expect("gh sync");
    assert_eq!(gh_sync.status, SyncStatus::Succeeded);
    assert_eq!(gh_sync.items_touched, 1);
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::SyncProgress { .. }
    ));
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::SyncCompleted {
            status: SyncStatus::Succeeded,
            ..
        }
    ));

    // Verify synced items appear together in unified inbox.
    let inbox: InboxListResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/inbox", &auth, None)
            .await
            .body,
    )
    .expect("inbox");
    assert_eq!(inbox.total, 2);

    // Disable & delete subscription.
    let updated_sub: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            &format!("/api/v1/subscriptions/{}", ml_sub.id),
            &mut_auth,
            Some(
                &serde_json::to_string(&UpdateSubscriptionRequest {
                    enabled: Some(false),
                    query: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("updated sub");
    assert!(!updated_sub.enabled);

    let del_sub = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/subscriptions/{}", ml_sub.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(del_sub.status, 204);

    let del_repo = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/repos/{}", ml_repo.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(del_repo.status, 204);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn triage_mutations_persist_across_restart_broadcast_ws_and_export_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.db");
    let handle = start_server(test_config(db_path.clone()))
        .await
        .expect("start 1");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let mut ws = open_ws(addr, &origin, &cookie).await;

    let repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateRepositoryRequest {
                    managed: None,
                    slug: "qemu/qemu".to_owned(),
                    display_name: "QEMU".to_owned(),
                    protocol: ProtocolKind::MailingList,
                    local_git_path: None,
                    pinned_slot: Some(2),
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("repo");
    let _ = next_ws_event(&mut ws).await;

    let sub: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: repo.id.clone(),
                    kind: SubscriptionKind::LeiQuery,
                    query: "s:tcg".to_owned(),
                    enabled: true,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("sub");
    let _ = next_ws_event(&mut ws).await;

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-t".to_owned(),
            repo_id: repo.id.clone(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tcg".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH] tcg: fix translate".to_owned(),
            author_name: "Author".to_owned(),
            author_email: Some("a@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    upsert_draft_tx(
        &mut tx,
        &DraftRecord {
            id: "draft-1".to_owned(),
            item_id: "item-t".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v1".to_owned()),
            target_message_id: Some("msg@example.org".to_owned()),
            reply_to_addr: Some("a@example.org".to_owned()),
            subject: Some("Re: [PATCH] tcg: fix translate".to_owned()),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Looks good!".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: true,
            trailers_json: "[]".to_owned(),
            updated_at: 110,
        },
    )
    .await
    .expect("draft");
    set_file_viewed_tx(
        &mut tx,
        &FileViewedStateRecord {
            item_id: "item-t".to_owned(),
            revision: "v1".to_owned(),
            file_path: "tcg/translate.c".to_owned(),
            viewed: true,
            updated_at: 120,
        },
    )
    .await
    .expect("viewed");
    tx.commit().await.expect("commit");

    // Snooze without snooze_until -> 400.
    let bad_snooze = send_http(
        addr,
        "POST",
        "/api/v1/items/item-t/triage",
        &mut_auth,
        Some(
            &serde_json::to_string(&TriageActionRequest {
                action: TriageAction::Snooze,
                snooze_until: None,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(bad_snooze.status, 400);

    // Snooze -> Mute -> Archive with WS broadcasts.
    let future_ts = 4_000_000_000i64;
    let snoozed: TriageMutationResponse = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/items/item-t/triage",
            &mut_auth,
            Some(
                &serde_json::to_string(&TriageActionRequest {
                    action: TriageAction::Snooze,
                    snooze_until: Some(future_ts),
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("snooze");
    assert_eq!(snoozed.item.triage_state, TriageState::Snoozed);
    assert_eq!(snoozed.item.snooze_until, Some(future_ts));
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::TriageUpdated {
            triage_state: TriageState::Snoozed,
            snooze_until: Some(4_000_000_000),
            ..
        }
    ));

    let muted: TriageMutationResponse = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/items/item-t/triage",
            &mut_auth,
            Some(
                &serde_json::to_string(&TriageActionRequest {
                    action: TriageAction::Mute,
                    snooze_until: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("mute");
    assert_eq!(muted.item.triage_state, TriageState::Muted);
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::TriageUpdated {
            triage_state: TriageState::Muted,
            ..
        }
    ));

    let archived: TriageMutationResponse = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/items/item-t/triage",
            &mut_auth,
            Some(
                &serde_json::to_string(&TriageActionRequest {
                    action: TriageAction::Archive,
                    snooze_until: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("archive");
    assert_eq!(archived.item.triage_state, TriageState::Archived);
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::TriageUpdated {
            triage_state: TriageState::Archived,
            ..
        }
    ));

    // Restart daemon and confirm state persisted + deterministic secret-free export.
    drop(ws);
    handle.shutdown().await.expect("shutdown 1");

    let handle2 = start_server(test_config(db_path)).await.expect("start 2");
    let addr2 = handle2.addr();
    let (origin2, cookie2, csrf2) = login(&handle2).await;
    let auth2 = [("Cookie", cookie2.as_str())];
    let mut_auth2 = [
        ("Origin", origin2.as_str()),
        ("Cookie", cookie2.as_str()),
        ("X-Coranto-Csrf", csrf2.as_str()),
    ];

    let active_after: InboxListResponse = serde_json::from_str(
        &send_http(addr2, "GET", "/api/v1/inbox", &auth2, None)
            .await
            .body,
    )
    .expect("active");
    assert_eq!(active_after.total, 0);

    let archived_after: InboxListResponse = serde_json::from_str(
        &send_http(addr2, "GET", "/api/v1/inbox?triage=archived", &auth2, None)
            .await
            .body,
    )
    .expect("archived");
    assert_eq!(archived_after.total, 1);

    let export_resp1 = send_http(addr2, "GET", "/api/v1/export", &auth2, None).await;
    let export_resp2 = send_http(addr2, "GET", "/api/v1/export", &auth2, None).await;
    assert_eq!(export_resp1.status, 200);
    assert_eq!(
        export_resp1.body, export_resp2.body,
        "export must be deterministic"
    );
    assert!(!export_resp1
        .body
        .contains("synthetic-test-bootstrap-secret"));
    assert!(!export_resp1.body.contains(&csrf2));
    assert!(!export_resp1.body.contains("coranto_session"));
    assert!(!export_resp1.body.contains("GH_TOKEN"));

    let export: StateExportDto = serde_json::from_str(&export_resp1.body).expect("export dto");
    assert_eq!(export.schema_version, 1);
    assert_eq!(export.repositories.len(), 1);
    assert_eq!(export.subscriptions.len(), 1);
    assert_eq!(export.subscriptions[0].id, sub.id);
    assert_eq!(export.drafts.len(), 1);
    assert_eq!(export.drafts[0].body_text, "Looks good!");
    assert_eq!(export.viewed_files.len(), 1);
    assert_eq!(export.viewed_files[0].file_path, "tcg/translate.c");
    assert_eq!(export.triage_overrides.len(), 1);
    assert_eq!(
        export.triage_overrides[0].triage_state,
        TriageState::Archived
    );
    assert!(export.build_recipes.is_empty());

    // Restore back to active inbox.
    let restored: TriageMutationResponse = serde_json::from_str(
        &send_http(
            addr2,
            "POST",
            "/api/v1/items/item-t/triage",
            &mut_auth2,
            Some(
                &serde_json::to_string(&TriageActionRequest {
                    action: TriageAction::Restore,
                    snooze_until: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("restore");
    assert_eq!(restored.item.triage_state, TriageState::Inbox);
    assert_eq!(restored.item.snooze_until, None);

    let active_restored: InboxListResponse = serde_json::from_str(
        &send_http(addr2, "GET", "/api/v1/inbox", &auth2, None)
            .await
            .body,
    )
    .expect("active restored");
    assert_eq!(active_restored.total, 1);

    handle2.shutdown().await.expect("shutdown 2");
}

#[tokio::test]
async fn new_endpoints_enforce_auth_origin_and_csrf() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("coranto.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let (origin, cookie, _csrf) = login(&handle).await;

    // Unauthenticated reads return 401.
    for path in [
        "/api/v1/inbox",
        "/api/v1/storage",
        "/api/v1/repos",
        "/api/v1/repos/pinned",
        "/api/v1/subscriptions",
        "/api/v1/items/missing",
        "/api/v1/items/missing/checklist",
        "/api/v1/export",
    ] {
        let resp = send_http(addr, "GET", path, &[], None).await;
        assert_eq!(resp.status, 401, "expected 401 for GET {path}");
    }

    // Mutating endpoints reject missing Origin (403), wrong Origin (403), and missing CSRF (403).
    let payload = r#"{"slug":"a/b","display_name":"AB","protocol":"github_pr"}"#;
    let no_origin = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &[("Cookie", &cookie)],
        Some(payload),
    )
    .await;
    assert_eq!(no_origin.status, 403);

    let bad_origin = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &[("Origin", "http://evil.example"), ("Cookie", &cookie)],
        Some(payload),
    )
    .await;
    assert_eq!(bad_origin.status, 403);

    let no_csrf = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &[("Origin", &origin), ("Cookie", &cookie)],
        Some(payload),
    )
    .await;
    assert_eq!(no_csrf.status, 403);

    let bad_csrf_triage = send_http(
        addr,
        "POST",
        "/api/v1/items/x/triage",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", "wrong-csrf"),
        ],
        Some(r#"{"action":"archive"}"#),
    )
    .await;
    assert_eq!(bad_csrf_triage.status, 403);

    let bad_csrf_role = send_http(
        addr,
        "PATCH",
        "/api/v1/items/x/role",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", "wrong-csrf"),
        ],
        Some(r#"{"role":"authored"}"#),
    )
    .await;
    assert_eq!(bad_csrf_role.status, 403);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn delete_repo_protects_local_user_state_and_allows_empty_repo() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.db");
    let handle = start_server(test_config(db_path.clone()))
        .await
        .expect("start 1");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];

    let repo_with_state: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateRepositoryRequest {
                    managed: None,
                    slug: "linux/kernel".to_owned(),
                    display_name: "Kernel".to_owned(),
                    protocol: ProtocolKind::MailingList,
                    local_git_path: None,
                    pinned_slot: Some(0),
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("repo");

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "keep-item".to_owned(),
            repo_id: repo_with_state.id.clone(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:keep".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH] keep me".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    upsert_draft_tx(
        &mut tx,
        &DraftRecord {
            id: "keep-draft".to_owned(),
            item_id: "keep-item".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v1".to_owned()),
            target_message_id: None,
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Unsent draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 101,
        },
    )
    .await
    .expect("draft");
    set_file_viewed_tx(
        &mut tx,
        &FileViewedStateRecord {
            item_id: "keep-item".to_owned(),
            revision: "v1".to_owned(),
            file_path: "mm/page.c".to_owned(),
            viewed: true,
            updated_at: 102,
        },
    )
    .await
    .expect("viewed");
    tx.commit().await.expect("commit");

    let refused = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/repos/{}", repo_with_state.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(refused.status, 409, "must refuse delete with local state");

    // Empty repo can be deleted cleanly.
    let empty_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateRepositoryRequest {
                    managed: None,
                    slug: "example/empty".to_owned(),
                    display_name: "Empty".to_owned(),
                    protocol: ProtocolKind::GithubPr,
                    local_git_path: None,
                    pinned_slot: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("empty repo");
    let ok_del = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/repos/{}", empty_repo.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(ok_del.status, 204);

    // Draft and viewed state survive restart and appear in export.
    handle.shutdown().await.expect("shutdown 1");
    let handle2 = start_server(test_config(db_path)).await.expect("start 2");
    let (_o2, cookie2, _c2) = login(&handle2).await;
    let export: StateExportDto = serde_json::from_str(
        &send_http(
            handle2.addr(),
            "GET",
            "/api/v1/export",
            &[("Cookie", &cookie2)],
            None,
        )
        .await
        .body,
    )
    .expect("export");
    assert_eq!(export.drafts.len(), 1);
    assert_eq!(export.viewed_files.len(), 1);
    handle2.shutdown().await.expect("shutdown 2");
}

#[tokio::test]
async fn snoozed_expiration_boundary_is_consistent_across_inbox_and_tiles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = coranto_db::Database::open(&dir.path().join("boundary.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin");
    coranto_db::store::upsert_repository_tx(
        &mut tx,
        &coranto_db::RepositoryRecord {
            id: "r-b".to_owned(),
            slug: "example/boundary".to_owned(),
            display_name: "Boundary".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    // Exact boundary: snooze_until == now -> expired (active, NOT snoozed).
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "i-expired".to_owned(),
            repo_id: "r-b".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Expired snooze".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: "s1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Snoozed,
            snooze_until: Some(1_000),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("expired");
    // Strictly in future: snooze_until > now -> snoozed (NOT active).
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "i-future".to_owned(),
            repo_id: "r-b".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:2".to_owned(),
            role: ItemRole::ToReview,
            title: "Future snooze".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: "s2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Snoozed,
            snooze_until: Some(1_001),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("future");
    tx.commit().await.expect("commit");

    let (active, active_total) = db
        .query_inbox(&coranto_db::InboxQueryParams {
            filters: Default::default(),
            view: coranto_core::InboxView::All,
            repo_id: None,
            triage: coranto_core::InboxTriageFilter::Active,
            q: None,
            limit: 50,
            offset: 0,
            now_unix_secs: 1_000,
        })
        .await
        .expect("active");
    let (snoozed, snoozed_total) = db
        .query_inbox(&coranto_db::InboxQueryParams {
            filters: Default::default(),
            view: coranto_core::InboxView::All,
            repo_id: None,
            triage: coranto_core::InboxTriageFilter::Snoozed,
            q: None,
            limit: 50,
            offset: 0,
            now_unix_secs: 1_000,
        })
        .await
        .expect("snoozed");
    let tiles = db.list_pinned_repo_tiles(1_000).await.expect("tiles");

    assert_eq!(active_total, 1);
    assert_eq!(active[0].id, "i-expired");
    assert_eq!(snoozed_total, 1);
    assert_eq!(snoozed[0].id, "i-future");
    assert_eq!(tiles[0].active_count, 1);
    assert_eq!(tiles[0].snoozed_count, 1);

    db.close().await;
}

#[tokio::test]
async fn repo_and_subscription_use_stable_ids_and_pure_insert_update() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("coranto.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];

    let repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateRepositoryRequest {
                    managed: None,
                    slug: "linux-riscv".to_owned(),
                    display_name: "Linux".to_owned(),
                    protocol: ProtocolKind::MailingList,
                    local_git_path: None,
                    pinned_slot: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("repo");

    let sub_a: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: repo.id.clone(),
                    kind: SubscriptionKind::LeiQuery,
                    query: "s:alpha".to_owned(),
                    enabled: true,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("sub a");

    // PATCH A -> B keeps stable ID.
    let patched: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            &format!("/api/v1/subscriptions/{}", sub_a.id),
            &mut_auth,
            Some(
                &serde_json::to_string(&UpdateSubscriptionRequest {
                    query: Some("s:beta".to_owned()),
                    enabled: None,
                })
                .expect("json"),
            ),
        )
        .await
        .body,
    )
    .expect("patch to B");
    assert_eq!(patched.id, sub_a.id);
    assert_eq!(patched.query, "s:beta");

    // Now POST A succeeds with a distinct ID, while POST B returns 409 Conflict.
    let post_a_again = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateSubscriptionRequest {
                repo_id: repo.id.clone(),
                kind: SubscriptionKind::LeiQuery,
                query: "s:alpha".to_owned(),
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(post_a_again.status, 201, "{}", post_a_again.body);
    let sub_a2: SubscriptionDto = serde_json::from_str(&post_a_again.body).expect("sub a2");
    assert_ne!(sub_a2.id, sub_a.id);

    let post_b_dup = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateSubscriptionRequest {
                repo_id: repo.id.clone(),
                kind: SubscriptionKind::LeiQuery,
                query: "s:beta".to_owned(),
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(post_b_dup.status, 409);

    // Delete subscription & repo, then PATCH must return 404 (never resurrect).
    assert_eq!(
        send_http(
            addr,
            "DELETE",
            &format!("/api/v1/subscriptions/{}", sub_a2.id),
            &mut_auth,
            None,
        )
        .await
        .status,
        204
    );
    assert_eq!(
        send_http(
            addr,
            "PATCH",
            &format!("/api/v1/subscriptions/{}", sub_a2.id),
            &mut_auth,
            Some(r#"{"enabled":false}"#),
        )
        .await
        .status,
        404
    );

    assert_eq!(
        send_http(
            addr,
            "DELETE",
            &format!("/api/v1/subscriptions/{}", sub_a.id),
            &mut_auth,
            None,
        )
        .await
        .status,
        204
    );
    assert_eq!(
        send_http(
            addr,
            "DELETE",
            &format!("/api/v1/repos/{}", repo.id),
            &mut_auth,
            None,
        )
        .await
        .status,
        204
    );
    assert_eq!(
        send_http(
            addr,
            "PATCH",
            &format!("/api/v1/repos/{}", repo.id),
            &mut_auth,
            Some(r#"{"display_name":"Ghost"}"#),
        )
        .await
        .status,
        404
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[cfg(unix)]
async fn dropped_sync_future_releases_lock_and_allows_subsequent_sync() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let gate_fifo = dir.path().join("gate.fifo");
    for p in [&ready_fifo, &gate_fifo] {
        let c = CString::new(p.as_os_str().as_bytes()).expect("cstr");
        // SAFETY: valid NUL-terminated path inside tempdir.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }
    let mut ready_rx = tokio::io::BufReader::new(
        tokio::net::unix::pipe::OpenOptions::new()
            .open_receiver(&ready_fifo)
            .expect("ready rx"),
    );
    let _ready_keep = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&ready_fifo)
        .expect("ready keep");
    let _gate_rx = tokio::net::unix::pipe::OpenOptions::new()
        .open_receiver(&gate_fifo)
        .expect("gate rx");
    let _gate_keep = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&gate_fifo)
        .expect("gate keep");

    let flag_file = dir.path().join("block.once");
    std::fs::write(&flag_file, "1").expect("flag");
    let mock_gh = dir.path().join("mock-gh-cancel");
    let script = r#"#!/bin/sh
if [ -f "__FLAG__" ]; then
  rm -f "__FLAG__"
  trap 'exit 143' TERM
  printf 'ready\n' > '__READY__'
  cat < '__GATE__'
  exit 143
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff --git a/a.c b/a.c'
  exit 0
fi
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":9,"title":"Recovered PR","body":"ok","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b9","headRefName":"h","headRefOid":"s9","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"ada","name":"Ada"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#
    .replace("__FLAG__", &flag_file.display().to_string())
    .replace("__READY__", &ready_fifo.display().to_string())
    .replace("__GATE__", &gate_fifo.display().to_string());
    write_exec_script(&mock_gh, &script);

    let db = coranto_db::Database::open(&dir.path().join("sync.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    let repo = coranto_db::RepositoryRecord {
        id: "r-c".to_owned(),
        slug: "example/cancel".to_owned(),
        display_name: "Cancel".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let sub = coranto_db::SubscriptionRecord {
        id: "s-c".to_owned(),
        repo_id: "r-c".to_owned(),
        kind: "github_pr_number".to_owned(),
        query: "9".to_owned(),
        enabled: true,
        last_synced_at: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("repo");
    coranto_db::store::upsert_subscription_tx(&mut tx, &sub)
        .await
        .expect("sub");
    tx.commit().await.expect("commit");

    let runner = coranto_cli::CliRunner::new();
    let events = corantod::EventBus::new();
    let mut rx = events.subscribe();
    let sync = corantod::SyncManager::new(corantod::SyncCliPaths {
        lei_bin: std::path::PathBuf::from("lei"),
        b4_bin: std::path::PathBuf::from("b4"),
        gh_bin: mock_gh,
        timeout: Duration::from_secs(30),
        github_logins: Vec::new(),
        mail_addresses: Vec::new(),
    });

    // Start sync, wait for mock child readiness via FIFO, then drop future mid-flight.
    {
        let mut fut = Box::pin(sync.sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        ));
        let mut line = String::new();
        tokio::select! {
            res = &mut fut => panic!("first sync unexpectedly completed: {res:?}"),
            r = tokio::io::AsyncBufReadExt::read_line(&mut ready_rx, &mut line) => {
                r.expect("read ready");
            }
        }
        assert_eq!(sync.status_for("r-c"), SyncStatus::Running);
        drop(fut);
    }

    // Guard released lock immediately and emitted terminal Failed SyncCompleted event.
    assert_eq!(sync.status_for("r-c"), SyncStatus::Failed);
    let mut saw_cancel = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(
            ev,
            WsServerEvent::SyncCompleted {
                status: SyncStatus::Failed,
                ..
            }
        ) {
            saw_cancel = true;
        }
    }
    assert!(saw_cancel);

    // Subsequent sync on the same repo succeeds immediately.
    let res = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("second sync ok");
    assert_eq!(res.status, SyncStatus::Succeeded);
    assert_eq!(res.items_touched, 1);

    runner.shutdown().await;
    db.close().await;
}

#[tokio::test]
#[cfg(unix)]
async fn legacy_kinds_authored_identity_self_filter_and_credential_redaction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock_gh = dir.path().join("mock-gh-auth");
    let gh_args = dir.path().join("gh.args");
    let gh_script = r#"#!/bin/sh
printf '%s\n' "$*" >> '__ARGS__'
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  echo '[{"number":77,"title":"My PR","state":"CLOSED","isDraft":false,"author":{"login":"jane"},"updatedAt":"2026-12-28T01:00:00Z"}]'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff --git a/a.c b/a.c'
  exit 0
fi
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":77,"title":"My PR","body":"authored pr","state":"CLOSED","isDraft":false,"baseRefName":"main","baseRefOid":"b77","headRefName":"h","headRefOid":"s77","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:05:00Z","author":{"login":"jane","name":"Jane Doe"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"t1","path":"a.c","diffSide":"RIGHT","startLine":10,"line":10,"isResolved":false,"isOutdated":false,"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"c-self","body":"author own reply","createdAt":"2026-12-28T01:02:00Z","updatedAt":"2026-12-28T01:02:00Z","author":{"login":"jane"},"replyTo":null},{"id":"c-bob","body":"please fix this","createdAt":"2026-12-28T01:03:00Z","updatedAt":"2026-12-28T01:03:00Z","author":{"login":"bob"},"replyTo":null}]}}]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#
    .replace("__ARGS__", &gh_args.display().to_string());
    write_exec_script(&mock_gh, &gh_script);

    let mut cfg = test_config(dir.path().join("coranto.db"));
    cfg.gh_bin = mock_gh;
    cfg.github_logins = vec!["jane".to_owned()];
    cfg.mail_addresses = vec!["jane@example.org".to_owned()];
    let handle = start_server(cfg).await.expect("start");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let mut ws = open_ws(addr, &origin, &cookie).await;

    // Reject credential-bearing URLs on local_git_path and b4_mbox.
    let bad_repo = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(r#"{"slug":"linux/test","display_name":"T","protocol":"mailing_list","local_git_path":"https://user:dummy@example.invalid/repo"}"#),
    )
    .await;
    assert_eq!(bad_repo.status, 400);

    let ml_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(r#"{"slug":"linux/test","display_name":"T","protocol":"mailing_list"}"#),
        )
        .await
        .body,
    )
    .expect("ml repo");
    let _ = next_ws_event(&mut ws).await;

    let bad_b4 = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateSubscriptionRequest {
                repo_id: ml_repo.id.clone(),
                kind: SubscriptionKind::B4Mbox,
                query: "https://user:dummy@example.invalid/lore/msg".to_owned(),
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(bad_b4.status, 400);

    // Reject uppercase, hyphenated, and percent-encoded sensitive query parameters on b4_mbox.
    for bad_url in [
        "https://example.invalid/lore/msg?ACCESS_TOKEN=dummy",
        "https://example.invalid/lore/msg?access%5Ftoken=dummy",
        "https://example.invalid/lore/msg?foo=bar&api_key=dummy",
        "https://example.invalid/lore/msg?api-key=dummy&csrf=dummy2",
        "https://example.invalid/lore/msg?x-api-key=dummy",
        "https://example.invalid/lore/msg?api%2Dkey=dummy",
    ] {
        let resp = send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: ml_repo.id.clone(),
                    kind: SubscriptionKind::B4Mbox,
                    query: bad_url.to_owned(),
                    enabled: true,
                })
                .expect("json"),
            ),
        )
        .await;
        assert_eq!(resp.status, 400, "must reject `{bad_url}`");
    }

    let gh_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(r#"{"slug":"Example/Authored","display_name":"Auth","protocol":"github_pr"}"#),
        )
        .await
        .body,
    )
    .expect("gh repo");
    let _ = next_ws_event(&mut ws).await;

    // Case-insensitive duplicate GitHub repo slug -> 409 Conflict.
    let gh_dup = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(r#"{"slug":"example/authored","display_name":"Dup","protocol":"github_pr"}"#),
    )
    .await;
    assert_eq!(gh_dup.status, 409);

    // Seed legacy `lei` (with legacy credential URL + sensitive query params) and `github_pr` rows.
    sqlx_seed_legacy_sub(
        handle.db(),
        "sub-leg-ml",
        &ml_repo.id,
        "lei",
        "https://alice:secretpass@example.invalid/lore/series?ACCESS_TOKEN=tok1&access%5Ftoken=tok2&api-key=tok3&csrf=tok4&x-api-key=tok5&api%2Dkey=tok6&page=1",
    )
    .await;
    sqlx_seed_legacy_sub(
        handle.db(),
        "sub-leg-gh",
        &gh_repo.id,
        "github_pr",
        "is:closed author:@me",
    )
    .await;

    // GET /subscriptions and GET /export succeed & redact legacy credential URL and query tokens.
    let subs: Vec<SubscriptionDto> = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/subscriptions", &auth, None)
            .await
            .body,
    )
    .expect("subs");
    assert_eq!(subs.len(), 2);
    let export_raw = send_http(addr, "GET", "/api/v1/export", &auth, None)
        .await
        .body;
    for leaked in ["secretpass", "tok1", "tok2", "tok3", "tok4", "tok5", "tok6"] {
        assert!(
            !export_raw.contains(leaked),
            "export leaked `{leaked}`: {export_raw}"
        );
    }
    assert!(export_raw.contains("[REDACTED]@example.invalid"));
    assert!(export_raw.contains("ACCESS_TOKEN=[REDACTED]"));
    assert!(export_raw.contains("access%5Ftoken=[REDACTED]"));
    assert!(export_raw.contains("api-key=[REDACTED]"));
    assert!(export_raw.contains("csrf=[REDACTED]"));
    assert!(export_raw.contains("x-api-key=[REDACTED]"));
    assert!(export_raw.contains("api%2Dkey=[REDACTED]"));
    assert!(export_raw.contains("page=1"));

    // PATCH with sensitive query param must also be rejected.
    let bad_patch = send_http(
        addr,
        "PATCH",
        "/api/v1/subscriptions/sub-leg-ml",
        &mut_auth,
        Some(r#"{"query":"https://example.invalid/lore?api-key=dummy&csrf=dummy2"}"#),
    )
    .await;
    assert_eq!(bad_patch.status, 400);

    // PATCH legacy `lei` normalizes to canonical `lei_query`.
    let patched_leg: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            "/api/v1/subscriptions/sub-leg-ml",
            &mut_auth,
            Some(r#"{"query":"s:tlbflush"}"#),
        )
        .await
        .body,
    )
    .expect("patch legacy");
    assert_eq!(patched_leg.kind, SubscriptionKind::LeiQuery);
    let _ = next_ws_event(&mut ws).await;

    // Sync legacy `github_pr` (`is:closed author:@me`): must pass `--state all`,
    // never echo raw query over WS, classify as Authored, and filter out Jane's own reply.
    let sync_res: SyncRunResultDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions/sub-leg-gh/sync",
            &mut_auth,
            None,
        )
        .await
        .body,
    )
    .expect("sync legacy gh");
    assert_eq!(sync_res.status, SyncStatus::Succeeded);
    assert_eq!(sync_res.items_touched, 1);

    let gh_logged = std::fs::read_to_string(&gh_args).expect("gh args");
    assert!(gh_logged.contains("--state all"), "gh args: {gh_logged}");

    for _ in 0..2 {
        let ev = next_ws_event(&mut ws).await;
        let encoded = serde_json::to_string(&ev).expect("ev json");
        assert!(
            !encoded.contains("is:closed author:@me"),
            "WS event leaked raw query: {encoded}"
        );
    }

    let authored: InboxListResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/inbox?view=authored", &auth, None)
            .await
            .body,
    )
    .expect("authored inbox");
    assert_eq!(authored.total, 1);
    let item_id = authored.items[0].id.clone();

    let cl: AuthorFeedbackChecklistDto = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!("/api/v1/items/{item_id}/checklist"),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("checklist");
    assert_eq!(cl.feedback_comment_count, 1);
    assert_eq!(cl.entries[0].author.as_deref(), Some("bob"));

    // Manually toggle role to `to_review`; checklist becomes empty and role persists across re-sync.
    let toggled: TriageMutationResponse = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            &format!("/api/v1/items/{item_id}/role"),
            &mut_auth,
            Some(r#"{"role":"to_review"}"#),
        )
        .await
        .body,
    )
    .expect("toggle role");
    assert_eq!(toggled.item.role, ItemRole::ToReview);
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::RoleUpdated {
            role: ItemRole::ToReview,
            ..
        }
    ));

    let empty_cl: AuthorFeedbackChecklistDto = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!("/api/v1/items/{item_id}/checklist"),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("empty checklist for to_review");
    assert!(empty_cl.entries.is_empty());

    let resync: SyncRunResultDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions/sub-leg-gh/sync",
            &mut_auth,
            None,
        )
        .await
        .body,
    )
    .expect("resync");
    assert_eq!(resync.status, SyncStatus::Succeeded);
    let after = handle
        .db()
        .get_item(&item_id)
        .await
        .expect("get")
        .expect("item");
    assert_eq!(after.role, ItemRole::ToReview, "manual role must persist");

    // Manual role override blocks DELETE /repos/:id with 409 and appears in export.role_overrides.
    let del_blocked = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/repos/{}", gh_repo.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(
        del_blocked.status, 409,
        "manual role override must block repo delete"
    );
    let export_role: StateExportDto = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/export", &auth, None)
            .await
            .body,
    )
    .expect("export role overrides");
    assert_eq!(export_role.role_overrides.len(), 1);
    assert_eq!(export_role.role_overrides[0].item_id, item_id);
    assert_eq!(export_role.role_overrides[0].role, ItemRole::ToReview);

    // Reverting back to the upstream-derived role (`authored`) clears the override
    // state so `export.role_overrides` becomes empty and DELETE /repos/:id succeeds (#134).
    let revert_role: TriageMutationResponse = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            &format!("/api/v1/items/{item_id}/role"),
            &mut_auth,
            Some(r#"{"role":"authored"}"#),
        )
        .await
        .body,
    )
    .expect("revert role");
    assert_eq!(revert_role.item.role, ItemRole::Authored);
    let export_after_revert: StateExportDto = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/export", &auth, None)
            .await
            .body,
    )
    .expect("export after revert");
    assert!(
        export_after_revert.role_overrides.is_empty(),
        "reverted role must not remain in export.role_overrides: {:?}",
        export_after_revert.role_overrides
    );
    // Keep `gh_repo` alive for the subsequent `sub-leg-gh` checks below; verify
    // `repo_has_local_user_state_tx` now returns false directly after revert.
    let mut check_tx = handle.db().begin().await.expect("begin check_tx");
    assert!(
        !coranto_db::inbox::repo_has_local_user_state_tx(&mut check_tx, &gh_repo.id)
            .await
            .expect("check state after revert"),
        "reverted role override must no longer block repo delete"
    );
    check_tx.commit().await.expect("commit check_tx");

    // An auto-matched Authored item with NO human role edit/draft/viewed/triage
    // must NOT block DELETE /repos/:id.
    let auto_repo: RepositoryDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/repos",
            &mut_auth,
            Some(r#"{"slug":"example/auto-only","display_name":"Auto","protocol":"github_pr"}"#),
        )
        .await
        .body,
    )
    .expect("auto repo");
    let mut atx = handle.db().begin().await.expect("begin auto");
    upsert_item_tx(
        &mut atx,
        &ItemRecord {
            id: "auto-authored-item".to_owned(),
            repo_id: auto_repo.id.clone(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::Authored,
            title: "Auto authored".to_owned(),
            author_name: "Jane".to_owned(),
            author_email: None,
            latest_revision: "sha1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("auto item");
    atx.commit().await.expect("commit auto");
    let del_auto = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/repos/{}", auto_repo.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(
        del_auto.status, 204,
        "auto-matched Authored item without human override must not block delete"
    );

    // PATCH subscription: changing only `enabled` preserves last_synced_at;
    // changing `query` clears last_synced_at to None.
    let gh_sub_before: SubscriptionDto = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/subscriptions/sub-leg-gh", &auth, None)
            .await
            .body,
    )
    .expect("gh sub before");
    assert!(gh_sub_before.last_synced_at.is_some());

    let gh_sub_disabled: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            "/api/v1/subscriptions/sub-leg-gh",
            &mut_auth,
            Some(r#"{"enabled":false}"#),
        )
        .await
        .body,
    )
    .expect("disable sub");
    assert_eq!(
        gh_sub_disabled.last_synced_at, gh_sub_before.last_synced_at,
        "toggling enabled must preserve last_synced_at"
    );

    let gh_sub_changed: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "PATCH",
            "/api/v1/subscriptions/sub-leg-gh",
            &mut_auth,
            Some(r#"{"query":"is:open author:@me"}"#),
        )
        .await
        .body,
    )
    .expect("change query");
    assert_eq!(
        gh_sub_changed.last_synced_at, None,
        "changing query must reset last_synced_at"
    );

    handle.shutdown().await.expect("shutdown");
}

async fn sqlx_seed_legacy_sub(
    db: &coranto_db::Database,
    id: &str,
    repo_id: &str,
    kind: &str,
    query: &str,
) {
    let mut tx = db.begin().await.expect("begin seed");
    coranto_db::inbox::insert_subscription_tx(
        &mut tx,
        &coranto_db::SubscriptionRecord {
            id: id.to_owned(),
            repo_id: repo_id.to_owned(),
            kind: kind.to_owned(),
            query: query.to_owned(),
            enabled: true,
            last_synced_at: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("insert legacy sub");
    tx.commit().await.expect("commit seed");
}

#[tokio::test]
#[cfg(unix)]
async fn partial_sync_preserves_count_and_guarded_cursor_skips_stale_patch() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("p-ready.fifo");
    let gate_fifo = dir.path().join("p-gate.fifo");
    for p in [&ready_fifo, &gate_fifo] {
        let c = CString::new(p.as_os_str().as_bytes()).expect("cstr");
        // SAFETY: valid NUL-terminated path inside tempdir.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }
    let mut ready_rx = tokio::io::BufReader::new(
        tokio::net::unix::pipe::OpenOptions::new()
            .open_receiver(&ready_fifo)
            .expect("ready rx"),
    );
    let _ready_keep = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&ready_fifo)
        .expect("ready keep");
    let _gate_rx = tokio::net::unix::pipe::OpenOptions::new()
        .open_receiver(&gate_fifo)
        .expect("gate rx");
    let gate_tx = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&gate_fifo)
        .expect("gate tx");

    let mock_gh = dir.path().join("mock-gh-partial");
    let script = r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  echo '[{"number":1,"title":"PR 1","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"},{"number":2,"title":"PR 2","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"}]'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  if [ "$3" = "1" ]; then
    echo 'diff --git a/1 b/1'
    exit 0
  fi
  echo 'diff --git a/2 b/2'
  exit 0
fi
case "$*" in
  *number=1*)
    cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":1,"title":"PR 1","body":"ok","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b1","headRefName":"h","headRefOid":"s1","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a","name":"A"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"commit":{"oid":"c1","messageHeadline":"h1","messageBody":"","committedDate":"2026-12-28T01:00:00Z","author":{"name":"A","email":"a@e"}}}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":null}}]}}}}}
JSON
    ;;
  *number=2*)
    printf 'ready\n' > '__READY__'
    cat < '__GATE__' > /dev/null
    echo 'HTTP 429 Too Many Requests: API rate limit exceeded' >&2
    exit 1
    ;;
  *)
    exit 2
    ;;
esac
"#
    .replace("__READY__", &ready_fifo.display().to_string())
    .replace("__GATE__", &gate_fifo.display().to_string());
    write_exec_script(&mock_gh, &script);

    let db = coranto_db::Database::open(&dir.path().join("partial.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    let repo = coranto_db::RepositoryRecord {
        id: "r-p".to_owned(),
        slug: "example/partial".to_owned(),
        display_name: "Partial".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let sub = coranto_db::SubscriptionRecord {
        id: "s-p".to_owned(),
        repo_id: "r-p".to_owned(),
        kind: "github_pr_query".to_owned(),
        query: "label:old".to_owned(),
        enabled: true,
        last_synced_at: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("repo");
    coranto_db::store::upsert_subscription_tx(&mut tx, &sub)
        .await
        .expect("sub");
    tx.commit().await.expect("commit");

    let runner = coranto_cli::CliRunner::new();
    let events = corantod::EventBus::new();
    let mut rx = events.subscribe();
    let sync = corantod::SyncManager::new(corantod::SyncCliPaths {
        lei_bin: std::path::PathBuf::from("lei"),
        b4_bin: std::path::PathBuf::from("b4"),
        gh_bin: mock_gh,
        timeout: Duration::from_secs(10),
        github_logins: Vec::new(),
        mail_addresses: Vec::new(),
    });

    // Run sync concurrently; once PR #2 starts, simulate concurrent PATCH changing the query.
    let db_cl = db.clone();
    let runner_cl = runner.clone();
    let events_cl = events.clone();
    let sync_cl = sync.clone();
    let repo_cl = repo.clone();
    let sub_cl = sub.clone();
    let task = tokio::spawn(async move {
        sync_cl
            .sync_subscription(
                &db_cl,
                &runner_cl,
                &events_cl,
                tokio_util::sync::CancellationToken::new(),
                &repo_cl,
                &sub_cl,
            )
            .await
    });

    let mut line = String::new();
    tokio::io::AsyncBufReadExt::read_line(&mut ready_rx, &mut line)
        .await
        .expect("wait pr2");

    // Simulate concurrent PATCH updating query before PR #2 finishes.
    let mut ptx = db.begin().await.expect("begin patch");
    coranto_db::inbox::update_subscription_tx(
        &mut ptx,
        &coranto_db::SubscriptionRecord {
            query: "label:new".to_owned(),
            updated_at: 200,
            ..sub.clone()
        },
    )
    .await
    .expect("patch sub");
    ptx.commit().await.expect("commit patch");

    // Release PR #2 to fail with rate limit.
    drop(gate_tx);
    let res = task.await.expect("join").expect("sync result");
    assert_eq!(res.status, SyncStatus::Failed);
    assert_eq!(
        res.items_touched, 1,
        "partial committed PR #1 must be counted"
    );
    assert_eq!(
        res.records_processed, 1,
        "partial committed PR #1 records must be counted"
    );

    let mut saw_partial_ws = false;
    while let Ok(ev) = rx.try_recv() {
        if let WsServerEvent::SyncCompleted {
            status: SyncStatus::Failed,
            items_touched: 1,
            ..
        } = ev
        {
            saw_partial_ws = true;
        }
    }
    assert!(saw_partial_ws);

    // Guarded cursor must NOT have stamped the patched subscription.
    let reloaded = db
        .get_subscription("s-p")
        .await
        .expect("get sub")
        .expect("present");
    assert_eq!(reloaded.query, "label:new");
    assert_eq!(reloaded.last_synced_at, None);

    // Also confirm direct guarded update skips stale kind/query.
    let mut gtx = db.begin().await.expect("begin guarded");
    let skipped = coranto_db::inbox::mark_subscription_synced_guarded_tx(
        &mut gtx,
        "r-p",
        "s-p",
        "github_pr_query",
        "label:old",
        999,
    )
    .await
    .expect("guarded");
    gtx.commit().await.expect("commit guarded");
    assert_eq!(skipped, 0);

    runner.shutdown().await;
    db.close().await;
}

#[tokio::test]
#[cfg(unix)]
async fn github_sync_refreshes_tracked_closed_prs_and_flags_truncated_queries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let phase_file = dir.path().join("phase.txt");
    std::fs::write(&phase_file, "phase1").expect("write phase");

    let mock_gh = dir.path().join("mock-gh-reconcile");
    let script = r#"#!/bin/sh
PHASE=$(cat '__PHASE__')
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  if [ "$PHASE" = "phase1" ]; then
    echo '[{"number":55,"title":"PR 55","state":"OPEN","isDraft":false,"author":{"login":"ada"},"updatedAt":"2026-12-28T01:00:00Z"}]'
    exit 0
  elif [ "$PHASE" = "phase2" ]; then
    # PR #55 was merged remotely and no longer appears in `is:open` discovery.
    echo '[]'
    exit 0
  else
    # Return 101 matching PRs (exceeds DEFAULT_PR_LIST_LIMIT = 100).
    printf '['
    i=1
    while [ "$i" -le 101 ]; do
      if [ "$i" -gt 1 ]; then printf ','; fi
      printf '{"number":%d,"title":"PR %d","state":"OPEN","isDraft":false,"author":{"login":"ada"},"updatedAt":"2026-12-28T01:00:00Z"}' "$i" "$i"
      i=$((i + 1))
    done
    printf ']\n'
    exit 0
  fi
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff --git a/a.c b/a.c'
  exit 0
fi
# Extract PR number from `-F number=<N>`
PR_NUM=55
for arg in "$@"; do
  case "$arg" in
    number=*) PR_NUM="${arg#number=}" ;;
  esac
done
STATE="OPEN"
if [ "$PHASE" = "phase2" ] && [ "$PR_NUM" = "55" ]; then
  STATE="MERGED"
fi
cat <<JSON
{"data":{"repository":{"pullRequest":{"number":$PR_NUM,"title":"PR $PR_NUM","body":"body","state":"$STATE","isDraft":false,"baseRefName":"main","baseRefOid":"b$PR_NUM","headRefName":"h","headRefOid":"s$PR_NUM","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:05:00Z","author":{"login":"ada","name":"Ada"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#
    .replace("__PHASE__", &phase_file.display().to_string());
    write_exec_script(&mock_gh, &script);

    let db = coranto_db::Database::open(&dir.path().join("reconcile.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    let repo = coranto_db::RepositoryRecord {
        id: "r-rec".to_owned(),
        slug: "example/reconcile".to_owned(),
        display_name: "Reconcile".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let sub = coranto_db::SubscriptionRecord {
        id: "s-rec".to_owned(),
        repo_id: "r-rec".to_owned(),
        kind: "github_pr_query".to_owned(),
        query: "is:open".to_owned(),
        enabled: true,
        last_synced_at: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("repo");
    coranto_db::store::upsert_subscription_tx(&mut tx, &sub)
        .await
        .expect("sub");
    tx.commit().await.expect("commit");

    let runner = coranto_cli::CliRunner::new();
    let bus = corantod::broadcast::EventBus::new();
    let sync = corantod::sync::SyncManager::new(corantod::sync::SyncCliPaths {
        lei_bin: std::path::PathBuf::from("lei"),
        b4_bin: std::path::PathBuf::from("b4"),
        gh_bin: mock_gh,
        timeout: std::time::Duration::from_secs(30),
        github_logins: Vec::new(),
        mail_addresses: Vec::new(),
    });

    // Phase 1: discover PR #55 as OPEN.
    let res1 = sync
        .sync_subscription(
            &db,
            &runner,
            &bus,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("phase 1 sync");
    assert_eq!(res1.status, SyncStatus::Succeeded);
    assert_eq!(res1.items_touched, 1);

    let items = db.list_items(None).await.expect("list items");
    assert_eq!(items.len(), 1);
    let pr55_item_id = items[0].id.clone();
    assert_eq!(items[0].status, "open");

    // Mark PR #55 snoozed locally to verify local state survives reconciliation.
    let mut ttx = db.begin().await.expect("begin triage");
    coranto_db::store::update_item_triage_tx(
        &mut ttx,
        &pr55_item_id,
        TriageState::Snoozed,
        Some(9_999_999_999),
        200,
    )
    .await
    .expect("snooze");
    ttx.commit().await.expect("commit triage");

    // Phase 2: PR #55 disappears from `is:open` discovery because it merged remotely.
    // Sync must still refresh PR #55 and update its state to merged while keeping Snoozed.
    std::fs::write(&phase_file, "phase2").expect("write phase2");
    let res2 = sync
        .sync_subscription(
            &db,
            &runner,
            &bus,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("phase 2 sync");
    assert_eq!(res2.status, SyncStatus::Succeeded);
    assert_eq!(res2.items_touched, 1);
    let pr55_item = db
        .get_item(&pr55_item_id)
        .await
        .expect("item")
        .expect("present");
    assert_eq!(pr55_item.status, "merged");
    assert_eq!(pr55_item.triage_state, TriageState::Snoozed);
    let synced_after_phase2 = db
        .get_subscription("s-rec")
        .await
        .expect("sub")
        .expect("present")
        .last_synced_at;
    assert!(synced_after_phase2.is_some());

    // Phase 3: query returns >100 PRs (101) -> ingests 100 and reports explicit
    // incomplete-sync failure without falsely marking the subscription complete.
    std::fs::write(&phase_file, "phase3").expect("write phase3");
    let res3 = sync
        .sync_subscription(
            &db,
            &runner,
            &bus,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("phase 3 sync returns failed dto");
    assert_eq!(res3.status, SyncStatus::Failed);
    assert_eq!(res3.items_touched, 100);
    assert!(
        res3.error
            .as_deref()
            .unwrap_or("")
            .contains("more than 100"),
        "expected truncation error message, got: {:?}",
        res3.error
    );
    assert_eq!(
        db.get_subscription("s-rec")
            .await
            .expect("sub")
            .expect("present")
            .last_synced_at,
        synced_after_phase2,
        "truncated sync must not advance last_synced_at"
    );

    runner.shutdown().await;
    db.close().await;
}

#[tokio::test]
async fn item_detail_returns_accurate_navigation_targets_for_mail_and_pr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("nav.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let (_origin, cookie, _csrf) = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];

    let mut tx = handle.db().begin().await.expect("begin");
    coranto_db::store::upsert_repository_tx(
        &mut tx,
        &coranto_db::RepositoryRecord {
            id: "r-ml-nav".to_owned(),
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
    .expect("ml repo");
    coranto_db::store::upsert_repository_tx(
        &mut tx,
        &coranto_db::RepositoryRecord {
            id: "r-gh-nav".to_owned(),
            slug: "example/nav".to_owned(),
            display_name: "Nav".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");

    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-nav".to_owned(),
            repo_id: "r-ml-nav".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:nav".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v2 0/2] nav series".to_owned(),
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
    .expect("ml item");

    let msgs = [
        (
            "m-v1-1",
            "v1-1@e",
            Some(1),
            Some(1),
            "[PATCH v1 1/1] old patch",
            "diff --git a/old.c b/old.c\n--- a/old.c\n+++ b/old.c\n@@ -1 +1 @@\n-a\n+b\n",
            r#"{"is_reply":false}"#,
            100,
        ),
        (
            "m-v2-0",
            "v2-0@e",
            Some(2),
            Some(0),
            "[PATCH v2 0/2] cover letter",
            "Cover letter body without patch",
            r#"{"is_reply":false}"#,
            200,
        ),
        (
            "m-v2-2",
            "v2-2@e",
            Some(2),
            Some(2),
            "[PATCH v2 2/2] second patch",
            "diff --git a/b.c b/b.c\n--- a/b.c\n+++ b/b.c\n@@ -1 +1 @@\n-x\n+y\n",
            r#"{"is_reply":false}"#,
            202,
        ),
        (
            "m-v2-1",
            "v2-1@e",
            Some(2),
            Some(1),
            "[PATCH v2 1/2] first patch",
            "diff --git a/a.c b/a.c\n--- a/a.c\n+++ b/a.c\n@@ -1 +1 @@\n-1\n+2\n",
            r#"{"is_reply":false}"#,
            201,
        ),
        (
            "m-rep-1",
            "rep-1@e",
            Some(2),
            None,
            "Re: [PATCH v2 1/2] first patch",
            "Looks good!",
            r#"{"is_reply":true}"#,
            203,
        ),
        (
            "m-rep-2",
            "rep-2@e",
            Some(2),
            Some(1),
            "Re: [PATCH v2 1/2] first patch",
            "Reviewed-by: Bob <bob@example.org>",
            r#"{"is_reply":true}"#,
            204,
        ),
        (
            "m-note",
            "note@e",
            Some(2),
            None,
            "FYI follow-up note",
            "Plain prose with no diff hunks.",
            r#"{"is_reply":false}"#,
            205,
        ),
    ];
    for (id, mid, ver, idx, subj, body, headers_json, ts) in msgs {
        upsert_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: id.to_owned(),
                item_id: "ml-nav".to_owned(),
                message_id: mid.to_owned(),
                in_reply_to: None,
                references_json: "[]".to_owned(),
                series_version: ver,
                patch_index: idx,
                patch_total: ver.map(|_| 2),
                from_name: "Ada".to_owned(),
                from_addr: "ada@example.org".to_owned(),
                to_json: "[]".to_owned(),
                cc_json: "[]".to_owned(),
                subject: subj.to_owned(),
                body_text: body.to_owned(),
                raw_headers_json: headers_json.to_owned(),
                sent_at: ts,
                created_at: ts,
            },
        )
        .await
        .expect("mail");
    }

    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-nav".to_owned(),
            repo_id: "r-gh-nav".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::ToReview,
            title: "Multi-file PR".to_owned(),
            author_name: "Grace".to_owned(),
            author_email: None,
            latest_revision: "sha-latest".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("pr item");
    coranto_db::store::upsert_pr_diff_tx(
        &mut tx,
        &coranto_db::PrDiffRecord {
            item_id: "pr-nav".to_owned(),
            head_sha: "sha-latest".to_owned(),
            base_sha: "sha-base".to_owned(),
            base_ref: "main".to_owned(),
            raw_diff: concat!(
                "diff --git a/src/a.rs b/src/a.rs\n",
                "--- a/src/a.rs\n",
                "+++ b/src/a.rs\n",
                "@@ -1,2 +1,2 @@\n",
                "-old\n",
                "+new\n",
                " ctx\n",
                "diff --git a/src/b.rs b/src/b.rs\n",
                "new file mode 100644\n",
                "--- /dev/null\n",
                "+++ b/src/b.rs\n",
                "@@ -0,0 +1,2 @@\n",
                "+line1\n",
                "+line2\n",
            )
            .to_owned(),
            updated_at: 200,
        },
    )
    .await
    .expect("pr diff");

    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-nodiff".to_owned(),
            repo_id: "r-gh-nav".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:8".to_owned(),
            role: ItemRole::ToReview,
            title: "No Diff PR".to_owned(),
            author_name: "Grace".to_owned(),
            author_email: None,
            latest_revision: "sha-none".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("pr nodiff");
    tx.commit().await.expect("commit");

    let ml_detail: ItemDetailResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/ml-nav", &auth, None)
            .await
            .body,
    )
    .expect("ml detail");
    assert_eq!(ml_detail.mail_message_count, 7);
    assert_eq!(ml_detail.navigation_targets.len(), 2);
    assert_eq!(ml_detail.navigation_targets[0].patch_index, Some(1));
    assert_eq!(
        ml_detail.navigation_targets[0].message_id.as_deref(),
        Some("v2-1@e")
    );
    assert_eq!(
        ml_detail.navigation_targets[0].label,
        "[PATCH v2 1/2] first patch"
    );
    assert_eq!(ml_detail.navigation_targets[1].patch_index, Some(2));
    assert_eq!(
        ml_detail.navigation_targets[1].message_id.as_deref(),
        Some("v2-2@e")
    );

    let pr_detail: ItemDetailResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/pr-nav", &auth, None)
            .await
            .body,
    )
    .expect("pr detail");
    assert_eq!(pr_detail.navigation_targets.len(), 2);
    assert_eq!(
        pr_detail.navigation_targets[0].file_path.as_deref(),
        Some("src/a.rs")
    );
    assert_eq!(
        pr_detail.navigation_targets[0].subtitle.as_deref(),
        Some("+1 -1")
    );
    assert_eq!(
        pr_detail.navigation_targets[1].file_path.as_deref(),
        Some("src/b.rs")
    );
    assert_eq!(
        pr_detail.navigation_targets[1].subtitle.as_deref(),
        Some("+2 -0")
    );

    let nodiff_detail: ItemDetailResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/pr-nodiff", &auth, None)
            .await
            .body,
    )
    .expect("nodiff detail");
    assert!(nodiff_detail.navigation_targets.is_empty());

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[cfg(unix)]
async fn github_pr_query_allows_negation_filters_and_rejects_control_chars() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("gh-args.log");
    let mock_gh = dir.path().join("mock-gh-neg");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\necho '[]'\n",
            args_log.display()
        ),
    );
    let mut cfg = test_config(dir.path().join("neg.db"));
    cfg.gh_bin = mock_gh;
    let handle = start_server(cfg).await.expect("start");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let mut_auth = [
        ("Cookie", cookie.as_str()),
        ("Origin", origin.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];

    let repo_body = serde_json::to_string(&CreateRepositoryRequest {
        managed: None,
        slug: "example/neg".to_owned(),
        display_name: "Neg".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
    })
    .expect("json");
    let repo_resp = send_http(addr, "POST", "/api/v1/repos", &mut_auth, Some(&repo_body)).await;
    assert_eq!(repo_resp.status, 201, "body: {}", repo_resp.body);
    let repo: RepositoryDto = serde_json::from_str(&repo_resp.body).expect("repo");

    // Creating a github_pr_query subscription with leading negation succeeds.
    let create_resp = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(&format!(
            r#"{{"repo_id":"{}","kind":"github_pr_query","query":"-is:draft -label:wip","enabled":true}}"#,
            repo.id
        )),
    )
    .await;
    assert_eq!(create_resp.status, 201, "body: {}", create_resp.body);
    let sub: SubscriptionDto = serde_json::from_str(&create_resp.body).expect("sub");
    assert_eq!(sub.query, "-is:draft -label:wip");

    // Updating a github_pr_query subscription with leading negation also succeeds.
    let patch_resp = send_http(
        addr,
        "PATCH",
        &format!("/api/v1/subscriptions/{}", sub.id),
        &mut_auth,
        Some(r#"{"query":"-is:draft -author:bot"}"#),
    )
    .await;
    assert_eq!(patch_resp.status, 200, "body: {}", patch_resp.body);

    // Control characters remain rejected.
    let bad_ctrl = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(&format!(
            r#"{{"repo_id":"{}","kind":"github_pr_query","query":"-is:draft\nfoo","enabled":true}}"#,
            repo.id
        )),
    )
    .await;
    assert_eq!(bad_ctrl.status, 400);

    // Non-query subscription kinds still reject leading '-'.
    let bad_num = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &mut_auth,
        Some(&format!(
            r#"{{"repo_id":"{}","kind":"github_pr_number","query":"-1","enabled":true}}"#,
            repo.id
        )),
    )
    .await;
    assert_eq!(bad_num.status, 400);

    let sync_resp = send_http(
        addr,
        "POST",
        &format!("/api/v1/subscriptions/{}/sync", sub.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(sync_resp.status, 200, "body: {}", sync_resp.body);
    let logged = std::fs::read_to_string(&args_log).expect("args log");
    let args: Vec<&str> = logged.lines().collect();
    assert!(
        args.contains(&"--search=-is:draft -author:bot"),
        "expected single --search= arg, got {args:?}"
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[cfg(unix)]
async fn background_sync_survives_client_disconnect_and_supports_async_202() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("sync-ready.fifo");
    let gate_fifo = dir.path().join("sync-gate.fifo");
    assert_eq!(
        unsafe {
            libc::mkfifo(
                std::ffi::CString::new(ready_fifo.to_str().unwrap())
                    .unwrap()
                    .as_ptr(),
                0o600,
            )
        },
        0
    );
    assert_eq!(
        unsafe {
            libc::mkfifo(
                std::ffi::CString::new(gate_fifo.to_str().unwrap())
                    .unwrap()
                    .as_ptr(),
                0o600,
            )
        },
        0
    );
    let mut ready_rx = tokio::io::BufReader::new(
        tokio::net::unix::pipe::OpenOptions::new()
            .open_receiver(&ready_fifo)
            .expect("ready rx"),
    );
    let _ready_keep = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&ready_fifo)
        .expect("ready keep");
    let _gate_rx = tokio::net::unix::pipe::OpenOptions::new()
        .open_receiver(&gate_fifo)
        .expect("gate rx");
    let gate_tx = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&gate_fifo)
        .expect("gate tx");

    let gate_flag = dir.path().join("gate.flag");
    std::fs::write(&gate_flag, "1").expect("gate flag");
    let mock_gh = dir.path().join("mock-gh-bg");
    let script = r#"#!/bin/sh
case "$*" in
  *CorantoSearch*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"nodes":[],"totalCount":0,"pageInfo":{"hasNextPage":false}}}}'; exit 0 ;;
  *CorantoOpenPrs*)
    echo '{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[],"pageInfo":{"hasNextPage":false}}}}}'
    exit 0 ;;
esac
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  echo '[]'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff --git a/x b/x'
  exit 0
fi
if [ -f '__FLAG__' ]; then
  rm -f '__FLAG__'
  # Open gate FIFO before signaling ready so dropping gate_tx never races open().
  exec 3<'__GATE__'
  printf 'ready\n' > '__READY__'
  cat <&3 > /dev/null
  exec 3<&-
fi
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":5,"title":"Detached PR","body":"ok","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b5","headRefName":"h","headRefOid":"s5","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"ada","name":"Ada"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#
    .replace("__FLAG__", &gate_flag.display().to_string())
    .replace("__READY__", &ready_fifo.display().to_string())
    .replace("__GATE__", &gate_fifo.display().to_string());
    write_exec_script(&mock_gh, &script);

    let mut cfg = test_config(dir.path().join("bg_sync.db"));
    cfg.gh_bin = mock_gh.clone();
    let handle = start_server(cfg).await.expect("start");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let mut_auth = [
        ("Cookie", cookie.as_str()),
        ("Origin", origin.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let mut ws = open_ws(addr, &origin, &cookie).await;

    let repo_body = serde_json::to_string(&CreateRepositoryRequest {
        managed: None,
        slug: "example/bg".to_owned(),
        display_name: "BG".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
    })
    .expect("json");
    let repo_resp = send_http(addr, "POST", "/api/v1/repos", &mut_auth, Some(&repo_body)).await;
    assert_eq!(repo_resp.status, 201, "body: {}", repo_resp.body);
    let repo: RepositoryDto = serde_json::from_str(&repo_resp.body).expect("repo");
    let _ = next_ws_event(&mut ws).await;
    let sub: SubscriptionDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(&format!(
                r#"{{"repo_id":"{}","kind":"github_pr_number","query":"5","enabled":true}}"#,
                repo.id
            )),
        )
        .await
        .body,
    )
    .expect("sub");
    let _ = next_ws_event(&mut ws).await;

    // 1. Open raw TCP request, wait for gh subprocess readiness, then abruptly
    //    drop the TCP socket mid-flight. The daemon-owned sync MUST continue.
    {
        let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let req = format!(
            "POST /api/v1/repos/{}/sync HTTP/1.1\r\nHost: {addr}\r\nCookie: {cookie}\r\nOrigin: {origin}\r\nX-Coranto-Csrf: {csrf}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            repo.id
        );
        tokio::io::AsyncWriteExt::write_all(&mut stream, req.as_bytes())
            .await
            .expect("write");
        let mut line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut ready_rx, &mut line)
            .await
            .expect("wait ready");
        drop(stream);
    }

    // Release mock gh; background task must finish and emit SyncCompleted(Succeeded).
    drop(gate_tx);
    let mut completed = false;
    for _ in 0..16 {
        if let WsServerEvent::SyncCompleted {
            repo_id,
            status,
            items_touched,
            ..
        } = next_ws_event(&mut ws).await
        {
            assert_eq!(repo_id, repo.id);
            assert_eq!(status, SyncStatus::Succeeded);
            assert_eq!(items_touched, 1);
            completed = true;
            break;
        }
    }
    assert!(completed, "detached sync must complete after disconnect");

    let (rows, total) = handle
        .db()
        .query_inbox(&coranto_db::InboxQueryParams {
            filters: Default::default(),
            view: coranto_core::InboxView::All,
            repo_id: Some(repo.id.clone()),
            triage: coranto_core::InboxTriageFilter::All,
            q: None,
            limit: 10,
            offset: 0,
            now_unix_secs: 9999,
        })
        .await
        .expect("query");
    assert_eq!(total, 1);
    assert_eq!(rows[0].title, "Detached PR");

    // Block the mock before its first response and stop via the real HTTP route.
    let _hold = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&gate_fifo)
        .unwrap();
    std::fs::write(&gate_flag, "1").unwrap();
    let blocked = send_http(
        addr,
        "POST",
        &format!("/api/v1/subscriptions/{}/sync?async=true", sub.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(blocked.status, 202);
    let mut line = String::new();
    tokio::io::AsyncBufReadExt::read_line(&mut ready_rx, &mut line)
        .await
        .unwrap();
    let stop_url = format!("/api/v1/repos/{}/sync/stop", repo.id);
    let denied = send_http(addr, "POST", &stop_url, &[], None).await;
    assert!(matches!(denied.status, 401 | 403));
    let stopped = send_http(addr, "POST", &stop_url, &mut_auth, None).await;
    assert_eq!(stopped.status, 200);
    loop {
        if let WsServerEvent::SyncCompleted { status, .. } = next_ws_event(&mut ws).await {
            assert_eq!(status, SyncStatus::Cancelled);
            break;
        }
    }
    assert!(handle
        .db()
        .get_inbox_item_summary(&rows[0].id)
        .await
        .unwrap()
        .is_some());

    // 2. Also verify HTTP `?async=true` returns 202 Accepted immediately with status=running.
    let async_resp = send_http(
        addr,
        "POST",
        &format!("/api/v1/subscriptions/{}/sync?async=true", sub.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(async_resp.status, 202, "body: {}", async_resp.body);
    let initial: SyncRunResultDto = serde_json::from_str(&async_resp.body).expect("initial dto");
    assert_eq!(initial.status, SyncStatus::Running);
    // Shut down daemon: must cancel and await the background sync cleanly before DB close.
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[cfg(unix)]
async fn github_sync_skips_unchanged_prs_and_isolates_per_pr_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fetch_log = dir.path().join("fetches.log");
    let list_file = dir.path().join("list.json");
    let fail_pr2 = dir.path().join("fail_pr2");
    std::fs::write(&fail_pr2, "1").expect("fail marker");
    std::fs::write(
        &list_file,
        r#"[
          {"number":1,"title":"PR 1","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"},
          {"number":2,"title":"PR 2","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"},
          {"number":3,"title":"PR 3","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"}
        ]"#,
    )
    .expect("list");

    let mock_gh = dir.path().join("mock-gh-inc");
    let script = r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  cat '__LIST__'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo "diff --git a/$3 b/$3"
  exit 0
fi
case "$*" in
  *CorantoPrSnapshot*)
    case "$*" in
      *number=2*)
        if [ -f '__FAIL2__' ]; then
          echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b2","headRefOid":"s2-raced"}}}}'
          exit 0
        fi
        echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b2","headRefOid":"s2"}}}}'
        ;;
      *number=1*)
        echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b1","headRefOid":"s1"}}}}'
        ;;
      *number=3*)
        echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b3","headRefOid":"s3"}}}}'
        ;;
    esac
    exit 0
    ;;
  *number=1*)
    echo '1' >> '__LOG__'
    echo '{"data":{"repository":{"pullRequest":{"number":1,"title":"PR 1","body":"ok","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b1","headRefName":"h1","headRefOid":"s1","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a","name":"A"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}'
    ;;
  *number=2*)
    echo '2' >> '__LOG__'
    echo '{"data":{"repository":{"pullRequest":{"number":2,"title":"PR 2","body":"ok","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b2","headRefName":"h2","headRefOid":"s2","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a","name":"A"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}'
    ;;
  *number=3*)
    echo '3' >> '__LOG__'
    echo '{"data":{"repository":{"pullRequest":{"number":3,"title":"PR 3","body":"ok","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b3","headRefName":"h3","headRefOid":"s3","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a","name":"A"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}'
    ;;
  *)
    exit 2
    ;;
esac
"#
    .replace("__LIST__", &list_file.display().to_string())
    .replace("__LOG__", &fetch_log.display().to_string())
    .replace("__FAIL2__", &fail_pr2.display().to_string());
    write_exec_script(&mock_gh, &script);

    let db = coranto_db::Database::open(&dir.path().join("inc.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    let repo = coranto_db::RepositoryRecord {
        id: "r-inc".to_owned(),
        slug: "example/inc".to_owned(),
        display_name: "Inc".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let sub = coranto_db::SubscriptionRecord {
        id: "s-inc".to_owned(),
        repo_id: "r-inc".to_owned(),
        kind: "github_pr_query".to_owned(),
        query: "is:open".to_owned(),
        enabled: true,
        last_synced_at: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("repo");
    coranto_db::store::upsert_subscription_tx(&mut tx, &sub)
        .await
        .expect("sub");
    tx.commit().await.expect("commit");

    let runner = coranto_cli::CliRunner::new();
    let events = corantod::EventBus::new();
    let sync = corantod::SyncManager::new(corantod::SyncCliPaths {
        lei_bin: std::path::PathBuf::from("lei"),
        b4_bin: std::path::PathBuf::from("b4"),
        gh_bin: mock_gh,
        timeout: Duration::from_secs(10),
        github_logins: Vec::new(),
        mail_addresses: Vec::new(),
    });

    // Run 1: PR #1 and PR #3 succeed, PR #2 fails with SnapshotMismatch.
    // Error is isolated so PR #3 STILL syncs and last_synced_at advances.
    let res1 = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("run 1");
    assert_eq!(res1.status, SyncStatus::Failed);
    assert_eq!(res1.items_touched, 2, "healthy PR #1 and #3 must sync");
    assert!(
        res1.error.as_deref().unwrap_or("").contains("PR #2"),
        "error should mention PR #2: {:?}",
        res1.error
    );
    let sub_after_1 = db
        .get_subscription("s-inc")
        .await
        .expect("get sub")
        .expect("present");
    assert!(
        sub_after_1.last_synced_at.is_some(),
        "last_synced_at should advance when healthy PRs succeeded"
    );

    // Run 2: clear PR #2 failure marker and drop PR #3 from search results.
    // PR #1 (unchanged updated_at) MUST be skipped; PR #2 (previously failed)
    // and PR #3 (tracked open, absent from search results) MUST be fetched.
    std::fs::remove_file(&fail_pr2).expect("rm fail2");
    std::fs::write(&fetch_log, "").expect("reset log");
    std::fs::write(
        &list_file,
        r#"[
          {"number":1,"title":"PR 1","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"},
          {"number":2,"title":"PR 2","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"}
        ]"#,
    )
    .expect("list 2");

    let res2 = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub_after_1,
        )
        .await
        .expect("run 2");
    assert_eq!(res2.status, SyncStatus::Succeeded);
    assert_eq!(res2.items_touched, 2, "PR #2 and absent PR #3 fetched");

    let log2 = std::fs::read_to_string(&fetch_log).expect("log2");
    let fetched: Vec<&str> = log2.lines().collect();
    assert!(
        !fetched.contains(&"1"),
        "unchanged PR #1 must be skipped, got {fetched:?}"
    );
    assert!(fetched.contains(&"2"), "failed PR #2 must be retried");
    assert!(
        fetched.contains(&"3"),
        "absent tracked open PR #3 must still be reconciled"
    );

    db.close().await;
    runner.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn github_sync_refreshes_pending_checks_and_expired_cache_even_with_unchanged_updated_at() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fetch_log = dir.path().join("fetches.log");
    let check_state_file = dir.path().join("check_state.txt");
    std::fs::write(&check_state_file, "pending").expect("initial check state");

    let mock_gh = dir.path().join("mock-gh-ci");
    let script = r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  echo '[{"number":10,"title":"PR 10","state":"OPEN","isDraft":false,"author":{"login":"a"},"updatedAt":"2026-12-28T01:00:00Z"}]'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo "diff --git a/f.rs b/f.rs"
  exit 0
fi
case "$*" in
  *CorantoPrSnapshot*)
    echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b10","headRefOid":"s10"}}}}'
    exit 0
    ;;
  *number=10*)
    echo '10' >> '__LOG__'
    STATE="$(cat '__STATE__')"
    if [ "$STATE" = "pending" ]; then
      CHECKS='{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"CR_1","name":"ci","status":"IN_PROGRESS","conclusion":null,"detailsUrl":null,"startedAt":"2026-12-28T01:00:00Z","completedAt":null}]}}}}]}'
    elif [ "$STATE" = "failed" ]; then
      CHECKS='{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"CR_1","name":"ci","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":null,"startedAt":"2026-12-28T01:00:00Z","completedAt":"2026-12-28T01:02:00Z"}]}}}}]}'
    else
      CHECKS='{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"CR_1","name":"ci","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":null,"startedAt":"2026-12-28T01:00:00Z","completedAt":"2026-12-28T01:05:00Z"}]}}}}]}'
    fi
    echo "{\"data\":{\"repository\":{\"pullRequest\":{\"number\":10,\"title\":\"PR 10\",\"body\":\"ok\",\"state\":\"OPEN\",\"isDraft\":false,\"baseRefName\":\"main\",\"baseRefOid\":\"b10\",\"headRefName\":\"h10\",\"headRefOid\":\"s10\",\"mergeable\":\"MERGEABLE\",\"createdAt\":\"2026-12-28T01:00:00Z\",\"updatedAt\":\"2026-12-28T01:00:00Z\",\"author\":{\"login\":\"a\",\"name\":\"A\"},\"commits\":{\"pageInfo\":{\"hasNextPage\":false,\"endCursor\":null},\"nodes\":[]},\"reviews\":{\"pageInfo\":{\"hasNextPage\":false,\"endCursor\":null},\"nodes\":[]},\"reviewThreads\":{\"pageInfo\":{\"hasNextPage\":false,\"endCursor\":null},\"nodes\":[]},\"comments\":{\"pageInfo\":{\"hasNextPage\":false,\"endCursor\":null},\"nodes\":[]},\"statusCheckRollup\":${CHECKS}}}}}"
    exit 0
    ;;
  *)
    exit 2
    ;;
esac
"#
    .replace("__LOG__", &fetch_log.display().to_string())
    .replace("__STATE__", &check_state_file.display().to_string());
    write_exec_script(&mock_gh, &script);

    let db = coranto_db::Database::open(&dir.path().join("ci-skip.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    let repo = coranto_db::RepositoryRecord {
        id: "r-ci".to_owned(),
        slug: "example/ci".to_owned(),
        display_name: "CI".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let sub = coranto_db::SubscriptionRecord {
        id: "s-ci".to_owned(),
        repo_id: "r-ci".to_owned(),
        kind: "github_pr_query".to_owned(),
        query: "is:open".to_owned(),
        enabled: true,
        last_synced_at: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("repo");
    coranto_db::store::upsert_subscription_tx(&mut tx, &sub)
        .await
        .expect("sub");
    tx.commit().await.expect("commit");

    let runner = coranto_cli::CliRunner::new();
    let events = corantod::EventBus::new();
    let sync = corantod::SyncManager::new(corantod::SyncCliPaths {
        lei_bin: std::path::PathBuf::from("lei"),
        b4_bin: std::path::PathBuf::from("b4"),
        gh_bin: mock_gh,
        timeout: Duration::from_secs(10),
        github_logins: Vec::new(),
        mail_addresses: Vec::new(),
    });

    // Run 1: PR #10 has an IN_PROGRESS check.
    let res1 = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("run 1");
    assert_eq!(res1.status, SyncStatus::Succeeded);
    assert_eq!(res1.items_touched, 1);

    // Run 2: Check flips to FAILURE while PR updatedAt stays identical.
    // Because cached check was pending, sync MUST NOT skip PR #10.
    std::fs::write(&check_state_file, "failed").expect("failed state");
    std::fs::write(&fetch_log, "").expect("reset log");
    let res2 = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("run 2");
    assert_eq!(res2.status, SyncStatus::Succeeded);
    assert_eq!(res2.items_touched, 1, "pending CI check must force refresh");
    let item_id: String = sqlx::query_scalar("SELECT item_id FROM pr_records WHERE pr_number = 10")
        .fetch_one(db.pool())
        .await
        .expect("item_id");
    let pr_after_2 = db
        .get_pr_record(&item_id)
        .await
        .expect("get pr")
        .expect("pr present");
    assert!(
        pr_after_2
            .ci_summary
            .as_deref()
            .unwrap_or("")
            .starts_with("failed"),
        "expected updated failed ci_summary, got {:?}",
        pr_after_2.ci_summary
    );

    // Run 3: Check is now terminal (COMPLETED/FAILURE) and recently synced.
    // Immediate re-sync skips PR #10.
    std::fs::write(&fetch_log, "").expect("reset log");
    let res3 = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("run 3");
    assert_eq!(res3.status, SyncStatus::Succeeded);
    assert_eq!(res3.items_touched, 0, "terminal recent PR should skip");
    assert!(
        std::fs::read_to_string(&fetch_log)
            .expect("log3")
            .trim()
            .is_empty(),
        "skipped PR must not invoke fetch_pull_request"
    );

    // Run 4: Age the cached pr_diffs.updated_at beyond the skip TTL and flip
    // the remote check to SUCCESS (simulating a re-run without bumping updatedAt).
    sqlx::query("UPDATE pr_diffs SET updated_at = updated_at - 600 WHERE item_id = ?1")
        .bind(&item_id)
        .execute(db.pool())
        .await
        .expect("backdate diff sync time");
    std::fs::write(&check_state_file, "passed").expect("passed state");
    let res4 = sync
        .sync_subscription(
            &db,
            &runner,
            &events,
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &sub,
        )
        .await
        .expect("run 4");
    assert_eq!(res4.status, SyncStatus::Succeeded);
    assert_eq!(
        res4.items_touched, 1,
        "expired cache TTL must force refresh"
    );
    let pr_after_4 = db
        .get_pr_record(&item_id)
        .await
        .expect("get pr")
        .expect("pr present");
    assert!(
        pr_after_4
            .ci_summary
            .as_deref()
            .unwrap_or("")
            .starts_with("passed"),
        "expected updated passed ci_summary after TTL expiry, got {:?}",
        pr_after_4.ci_summary
    );

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
async fn repository_icon_custom_upload_is_authenticated_and_reversible() {
    let dir = tempfile::tempdir().unwrap();
    let handle = start_server(test_config(dir.path().join("coranto.db")))
        .await
        .unwrap();
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let body = serde_json::to_string(&CreateRepositoryRequest {
        managed: None,
        slug: "local-project".into(),
        display_name: "Local".into(),
        protocol: ProtocolKind::MailingList,
        local_git_path: None,
        pinned_slot: None,
    })
    .unwrap();
    let result = send_http(addr, "POST", "/api/v1/repos", &auth, Some(&body)).await;
    let repo: RepositoryDto = serde_json::from_str(&result.body).unwrap();
    let path = format!("/api/v1/repos/{}/icon", repo.id);
    assert_eq!(send_http(addr, "GET", &path, &[], None).await.status, 401);
    assert_eq!(send_http(addr, "GET", &path, &auth, None).await.status, 204);
    assert_eq!(
        send_http(addr, "POST", &path, &auth[..2], Some("test"))
            .await
            .status,
        403
    );
    assert_eq!(
        send_http(addr, "POST", &path, &auth, Some("<svg/>"))
            .await
            .status,
        400
    );
    let mut buffer = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(256, 128)
        .write_to(&mut buffer, image::ImageFormat::Png)
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{origin}{path}");
    let saved = client
        .post(&url)
        .header("cookie", &cookie)
        .header("origin", &origin)
        .header("x-coranto-csrf", &csrf)
        .body(buffer.into_inner())
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 204);
    let resp = client
        .get(url)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers()["x-coranto-icon"], "custom");
    let image = image::load_from_memory(&resp.bytes().await.unwrap()).unwrap();
    assert_eq!((image.width(), image.height()), (128, 64));
    assert_eq!(
        send_http(addr, "DELETE", &path, &auth, None).await.status,
        204
    );
    assert_eq!(send_http(addr, "GET", &path, &auth, None).await.status, 204);
    handle.shutdown().await.unwrap();
}
