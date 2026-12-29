use std::path::Path;
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_core::{
    CreateRepositoryRequest, CreateSessionRequest, CreateSubscriptionRequest, InboxListResponse,
    ItemRole, PrChecksState, ProtocolKind, RepositoryDto, SessionInfo, SubscriptionKind,
    SyncRunResultDto, SyncStatus, UpdateItemRoleRequest,
};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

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

async fn send_http(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, Option<String>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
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
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = text.split_once("\r\n\r\n").expect("http sep");
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let mut set_cookie = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("set-cookie") {
                set_cookie = Some(v.split(';').next().unwrap_or("").trim().to_owned());
            }
        }
    }
    (status, body_part.to_owned(), set_cookie)
}

async fn login(handle: &DaemonHandle) -> (String, String, String) {
    let origin = format!("http://{}", handle.addr());
    let payload = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
    })
    .expect("json");
    let (status, body, cookie) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/auth/session",
        &[("Origin", origin.as_str())],
        Some(&payload),
    )
    .await;
    assert_eq!(status, 200, "login body: {body}");
    let info: SessionInfo = serde_json::from_str(&body).expect("session info");
    (origin, cookie.expect("cookie"), info.csrf_token)
}

#[tokio::test]
#[cfg(unix)]
async fn auto_discovers_github_pr_queues_without_manual_subscriptions_and_supports_additive_rules()
{
    let dir = tempfile::tempdir().expect("tempdir");
    let fetch_log = dir.path().join("fetch.log");
    let mock_gh = dir.path().join("mock-gh-auto");

    let script = r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  case "$*" in
    *"--author @me"*)
      echo '[{"number":10,"title":"My authored PR","state":"OPEN","isDraft":true,"author":{"login":"me-user"},"updatedAt":"2026-12-29T01:00:00Z"}]'
      exit 0
      ;;
    *"review-requested:@me"*)
      echo '[{"number":20,"title":"Needs my review","state":"OPEN","isDraft":false,"author":{"login":"alice"},"updatedAt":"2026-12-29T02:00:00Z"}]'
      exit 0
      ;;
    *)
      echo '[]'
      exit 0
      ;;
  esac
fi
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo "diff --git a/file.rs b/file.rs"
  exit 0
fi
case "$*" in
  *CorantoPrSnapshot*)
    case "$*" in
      *number=10*) echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b10","headRefOid":"h10"}}}}' ;;
      *number=20*) echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b20","headRefOid":"h20"}}}}' ;;
      *number=30*) echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b30","headRefOid":"h30"}}}}' ;;
    esac
    exit 0
    ;;
  *number=10*)
    echo '10' >> '__LOG__'
    cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":10,"title":"My authored PR","body":"authored body","state":"OPEN","isDraft":true,"baseRefName":"main","baseRefOid":"b10","headRefName":"feat/mine","headRefOid":"h10","mergeable":"CONFLICTING","reviewDecision":"CHANGES_REQUESTED","additions":88,"deletions":12,"labels":{"nodes":[{"name":"backend"},{"name":"wip"}]},"reviewRequests":{"nodes":[]},"createdAt":"2026-12-29T00:00:00Z","updatedAt":"2026-12-29T01:00:00Z","author":{"login":"me-user","name":"Me"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"rv-1","databaseId":1,"author":{"login":"bob"},"body":"lgtm","state":"APPROVED","submittedAt":"2026-12-29T00:10:00Z","createdAt":"2026-12-29T00:10:00Z","updatedAt":"2026-12-29T00:10:00Z","commit":{"oid":"h10"},"url":null},{"id":"rv-2","databaseId":2,"author":{"login":"bob"},"body":"comment only","state":"COMMENTED","submittedAt":"2026-12-29T00:20:00Z","createdAt":"2026-12-29T00:20:00Z","updatedAt":"2026-12-29T00:20:00Z","commit":{"oid":"h10"},"url":null},{"id":"rv-3","databaseId":3,"author":{"login":"carol"},"body":"old approve","state":"APPROVED","submittedAt":"2026-12-29T00:15:00Z","createdAt":"2026-12-29T00:15:00Z","updatedAt":"2026-12-29T00:15:00Z","commit":{"oid":"h10"},"url":null},{"id":"rv-4","databaseId":4,"author":{"login":"carol"},"body":"needs fix","state":"CHANGES_REQUESTED","submittedAt":"2026-12-29T00:25:00Z","createdAt":"2026-12-29T00:25:00Z","updatedAt":"2026-12-29T00:25:00Z","commit":{"oid":"h10"},"url":null}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"c1","name":"build","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":null,"startedAt":"2026-12-29T00:01:00Z","completedAt":"2026-12-29T00:02:00Z"},{"__typename":"CheckRun","id":"c2","name":"lint","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":null,"startedAt":"2026-12-29T00:01:00Z","completedAt":"2026-12-29T00:03:00Z"}]}}}}]}}}}}
JSON
    ;;
  *number=20*)
    echo '20' >> '__LOG__'
    cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":20,"title":"Needs my review","body":"review body","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b20","headRefName":"feat/review","headRefOid":"h20","mergeable":"MERGEABLE","reviewDecision":"REVIEW_REQUIRED","additions":25,"deletions":4,"labels":{"nodes":[{"name":"bug"}]},"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"User","login":"me-user"}}]},"createdAt":"2026-12-29T00:00:00Z","updatedAt":"2026-12-29T02:00:00Z","author":{"login":"alice","name":"Alice"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"rv-20","databaseId":20,"author":{"login":"dave"},"body":"looks good","state":"APPROVED","submittedAt":"2026-12-29T01:30:00Z","createdAt":"2026-12-29T01:30:00Z","updatedAt":"2026-12-29T01:30:00Z","commit":{"oid":"h20"},"url":null}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"c20","name":"ci","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":null,"startedAt":"2026-12-29T01:00:00Z","completedAt":"2026-12-29T01:05:00Z"}]}}}}]}}}}}
JSON
    ;;
  *number=30*)
    echo '30' >> '__LOG__'
    cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":30,"title":"Manual PR","body":"manual body","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b30","headRefName":"feat/manual","headRefOid":"h30","mergeable":"MERGEABLE","reviewDecision":null,"additions":7,"deletions":2,"labels":{"nodes":[{"name":"manual"}]},"reviewRequests":{"nodes":[]},"createdAt":"2026-12-29T00:00:00Z","updatedAt":"2026-12-29T03:00:00Z","author":{"login":"zoe","name":"Zoe"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"c30","name":"ci","status":"IN_PROGRESS","conclusion":null,"detailsUrl":null,"startedAt":"2026-12-29T02:55:00Z","completedAt":null}]}}}}]}}}}}
JSON
    ;;
  *)
    exit 2
    ;;
esac
"#
    .replace("__LOG__", &fetch_log.display().to_string());
    write_exec_script(&mock_gh, &script);

    let cfg = DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(dir.path().join("auto.db")),
        gh_bin: mock_gh,
        static_dir: dir.path().join("no-dist"),
        ..DaemonConfig::default()
    };
    let handle = start_server(cfg).await.expect("start server");
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let auth = [("Cookie", cookie.as_str())];
    let mut_auth = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];

    // Add a GitHub PR repository with ZERO manual subscriptions.
    let (status, repo_body, _) = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &mut_auth,
        Some(
            &serde_json::to_string(&CreateRepositoryRequest {
                slug: "acme/coranto".to_owned(),
                display_name: "Coranto".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: Some(0),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, 201, "create repo body: {repo_body}");
    let repo: RepositoryDto = serde_json::from_str(&repo_body).expect("repo dto");

    // Sync immediately with 0 manual subscriptions.
    let (status, sync_body, _) = send_http(
        addr,
        "POST",
        &format!("/api/v1/repos/{}/sync", repo.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(status, 200, "sync body: {sync_body}");
    let sync_res: SyncRunResultDto = serde_json::from_str(&sync_body).expect("sync dto");
    assert_eq!(sync_res.status, SyncStatus::Succeeded);
    assert_eq!(sync_res.items_touched, 2);

    // Check Authored queue contains PR #10 with full metadata & accurate distinct latest approval_count = 1 (bob stayed APPROVED despite COMMENTED; carol changed to CHANGES_REQUESTED).
    let (status, authored_body, _) = send_http(
        addr,
        "GET",
        "/api/v1/inbox?view=authored&triage=active",
        &auth,
        None,
    )
    .await;
    assert_eq!(status, 200);
    let authored: InboxListResponse = serde_json::from_str(&authored_body).expect("authored");
    assert_eq!(authored.total, 1);
    let pr10 = &authored.items[0];
    assert_eq!(pr10.pr_number, Some(10));
    assert_eq!(pr10.role, ItemRole::Authored);
    assert_eq!(pr10.is_draft, Some(true));
    assert_eq!(pr10.has_conflicts, Some(true));
    assert_eq!(pr10.review_decision.as_deref(), Some("CHANGES_REQUESTED"));
    assert_eq!(pr10.additions, Some(88));
    assert_eq!(pr10.deletions, Some(12));
    assert_eq!(
        pr10.labels.as_deref(),
        Some(&["backend".to_owned(), "wip".to_owned()][..])
    );
    assert_eq!(pr10.approval_count, Some(1));
    assert_eq!(pr10.review_requested_for_me, Some(false));
    assert_eq!(pr10.checks_state, Some(PrChecksState::Failing));
    assert_eq!(pr10.checks_passed, Some(1));
    assert_eq!(pr10.checks_total, Some(2));

    // Check ToReview queue contains PR #20 tagged review_requested_for_me = true.
    let (status, review_body, _) = send_http(
        addr,
        "GET",
        "/api/v1/inbox?view=to_review&triage=active",
        &auth,
        None,
    )
    .await;
    assert_eq!(status, 200);
    let to_review: InboxListResponse = serde_json::from_str(&review_body).expect("to_review");
    assert_eq!(to_review.total, 1);
    let pr20 = &to_review.items[0];
    assert_eq!(pr20.pr_number, Some(20));
    assert_eq!(pr20.role, ItemRole::ToReview);
    assert_eq!(pr20.is_draft, Some(false));
    assert_eq!(pr20.has_conflicts, Some(false));
    assert_eq!(pr20.review_decision.as_deref(), Some("REVIEW_REQUIRED"));
    assert_eq!(pr20.additions, Some(25));
    assert_eq!(pr20.deletions, Some(4));
    assert_eq!(pr20.labels.as_deref(), Some(&["bug".to_owned()][..]));
    assert_eq!(pr20.approval_count, Some(1));
    assert_eq!(pr20.review_requested_for_me, Some(true));
    assert_eq!(pr20.checks_state, Some(PrChecksState::Passing));
    assert_eq!(pr20.checks_passed, Some(1));
    assert_eq!(pr20.checks_total, Some(1));

    // Override PR #20 role to Watching manually; subsequent re-sync must respect override.
    let (status, role_body, _) = send_http(
        addr,
        "PATCH",
        &format!("/api/v1/items/{}/role", pr20.id),
        &mut_auth,
        Some(
            &serde_json::to_string(&UpdateItemRoleRequest {
                role: ItemRole::Watching,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(status, 200, "role body: {role_body}");

    // Add manual github_pr_number subscriptions for #20 (duplicate) and #30 (additive).
    for num in ["20", "30"] {
        let (status, sub_body, _) = send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: repo.id.clone(),
                    kind: SubscriptionKind::GithubPrNumber,
                    query: num.to_owned(),
                    enabled: true,
                })
                .expect("json"),
            ),
        )
        .await;
        assert_eq!(status, 201, "sub body: {sub_body}");
    }

    // Clear fetch log and re-sync: PR #20 must NOT be double-fetched, PR #30 IS fetched additively.
    std::fs::write(&fetch_log, "").expect("clear log");
    let (status, sync2_body, _) = send_http(
        addr,
        "POST",
        &format!("/api/v1/repos/{}/sync", repo.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(status, 200, "sync2 body: {sync2_body}");
    let sync2: SyncRunResultDto = serde_json::from_str(&sync2_body).expect("sync2");
    assert_eq!(sync2.status, SyncStatus::Succeeded);

    let fetched = std::fs::read_to_string(&fetch_log).expect("read log");
    let pr20_fetches = fetched.lines().filter(|l| l.trim() == "20").count();
    let pr30_fetches = fetched.lines().filter(|l| l.trim() == "30").count();
    assert_eq!(
        pr20_fetches, 0,
        "PR #20 should be skipped via incremental cache and deduplicated across manual sub"
    );
    assert_eq!(
        pr30_fetches, 1,
        "PR #30 should be fetched additively via manual sub"
    );

    // Verify PR #20 retained manual Watching role override and PR #30 has Running CI state.
    let (status, all_body, _) = send_http(
        addr,
        "GET",
        "/api/v1/inbox?view=all&triage=active",
        &auth,
        None,
    )
    .await;
    assert_eq!(status, 200);
    let all: InboxListResponse = serde_json::from_str(&all_body).expect("all");
    assert_eq!(all.total, 3);
    let pr20_after = all
        .items
        .iter()
        .find(|i| i.pr_number == Some(20))
        .expect("pr20");
    assert_eq!(pr20_after.role, ItemRole::Watching);
    let pr30 = all
        .items
        .iter()
        .find(|i| i.pr_number == Some(30))
        .expect("pr30");
    assert_eq!(pr30.checks_state, Some(PrChecksState::Running));
    assert_eq!(pr30.checks_passed, Some(0));
    assert_eq!(pr30.checks_total, Some(1));

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
#[cfg(unix)]
async fn auto_discovery_surfaces_rate_limit_errors_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock_gh = dir.path().join("mock-gh-403");
    write_exec_script(
        &mock_gh,
        "#!/bin/sh\necho 'HTTP 403 API rate limit exceeded' >&2\nexit 1\n",
    );

    let db = coranto_db::Database::open(&dir.path().join("rl.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    let repo = coranto_db::RepositoryRecord {
        id: "r-rl".to_owned(),
        slug: "acme/rl".to_owned(),
        display_name: "RL".to_owned(),
        protocol: ProtocolKind::GithubPr,
        local_git_path: None,
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("repo");
    tx.commit().await.expect("commit");

    let sync = corantod::SyncManager::new(corantod::SyncCliPaths {
        lei_bin: std::path::PathBuf::from("lei"),
        b4_bin: std::path::PathBuf::from("b4"),
        gh_bin: mock_gh,
        timeout: Duration::from_secs(10),
        github_logins: Vec::new(),
        mail_addresses: Vec::new(),
    });
    let res = sync
        .sync_repository(
            &db,
            &CliRunner::new(),
            &corantod::EventBus::new(),
            tokio_util::sync::CancellationToken::new(),
            &repo,
            &[],
        )
        .await
        .expect("sync result");
    assert_eq!(res.status, SyncStatus::Failed);
    let err = res.error.expect("error message");
    assert!(
        err.to_ascii_lowercase().contains("rate limit"),
        "expected rate limit classification, got: {err}"
    );
    db.close().await;
}
