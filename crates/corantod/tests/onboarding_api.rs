use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use coranto_core::{
    CreateRepositoryRequest, CreateSessionRequest, CreateSubscriptionRequest,
    DiscoveredMailingListsResponse, GithubAuthStatusResponse, GithubRepoSearchResponse,
    InspectLocalRepoRequest, InspectLocalRepoResponse, ProtocolKind, RepositoryDto, SessionInfo,
    SubscriptionDto, SubscriptionKind, SwitchGithubAccountRequest, UpdateSubscriptionRequest,
};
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

fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!("#!/usr/bin/env bash\nset -euo pipefail\n{body}\n"),
    )
    .expect("write mock script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
    }
    path
}

fn run_git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .status()
        .expect("spawn git");
    assert!(
        status.success(),
        "git {args:?} failed in {}",
        repo.display()
    );
}

fn init_temp_git_repo(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).expect("create repo dir");
    run_git(dir, &["init", "-b", "main"]);
    dir.to_path_buf()
}

async fn start_test_daemon(temp: &Path, gh_bin: PathBuf) -> (DaemonHandle, String, String, String) {
    let cfg = DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("bind addr"),
        db_path: Some(temp.join("coranto.db")),
        worktree_root: Some(temp.join("wt")),
        static_dir: temp.join("static"),
        gh_bin,
        cli_timeout: Duration::from_secs(10),
        ..DaemonConfig::default()
    };

    let daemon = start_server(cfg).await.expect("start corantod");
    let origin = format!("http://{}", daemon.addr());
    let req_body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(daemon.bootstrap_secret().to_owned()),
    })
    .expect("serialize session req");
    let resp = send_http(
        daemon.addr(),
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&req_body),
    )
    .await;
    assert_eq!(resp.status, 200, "create session failed: {}", resp.body);
    let cookie = resp.cookie_pair().expect("session cookie");
    let session: SessionInfo = serde_json::from_str(&resp.body).expect("session json");
    (daemon, origin, cookie, session.csrf_token)
}

#[tokio::test]
async fn github_repo_search_validates_input_passes_double_dash_and_maps_errors() {
    let temp = tempfile::tempdir().expect("tempdir");
    let args_log = temp.path().join("gh_args.log");
    let gh_bin = write_executable(
        temp.path(),
        "mock-gh",
        &format!(
            r#"printf '%s\n' "$@" > "{log}"
if [[ "$1" == "search" && "$2" == "repos" ]]; then
  cat <<'JSON'
[
  {{
    "fullName": "torvalds/linux",
    "name": "linux",
    "description": "Linux kernel source tree",
    "url": "https://github.com/torvalds/linux",
    "stargazersCount": 190000,
    "isPrivate": false
  }}
]
JSON
  exit 0
fi
exit 1"#,
            log = args_log.display()
        ),
    );

    let (daemon, _origin, cookie, _csrf) = start_test_daemon(temp.path(), gh_bin).await;
    let addr = daemon.addr();

    // Missing session -> 401.
    let unauth = send_http(
        addr,
        "GET",
        "/api/v1/onboarding/github-repos?q=linux",
        &[],
        None,
    )
    .await;
    assert_eq!(unauth.status, 401);

    // Empty query -> 400.
    let empty = send_http(
        addr,
        "GET",
        "/api/v1/onboarding/github-repos?q=%20%20",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(empty.status, 400);

    // Leading-dash query must be preceded by `--` so gh cannot interpret it as a flag.
    let ok = send_http(
        addr,
        "GET",
        "/api/v1/onboarding/github-repos?q=-archived%20linux",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(ok.status, 200, "unexpected body: {}", ok.body);
    let parsed: GithubRepoSearchResponse = serde_json::from_str(&ok.body).expect("search json");
    assert_eq!(parsed.query, "-archived linux");
    assert_eq!(parsed.items.len(), 1);
    assert_eq!(parsed.items[0].full_name, "torvalds/linux");
    assert_eq!(parsed.items[0].stargazers_count, 190_000);
    assert!(!parsed.items[0].is_private);

    let logged_args: Vec<String> = fs::read_to_string(&args_log)
        .expect("read gh args")
        .lines()
        .map(str::to_owned)
        .collect();
    let sep_idx = logged_args
        .iter()
        .position(|a| a == "--")
        .expect("must pass -- separator before query");
    assert_eq!(
        logged_args.get(sep_idx + 1).map(String::as_str),
        Some("-archived linux")
    );

    daemon.shutdown().await.expect("shutdown");

    // Auth error from gh must NOT return HTTP 401 (which would expire daemon session).
    let temp_auth = tempfile::tempdir().expect("tempdir");
    let gh_unauth = write_executable(
        temp_auth.path(),
        "mock-gh-unauth",
        r#"echo "To get started with GitHub CLI, please run: gh auth login" >&2
exit 4"#,
    );
    let (daemon2, _origin2, cookie2, _csrf2) = start_test_daemon(temp_auth.path(), gh_unauth).await;
    let resp = send_http(
        daemon2.addr(),
        "GET",
        "/api/v1/onboarding/github-repos?q=qemu",
        &[("Cookie", &cookie2)],
        None,
    )
    .await;
    assert_eq!(resp.status, 502, "auth error body: {}", resp.body);
    assert!(resp.body.contains("gh_auth_required"), "{}", resp.body);
    daemon2.shutdown().await.expect("shutdown");

    // Unavailable gh binary -> 503 gh_unavailable.
    let temp_missing = tempfile::tempdir().expect("tempdir");
    let missing_gh = temp_missing.path().join("does-not-exist-gh");
    let (daemon3, _origin3, cookie3, _csrf3) =
        start_test_daemon(temp_missing.path(), missing_gh).await;
    let resp = send_http(
        daemon3.addr(),
        "GET",
        "/api/v1/onboarding/github-repos?q=qemu",
        &[("Cookie", &cookie3)],
        None,
    )
    .await;
    assert_eq!(resp.status, 503, "missing gh body: {}", resp.body);
    assert!(resp.body.contains("gh_unavailable"), "{}", resp.body);
    daemon3.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn inspect_local_repo_resolves_direct_fork_upstream_and_mailing_lists() {
    let temp = tempfile::tempdir().expect("tempdir");
    let gh_bin = write_executable(
        temp.path(),
        "mock-gh",
        r#"if [[ "$1" == "repo" && "$2" == "view" && "$3" == "alice/linux" ]]; then
  cat <<'JSON'
{
  "nameWithOwner": "alice/linux",
  "isFork": true,
  "parent": {
    "name": "linux",
    "owner": { "login": "torvalds" }
  },
  "description": "Linux fork",
  "url": "https://github.com/alice/linux"
}
JSON
  exit 0
fi
if [[ "$1" == "repo" && "$2" == "view" && "$3" == "qemu/qemu" ]]; then
  cat <<'JSON'
{
  "nameWithOwner": "qemu/qemu",
  "isFork": false,
  "parent": null,
  "description": "QEMU",
  "url": "https://github.com/qemu/qemu"
}
JSON
  exit 0
fi
exit 1"#,
    );

    // 1. Fork checkout with only `origin` -> resolved via mocked `gh repo view`.
    let fork_repo = init_temp_git_repo(&temp.path().join("linux-fork"));
    run_git(
        &fork_repo,
        &["remote", "add", "origin", "git@github.com:alice/linux.git"],
    );
    run_git(
        &fork_repo,
        &[
            "config",
            "--local",
            "sendemail.to",
            "custom-list@example.org",
        ],
    );
    fs::write(
        fork_repo.join(".b4-config"),
        "[b4]\nsend-series-cc = b4-extra@example.org\n",
    )
    .expect("write .b4-config");

    // 2. Direct repo checkout.
    let direct_repo = init_temp_git_repo(&temp.path().join("qemu-direct"));
    run_git(
        &direct_repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/qemu/qemu.git",
        ],
    );

    // 3. Explicit upstream remote takes precedence without calling gh.
    let explicit_fork = init_temp_git_repo(&temp.path().join("git-fork"));
    run_git(
        &explicit_fork,
        &["remote", "add", "origin", "https://github.com/bob/git.git"],
    );
    run_git(
        &explicit_fork,
        &["remote", "add", "upstream", "git@github.com:git/git.git"],
    );

    let (daemon, origin, cookie, csrf) = start_test_daemon(temp.path(), gh_bin).await;
    let addr = daemon.addr();

    // Path traversal rejected.
    let trav_body = serde_json::to_string(&InspectLocalRepoRequest {
        local_git_path: format!("{}/../linux-fork", fork_repo.display()),
    })
    .expect("json");
    let trav_resp = send_http(
        addr,
        "POST",
        "/api/v1/onboarding/inspect-local-repo",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&trav_body),
    )
    .await;
    assert_eq!(trav_resp.status, 400, "traversal body: {}", trav_resp.body);

    // Fork inspection resolves parent upstream and discovers catalog + git config + .b4-config.
    let fork_body = serde_json::to_string(&InspectLocalRepoRequest {
        local_git_path: fork_repo.to_string_lossy().into_owned(),
    })
    .expect("json");
    let fork_resp = send_http(
        addr,
        "POST",
        "/api/v1/onboarding/inspect-local-repo",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&fork_body),
    )
    .await;
    assert_eq!(fork_resp.status, 200, "fork body: {}", fork_resp.body);
    let fork_data: InspectLocalRepoResponse =
        serde_json::from_str(&fork_resp.body).expect("fork dto");
    assert!(fork_data.is_fork);
    assert_eq!(fork_data.detected_slug.as_deref(), Some("alice/linux"));
    assert_eq!(fork_data.upstream_slug.as_deref(), Some("torvalds/linux"));
    assert_eq!(fork_data.suggested_display_name.as_deref(), Some("linux"));
    assert_eq!(fork_data.suggested_protocol, ProtocolKind::GithubPr);
    assert!(fork_data.gh_lookup_note.is_none());
    let addrs: Vec<&str> = fork_data
        .discovered_mailing_lists
        .iter()
        .map(|m| m.list_address.as_str())
        .collect();
    assert!(addrs.contains(&"linux-kernel@vger.kernel.org"), "{addrs:?}");
    assert!(
        addrs.contains(&"linux-riscv@lists.infradead.org"),
        "{addrs:?}"
    );
    assert!(addrs.contains(&"custom-list@example.org"), "{addrs:?}");
    assert!(addrs.contains(&"b4-extra@example.org"), "{addrs:?}");

    // Direct repo inspection.
    let direct_body = serde_json::to_string(&InspectLocalRepoRequest {
        local_git_path: direct_repo.to_string_lossy().into_owned(),
    })
    .expect("json");
    let direct_resp = send_http(
        addr,
        "POST",
        "/api/v1/onboarding/inspect-local-repo",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&direct_body),
    )
    .await;
    assert_eq!(direct_resp.status, 200, "direct body: {}", direct_resp.body);
    let direct_data: InspectLocalRepoResponse =
        serde_json::from_str(&direct_resp.body).expect("direct dto");
    assert!(!direct_data.is_fork);
    assert_eq!(direct_data.detected_slug.as_deref(), Some("qemu/qemu"));
    assert_eq!(direct_data.upstream_slug, None);
    assert!(direct_data
        .discovered_mailing_lists
        .iter()
        .any(|m| m.list_address == "qemu-devel@nongnu.org"));

    // Explicit upstream remote resolves fork without gh.
    let exp_body = serde_json::to_string(&InspectLocalRepoRequest {
        local_git_path: explicit_fork.to_string_lossy().into_owned(),
    })
    .expect("json");
    let exp_resp = send_http(
        addr,
        "POST",
        "/api/v1/onboarding/inspect-local-repo",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&exp_body),
    )
    .await;
    assert_eq!(exp_resp.status, 200, "explicit body: {}", exp_resp.body);
    let exp_data: InspectLocalRepoResponse =
        serde_json::from_str(&exp_resp.body).expect("explicit dto");
    assert!(exp_data.is_fork);
    assert_eq!(exp_data.detected_slug.as_deref(), Some("bob/git"));
    assert_eq!(exp_data.upstream_slug.as_deref(), Some("git/git"));
    assert!(exp_data
        .discovered_mailing_lists
        .iter()
        .any(|m| m.list_address == "git@vger.kernel.org"));

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn inspect_local_repo_falls_back_gracefully_when_gh_is_missing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = init_temp_git_repo(&temp.path().join("linux-offline"));
    run_git(
        &repo_dir,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/alice/linux.git",
        ],
    );

    let (daemon, origin, cookie, csrf) =
        start_test_daemon(temp.path(), temp.path().join("no-gh")).await;
    let body = serde_json::to_string(&InspectLocalRepoRequest {
        local_git_path: repo_dir.to_string_lossy().into_owned(),
    })
    .expect("json");
    let resp = send_http(
        daemon.addr(),
        "POST",
        "/api/v1/onboarding/inspect-local-repo",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 200, "offline body: {}", resp.body);
    let data: InspectLocalRepoResponse = serde_json::from_str(&resp.body).expect("dto");
    assert_eq!(data.detected_slug.as_deref(), Some("alice/linux"));
    assert!(data.gh_lookup_note.is_some());
    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn repo_mailing_lists_endpoint_reflects_subscription_state_and_skips_symlinks() {
    let temp = tempfile::tempdir().expect("tempdir");
    let checkout = init_temp_git_repo(&temp.path().join("linux-ml"));
    let outside_secret = temp.path().join("outside-maintainers");
    fs::write(&outside_secret, "L:\tsecret-leak@example.org\n").expect("write secret");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_secret, checkout.join("MAINTAINERS"))
        .expect("symlink MAINTAINERS");
    fs::write(
        checkout.join(".b4-config"),
        "[b4]\nsendemail-to = local-b4@example.org\n",
    )
    .expect("write .b4-config");

    let (daemon, origin, cookie, csrf) =
        start_test_daemon(temp.path(), temp.path().join("no-gh")).await;
    let addr = daemon.addr();

    let create_repo = serde_json::to_string(&CreateRepositoryRequest {
        managed: None,
        slug: "torvalds/linux".to_owned(),
        display_name: "Linux ML".to_owned(),
        protocol: ProtocolKind::MailingList,
        local_git_path: Some(checkout.to_string_lossy().into_owned()),
        pinned_slot: None,
    })
    .expect("json");
    let repo_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&create_repo),
    )
    .await;
    assert_eq!(repo_resp.status, 201, "create repo: {}", repo_resp.body);
    let repo: RepositoryDto = serde_json::from_str(&repo_resp.body).expect("repo dto");

    // Initially none are subscribed.
    let ml_resp = send_http(
        addr,
        "GET",
        &format!("/api/v1/repos/{}/mailing-lists", repo.id),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(ml_resp.status, 200, "ml body: {}", ml_resp.body);
    let ml_data: DiscoveredMailingListsResponse =
        serde_json::from_str(&ml_resp.body).expect("ml dto");
    assert_eq!(ml_data.repo_id.as_deref(), Some(repo.id.as_str()));
    assert!(
        !ml_data
            .items
            .iter()
            .any(|i| i.list_address == "secret-leak@example.org"),
        "must not follow symlink outside repo"
    );
    let local_b4 = ml_data
        .items
        .iter()
        .find(|i| i.list_address == "local-b4@example.org")
        .expect("should include .b4-config list");
    assert!(!local_b4.subscribed);
    assert!(local_b4.subscription_id.is_none());

    // Subscribe to linux-riscv.
    let create_sub = serde_json::to_string(&CreateSubscriptionRequest {
        repo_id: repo.id.clone(),
        kind: SubscriptionKind::LeiQuery,
        query: "l:linux-riscv.lists.infradead.org".to_owned(),
        enabled: true,
    })
    .expect("json");
    let sub_resp = send_http(
        addr,
        "POST",
        "/api/v1/subscriptions",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&create_sub),
    )
    .await;
    assert_eq!(sub_resp.status, 201, "create sub: {}", sub_resp.body);
    let sub: SubscriptionDto = serde_json::from_str(&sub_resp.body).expect("sub dto");

    let ml_resp2 = send_http(
        addr,
        "GET",
        &format!("/api/v1/repos/{}/mailing-lists", repo.id),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let ml_data2: DiscoveredMailingListsResponse =
        serde_json::from_str(&ml_resp2.body).expect("ml dto 2");
    let riscv = ml_data2
        .items
        .iter()
        .find(|i| i.list_address == "linux-riscv@lists.infradead.org")
        .expect("linux-riscv entry");
    assert!(riscv.subscribed);
    assert_eq!(riscv.subscription_id.as_deref(), Some(sub.id.as_str()));

    // Disable subscription -> subscribed becomes false while subscription_id remains set for re-enabling.
    let patch_body = serde_json::to_string(&UpdateSubscriptionRequest {
        query: None,
        enabled: Some(false),
    })
    .expect("json");
    let patch_resp = send_http(
        addr,
        "PATCH",
        &format!("/api/v1/subscriptions/{}", sub.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&patch_body),
    )
    .await;
    assert_eq!(patch_resp.status, 200);

    let ml_resp3 = send_http(
        addr,
        "GET",
        &format!("/api/v1/repos/{}/mailing-lists", repo.id),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let ml_data3: DiscoveredMailingListsResponse =
        serde_json::from_str(&ml_resp3.body).expect("ml dto 3");
    let riscv3 = ml_data3
        .items
        .iter()
        .find(|i| i.list_address == "linux-riscv@lists.infradead.org")
        .expect("linux-riscv entry");
    assert!(!riscv3.subscribed);
    assert_eq!(riscv3.subscription_id.as_deref(), Some(sub.id.as_str()));

    daemon.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn github_auth_status_and_switch_account_flow() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let state_file = temp.path().join("active-user");
    fs::write(&state_file, "alice").expect("write active user");

    let fake_gh = temp.path().join("fake-gh");
    let script = format!(
        r#"#!/bin/sh
STATE_FILE="{}"
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
  ACTIVE=$(cat "$STATE_FILE")
  ALICE_ACTIVE="false"
  BOB_ACTIVE="false"
  if [ "$ACTIVE" = "alice" ]; then ALICE_ACTIVE="true"; fi
  if [ "$ACTIVE" = "bob" ]; then BOB_ACTIVE="true"; fi
  cat <<EOF
github.com
  ✓ Logged in to github.com account alice (/home/test/.config/gh/hosts.yml)
  - Active account: $ALICE_ACTIVE
  - Git operations protocol: https
  - Token: gho_************************************
  - Token scopes: 'gist', 'read:org', 'repo'

  ✓ Logged in to github.com account bob (keyring)
  - Active account: $BOB_ACTIVE
  - Git operations protocol: ssh
  - Token: gho_************************************
  - Token scopes: 'repo'
EOF
  exit 0
fi
if [ "$1" = "auth" ] && [ "$2" = "switch" ]; then
  USER=""
  while [ "$#" -gt 0 ]; do
    if [ "$1" = "--user" ]; then
      shift
      USER="$1"
    fi
    shift
  done
  if [ "$USER" = "alice" ] || [ "$USER" = "bob" ]; then
    printf "%s" "$USER" > "$STATE_FILE"
    exit 0
  fi
  echo "unknown account" >&2
  exit 1
fi
exit 1
"#,
        state_file.display()
    );
    fs::write(&fake_gh, script).expect("write fake gh");
    fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");

    let (daemon, origin, cookie, csrf) = start_test_daemon(temp.path(), fake_gh).await;
    let addr = daemon.addr();

    // Unauthenticated rejected.
    assert_eq!(
        send_http(addr, "GET", "/api/v1/auth/github", &[], None)
            .await
            .status,
        401
    );

    // Inspect initial status.
    let status_resp = send_http(
        addr,
        "GET",
        "/api/v1/auth/github",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(status_resp.status, 200, "status body: {}", status_resp.body);
    let status: GithubAuthStatusResponse =
        serde_json::from_str(&status_resp.body).expect("decode status");
    assert!(status.gh_available);
    assert_eq!(status.active_account.as_deref(), Some("alice"));
    assert_eq!(status.accounts.len(), 2);
    assert!(status.accounts[0].active);
    assert_eq!(status.accounts[0].protocol.as_deref(), Some("https"));
    assert_eq!(status.accounts[0].scopes, vec!["gist", "read:org", "repo"]);
    assert!(!status.accounts[1].active);
    assert_eq!(status.accounts[1].username, "bob");

    // Invalid username fails closed with 400.
    let bad_body = serde_json::to_string(&SwitchGithubAccountRequest {
        username: "../bad user".to_owned(),
        host: None,
    })
    .expect("json");
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/auth/github/switch",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&bad_body),
        )
        .await
        .status,
        400
    );

    // Switch to bob.
    let switch_body = serde_json::to_string(&SwitchGithubAccountRequest {
        username: "bob".to_owned(),
        host: Some("github.com".to_owned()),
    })
    .expect("json");
    let switch_resp = send_http(
        addr,
        "POST",
        "/api/v1/auth/github/switch",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&switch_body),
    )
    .await;
    assert_eq!(switch_resp.status, 200, "switch body: {}", switch_resp.body);
    let updated: GithubAuthStatusResponse =
        serde_json::from_str(&switch_resp.body).expect("decode updated");
    assert_eq!(updated.active_account.as_deref(), Some("bob"));
    assert!(updated
        .accounts
        .iter()
        .any(|a| a.username == "bob" && a.active));

    daemon.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn home_relative_repo_paths_are_resolved_for_inspect_create_and_edit() {
    // Isolate HOME from the other tests running in the same process.
    const CHILD: &str = "CORANTO_TEST_HOME_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().expect("temporary home");
        init_temp_git_repo(&home.path().join("my repo"));
        let status = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "home_relative_repo_paths_are_resolved_for_inspect_create_and_edit",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .status()
            .expect("run isolated test");
        assert!(status.success());
        return;
    }
    let home = std::env::home_dir().expect("isolated home");
    let temp = tempfile::tempdir().expect("isolated state");
    let (daemon, origin, cookie, csrf) =
        start_test_daemon(temp.path(), temp.path().join("no-gh")).await;
    let auth = [
        ("Origin", origin.as_str()),
        ("Cookie", &cookie),
        ("X-Coranto-Csrf", &csrf),
    ];
    let path = "/api/v1/onboarding/inspect-local-repo";
    let inspect = send_http(
        daemon.addr(),
        "POST",
        path,
        &auth,
        Some(r#"{"local_git_path":"~/my repo"}"#),
    )
    .await;
    assert_eq!(inspect.status, 200, "{}", inspect.body);
    let info: InspectLocalRepoResponse = serde_json::from_str(&inspect.body).expect("inspection");
    assert_eq!(
        Path::new(&info.local_path),
        home.join("my repo").canonicalize().expect("repo")
    );
    let traversal = send_http(
        daemon.addr(),
        "POST",
        path,
        &auth,
        Some(r#"{"local_git_path":"~/../outside"}"#),
    )
    .await;
    assert_eq!(traversal.status, 400);
    let body = serde_json::json!({
        "slug": "example/demo",
        "display_name": "Demo",
        "protocol": "github_pr",
        "local_git_path": "~/my repo",
    });
    let created = send_http(
        daemon.addr(),
        "POST",
        "/api/v1/repos",
        &auth,
        Some(&body.to_string()),
    )
    .await;
    let repo: RepositoryDto = serde_json::from_str(&created.body).expect("repo");
    assert_eq!(
        repo.local_git_path.as_deref(),
        home.join("my repo").to_str()
    );
    let edited = send_http(
        daemon.addr(),
        "PATCH",
        &format!("/api/v1/repos/{}", repo.id),
        &auth,
        Some(r#"{"local_git_path":"~"}"#),
    )
    .await;
    let repo: RepositoryDto = serde_json::from_str(&edited.body).expect("edited repo");
    assert_eq!(repo.local_git_path.as_deref(), home.to_str());
    daemon.shutdown().await.expect("shutdown");
}
