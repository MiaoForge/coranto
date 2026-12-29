use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use coranto_core::{
    CreateSessionRequest, DiffContextResponse, DiffLineKind, ItemDiffResponse, ItemRole,
    ProtocolKind, RangeDiffEntryStatus, RangeDiffResponse, SessionInfo, SetFileViewedRequest,
    SetFileViewedResponse, StateExportDto, TriageState, UnavailableReason, WsServerEvent,
};
use coranto_db::store::{
    upsert_item_tx, upsert_mail_message_tx, upsert_pr_diff_tx, upsert_repository_tx,
};
use coranto_db::{ItemRecord, MailMessageRecord, PrDiffRecord, RepositoryRecord};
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

fn git_run(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn test_config(db_path: std::path::PathBuf) -> DaemonConfig {
    DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        bootstrap_secret: Some("synthetic-diff-secret".to_owned()),
        db_path: Some(db_path),
        static_dir: std::path::PathBuf::from("/nonexistent-coranto-static"),
        ..DaemonConfig::default()
    }
}

/// Builds a temporary local git repo with a base commit and two rerolled series (`v1`, `v2`).
fn build_fixture_git_repo(dir: &Path) -> (String, String, String, String) {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    git_run(dir, &["init", "-b", "main"]);
    git_run(dir, &["config", "user.name", "Coranto Test"]);
    git_run(dir, &["config", "user.email", "test@example.org"]);

    let mut base_lines = Vec::new();
    for i in 1..=25 {
        base_lines.push(format!("line {i}"));
    }
    std::fs::write(dir.join("src.c"), format!("{}\n", base_lines.join("\n"))).expect("write src.c");
    git_run(dir, &["add", "src.c"]);
    git_run(dir, &["commit", "-m", "base"]);
    let base_sha = git_run(dir, &["rev-parse", "HEAD"]);

    // v1 branch: modify lines 12-13.
    git_run(dir, &["checkout", "-b", "v1", &base_sha]);
    let mut v1_lines = base_lines.clone();
    v1_lines[11] = "v1-change-a".to_owned();
    v1_lines[12] = "v1-change-b".to_owned();
    std::fs::write(dir.join("src.c"), format!("{}\n", v1_lines.join("\n"))).expect("write v1");
    git_run(dir, &["add", "src.c"]);
    git_run(dir, &["commit", "-m", "sched: adjust timer"]);
    let v1_sha = git_run(dir, &["rev-parse", "HEAD"]);
    let v1_diff = git_run(dir, &["diff", &base_sha, &v1_sha]);

    // v2 branch: modified first commit + added second commit.
    git_run(dir, &["checkout", "-b", "v2", &base_sha]);
    let mut v2_lines = base_lines;
    v2_lines[11] = "v2-change-a".to_owned();
    v2_lines[12] = "v2-change-b".to_owned();
    std::fs::write(dir.join("src.c"), format!("{}\n", v2_lines.join("\n"))).expect("write v2");
    git_run(dir, &["add", "src.c"]);
    git_run(dir, &["commit", "-m", "sched: adjust timer"]);
    std::fs::write(dir.join("extra.c"), "int extra(void) { return 0; }\n").expect("write extra");
    git_run(dir, &["add", "extra.c"]);
    git_run(dir, &["commit", "-m", "sched: add extra helper"]);
    let v2_sha = git_run(dir, &["rev-parse", "HEAD"]);

    (base_sha, v1_sha, v2_sha, v1_diff)
}

#[tokio::test]
async fn diff_context_range_diff_and_viewed_persistence_end_to_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_dir = dir.path().join("local-repo");
    let (base_sha, v1_sha, v2_sha, v1_diff) = build_fixture_git_repo(&repo_dir);
    let v2_diff = git_run(&repo_dir, &["diff", &base_sha, &v2_sha]);
    let db_path = dir.path().join("coranto.db");

    let handle = start_server(test_config(db_path.clone()))
        .await
        .expect("start 1");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let mut ws = open_ws(addr, &origin, &cookie).await;

    // Seed GitHub repo WITH local_git_path, GitHub repo WITHOUT local_git_path, and ML repo.
    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "example/gh".to_owned(),
            display_name: "GH".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo-gh");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh-nolocal".to_owned(),
            slug: "example/nolocal".to_owned(),
            display_name: "NoLocal".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo-nolocal");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "ML".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(dir.path().join("does-not-exist").display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo-ml");

    // GitHub PR with two stored revisions (v1_sha, v2_sha).
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-item".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Timer PR".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: v2_sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("pr-item");
    upsert_pr_diff_tx(
        &mut tx,
        &PrDiffRecord {
            item_id: "pr-item".to_owned(),
            head_sha: v1_sha.clone(),
            base_sha: base_sha.clone(),
            base_ref: "main".to_owned(),
            raw_diff: format!("{v1_diff}\n"),
            updated_at: 150,
        },
    )
    .await
    .expect("diff v1");
    upsert_pr_diff_tx(
        &mut tx,
        &PrDiffRecord {
            item_id: "pr-item".to_owned(),
            head_sha: v2_sha.clone(),
            base_sha: base_sha.clone(),
            base_ref: "main".to_owned(),
            raw_diff: format!("{v2_diff}\n"),
            updated_at: 200,
        },
    )
    .await
    .expect("diff v2");

    // GitHub PR without local_git_path.
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-nolocal".to_owned(),
            repo_id: "repo-gh-nolocal".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:2".to_owned(),
            role: ItemRole::ToReview,
            title: "NoLocal PR".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: v1_sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr-nolocal");
    upsert_pr_diff_tx(
        &mut tx,
        &PrDiffRecord {
            item_id: "pr-nolocal".to_owned(),
            head_sha: v1_sha.clone(),
            base_sha: base_sha.clone(),
            base_ref: "main".to_owned(),
            raw_diff: format!("{v1_diff}\n"),
            updated_at: 100,
        },
    )
    .await
    .expect("diff nolocal");

    // Multi-patch Mailing List series (cover + patch 1/2 + patch 2/2 + reply to ignore).
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-item".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:demo".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v2 0/2] demo".to_owned(),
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
    .expect("ml-item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "ml-m0".to_owned(),
            item_id: "ml-item".to_owned(),
            message_id: "cover@e".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(0),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 0/2] demo".to_owned(),
            body_text: "Cover letter without diff.".to_owned(),
            raw_headers_json: r#"{"is_reply":false}"#.to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("ml-m0");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "ml-m1".to_owned(),
            item_id: "ml-item".to_owned(),
            message_id: "p1@e".to_owned(),
            in_reply_to: Some("cover@e".to_owned()),
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 1/2] first".to_owned(),
            body_text: "Commit msg\n---\ndiff --git a/a.c b/a.c\nindex 1111111..2222222 100644\n--- a/a.c\n+++ b/a.c\n@@ -1,4 +1,4 @@\n ctx\n-old1\n+new1\n-old2\n+new2\n end\n".to_owned(),
            raw_headers_json: r#"{"is_reply":false}"#.to_owned(),
            sent_at: 101,
            created_at: 101,
        },
    )
    .await
    .expect("ml-m1");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "ml-m2".to_owned(),
            item_id: "ml-item".to_owned(),
            message_id: "p2@e".to_owned(),
            in_reply_to: Some("cover@e".to_owned()),
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(2),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 2/2] second".to_owned(),
            body_text: "diff --git a/b.c b/b.c\nnew file mode 100644\nindex 0000000..3333333\n--- /dev/null\n+++ b/b.c\n@@ -0,0 +1,2 @@\n+line1\n+line2\n".to_owned(),
            raw_headers_json: r#"{"is_reply":false}"#.to_owned(),
            sent_at: 102,
            created_at: 102,
        },
    )
    .await
    .expect("ml-m2");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "ml-reply".to_owned(),
            item_id: "ml-item".to_owned(),
            message_id: "rep@e".to_owned(),
            in_reply_to: Some("p1@e".to_owned()),
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: None,
            patch_total: None,
            from_name: "Reviewer".to_owned(),
            from_addr: "rev@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "Re: [PATCH v2 1/2] first".to_owned(),
            body_text: "> diff --git a/ignored.c b/ignored.c\nLooks good!\n".to_owned(),
            raw_headers_json: r#"{"is_reply":true}"#.to_owned(),
            sent_at: 103,
            created_at: 103,
        },
    )
    .await
    .expect("ml-reply");
    tx.commit().await.expect("commit");

    // 1. Multi-patch Mailing List diff: replies excluded, deletions strictly before additions.
    let ml_diff_resp = send_http(addr, "GET", "/api/v1/items/ml-item/diff", &auth, None).await;
    assert_eq!(ml_diff_resp.status, 200, "{}", ml_diff_resp.body);
    let ml_diff: ItemDiffResponse = serde_json::from_str(&ml_diff_resp.body).expect("ml diff");
    assert_eq!(ml_diff.revision, "v2");
    assert_eq!(ml_diff.files.len(), 2);
    assert_eq!(ml_diff.files[0].display_path, "a.c");
    assert_eq!(ml_diff.files[0].patch_index, Some(1));
    assert_eq!(ml_diff.files[1].display_path, "b.c");
    assert_eq!(ml_diff.files[1].patch_index, Some(2));
    assert_eq!(ml_diff.total_additions, 4);
    assert_eq!(ml_diff.total_deletions, 2);
    let kinds: Vec<DiffLineKind> = ml_diff.files[0].hunks[0]
        .lines
        .iter()
        .map(|l| l.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            DiffLineKind::Context,
            DiffLineKind::Deletion,
            DiffLineKind::Deletion,
            DiffLineKind::Addition,
            DiffLineKind::Addition,
            DiffLineKind::Context,
        ]
    );

    // 2. GitHub PR diff + default latest revision.
    let pr_diff: ItemDiffResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/pr-item/diff", &auth, None)
            .await
            .body,
    )
    .expect("pr diff");
    assert_eq!(pr_diff.revision, v2_sha);
    assert_eq!(pr_diff.available_revisions.len(), 2);
    assert_eq!(pr_diff.files.len(), 2);

    // 3. Context expansion UP and DOWN against local git objects.
    let up_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-item/diff/context?revision={v2_sha}&file_path=src.c&side=new&direction=up&end_line=8&lines=5"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("up ctx");
    assert!(up_ctx.available);
    assert!(up_ctx.has_more);
    assert_eq!(up_ctx.start_line, 4);
    assert_eq!(up_ctx.end_line, 8);
    assert_eq!(up_ctx.lines[0].content, "line 4");
    assert_eq!(up_ctx.lines[4].content, "line 8");

    let down_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-item/diff/context?revision={v2_sha}&file_path=src.c&side=new&direction=down&start_line=22&lines=10"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("down ctx");
    assert!(down_ctx.available);
    assert!(!down_ctx.has_more);
    assert_eq!(down_ctx.start_line, 22);
    assert_eq!(down_ctx.end_line, 25);

    // 4. Graceful non-fatal unavailable responses.
    let unset_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/pr-nolocal/diff/context?file_path=src.c&start_line=1&lines=5",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("unset ctx");
    assert!(!unset_ctx.available);
    assert_eq!(
        unset_ctx.unavailable_reason,
        Some(UnavailableReason::LocalRepoUnset)
    );

    let missing_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-item/diff/context?file_path=a.c&start_line=1&lines=5",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("missing ctx");
    assert!(!missing_ctx.available);
    assert_eq!(
        missing_ctx.unavailable_reason,
        Some(UnavailableReason::LocalRepoMissing)
    );

    // 5. Real `git range-diff` between v1 and v2 stored PR revisions.
    let rd_resp = send_http(
        addr,
        "GET",
        &format!("/api/v1/items/pr-item/range-diff?from_revision={v1_sha}&to_revision={v2_sha}"),
        &auth,
        None,
    )
    .await;
    assert_eq!(rd_resp.status, 200, "{}", rd_resp.body);
    let rd: RangeDiffResponse = serde_json::from_str(&rd_resp.body).expect("range diff");
    assert!(rd.available, "expected available range-diff: {rd:?}");
    assert_eq!(rd.entries.len(), 2);
    assert_eq!(rd.entries[0].status, RangeDiffEntryStatus::Modified);
    assert_eq!(rd.entries[1].status, RangeDiffEntryStatus::Added);

    // Unowned refs must be rejected without invoking git range-diff.
    let unowned_rd = send_http(
        addr,
        "GET",
        "/api/v1/items/pr-item/range-diff?from_revision=deadbeef0000&to_revision=cafebabe0000&from_base=11111111&to_base=22222222",
        &auth,
        None,
    )
    .await;
    assert_eq!(unowned_rd.status, 400, "{}", unowned_rd.body);
    assert!(unowned_rd.body.contains("revision_not_in_item"));

    // Non-blocking #8: upward expansion starting past EOF reports has_more=false.
    let past_eof_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-item/diff/context?revision={v2_sha}&file_path=src.c&side=new&direction=up&end_line=999&lines=5"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("past eof ctx");
    assert!(past_eof_ctx.available);
    assert!(past_eof_ctx.lines.is_empty());
    assert!(!past_eof_ctx.has_more);

    // Blocking #2: unstored revision or unpatched file/directory must be rejected.
    for unstored in [
        "/api/v1/items/pr-item/diff/context?revision=HEAD&file_path=src.c&start_line=1",
        &format!(
            "/api/v1/items/pr-item/diff/context?revision={v2_sha}&file_path=README.md&start_line=1"
        ),
        &format!(
            "/api/v1/items/pr-item/diff/context?revision={v2_sha}&file_path=crates&start_line=1"
        ),
    ] {
        assert_eq!(
            send_http(addr, "GET", unstored, &auth, None).await.status,
            404,
            "expected 404 for `{unstored}`"
        );
    }

    // Blocking #2: old side on added file returns SideUnavailable.
    let added_old: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-item/diff/context?revision={v2_sha}&file_path=extra.c&side=old&start_line=1"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("added old");
    assert!(!added_old.available);
    assert_eq!(
        added_old.unavailable_reason,
        Some(UnavailableReason::SideUnavailable)
    );

    // Blocking #3: typo / non-canonical mail revisions return 404 on diff and viewed.
    for bad_rev in ["typo", "V2", "v02"] {
        assert_eq!(
            send_http(
                addr,
                "GET",
                &format!("/api/v1/items/ml-item/diff?revision={bad_rev}"),
                &auth,
                None,
            )
            .await
            .status,
            404,
            "must reject non-canonical/unknown revision `{bad_rev}`"
        );
        assert_eq!(
            send_http(
                addr,
                "PUT",
                "/api/v1/items/ml-item/viewed",
                &mut_auth,
                Some(&format!(
                    r#"{{"revision":"{bad_rev}","file_path":"a.c","viewed":true}}"#
                )),
            )
            .await
            .status,
            404
        );
    }
    // Unknown file_path in valid revision must be rejected without persisting.
    assert_eq!(
        send_http(
            addr,
            "PUT",
            "/api/v1/items/ml-item/viewed",
            &mut_auth,
            Some(r#"{"revision":"v2","file_path":"ghost.c","viewed":true}"#),
        )
        .await
        .status,
        404
    );
    assert!(handle
        .db()
        .list_file_viewed_states("ml-item", "v2")
        .await
        .expect("viewed list")
        .is_empty());

    // Option/ref/path injection must be rejected with 400.
    for bad in [
        "/api/v1/items/pr-item/range-diff?from_revision=-x&to_revision=HEAD",
        "/api/v1/items/pr-item/range-diff?from_revision=--exec=id&to_revision=HEAD",
        "/api/v1/items/pr-item/range-diff?from_revision=../main&to_revision=HEAD",
        "/api/v1/items/pr-item/diff/context?file_path=../etc/passwd&start_line=1",
        "/api/v1/items/pr-item/diff/context?file_path=/etc/passwd&start_line=1",
    ] {
        let r = send_http(addr, "GET", bad, &auth, None).await;
        assert_eq!(r.status, 400, "must reject `{bad}` (got {})", r.status);
    }

    // 6. Per-file Viewed persistence, WS broadcast, revision isolation, and restart survival.
    let viewed_resp = send_http(
        addr,
        "PUT",
        "/api/v1/items/pr-item/viewed",
        &mut_auth,
        Some(
            &serde_json::to_string(&SetFileViewedRequest {
                revision: v1_sha.clone(),
                file_path: "src.c".to_owned(),
                viewed: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(viewed_resp.status, 200, "{}", viewed_resp.body);
    let vr: SetFileViewedResponse = serde_json::from_str(&viewed_resp.body).expect("vr");
    assert!(vr.viewed);
    assert!(matches!(
        next_ws_event(&mut ws).await,
        WsServerEvent::FileViewedUpdated {
            viewed: true,
            ref revision,
            ..
        } if revision == &v1_sha
    ));

    // v1 shows viewed=true, v2 remains viewed=false (strict revision isolation).
    let d_v1: ItemDiffResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!("/api/v1/items/pr-item/diff?revision={v1_sha}"),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("d v1");
    assert_eq!(d_v1.viewed_count, 1);
    assert!(d_v1.files[0].viewed);

    let d_v2: ItemDiffResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!("/api/v1/items/pr-item/diff?revision={v2_sha}"),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("d v2");
    assert_eq!(d_v2.viewed_count, 0);
    assert!(!d_v2.files.iter().any(|f| f.viewed));

    // Restart daemon and confirm Viewed state survived in diff and export.
    drop(ws);
    handle.shutdown().await.expect("shutdown 1");
    let handle2 = start_server(test_config(db_path)).await.expect("start 2");
    let (_o2, cookie2, _c2) = login(&handle2).await;
    let auth2 = [("Cookie", cookie2.as_str())];

    let d_v1_after: ItemDiffResponse = serde_json::from_str(
        &send_http(
            handle2.addr(),
            "GET",
            &format!("/api/v1/items/pr-item/diff?revision={v1_sha}"),
            &auth2,
            None,
        )
        .await
        .body,
    )
    .expect("d v1 after");
    assert_eq!(d_v1_after.viewed_count, 1);

    let export: StateExportDto = serde_json::from_str(
        &send_http(handle2.addr(), "GET", "/api/v1/export", &auth2, None)
            .await
            .body,
    )
    .expect("export");
    assert_eq!(export.viewed_files.len(), 1);
    assert_eq!(export.viewed_files[0].revision, v1_sha);

    handle2.shutdown().await.expect("shutdown 2");
}

#[tokio::test]
async fn diff_endpoints_enforce_auth_origin_and_csrf() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handle = start_server(test_config(dir.path().join("coranto.db")))
        .await
        .expect("start");
    let addr = handle.addr();
    let (origin, cookie, _csrf) = login(&handle).await;

    for path in [
        "/api/v1/items/x/diff",
        "/api/v1/items/x/diff/context?file_path=a.c&start_line=1",
        "/api/v1/items/x/range-diff?from_revision=a&to_revision=b",
    ] {
        assert_eq!(
            send_http(addr, "GET", path, &[], None).await.status,
            401,
            "expected 401 for {path}"
        );
    }

    let body = r#"{"revision":"v1","file_path":"a.c","viewed":true}"#;
    assert_eq!(
        send_http(
            addr,
            "PUT",
            "/api/v1/items/x/viewed",
            &[("Cookie", &cookie)],
            Some(body)
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(
            addr,
            "PUT",
            "/api/v1/items/x/viewed",
            &[("Origin", "http://evil.example"), ("Cookie", &cookie)],
            Some(body)
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send_http(
            addr,
            "PUT",
            "/api/v1/items/x/viewed",
            &[("Origin", &origin), ("Cookie", &cookie)],
            Some(body)
        )
        .await
        .status,
        403
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn partial_clone_no_lazy_fetch_merge_base_disambiguation_utf8_and_mail_tags() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_dir = dir.path().join("adv-repo");
    std::fs::create_dir_all(&repo_dir).expect("mkdir");
    git_run(&repo_dir, &["init", "-b", "main"]);
    git_run(&repo_dir, &["config", "user.name", "Coranto Test"]);
    git_run(&repo_dir, &["config", "user.email", "test@example.org"]);

    // Base commit with src.c (A) and Chinese+space filename.
    std::fs::create_dir_all(repo_dir.join("docs")).expect("mkdir docs");
    std::fs::write(repo_dir.join("src.c"), "alpha\nbeta\ngamma\n").expect("write src A");
    let utf8_rel = "docs/测试 文件.md";
    std::fs::write(repo_dir.join(utf8_rel), "doc line 1\ndoc line 2\n").expect("write utf8");
    git_run(&repo_dir, &["add", "."]);
    git_run(&repo_dir, &["commit", "-m", "base"]);
    let merge_base = git_run(&repo_dir, &["rev-parse", "HEAD"]);
    let blob_a = git_run(&repo_dir, &["rev-parse", "HEAD:src.c"]);

    // Add unrelated release tags `v2` and `v3` to confirm mail labels never hit them.
    git_run(&repo_dir, &["tag", "v2", &merge_base]);

    // Advance `main` past merge_base with divergent src.c content.
    std::fs::write(repo_dir.join("src.c"), "DIVERGED\nBASE\nTIP\n").expect("write div");
    git_run(&repo_dir, &["add", "src.c"]);
    git_run(&repo_dir, &["commit", "-m", "main advanced"]);
    let advanced_base = git_run(&repo_dir, &["rev-parse", "HEAD"]);
    git_run(&repo_dir, &["tag", "v3", &advanced_base]);

    // PR branch from merge_base modifying src.c (A->B) and utf8 file.
    git_run(&repo_dir, &["checkout", "-b", "pr", &merge_base]);
    std::fs::write(repo_dir.join("src.c"), "alpha\nbeta-B\ngamma\n").expect("write src B");
    std::fs::write(repo_dir.join(utf8_rel), "doc line 1\ndoc updated\n").expect("write utf8 2");
    git_run(&repo_dir, &["add", "."]);
    git_run(&repo_dir, &["commit", "-m", "patch 1: A->B"]);
    let p1_sha = git_run(&repo_dir, &["rev-parse", "HEAD"]);
    let blob_b = git_run(&repo_dir, &["rev-parse", "HEAD:src.c"]);

    // Second patch modifying src.c (B->C) for multi-patch disambiguation test.
    std::fs::write(repo_dir.join("src.c"), "alpha\nbeta-C\ngamma\n").expect("write src C");
    git_run(&repo_dir, &["add", "src.c"]);
    git_run(&repo_dir, &["commit", "-m", "patch 2: B->C"]);
    let blob_c = git_run(&repo_dir, &["rev-parse", "HEAD:src.c"]);

    // Raw diff for PR WITHOUT `index` lines so `old` side MUST resolve via merge-base!
    let pr_diff_no_index = git_run(&repo_dir, &["diff", &merge_base, &p1_sha])
        .lines()
        .filter(|l| !l.starts_with("index "))
        .collect::<Vec<_>>()
        .join("\n");

    // Configure a real local bare promisor remote whose upload-pack writes a marker if invoked.
    let promisor_bare = dir.path().join("promisor.git");
    git_run(
        dir.path(),
        &["init", "--bare", promisor_bare.to_str().expect("utf8 path")],
    );
    let marker = dir.path().join("lazy-fetch-called");
    #[cfg(unix)]
    let uploadpack_path = {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.path().join("fail-upload-pack.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho hit > \"{}\"\nexit 1\n", marker.display()),
        )
        .expect("write uploadpack");
        let mut perms = std::fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).expect("chmod");
        script
    };
    git_run(
        &repo_dir,
        &[
            "remote",
            "add",
            "origin",
            promisor_bare.to_str().expect("utf8 path"),
        ],
    );
    git_run(&repo_dir, &["config", "remote.origin.promisor", "true"]);
    git_run(
        &repo_dir,
        &["config", "remote.origin.partialclonefilter", "blob:none"],
    );
    #[cfg(unix)]
    git_run(
        &repo_dir,
        &[
            "config",
            "remote.origin.uploadpack",
            uploadpack_path.to_str().expect("utf8 path"),
        ],
    );

    let handle = start_server(test_config(dir.path().join("adv.db")))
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

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "r-adv".to_owned(),
            slug: "example/adv".to_owned(),
            display_name: "Adv".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo adv");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "r-ml-adv".to_owned(),
            slug: "linux/adv".to_owned(),
            display_name: "ML Adv".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo ml adv");

    // PR with diverged base_sha tip and NO index OIDs.
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-adv".to_owned(),
            repo_id: "r-adv".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:9".to_owned(),
            role: ItemRole::ToReview,
            title: "Adv PR".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: p1_sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr adv");
    upsert_pr_diff_tx(
        &mut tx,
        &PrDiffRecord {
            item_id: "pr-adv".to_owned(),
            head_sha: p1_sha.clone(),
            base_sha: advanced_base.clone(),
            base_ref: "main".to_owned(),
            raw_diff: format!("{pr_diff_no_index}\n"),
            updated_at: 100,
        },
    )
    .await
    .expect("pr adv diff");

    // PR pointing to missing commit & blob OIDs (verifies GIT_NO_LAZY_FETCH=1).
    let missing_head_sha = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned();
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-missing-blob".to_owned(),
            repo_id: "r-adv".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:10".to_owned(),
            role: ItemRole::ToReview,
            title: "Missing Blob PR".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: missing_head_sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("pr missing");
    upsert_pr_diff_tx(
        &mut tx,
        &PrDiffRecord {
            item_id: "pr-missing-blob".to_owned(),
            head_sha: missing_head_sha.clone(),
            base_sha: merge_base.clone(),
            base_ref: "main".to_owned(),
            raw_diff: "diff --git a/src.c b/src.c\nindex 0123456789abcdef..fedcba9876543210 100644\n--- a/src.c\n+++ b/src.c\n@@ -1 +1 @@\n-x\n+y\n".to_owned(),
            updated_at: 100,
        },
    )
    .await
    .expect("pr missing diff");

    // 2-patch ML series both touching `src.c`: patch 1 (blob_a->blob_b), patch 2 (blob_b->blob_c).
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-multi".to_owned(),
            repo_id: "r-ml-adv".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:multi".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v2 0/2] multi".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml multi");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "mm-1".to_owned(),
            item_id: "ml-multi".to_owned(),
            message_id: "p1@multi".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 1/2] A to B".to_owned(),
            body_text: format!(
                "diff --git a/src.c b/src.c\nindex {}..{} 100644\n--- a/src.c\n+++ b/src.c\n@@ -1,3 +1,3 @@\n alpha\n-beta\n+beta-B\n gamma\n",
                &blob_a[..12],
                &blob_b[..12]
            ),
            raw_headers_json: r#"{"is_reply":false}"#.to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("mm-1");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "mm-2".to_owned(),
            item_id: "ml-multi".to_owned(),
            message_id: "p2@multi".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(2),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 2/2] B to C".to_owned(),
            body_text: format!(
                "diff --git a/src.c b/src.c\nindex {}..{} 100644\n--- a/src.c\n+++ b/src.c\n@@ -1,3 +1,3 @@\n alpha\n-beta-B\n+beta-C\n gamma\n",
                &blob_b[..12],
                &blob_c[..12]
            ),
            raw_headers_json: r#"{"is_reply":false}"#.to_owned(),
            sent_at: 101,
            created_at: 101,
        },
    )
    .await
    .expect("mm-2");
    tx.commit().await.expect("commit");

    // 1. Old-side context on diverged base_sha reads merge-base (`alpha/beta/gamma`), NOT `DIVERGED`.
    let old_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-adv/diff/context?revision={p1_sha}&file_path=src.c&side=old&start_line=1&end_line=3"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("old ctx");
    assert!(old_ctx.available);
    assert_eq!(old_ctx.lines[0].content, "alpha");
    assert_eq!(old_ctx.lines[1].content, "beta");

    // 2. UTF-8 + space filename end-to-end across diff, context, and PUT /viewed.
    let pr_adv_diff: ItemDiffResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/pr-adv/diff", &auth, None)
            .await
            .body,
    )
    .expect("pr adv diff");
    assert!(
        pr_adv_diff.files.iter().any(|f| f.display_path == utf8_rel),
        "expected `{utf8_rel}` in {:?}",
        pr_adv_diff
            .files
            .iter()
            .map(|f| &f.display_path)
            .collect::<Vec<_>>()
    );
    let encoded_utf8 = "docs/%E6%B5%8B%E8%AF%95%20%E6%96%87%E4%BB%B6.md";
    let utf8_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-adv/diff/context?revision={p1_sha}&file_path={encoded_utf8}&side=new&start_line=1&end_line=2"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("utf8 ctx");
    assert!(utf8_ctx.available);
    assert_eq!(utf8_ctx.lines[1].content, "doc updated");

    let utf8_viewed = send_http(
        addr,
        "PUT",
        "/api/v1/items/pr-adv/viewed",
        &mut_auth,
        Some(
            &serde_json::to_string(&SetFileViewedRequest {
                revision: p1_sha.clone(),
                file_path: utf8_rel.to_owned(),
                viewed: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(utf8_viewed.status, 200, "{}", utf8_viewed.body);

    // 3. Partial-clone promisor remote is NEVER fetched (GIT_NO_LAZY_FETCH=1).
    let missing_blob_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-missing-blob/diff/context?revision={missing_head_sha}&file_path=src.c&side=new&start_line=1"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("missing blob ctx");
    assert!(
        !missing_blob_ctx.available,
        "expected unavailable response for missing blob/commit: {missing_blob_ctx:?}"
    );
    assert_eq!(
        missing_blob_ctx.unavailable_reason,
        Some(UnavailableReason::MissingGitObjects)
    );
    assert!(!marker.exists(), "lazy fetch must never be triggered");

    // 3b. PR owning missing commit SHAs returns non-fatal MissingGitObjects.
    let missing_rd: RangeDiffResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            &format!(
                "/api/v1/items/pr-missing-blob/range-diff?from_revision={missing_head_sha}&to_revision={missing_head_sha}"
            ),
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("missing rd");
    assert!(!missing_rd.available);
    assert_eq!(
        missing_rd.unavailable_reason,
        Some(UnavailableReason::MissingGitObjects)
    );
    assert!(!marker.exists(), "lazy fetch must never be triggered");

    // 4. Multi-patch mail disambiguation: omitted selector -> 400; patch_index=1 vs 2 -> distinct blobs.
    let ambig = send_http(
        addr,
        "GET",
        "/api/v1/items/ml-multi/diff/context?revision=v2&file_path=src.c&side=new&start_line=1&end_line=3",
        &auth,
        None,
    )
    .await;
    assert_eq!(ambig.status, 400);

    let p1_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-multi/diff/context?revision=v2&file_path=src.c&patch_index=1&side=new&start_line=1&end_line=3",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("p1 ctx");
    assert_eq!(p1_ctx.lines[1].content, "beta-B");

    let p2_ctx: DiffContextResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-multi/diff/context?revision=v2&file_path=src.c&message_id=p2@multi&side=new&start_line=1&end_line=3",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("p2 ctx");
    assert_eq!(p2_ctx.lines[1].content, "beta-C");

    // 5. Mail revision labels `v2`/`v3` NEVER collide with unrelated git tags `v2`/`v3`.
    let mail_rd: RangeDiffResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-multi/range-diff?from_revision=v2&to_revision=v3",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("mail range diff");
    assert!(!mail_rd.available);
    assert_eq!(
        mail_rd.unavailable_reason,
        Some(UnavailableReason::MissingRangeMetadata)
    );

    // 6. Mail item with stored v2 & v3 patches, cover letter diff snippet, and v4 reply:
    //    - available_revisions excludes reply-only v4
    //    - diff files exclude 0/N cover letter snippet
    //    - range-diff compares v2 vs v3 offline (Equal, Modified, Removed, Added)
    //    - arbitrary raw git refs are rejected
    let mut tx = handle.db().begin().await.expect("begin ml rd");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-rd".to_owned(),
            repo_id: "r-ml-adv".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:ml-rd".to_owned(),
            role: ItemRole::ToReview,
            title: "[PATCH v3 0/3] demo".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v3".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 300,
        },
    )
    .await
    .expect("ml-rd item");
    let ml_msgs = [
        (
            "ml-rd-v2-0",
            2,
            Some(0),
            Some(3),
            "[PATCH v2 0/3] demo",
            "Cover example:\ndiff --git a/cover-leak.c b/cover-leak.c\n--- a/cover-leak.c\n+++ b/cover-leak.c\n@@ -1 +1 @@\n-a\n+b\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":true}"#,
            100,
        ),
        (
            "ml-rd-v2-1",
            2,
            Some(1),
            Some(3),
            "[PATCH v2 1/3] keep unchanged",
            "diff --git a/keep.c b/keep.c\nindex 1111111..2222222 100644\n--- a/keep.c\n+++ b/keep.c\n@@ -1 +1 @@\n-k1\n+k2\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":false}"#,
            101,
        ),
        (
            "ml-rd-v2-2",
            2,
            Some(2),
            Some(3),
            "[PATCH v2 2/3] modify me",
            "diff --git a/mod.c b/mod.c\nindex 1111111..3333333 100644\n--- a/mod.c\n+++ b/mod.c\n@@ -1 +1 @@\n-m0\n+m1\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":false}"#,
            102,
        ),
        (
            "ml-rd-v2-3",
            2,
            Some(3),
            Some(3),
            "[PATCH v2 3/3] drop me",
            "diff --git a/drop.c b/drop.c\nindex 1111111..4444444 100644\n--- a/drop.c\n+++ b/drop.c\n@@ -1 +1 @@\n-d0\n+d1\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":false}"#,
            103,
        ),
        (
            "ml-rd-v3-1",
            3,
            Some(1),
            Some(3),
            "[PATCH v3 1/3] keep unchanged",
            "diff --git a/keep.c b/keep.c\nindex 9999999..8888888 100644\n--- a/keep.c\n+++ b/keep.c\n@@ -5 +5 @@\n-k1\n+k2\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":false}"#,
            201,
        ),
        (
            "ml-rd-v3-2",
            3,
            Some(2),
            Some(3),
            "[PATCH v3 2/3] modify me",
            "diff --git a/mod.c b/mod.c\nindex 1111111..5555555 100644\n--- a/mod.c\n+++ b/mod.c\n@@ -1 +1 @@\n-m0\n+m2\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":false}"#,
            202,
        ),
        (
            "ml-rd-v3-3",
            3,
            Some(3),
            Some(3),
            "[PATCH v3 3/3] add me",
            "diff --git a/add.c b/add.c\nnew file mode 100644\nindex 0000000..6666666\n--- /dev/null\n+++ b/add.c\n@@ -0,0 +1 @@\n+new\n",
            r#"{"is_reply":false,"has_patch_tag":true,"is_cover_letter":false}"#,
            203,
        ),
        (
            "ml-rd-reply-v4",
            4,
            Some(1),
            Some(3),
            "Re: [PATCH v4 1/3] keep unchanged",
            "Waiting for v4!\n",
            r#"{"is_reply":true,"has_patch_tag":true,"is_cover_letter":false}"#,
            300,
        ),
    ];
    for (id, ver, idx, total, subj, body, hdr, ts) in ml_msgs {
        upsert_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: id.to_owned(),
                item_id: "ml-rd".to_owned(),
                message_id: format!("{id}@example.org"),
                in_reply_to: None,
                references_json: "[]".to_owned(),
                series_version: Some(ver),
                patch_index: idx,
                patch_total: total,
                from_name: "Ada".to_owned(),
                from_addr: "ada@example.org".to_owned(),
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
        .expect("insert ml msg");
    }
    tx.commit().await.expect("commit ml rd");

    let diff_v2: ItemDiffResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-rd/diff?revision=v2",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("diff v2");
    assert_eq!(diff_v2.available_revisions, vec!["v2", "v3"]);
    assert!(
        !diff_v2
            .files
            .iter()
            .any(|f| f.display_path == "cover-leak.c"),
        "cover letter diff snippet must not leak into ItemDiffResponse.files"
    );
    assert_eq!(diff_v2.files.len(), 3);

    let ml_rd_ok: RangeDiffResponse = serde_json::from_str(
        &send_http(
            addr,
            "GET",
            "/api/v1/items/ml-rd/range-diff?from_revision=v2&to_revision=v3",
            &auth,
            None,
        )
        .await
        .body,
    )
    .expect("ml range diff ok");
    assert!(
        ml_rd_ok.available,
        "expected available ml range-diff: {ml_rd_ok:?}"
    );
    assert_eq!(ml_rd_ok.entries.len(), 4);
    assert_eq!(ml_rd_ok.entries[0].status, RangeDiffEntryStatus::Equal);
    assert_eq!(ml_rd_ok.entries[0].title, "keep unchanged");
    assert_eq!(ml_rd_ok.entries[1].status, RangeDiffEntryStatus::Modified);
    assert_eq!(ml_rd_ok.entries[1].title, "modify me");
    assert!(ml_rd_ok.entries[1].raw_diff.contains("+m2"));
    assert_eq!(ml_rd_ok.entries[2].status, RangeDiffEntryStatus::Added);
    assert_eq!(ml_rd_ok.entries[2].title, "add me");
    assert_eq!(ml_rd_ok.entries[3].status, RangeDiffEntryStatus::Removed);
    assert_eq!(ml_rd_ok.entries[3].title, "drop me");

    // Default adjacent revisions (omitted params) also compare v2 vs v3.
    let ml_rd_default: RangeDiffResponse = serde_json::from_str(
        &send_http(addr, "GET", "/api/v1/items/ml-rd/range-diff", &auth, None)
            .await
            .body,
    )
    .expect("ml range diff default");
    assert!(ml_rd_default.available);
    assert_eq!(ml_rd_default.from_revision, "v2");
    assert_eq!(ml_rd_default.to_revision, "v3");

    // Unowned raw git refs passed to mailing list range-diff must be rejected.
    let ml_bad_override = send_http(
        addr,
        "GET",
        &format!(
            "/api/v1/items/ml-rd/range-diff?from_revision=v2&to_revision=v3&from_base={merge_base}&from_head={p1_sha}&to_base={merge_base}&to_head={advanced_base}"
        ),
        &auth,
        None,
    )
    .await;
    assert_eq!(ml_bad_override.status, 400, "{}", ml_bad_override.body);
    assert!(ml_bad_override.body.contains("revision_not_in_item"));

    handle.shutdown().await.expect("shutdown");
}
