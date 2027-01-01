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
case "$*" in
  *CorantoLabels*cursor=next*)
    echo second >> '__LOG__.labels'
    echo '{"data":{"repository":{"labels":{"nodes":[{"name":"bug","color":"ff0000"}],"pageInfo":{"hasNextPage":false}}}}}'
    exit 0 ;;
  *CorantoLabels*)
    echo first >> '__LOG__.labels'
    echo '{"data":{"repository":{"labels":{"nodes":[{"name":"absent","color":"000000"}],"pageInfo":{"hasNextPage":true,"endCursor":"next"}}}}}'
    exit 0 ;;
  *CorantoActivity*rateLimit*--include*)
    printf 'HTTP/2.0 200 OK\r\nX-RateLimit-Remaining: 4321\r\n\r\n'
    echo '{"data":{"rateLimit":{"remaining":4321,"limit":5000,"resetAt":"2099-01-01T01:00:00Z","cost":2},"repository":{"pullRequest":{"headRefOid":"h20","baseRefOid":"b20","state":"OPEN","updatedAt":"2026-12-29T02:00:00Z","commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}}}}'
    exit 0 ;;
  *CorantoCachedStates*) echo '{"data":{"repository":{"p30":{"state":"OPEN"},"p40":{"state":"MERGED","updatedAt":"2026-12-30T00:00:00Z"}}}}'; exit 0 ;;
  *CorantoSearch*involves:@me*cursor=personal*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"totalCount":1,"nodes":[{"number":20,"title":"Needs my review","state":"OPEN","isDraft":false,"author":{"login":"alice","name":"Alice"},"updatedAt":"2026-12-29T02:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/review","headRefOid":"h20","baseRefOid":"b20","mergeable":"MERGEABLE","reviewDecision":"REVIEW_REQUIRED","labels":{"nodes":[{"name":"bug","color":"d73a4a"}]},"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"User","login":"me-user"}}]},"additions":25,"deletions":4,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}'; exit 0 ;;
  *CorantoSearch*involves:@me*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"totalCount":2,"nodes":[{"number":40,"title":"Public PR","state":"OPEN","isDraft":false,"author":{"login":"zoe","name":"Zoe"},"updatedAt":"2026-12-29T03:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/manual","headRefOid":"h40","baseRefOid":"b40","mergeable":"MERGEABLE","reviewDecision":null,"labels":{"nodes":[{"name":"manual"}]},"reviewRequests":{"nodes":[]},"additions":7,"deletions":2,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}],"pageInfo":{"hasNextPage":true,"endCursor":"personal"}}}}'; exit 0 ;;
  *CorantoSearch*author:@me*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"totalCount":1,"nodes":[{"number":10,"title":"My authored PR","state":"OPEN","isDraft":true,"author":{"login":"me-user","name":"Me"},"updatedAt":"2026-12-29T01:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/mine","headRefOid":"h10","baseRefOid":"b10","mergeable":"CONFLICTING","reviewDecision":"CHANGES_REQUESTED","labels":{"nodes":[{"name":"backend"},{"name":"wip"}]},"reviewRequests":{"nodes":[]},"additions":88,"deletions":12,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}'; exit 0 ;;
  *CorantoSearch*review-requested:@me*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"totalCount":1,"nodes":[{"number":20,"title":"Needs my review","state":"OPEN","isDraft":false,"author":{"login":"alice","name":"Alice"},"updatedAt":"2026-12-29T02:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/review","headRefOid":"h20","baseRefOid":"b20","mergeable":"MERGEABLE","reviewDecision":"REVIEW_REQUIRED","labels":{"nodes":[{"name":"bug","color":"d73a4a"}]},"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"User","login":"me-user"}}]},"additions":25,"deletions":4,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}'; exit 0 ;;
  *CorantoSearch*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"nodes":[],"totalCount":0,"pageInfo":{"hasNextPage":false}}}}'; exit 0 ;;
  *CorantoOpenPrs*cursor=second*) echo '{"data":{"viewer":{"login":"me-user"},"repository":{"pullRequests":{"nodes":[{"number":20,"title":"Needs my review","state":"OPEN","isDraft":false,"author":{"login":"alice","name":"Alice"},"updatedAt":"2026-12-29T02:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/review","headRefOid":"h20","baseRefOid":"b20","mergeable":"MERGEABLE","reviewDecision":"REVIEW_REQUIRED","labels":{"nodes":[{"name":"bug"}]},"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"User","login":"me-user"}}]},"additions":25,"deletions":4,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}},{"number":10,"title":"My authored PR","state":"OPEN","isDraft":true,"author":{"login":"me-user","name":"Me"},"updatedAt":"2026-12-29T01:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/mine","headRefOid":"h10","baseRefOid":"b10","mergeable":"CONFLICTING","reviewDecision":"CHANGES_REQUESTED","labels":{"nodes":[{"name":"backend"},{"name":"wip"}]},"reviewRequests":{"nodes":[]},"additions":88,"deletions":12,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}}],"pageInfo":{"hasNextPage":false,"endCursor":null},"totalCount":3}}}}'; exit 0 ;;
  *CorantoOpenPrs*) echo first >> '__LOG__.pages'; echo '{"data":{"viewer":{"login":"me-user"},"repository":{"pullRequests":{"nodes":[{"number":40,"title":"Public PR","state":"OPEN","isDraft":false,"author":{"login":"zoe","name":"Zoe"},"updatedAt":"2026-12-29T03:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/manual","headRefOid":"h40","baseRefOid":"b40","mergeable":"MERGEABLE","reviewDecision":null,"labels":{"nodes":[{"name":"manual"}]},"reviewRequests":{"nodes":[]},"additions":7,"deletions":2,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}},{"number":20,"title":"Needs my review","state":"OPEN","isDraft":false,"author":{"login":"alice","name":"Alice"},"updatedAt":"2026-12-29T02:00:00Z","createdAt":"2026-12-29T00:00:00Z","baseRefName":"main","headRefName":"feat/review","headRefOid":"h20","baseRefOid":"b20","mergeable":"MERGEABLE","reviewDecision":"REVIEW_REQUIRED","labels":{"nodes":[{"name":"bug"}]},"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"User","login":"me-user"}}]},"additions":25,"deletions":4,"files":{"nodes":[{"path":"file.rs"}],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":0},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}],"pageInfo":{"hasNextPage":true,"endCursor":"second"},"totalCount":3}}}}'; exit 0 ;;
esac
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo "diff --git a/file.rs b/file.rs"
  exit 0
fi
case "$*" in
  *CorantoPrSnapshot*)
    case "$*" in
      *number=10*) echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b10","headRefOid":"h10"}}}}' ;;
      *number=20*) echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b20","headRefOid":"h20"}}}}' ;;
      *number=40*) echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"b40","headRefOid":"h40"}}}}' ;;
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
  *number=40*)
    echo '40' >> '__LOG__'
    cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":40,"title":"Public PR","body":"manual body","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b40","headRefName":"feat/manual","headRefOid":"h40","mergeable":"MERGEABLE","reviewDecision":null,"additions":7,"deletions":2,"labels":{"nodes":[{"name":"manual"}]},"reviewRequests":{"nodes":[]},"createdAt":"2026-12-29T00:00:00Z","updatedAt":"2026-12-29T03:00:00Z","author":{"login":"zoe","name":"Zoe"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviews":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"CheckRun","id":"c40","name":"ci","status":"IN_PROGRESS","conclusion":null,"detailsUrl":null,"startedAt":"2026-12-29T02:55:00Z","completedAt":null}]}}}}]}}}}}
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
        gh_bin: mock_gh.clone(),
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
                managed: None,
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
    assert_eq!(sync_res.items_touched, 3);
    let (_, body, _) = send_http(addr, "GET", "/api/v1/inbox?view=involved", &auth, None).await;
    let involved: InboxListResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(involved.total, 3);
    assert!(involved.items.iter().any(|i| i.pr_number == Some(10)));
    assert_eq!(
        involved
            .items
            .iter()
            .filter(|i| i.pr_number == Some(20))
            .count(),
        1
    );
    // Concurrent lookups and later search terms share a single paginated catalog.
    let url = format!("/api/v1/repos/{}/labels", repo.id);
    let local = format!("{url}?local=true");
    let (_, body, _) = send_http(addr, "GET", &local, &auth, None).await;
    let observed: Vec<coranto_core::inbox::PrLabelDto> = serde_json::from_str(&body).unwrap();
    assert!(observed
        .iter()
        .any(|l| l.name == "bug" && l.color == "d73a4a" && l.local_count == 1));
    assert!(observed
        .iter()
        .any(|l| l.name == "manual" && l.color == "94a3b8" && l.local_count == 1));
    assert!(!dir.path().join("fetch.log.labels").exists());
    let search = format!("{url}?term=BUG");
    let (all, filtered) = tokio::join!(
        send_http(addr, "GET", &url, &auth, None),
        send_http(addr, "GET", &search, &auth, None),
    );
    assert_eq!(all.0, 200, "{}", all.1);
    let rows: Vec<coranto_core::inbox::PrLabelDto> = serde_json::from_str(&all.1).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, "bug");
    assert_eq!(rows[0].local_count, 1);
    assert_eq!(rows[1].local_count, 0);
    let found: Vec<coranto_core::inbox::PrLabelDto> = serde_json::from_str(&filtered.1).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "bug");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("fetch.log.labels")).unwrap(),
        "first\nsecond\n"
    );
    // An expired catalog remains readable without a CLI request, even after restart.
    sqlx::query("UPDATE pr_pages SET fetched_at=0 WHERE scope LIKE 'labels:%'")
        .execute(handle.db().pool())
        .await
        .unwrap();
    let (_, body, _) = send_http(addr, "GET", &local, &auth, None).await;
    assert!(body.contains("absent"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("fetch.log.labels")).unwrap(),
        "first\nsecond\n"
    );
    for (name, expected) in [("BUG", 1), ("bu", 0)] {
        let path =
            format!("/api/v1/inbox?view=all&filters=%7B%22exact_labels%22%3A%5B%22{name}%22%5D%7D");
        let (_, body, _) = send_http(addr, "GET", &path, &auth, None).await;
        assert_eq!(
            serde_json::from_str::<InboxListResponse>(&body)
                .unwrap()
                .total,
            expected
        );
    }
    // Rank before pagination. #40 passes CI, #20 requests our review and
    // #10 is our conflicting draft with requested changes.
    for (sort, expected) in [("readiness", [40, 20, 10]), ("attention", [20, 10, 40])] {
        for (offset, number) in expected.into_iter().enumerate() {
            let url = format!("/api/v1/inbox?view=all&limit=1&offset={offset}&filters=%7B%22sort%22%3A%22{sort}%22%7D");
            let (status, body, _) = send_http(addr, "GET", &url, &auth, None).await;
            assert_eq!(status, 200, "{body}");
            let result: InboxListResponse = serde_json::from_str(&body).unwrap();
            assert_eq!(
                result.items[0].pr_number,
                Some(number),
                "{sort} offset {offset}"
            );
        }
    }
    let page_url = format!("/api/v1/repos/{}/pr-page", repo.id);
    let local_page = format!("{page_url}?local=true");
    let (_, missing, _) = send_http(
        addr,
        "POST",
        &local_page,
        &mut_auth,
        Some(r#"{"cursor":"second"}"#),
    )
    .await;
    assert_eq!(missing, "null");
    // The second remote page must not be fetched until explicitly requested.
    for (cursor, cached, count) in [
        (None, true, 2),
        (Some("second"), false, 2),
        (Some("second"), true, 2),
    ] {
        let (code, body, _) = send_http(
            addr,
            "POST",
            &format!("/api/v1/repos/{}/pr-page", repo.id),
            &mut_auth,
            Some(&serde_json::json!({"cursor":cursor}).to_string()),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        let page: coranto_core::inbox::PrPageResponse = serde_json::from_str(&body).unwrap();
        assert_eq!(page.cached, cached);
        assert_eq!(page.count, count);
        assert_eq!(
            page.next.as_deref(),
            if cursor.is_none() {
                Some("second")
            } else {
                None
            }
        );
    }
    // Age only the historical page. Reading it locally never extends its TTL.
    let age_history = "UPDATE pr_pages SET fetched_at=unixepoch()-? WHERE scope NOT LIKE 'labels:%' AND json_extract(result,'$.next') IS NULL";
    sqlx::query(age_history)
        .bind(600)
        .execute(handle.db().pool())
        .await
        .unwrap();
    let second = Some(r#"{"cursor":"second"}"#);
    let (_, body, _) = send_http(addr, "POST", &page_url, &mut_auth, second).await;
    assert!(
        serde_json::from_str::<coranto_core::inbox::PrPageResponse>(&body)
            .unwrap()
            .cached
    );
    sqlx::query(age_history)
        .bind(3600)
        .execute(handle.db().pool())
        .await
        .unwrap();
    let (_, body, _) = send_http(addr, "POST", &local_page, &mut_auth, second).await;
    assert!(
        serde_json::from_str::<coranto_core::inbox::PrPageResponse>(&body)
            .unwrap()
            .cached
    );
    let (_, body, _) = send_http(addr, "POST", &page_url, &mut_auth, second).await;
    assert!(
        !serde_json::from_str::<coranto_core::inbox::PrPageResponse>(&body)
            .unwrap()
            .cached
    );
    // Bound cursor metadata without evicting the expired fallback catalog.
    sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<260)
        INSERT INTO pr_pages(repo_id,scope,result,fetched_at) SELECT ?, 'old-'||i, '{}', unixepoch()-200 FROM n")
        .bind(&repo.id).execute(handle.db().pool()).await.unwrap();
    let (status, _, _) = send_http(
        addr,
        "POST",
        &page_url,
        &mut_auth,
        Some(r#"{"cursor":"second","refresh":true}"#),
    )
    .await;
    assert_eq!(status, 200);
    let rows: (i64, i64) =
        sqlx::query_as("SELECT count(*),sum(scope LIKE 'labels:%') FROM pr_pages WHERE repo_id=?")
            .bind(&repo.id)
            .fetch_one(handle.db().pool())
            .await
            .unwrap();
    // 256 bounded cursor entries + full label catalog + observed PR label colors.
    assert_eq!(rows, (258, 2));
    let (_, body, _) = send_http(addr, "GET", "/api/v1/inbox?view=all&limit=2", &auth, None).await;
    let first: InboxListResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(first.total, 3);
    assert!(first.has_more);
    assert_eq!(first.items.len(), 2);
    let (_, body, _) = send_http(
        addr,
        "GET",
        "/api/v1/inbox?view=all&limit=2&offset=2",
        &auth,
        None,
    )
    .await;
    let last: InboxListResponse = serde_json::from_str(&body).unwrap();
    assert!(!last.has_more);
    assert_eq!(last.items.len(), 1);

    // Unread tracking: involved PRs start unread; marking read clears it and
    // records last_seen_updated_at; marking unread forces it back; unread filter works.
    let target_id = involved
        .items
        .iter()
        .find(|i| i.pr_number == Some(20))
        .unwrap()
        .id
        .clone();
    let (_, unread_before, _) = send_http(
        addr,
        "GET",
        "/api/v1/inbox?view=involved&filters=%7B%22unread%22%3Atrue%7D",
        &auth,
        None,
    )
    .await;
    let unread_list: InboxListResponse = serde_json::from_str(&unread_before).unwrap();
    assert!(unread_list
        .items
        .iter()
        .any(|i| i.id == target_id && i.has_unread_updates == Some(true)));

    let read_url = format!("/api/v1/items/{target_id}/read");
    let (status, body, _) =
        send_http(addr, "POST", &read_url, &mut_auth, Some(r#"{"read":true}"#)).await;
    assert_eq!(status, 200, "{body}");
    let read_res: coranto_core::UpdateItemReadStateResponse = serde_json::from_str(&body).unwrap();
    assert!(!read_res.has_unread_updates);
    assert!(read_res.last_seen_updated_at.is_some());

    let (_, unread_after, _) = send_http(
        addr,
        "GET",
        "/api/v1/inbox?view=involved&filters=%7B%22unread%22%3Atrue%7D",
        &auth,
        None,
    )
    .await;
    let unread_after_list: InboxListResponse = serde_json::from_str(&unread_after).unwrap();
    assert!(!unread_after_list.items.iter().any(|i| i.id == target_id));

    let (status, body, _) = send_http(
        addr,
        "POST",
        &read_url,
        &mut_auth,
        Some(r#"{"read":false}"#),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let unread_res: coranto_core::UpdateItemReadStateResponse =
        serde_json::from_str(&body).unwrap();
    assert!(unread_res.has_unread_updates);
    let public = first
        .items
        .iter()
        .chain(&last.items)
        .find(|p| p.pr_number == Some(40))
        .unwrap();
    assert_eq!(public.role, ItemRole::Watching);

    for (filter, expected) in [
        ("path=file.rs&open_only=true", 3),
        ("path=missing", 0),
        (
            "filters=%7B%22checks%22%3A%5B%22failing%22%5D%2C%22draft%22%3Atrue%7D",
            1,
        ),
        (
            "filters=%7B%22labels%22%3A%5B%22bug%22%5D%2C%22conflict%22%3Afalse%7D",
            1,
        ),
        ("pr_number=20&author=alice", 1),
        ("pr_number=20&author=me-user", 0),
    ] {
        let (_, body, _) = send_http(
            addr,
            "GET",
            &format!("/api/v1/inbox?limit=1&{filter}"),
            &auth,
            None,
        )
        .await;
        let page: InboxListResponse = serde_json::from_str(&body).unwrap();
        assert_eq!(page.total, expected, "{filter}");
        assert_eq!(page.has_more, expected > 1);
    }
    assert!(!fetch_log.exists(), "discovery should not fetch details");
    for item in first
        .items
        .iter()
        .chain(&last.items)
        .filter(|i| i.pr_number != Some(40))
    {
        assert_eq!(item.detail_pending, Some(true));
        for _ in 0..2 {
            let (status, body, _) = send_http(
                addr,
                "POST",
                &format!("/api/v1/items/{}/open", item.id),
                &mut_auth,
                None,
            )
            .await;
            assert_eq!(status, 200, "{body}");
        }
    }
    assert_eq!(
        std::fs::read_to_string(&fetch_log).unwrap().lines().count(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pr_diffs")
            .fetch_one(handle.db().pool())
            .await
            .unwrap(),
        2
    );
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

    // Two visible windows share the first probe and queue pass. An unchanged
    // PR should not trigger either another detail read or a manual sync.
    let refresh_url = format!("/api/v1/repos/{}/pr-refresh", repo.id);
    let mut request = serde_json::json!({
        "item_id":pr20.id,"active_seconds":30,"settled_seconds":60,"personal_seconds":120,
        "inbox_seconds":300,"reconcile_seconds":900,"detail_seconds":1800
    });
    for _ in 0..2 {
        let (status, body, _) = send_http(
            addr,
            "POST",
            &refresh_url,
            &mut_auth,
            Some(&request.to_string()),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let result: coranto_core::inbox::PrRefreshStatus = serde_json::from_str(&body).unwrap();
        assert!(!result.failed, "{body}");
        assert!(result.last_success.is_some());
        assert_eq!(result.remaining, Some(4321));
        // The page loaded by manual sync is still fresh for both windows.
        // The first refresh pass also pre-warms pending involved PR #10 (2 calls)
        // on top of the 5 listing/probe calls, and the second window reuses it.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("fetch.log.pages")).unwrap(),
            "first\n"
        );
        assert_eq!(result.spent, 7);
    }
    assert_eq!(
        std::fs::read_to_string(&fetch_log).unwrap().lines().count(),
        3
    );
    request["inbox_seconds"] = serde_json::json!(0);
    assert_eq!(
        send_http(
            addr,
            "POST",
            &refresh_url,
            &mut_auth,
            Some(&request.to_string())
        )
        .await
        .0,
        400
    );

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
    // A legacy catch-all rule must not trigger an extra capped search.
    for (kind, num) in [
        (SubscriptionKind::GithubPrNumber, "20"),
        (SubscriptionKind::GithubPrNumber, "30"),
        (SubscriptionKind::GithubPrQuery, "is:open"),
    ] {
        let (status, sub_body, _) = send_http(
            addr,
            "POST",
            "/api/v1/subscriptions",
            &mut_auth,
            Some(
                &serde_json::to_string(&CreateSubscriptionRequest {
                    repo_id: repo.id.clone(),
                    kind,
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
    assert_eq!(all.total, 4);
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

    // A metadata-only refresh must not re-download an already opened PR.
    let (status, _, _) = send_http(
        addr,
        "POST",
        &format!("/api/v1/items/{}/open", pr10.id),
        &mut_auth,
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(std::fs::read_to_string(&fetch_log).unwrap(), fetched);
    // A change to one listing invalidates only that snapshot. The old
    // discussion stays in SQLite until a matching new snapshot commits.
    let changed = script.replace("h10", "new-head");
    write_exec_script(&mock_gh, &changed);
    let (_, body, _) = send_http(
        addr,
        "POST",
        &format!("/api/v1/repos/{}/sync", repo.id),
        &mut_auth,
        None,
    )
    .await;
    let result: SyncRunResultDto = serde_json::from_str(&body).unwrap();
    assert_eq!(result.status, SyncStatus::Succeeded);
    let updated = handle
        .db()
        .get_inbox_item_summary(&pr10.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.detail_pending, Some(true));
    assert_eq!(updated.latest_revision, "new-head");
    assert_eq!(updated.cached_revision.as_deref(), Some("h10"));
    assert_eq!(
        handle
            .db()
            .get_inbox_item_summary(&pr20.id)
            .await
            .unwrap()
            .unwrap()
            .detail_pending,
        Some(false)
    );
    assert_eq!(
        std::fs::read_to_string(&fetch_log)
            .unwrap()
            .lines()
            .filter(|line| *line == "10")
            .count(),
        0
    );
    // A PR can leave the first page because it merged. Do not wait for a
    // detail request or infer closure for other rows that just moved down.
    let moved = changed.replace(
        r#""number":40,"title":"Public PR""#,
        r#""number":41,"title":"Public PR""#,
    );
    write_exec_script(&mock_gh, &moved);
    let (_, body, _) = send_http(
        addr,
        "POST",
        &format!("/api/v1/repos/{}/sync", repo.id),
        &mut_auth,
        None,
    )
    .await;
    let result: SyncRunResultDto = serde_json::from_str(&body).unwrap();
    assert_eq!(result.status, SyncStatus::Succeeded, "{body}");
    assert_eq!(
        handle
            .db()
            .get_item(&public.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "merged"
    );
    let open = handle
        .db()
        .list_open_pr_numbers_for_repo(&repo.id)
        .await
        .unwrap();
    assert!(open.contains(&30) && !open.contains(&40));
    // An active draft has advanced again, independently of manual sync. The
    // probe, listing, snapshot check and Diff must converge on the new head.
    let advanced=changed.replace("new-head","tip-3")
        .replace("*CorantoActivity*rateLimit*--include*)",r#"*CorantoActivity*number=10*)
    echo '{"data":{"repository":{"pullRequest":{"headRefOid":"tip-3","baseRefOid":"b10","state":"OPEN","updatedAt":"2026-12-29T01:00:00Z"}}}}'
    exit 0 ;;
  *CorantoActivity*rateLimit*--include*)"#)
        .replace(r#""data":{"repository":{"pullRequest":{"number":10"#,r#""data":{"viewer":{"login":"me-user"},"repository":{"pullRequest":{"number":10"#);
    write_exec_script(&mock_gh, &advanced);
    request["inbox_seconds"] = serde_json::json!(300);
    request["item_id"] = serde_json::json!(pr10.id);
    let (status, body, _) = send_http(
        addr,
        "POST",
        &refresh_url,
        &mut_auth,
        Some(&request.to_string()),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        !serde_json::from_str::<coranto_core::inbox::PrRefreshStatus>(&body)
            .unwrap()
            .failed,
        "{body}"
    );
    let refreshed = handle
        .db()
        .get_inbox_item_summary(&pr10.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed.latest_revision, "tip-3");
    assert!(refreshed.cached_revision.is_none());
    assert_eq!(refreshed.detail_pending, Some(false));
    assert!(handle
        .db()
        .get_pr_diff(&pr10.id, "tip-3")
        .await
        .unwrap()
        .is_some());

    write_exec_script(
        &mock_gh,
        r#"#!/bin/sh
printf 'HTTP/2.0 403 Forbidden\r\nRetry-After: 120\r\n\r\n'
echo '{"errors":[{"type":"RATE_LIMITED","message":"secondary rate limit"}]}'
exit 1
"#,
    );
    request["item_id"] = serde_json::json!(pr30.id);
    let mut spent = None;
    for _ in 0..2 {
        let (_, body, _) = send_http(
            addr,
            "POST",
            &refresh_url,
            &mut_auth,
            Some(&request.to_string()),
        )
        .await;
        let result = serde_json::from_str::<coranto_core::inbox::PrRefreshStatus>(&body).unwrap();
        assert!(result.paused_until.is_some(), "{body}");
        assert_eq!(*spent.get_or_insert(result.spent), result.spent);
    }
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

#[tokio::test]
#[cfg(unix)]
async fn comment_only_pr_survives_search_misses_until_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mock_gh = dir.path().join("mock-gh");
    let events = dir.path().join("events");
    std::fs::write(&events, r#"[
      {"type":"IssueCommentEvent","actor":{"login":"me-user"},"repo":{"name":"Acme/Coranto"},"payload":{"issue":{"number":246325}}},
      {"type":"PullRequestReviewCommentEvent","actor":{"login":"me-user"},"repo":{"name":"acme/coranto"},"payload":{"pull_request":{"number":12}}},
      {"type":"PullRequestReviewEvent","actor":{"login":"me-user"},"repo":{"name":"acme/coranto"},"payload":{"pull_request":{"number":12}}},
      {"type":"IssueCommentEvent","actor":{"login":"me-user"},"repo":{"name":"acme/coranto"},"payload":{"issue":{"number":13}}},
      {"type":"IssueCommentEvent","actor":{"login":"other"},"repo":{"name":"acme/coranto"},"payload":{"issue":{"number":14}}},
      {"type":"IssueCommentEvent","actor":{"login":"me-user"},"repo":{"name":"other/project"},"payload":{"issue":{"number":15}}}
    ]"#).unwrap();
    let script = r#"#!/bin/sh
case "$*" in
 *users/me-user/events*) cat '__DIR__/events' ;;
 *CorantoOpenPrs*) echo '{"data":{"viewer":{"login":"me-user"},"repository":{"pullRequests":{"nodes":[],"totalCount":0,"pageInfo":{"hasNextPage":false}}}}}' ;;
 *CorantoSearch*) echo '{"data":{"viewer":{"login":"me-user"},"search":{"nodes":[],"totalCount":0,"pageInfo":{"hasNextPage":false}}}}' ;;
 *CorantoParticipation*)
    echo "$*" >> '__DIR__/lookups'
    echo '{"data":{"viewer":{"login":"me-user"},"repository":{"p13":{},"p12":{"state":"MERGED"},"p246325":{"number":246325,"title":"Comment only","state":"OPEN","isDraft":false,"author":{"login":"other"},"updatedAt":"2026-12-30T14:08:59Z","createdAt":"2026-11-26T11:59:00Z","baseRefName":"main","headRefName":"topic","headRefOid":"h","baseRefOid":"b","mergeable":"MERGEABLE","reviewDecision":null,"labels":{"nodes":[]},"reviewRequests":{"nodes":[]},"additions":2,"deletions":1,"files":{"nodes":[],"pageInfo":{"hasNextPage":false}},"comments":{"totalCount":6},"commits":{"nodes":[]}}}}}' ;;
 *CorantoCachedStates*) cat '__DIR__/states' ;;
 *) exit 2 ;;
esac
"#.replace("__DIR__",dir.path().to_str().unwrap());
    write_exec_script(&mock_gh, &script);
    let cfg = DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(dir.path().join("auto.db")),
        gh_bin: mock_gh.clone(),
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
                managed: None,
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

    let request = serde_json::json!({"item_id":null,"active_seconds":30,"settled_seconds":60,"personal_seconds":120,"inbox_seconds":300,"reconcile_seconds":900,"detail_seconds":1800});
    let (status, body, _) = send_http(
        addr,
        "POST",
        &format!("/api/v1/repos/{}/pr-refresh", repo.id),
        &mut_auth,
        Some(&request.to_string()),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let inbox = || async {
        let (_, body, _) = send_http(addr, "GET", "/api/v1/inbox?view=involved", &auth, None).await;
        serde_json::from_str::<InboxListResponse>(&body).unwrap()
    };
    let page = inbox().await;
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].pr_number, Some(246325));
    let query = std::fs::read_to_string(dir.path().join("lookups")).unwrap();
    for n in [12, 13, 246325] {
        assert_eq!(query.matches(&format!("p{n}:")).count(), 1);
    }
    assert!(!query.contains("p14:") && !query.contains("p15:"));
    let original = std::fs::read(&events).unwrap();
    for (viewer, feed, state, count) in [
        ("me-user", b"[]".as_slice(), "OPEN", 1),
        ("me-user", b"invalid", "OPEN", 1),
        ("another-user", b"[]", "OPEN", 0),
        ("me-user", original.as_slice(), "OPEN", 1),
        ("me-user", b"[]", "MERGED", 0),
    ] {
        write_exec_script(&mock_gh, &script.replace("me-user", viewer));
        std::fs::write(&events, feed).unwrap();
        std::fs::write(dir.path().join("states"),serde_json::json!({"data":{"repository":{"p246325":{"state":state,"updatedAt":"2026-12-31T00:00:00Z"}}}}).to_string()).unwrap();
        let (_, body, _) = send_http(
            addr,
            "POST",
            &format!("/api/v1/repos/{}/sync", repo.id),
            &mut_auth,
            None,
        )
        .await;
        let run: SyncRunResultDto = serde_json::from_str(&body).unwrap();
        assert_eq!(run.status, SyncStatus::Succeeded, "{body}");
        assert_eq!(inbox().await.total, count);
    }
    handle.shutdown().await.unwrap();
}
