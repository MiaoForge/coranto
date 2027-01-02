use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;

use coranto_core::{
    CreateSessionRequest, ItemRole, PrepareWorktreeRequest, ProtocolKind, SessionInfo, TriageState,
    WorktreeDto, WorktreeListResponse, WorktreeStatus,
};
use coranto_db::store::{
    upsert_item_tx, upsert_mail_message_tx, upsert_pr_record_tx, upsert_repository_tx,
};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{ItemRecord, MailMessageRecord, PrRecord, RepositoryRecord, WorktreeRecord};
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
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("session json");
    (origin, cookie, info.csrf_token)
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_test_repo(dir: &Path) -> (String, String) {
    fs::create_dir_all(dir).expect("mkdir repo");
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "commit.gpgsign", "false"]);

    fs::write(dir.join("app.c"), "int main(void) { return 0; }\n").expect("write app");
    git(dir, &["add", "app.c"]);
    git(dir, &["commit", "-m", "initial commit"]);
    let base_sha = git(dir, &["rev-parse", "HEAD"]);

    git(dir, &["checkout", "-b", "pr-42"]);
    fs::write(dir.join("app.c"), "int main(void) { return 42; }\n").expect("write pr app");
    git(dir, &["add", "app.c"]);
    git(dir, &["commit", "-m", "return 42"]);
    let pr_sha = git(dir, &["rev-parse", "HEAD"]);

    git(dir, &["checkout", "main"]);
    (base_sha, pr_sha)
}

async fn seeded_review_items(
    tmp: &tempfile::TempDir,
) -> (
    DaemonHandle,
    std::path::PathBuf,
    std::path::PathBuf,
    String,
    String,
) {
    seeded_review_items_with_git(tmp, "git".into()).await
}

async fn seeded_review_items_with_git(
    tmp: &tempfile::TempDir,
    git_bin: std::path::PathBuf,
) -> (
    DaemonHandle,
    std::path::PathBuf,
    std::path::PathBuf,
    String,
    String,
) {
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let db_path = tmp.path().join("coranto.db");
    let (base_sha, pr_sha) = init_test_repo(&repo_dir);

    let handle = start_server(DaemonConfig {
        git_bin,
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        worktree_root: Some(wt_root.clone()),
        static_dir: tmp.path().join("no-dist"),
        agent_transport_factory: Some(std::sync::Arc::new(
            coranto_mcp::MockAgentTransportFactory::new(|_| {
                coranto_acp::MockAcpTransport::new("offline-review")
            }),
        )),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    // Seed PR and Mailing List items pointing at local test repo.
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/project".to_owned(),
            display_name: "Project".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::ToReview,
            title: "Return 42".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: pr_sha.clone(),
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
            item_id: "item-pr".to_owned(),
            pr_number: 42,
            author_login: "ada".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: base_sha.clone(),
            head_ref: "pr-42".to_owned(),
            head_sha: pr_sha.clone(),
            mergeable_state: Some("MERGEABLE".to_owned()),
            ci_summary: None,
            body_markdown: "pr body".to_owned(),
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
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:ml".to_owned(),
            role: ItemRole::ToReview,
            title: "Add comment".to_owned(),
            author_name: "Grace".to_owned(),
            author_email: Some("grace@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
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
            id: "msg-cover".to_owned(),
            item_id: "item-ml".to_owned(),
            message_id: "<cover@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(0),
            patch_total: Some(1),
            from_name: "Grace".to_owned(),
            from_addr: "grace@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v1 0/1] cover".to_owned(),
            body_text: "cover text".to_owned(),
            raw_headers_json: r#"{"is_cover_letter":true,"has_diff_hunk":false}"#.to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("cover msg");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-patch".to_owned(),
            item_id: "item-ml".to_owned(),
            message_id: "<patch1@example.org>".to_owned(),
            in_reply_to: Some("<cover@example.org>".to_owned()),
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Grace".to_owned(),
            from_addr: "grace@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v1 1/1] add readme".to_owned(),
            body_text: concat!(
                "Add readme file.\n",
                "---\n",
                " README.txt | 1 +\n",
                " 1 file changed, 1 insertion(+)\n",
                " create mode 100644 README.txt\n",
                "\n",
                "diff --git a/README.txt b/README.txt\n",
                "new file mode 100644\n",
                "--- /dev/null\n",
                "+++ b/README.txt\n",
                "@@ -0,0 +1 @@\n",
                "+hello from mail\n",
                "-- \n",
                "2.45.0\n",
            )
            .to_owned(),
            raw_headers_json: r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#
                .to_owned(),
            sent_at: 101,
            created_at: 101,
        },
    )
    .await
    .expect("patch msg");
    tx.commit().await.expect("commit seed");

    (handle, repo_dir, wt_root, base_sha, pr_sha)
}

async fn run_local_review(
    handle: &DaemonHandle,
    id: &str,
    prompt: &str,
    revision: &str,
) -> coranto_core::AgentRunDto {
    let (origin, cookie, csrf) = login(handle).await;
    let req = serde_json::json!({"provider":"codex","prompt":prompt,"revision":revision});
    let res = send_http(
        handle.addr(),
        "POST",
        &format!("/api/v1/items/{id}/agent/runs"),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.body);
    let start: coranto_core::AgentRunDto = serde_json::from_str(&res.body).unwrap();
    let run = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let turn = handle.agent_coordinator().get_run(&start.run_id).unwrap();
            if turn.completed_at.is_some() {
                break turn;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        run.status,
        coranto_core::AgentRunStatus::Completed,
        "{:?}",
        run.error
    );

    run
}

#[cfg(unix)]
#[tokio::test]
async fn review_fetches_missing_attached_pr_objects_without_moving_user_refs() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("upstream");
    let mock = tmp.path().join("git-offline");
    fs::write(
        &mock,
        r#"#!/bin/sh
export GIT_ALLOW_PROTOCOL=file
root=$(dirname "$0")
exec git -c "url.file://$root/upstream.insteadOf=https://github.com/org/project.git" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&mock, fs::Permissions::from_mode(0o700)).unwrap();
    let (handle, repo, _, _, _) = seeded_review_items_with_git(&tmp, mock).await;
    git(&repo, &["clone", ".", remote.to_str().unwrap()]);
    git(&remote, &["config", "user.name", "Fixture"]);
    git(&remote, &["config", "user.email", "fixture@example.org"]);
    git(&remote, &["config", "commit.gpgsign", "false"]);
    git(&remote, &["switch", "-c", "topic"]);
    git(&remote, &["commit", "--allow-empty", "-m", "new PR"]);
    let head = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/42/head", &head]);
    git(&remote, &["switch", "main"]);
    git(&remote, &["commit", "--allow-empty", "-m", "new base"]);
    let base = git(&remote, &["rev-parse", "HEAD"]);
    let db = handle.db();
    let mut item = db.get_item("item-pr").await.unwrap().unwrap();
    item.latest_revision = head.clone();
    let mut pr = db.get_pr_record("item-pr").await.unwrap().unwrap();
    pr.head_sha = head.clone();
    pr.base_sha = base.clone();
    let mut tx = db.begin().await.unwrap();
    upsert_item_tx(&mut tx, &item).await.unwrap();
    upsert_pr_record_tx(&mut tx, &pr).await.unwrap();
    tx.commit().await.unwrap();

    fs::write(repo.join("app.c"), "local changes").unwrap();
    let refs = git(&repo, &["show-ref", "--head"]);
    let fetch_head = repo.join(".git/FETCH_HEAD");
    fs::write(&fetch_head, "keep me").unwrap();
    run_local_review(&handle, "item-pr", "帮我 Review 这个 PR", &head).await;
    let wt = db.get_worktree_by_item("item-pr").await.unwrap().unwrap();
    assert_eq!(git(Path::new(&wt.path), &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repo, &["cat-file", "-t", &base]), "commit");
    // No network access is required once both pinned commits are local.
    fs::rename(&remote, tmp.path().join("offline")).unwrap();
    run_local_review(&handle, "item-pr", "帮我 Review 这个 PR", &head).await;
    assert_eq!(git(&repo, &["show-ref", "--head"]), refs);
    assert_eq!(fs::read_to_string(&fetch_head).unwrap(), "keep me");
    assert_eq!(
        fs::read_to_string(repo.join("app.c")).unwrap(),
        "local changes"
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn review_detects_conflicts_and_tests_merged_files_without_changing_head() {
    for conflict in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (handle, repo, wt_root, _, _) = seeded_review_items(&tmp).await;
        let filename = if conflict { "app.c" } else { "base-only.txt" };
        fs::write(repo.join(filename), "different base").unwrap();
        git(&repo, &["add", filename]);
        git(&repo, &["commit", "-m", "diverge"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["switch", "pr-42"]);
        fs::write(repo.join("pyproject.toml"), "").unwrap();
        fs::write(repo.join("tox.ini"), "commands=python -m unittest").unwrap();
        fs::create_dir(repo.join("tests")).unwrap();
        fs::write(repo.join("tests/test_base.py"),"import unittest, os\nclass Check(unittest.TestCase):\n def test_head(self): self.assertFalse(os.path.exists('base-only.txt'))\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "add checks"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["switch", "main"]);
        let db = handle.db();
        let mut item = db.get_item("item-pr").await.unwrap().unwrap();
        item.latest_revision = head.clone();
        let mut pr = db.get_pr_record("item-pr").await.unwrap().unwrap();
        pr.head_sha = head.clone();
        pr.base_sha = base.clone();
        let mut tx = db.begin().await.unwrap();
        upsert_item_tx(&mut tx, &item).await.unwrap();
        upsert_pr_record_tx(&mut tx, &pr).await.unwrap();
        tx.commit().await.unwrap();
        let run = run_local_review(&handle, "item-pr", "帮我 review 一下这个 PR", &head).await;
        let steps = run.review_steps.unwrap();
        assert!(steps.iter().any(|s| s.contains("自动验证")), "{steps:?}");
        if conflict {
            assert!(
                steps.iter().any(|s| s.contains("合并冲突 · app.c")),
                "{steps:?}"
            );
        } else if coranto_build::probe_sandbox(&coranto_build::SandboxConfig {
            unshare_net: true,
            ..Default::default()
        })
        .backend
        .is_some()
        {
            assert!(steps.iter().any(|s| s.starts_with("验证通过")), "{steps:?}");
            assert!(
                steps.iter().any(|s| s.starts_with("合并后验证失败")),
                "{steps:?}"
            );
        } else {
            assert!(!steps.iter().any(|s| s.contains("验证通过")));
        }
        let wt = db.get_worktree_by_item("item-pr").await.unwrap().unwrap();
        assert_eq!(git(Path::new(&wt.path), &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), base);
        assert!(!fs::read_dir(wt_root).unwrap().any(|p| p
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("integration-")));
        handle.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn review_prepares_both_protocols_without_a_prior_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, repo_dir, _, base, head) = seeded_review_items(&tmp).await;
    for (id, prompt, revision, file, expected) in [
        (
            "item-pr",
            "帮我 review 一下这个 PR",
            head.as_str(),
            "app.c",
            "return 42",
        ),
        (
            "item-ml",
            "请审查这组补丁",
            "v1",
            "README.txt",
            "hello from mail",
        ),
    ] {
        assert!(handle
            .db()
            .get_worktree_by_item(id)
            .await
            .unwrap()
            .is_none());
        let run = run_local_review(&handle, id, prompt, revision).await;
        let steps = run.review_steps.unwrap();
        assert!(steps.iter().any(|s| s.contains("工作树已就绪")));
        assert!(steps.iter().any(|s| s.contains(if id == "item-pr" {
            "Agent 规划验证"
        } else {
            "没有启用"
        })));
        assert_eq!(
            steps.iter().any(|s| s.contains("可合并")),
            id == "item-pr",
            "{steps:?}"
        );
        let wt = handle.db().get_worktree_by_item(id).await.unwrap().unwrap();
        assert_eq!(wt.applied_revision, revision);
        assert!(fs::read_to_string(Path::new(&wt.path).join(file))
            .unwrap()
            .contains(expected));
    }
    assert_eq!(git(&repo_dir, &["rev-parse", "HEAD"]), base);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn worktree_routes_enforce_auth_csrf_origin_and_safe_lifecycle() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (handle, repo_dir, wt_root, base_sha, pr_sha) = seeded_review_items(&tmp).await;
    let addr = handle.addr();

    // 1. Unauthenticated requests rejected with 401.
    let unauth_list = send_http(addr, "GET", "/api/v1/worktrees", &[], None).await;
    assert_eq!(unauth_list.status, 401);

    // 2. Host guard rejects spoofed Host.
    let bad_host = send_http(
        addr,
        "GET",
        "/api/v1/worktrees",
        &[("Host", "evil.example:3737")],
        None,
    )
    .await;
    assert_eq!(bad_host.status, 403);

    let (origin, cookie, csrf) = login(&handle).await;

    // 3. Mutation without Origin rejected (403); without CSRF rejected (403).
    let no_origin = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr/worktree",
        &[("Cookie", &cookie), ("X-Coranto-Csrf", &csrf)],
        Some("{}"),
    )
    .await;
    assert_eq!(no_origin.status, 403);

    let no_csrf = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr/worktree",
        &[("Cookie", &cookie), ("Origin", &origin)],
        Some("{}"),
    )
    .await;
    assert_eq!(no_csrf.status, 403);

    let bad_origin = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", "https://attacker.example"),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(bad_origin.status, 403);

    // 4. Prepare GitHub PR worktree.
    let pr_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(pr_resp.status, 200, "prepare pr failed: {}", pr_resp.body);
    let pr_wt: WorktreeDto = serde_json::from_str(&pr_resp.body).expect("pr wt dto");
    assert_eq!(pr_wt.status, WorktreeStatus::Ready);
    assert_eq!(pr_wt.base_commit, pr_sha);
    assert!(pr_wt.disk_bytes > 0);
    assert_eq!(
        fs::read_to_string(Path::new(&pr_wt.path).join("app.c")).expect("read app.c"),
        "int main(void) { return 42; }\n"
    );

    // 5. Prepare Mailing List worktree (cover letter excluded, patch applied).
    let ml_req = serde_json::to_string(&PrepareWorktreeRequest {
        base_ref: Some("main".to_owned()),
        revision: Some("v1".to_owned()),
        recreate: Some(false),
    })
    .expect("ml req");
    let ml_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&ml_req),
    )
    .await;
    assert_eq!(ml_resp.status, 200, "prepare ml failed: {}", ml_resp.body);
    let ml_wt: WorktreeDto = serde_json::from_str(&ml_resp.body).expect("ml wt dto");
    assert_eq!(ml_wt.status, WorktreeStatus::Ready);
    assert_eq!(ml_wt.base_commit, base_sha);
    assert_eq!(ml_wt.applied_revision, "v1");
    assert_eq!(
        fs::read_to_string(Path::new(&ml_wt.path).join("README.txt")).expect("read readme"),
        "hello from mail\n"
    );

    // Primary checkout remains clean on main.
    assert_eq!(git(&repo_dir, &["branch", "--show-current"]), "main");
    assert_eq!(git(&repo_dir, &["rev-parse", "HEAD"]), base_sha);
    assert!(!repo_dir.join("README.txt").exists());

    // 6. List worktrees reports total disk usage and live lease counts.
    let lease = handle
        .worktrees()
        .leases()
        .acquire(&pr_wt.id, Path::new(&pr_wt.path))
        .expect("acquire lease");
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/worktrees",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: WorktreeListResponse = serde_json::from_str(&list_resp.body).expect("list json");
    assert_eq!(list.disk_summary.worktree_count, 2);
    assert_eq!(
        list.disk_summary.total_disk_bytes,
        pr_wt.disk_bytes + ml_wt.disk_bytes
    );
    let listed_pr = list
        .worktrees
        .iter()
        .find(|w| w.id == pr_wt.id)
        .expect("pr wt listed");
    assert_eq!(listed_pr.active_leases, 1);

    // 7. DELETE without CSRF rejected (403); DELETE while leased rejected (409 Conflict).
    let del_no_csrf = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", pr_wt.id),
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(del_no_csrf.status, 403);

    let del_busy = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", pr_wt.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(
        del_busy.status, 409,
        "busy worktree must return 409: {}",
        del_busy.body
    );
    assert!(del_busy.body.contains("worktree_busy"));
    assert!(Path::new(&pr_wt.path).exists());

    // 8. Tampered DB path outside wt_root is rejected on DELETE (400).
    let outside_dir = tmp.path().join("outside-keep");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");
    let canary = outside_dir.join("keep.txt");
    fs::write(&canary, "safe").expect("write canary");
    let mut tamper_tx = handle.db().begin().await.expect("begin tamper tx");
    upsert_worktree_tx(
        &mut tamper_tx,
        &WorktreeRecord {
            id: ml_wt.id.clone(),
            item_id: ml_wt.item_id.clone(),
            repo_id: ml_wt.repo_id.clone(),
            path: outside_dir.display().to_string(),
            base_commit: ml_wt.base_commit.clone(),
            applied_revision: ml_wt.applied_revision.clone(),
            status: ml_wt.status,
            disk_bytes: ml_wt.disk_bytes as i64,
            last_used_at: ml_wt.last_used_at,
            created_at: ml_wt.created_at,
            updated_at: ml_wt.updated_at,
        },
    )
    .await
    .expect("tamper path");
    tamper_tx.commit().await.expect("commit tamper tx");
    let del_escape = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", ml_wt.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_escape.status, 400);
    assert!(del_escape.body.contains("worktree_path_escape"));
    assert!(canary.exists());

    // 9. Releasing lease permits safe DELETE (204) and prunes metadata.
    drop(lease);
    let headers = [
        ("Cookie", cookie.as_str()),
        ("Origin", origin.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let storage = "/api/v1/storage/repo-gh";
    let pin = |pinned: bool| {
        serde_json::json!({"action":"pin","id":pr_wt.id,"pinned":pinned}).to_string()
    };
    assert_eq!(
        send_http(addr, "POST", storage, &headers[..2], Some(&pin(true)))
            .await
            .status,
        403
    );
    assert_eq!(
        send_http(addr, "POST", storage, &headers, Some(&pin(true)))
            .await
            .status,
        200
    );
    let details = send_http(addr, "GET", storage, &headers, None).await;
    let info: coranto_core::inbox::StorageDetailsDto = serde_json::from_str(&details.body).unwrap();
    assert!(info.trees[0].pinned);
    assert_eq!(
        send_http(
            addr,
            "DELETE",
            &format!("/api/v1/worktrees/{}", pr_wt.id),
            &headers,
            None
        )
        .await
        .status,
        409
    );
    assert_eq!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-pr/worktree",
            &headers,
            Some(r#"{"recreate":true}"#)
        )
        .await
        .status,
        409
    );
    assert_eq!(
        send_http(addr, "POST", storage, &headers, Some(&pin(false)))
            .await
            .status,
        200
    );
    let del_ok = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", pr_wt.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_ok.status, 204);
    assert!(!Path::new(&pr_wt.path).exists());
    let wt_list = git(&repo_dir, &["worktree", "list", "--porcelain"]);
    assert!(!wt_list.contains(&pr_wt.path));

    // Confirm wt_root itself remained untouched and intact.
    assert!(wt_root.is_dir());

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn worktree_api_rejects_depth1_and_mismatched_sibling_paths_and_handles_unversioned_mail_and_conflicts(
) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let db_path = tmp.path().join("coranto.db");
    let (base_sha, pr_sha) = init_test_repo(&repo_dir);

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        worktree_root: Some(wt_root.clone()),
        static_dir: tmp.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/project".to_owned(),
            display_name: "Project".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-test".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");

    for (id, ext) in [("item-pr-a", "pr:1"), ("item-pr-b", "pr:2")] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: id.to_owned(),
                repo_id: "repo-gh".to_owned(),
                protocol: ProtocolKind::GithubPr,
                external_id: ext.to_owned(),
                role: ItemRole::ToReview,
                title: format!("PR {ext}"),
                author_name: "Ada".to_owned(),
                author_email: None,
                latest_revision: pr_sha.clone(),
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
                item_id: id.to_owned(),
                pr_number: if id == "item-pr-a" { 1 } else { 2 },
                author_login: "ada".to_owned(),
                base_ref: "main".to_owned(),
                base_sha: base_sha.clone(),
                head_ref: "pr-42".to_owned(),
                head_sha: pr_sha.clone(),
                mergeable_state: Some("MERGEABLE".to_owned()),
                ci_summary: None,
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
    }

    // Single unversioned `[PATCH]` mailing list item (series_version == None).
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml-unver".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:single".to_owned(),
            role: ItemRole::ToReview,
            title: "Single unversioned patch".to_owned(),
            author_name: "Linus".to_owned(),
            author_email: Some("linus@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml unver item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-single".to_owned(),
            item_id: "item-ml-unver".to_owned(),
            message_id: "<single@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: None,
            patch_index: None,
            patch_total: None,
            from_name: "Linus".to_owned(),
            from_addr: "linus@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH] add single.txt".to_owned(),
            body_text: concat!(
                "Single patch.\n",
                "---\n",
                " single.txt | 1 +\n",
                " 1 file changed, 1 insertion(+)\n",
                " create mode 100644 single.txt\n",
                "\n",
                "diff --git a/single.txt b/single.txt\n",
                "new file mode 100644\n",
                "--- /dev/null\n",
                "+++ b/single.txt\n",
                "@@ -0,0 +1 @@\n",
                "+unversioned\n",
                "-- \n",
                "2.45.0\n",
            )
            .to_owned(),
            raw_headers_json: r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#
                .to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("single patch msg");
    tx.commit().await.expect("commit");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;

    // 1. Prepare two sibling PR worktrees.
    let wt_a: WorktreeDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/items/item-pr-a/worktree",
            &[
                ("Cookie", &cookie),
                ("Origin", &origin),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some("{}"),
        )
        .await
        .body,
    )
    .expect("wt_a");
    let wt_b: WorktreeDto = serde_json::from_str(
        &send_http(
            addr,
            "POST",
            "/api/v1/items/item-pr-b/worktree",
            &[
                ("Cookie", &cookie),
                ("Origin", &origin),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some("{}"),
        )
        .await
        .body,
    )
    .expect("wt_b");

    // 2. Single unversioned mailing list patch applies cleanly.
    let unver_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml-unver/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(
        unver_resp.status, 200,
        "unversioned patch failed: {}",
        unver_resp.body
    );
    let wt_unver: WorktreeDto = serde_json::from_str(&unver_resp.body).expect("wt_unver");
    assert_eq!(
        fs::read_to_string(Path::new(&wt_unver.path).join("single.txt")).expect("single.txt"),
        "unversioned\n"
    );

    // 3. Concurrent prepare & delete while an exclusive RemovalGuard is held both return 409.
    let guard = handle
        .worktrees()
        .try_begin_exclusive(&wt_a.id, Path::new(&wt_a.path))
        .expect("acquire exclusive guard");
    let prepare_during_guard = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-a/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(prepare_during_guard.status, 409);
    assert!(prepare_during_guard.body.contains("worktree_removing"));

    let delete_during_guard = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_a.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(delete_during_guard.status, 409);
    assert!(delete_during_guard.body.contains("worktree_removing"));
    drop(guard);

    // 4. Tampering wt_a DB path to depth-1 repo bucket is rejected with 400 (siblings safe).
    let repo_bucket = Path::new(&wt_a.path)
        .parent()
        .expect("bucket")
        .to_path_buf();
    let mut tamper1 = handle.db().begin().await.expect("begin tamper1");
    upsert_worktree_tx(
        &mut tamper1,
        &WorktreeRecord {
            id: wt_a.id.clone(),
            item_id: wt_a.item_id.clone(),
            repo_id: wt_a.repo_id.clone(),
            path: repo_bucket.display().to_string(),
            base_commit: wt_a.base_commit.clone(),
            applied_revision: wt_a.applied_revision.clone(),
            status: wt_a.status,
            disk_bytes: wt_a.disk_bytes as i64,
            last_used_at: wt_a.last_used_at,
            created_at: wt_a.created_at,
            updated_at: wt_a.updated_at,
        },
    )
    .await
    .expect("tamper depth1");
    tamper1.commit().await.expect("commit tamper1");

    let del_depth1 = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_a.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_depth1.status, 400);
    assert!(del_depth1.body.contains("worktree_path_escape"));
    assert!(Path::new(&wt_a.path).exists());
    assert!(Path::new(&wt_b.path).exists());

    // 5. Tampering wt_a DB path to a different depth-2 leaf inside wt_root is rejected with 400.
    let other_leaf = repo_bucket.join("other-leaf-keep");
    fs::create_dir_all(&other_leaf).expect("mkdir other leaf");
    let other_canary = other_leaf.join("keep.txt");
    fs::write(&other_canary, "safe").expect("write canary");
    let mut tamper2 = handle.db().begin().await.expect("begin tamper2");
    upsert_worktree_tx(
        &mut tamper2,
        &WorktreeRecord {
            id: wt_a.id.clone(),
            item_id: wt_a.item_id.clone(),
            repo_id: wt_a.repo_id.clone(),
            path: other_leaf.display().to_string(),
            base_commit: wt_a.base_commit.clone(),
            applied_revision: wt_a.applied_revision.clone(),
            status: wt_a.status,
            disk_bytes: wt_a.disk_bytes as i64,
            last_used_at: wt_a.last_used_at,
            created_at: wt_a.created_at,
            updated_at: wt_a.updated_at,
        },
    )
    .await
    .expect("tamper mismatched leaf");
    tamper2.commit().await.expect("commit tamper2");

    let del_sibling = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_a.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_sibling.status, 400);
    assert!(del_sibling.body.contains("worktree_path_escape"));
    assert!(other_canary.exists());

    // 6. Double-delete: first succeeds (204), second returns 404.
    let del_b1 = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_b.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_b1.status, 204);
    let del_b2 = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_b.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_b2.status, 404);

    assert!(wt_root.is_dir());
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn worktree_api_rejects_incomplete_or_duplicate_numbered_series_until_complete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let db_path = tmp.path().join("coranto.db");
    let (_base_sha, _pr_sha) = init_test_repo(&repo_dir);

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        worktree_root: Some(wt_root),
        static_dir: tmp.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-series".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    for (item_id, ext_id) in [
        ("item-pair", "series:pair"),
        ("item-dup", "series:dup"),
        ("item-gap", "series:gap"),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: item_id.to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: ext_id.to_owned(),
                role: ItemRole::ToReview,
                title: ext_id.to_owned(),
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
        .expect("insert item");
    }

    let make_patch_body = |filename: &str, content: &str| {
        format!(
            concat!(
                "Add {file}.\n",
                "---\n",
                " {file} | 1 +\n",
                " 1 file changed, 1 insertion(+)\n",
                " create mode 100644 {file}\n",
                "\n",
                "diff --git a/{file} b/{file}\n",
                "new file mode 100644\n",
                "--- /dev/null\n",
                "+++ b/{file}\n",
                "@@ -0,0 +1 @@\n",
                "+{content}\n",
                "-- \n",
                "2.45.0\n",
            ),
            file = filename,
            content = content
        )
    };

    // item-pair: only 1/2 ingested initially.
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "pair-1".to_owned(),
            item_id: "item-pair".to_owned(),
            message_id: "<pair-1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(1),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v1 1/2] add part1".to_owned(),
            body_text: make_patch_body("part1.txt", "one"),
            raw_headers_json: r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#
                .to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("pair-1");

    // item-dup: duplicate 1/2 messages.
    for (id, msg_id) in [
        ("dup-1a", "<dup-1a@example.org>"),
        ("dup-1b", "<dup-1b@example.org>"),
    ] {
        upsert_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: id.to_owned(),
                item_id: "item-dup".to_owned(),
                message_id: msg_id.to_owned(),
                in_reply_to: None,
                references_json: "[]".to_owned(),
                series_version: Some(1),
                patch_index: Some(1),
                patch_total: Some(2),
                from_name: "Ada".to_owned(),
                from_addr: "ada@example.org".to_owned(),
                to_json: "[]".to_owned(),
                cc_json: "[]".to_owned(),
                subject: "[PATCH v1 1/2] dup".to_owned(),
                body_text: make_patch_body("dup.txt", "dup"),
                raw_headers_json:
                    r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#.to_owned(),
                sent_at: 100,
                created_at: 100,
            },
        )
        .await
        .expect("dup msg");
    }

    // item-gap: 1/3 and 3/3 present, missing 2/3.
    for (id, idx, file) in [("gap-1", 1, "g1.txt"), ("gap-3", 3, "g3.txt")] {
        upsert_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: id.to_owned(),
                item_id: "item-gap".to_owned(),
                message_id: format!("<{id}@example.org>"),
                in_reply_to: None,
                references_json: "[]".to_owned(),
                series_version: Some(1),
                patch_index: Some(idx),
                patch_total: Some(3),
                from_name: "Ada".to_owned(),
                from_addr: "ada@example.org".to_owned(),
                to_json: "[]".to_owned(),
                cc_json: "[]".to_owned(),
                subject: format!("[PATCH v1 {idx}/3] add {file}"),
                body_text: make_patch_body(file, id),
                raw_headers_json:
                    r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#.to_owned(),
                sent_at: 100 + idx,
                created_at: 100 + idx,
            },
        )
        .await
        .expect("gap msg");
    }
    tx.commit().await.expect("commit seed");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;

    // 1. Only 1/2 present -> 409 incomplete_patch_series and no DB worktree row created.
    let pair_incomplete = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pair/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(pair_incomplete.status, 409, "body={}", pair_incomplete.body);
    assert!(pair_incomplete.body.contains("incomplete_patch_series"));
    assert!(pair_incomplete.body.contains("2/2"));
    assert!(handle
        .db()
        .get_worktree_by_item("item-pair")
        .await
        .expect("query")
        .is_none());

    // 2. Duplicate 1/2 -> 409 incomplete_patch_series.
    let dup_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-dup/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(dup_resp.status, 409, "body={}", dup_resp.body);
    assert!(dup_resp.body.contains("incomplete_patch_series"));
    assert!(dup_resp.body.contains("duplicate"));

    // 3. Missing 2/3 -> 409 incomplete_patch_series.
    let gap_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-gap/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(gap_resp.status, 409, "body={}", gap_resp.body);
    assert!(gap_resp.body.contains("incomplete_patch_series"));
    assert!(gap_resp.body.contains("2/3"));

    // 4. Once 2/2 arrives, prepare succeeds cleanly and applies both patches.
    let mut tx2 = handle.db().begin().await.expect("begin tx2");
    upsert_mail_message_tx(
        &mut tx2,
        &MailMessageRecord {
            id: "pair-2".to_owned(),
            item_id: "item-pair".to_owned(),
            message_id: "<pair-2@example.org>".to_owned(),
            in_reply_to: Some("<pair-1@example.org>".to_owned()),
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(2),
            patch_total: Some(2),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v1 2/2] add part2".to_owned(),
            body_text: make_patch_body("part2.txt", "two"),
            raw_headers_json: r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#
                .to_owned(),
            sent_at: 101,
            created_at: 101,
        },
    )
    .await
    .expect("pair-2");
    tx2.commit().await.expect("commit pair-2");

    let pair_ok = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pair/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(pair_ok.status, 200, "body={}", pair_ok.body);
    let wt: WorktreeDto = serde_json::from_str(&pair_ok.body).expect("wt dto");
    assert_eq!(wt.status, WorktreeStatus::Ready);
    assert_eq!(
        fs::read_to_string(Path::new(&wt.path).join("part1.txt")).expect("part1"),
        "one\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&wt.path).join("part2.txt")).expect("part2"),
        "two\n"
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn merged_item_retains_both_worktrees_and_allows_independent_prepare_and_delete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let db_path = tmp.path().join("coranto.db");
    let (_base_sha, _pr_sha) = init_test_repo(&repo_dir);

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        worktree_root: Some(wt_root),
        static_dir: tmp.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let make_patch_body = |filename: &str, content: &str| {
        format!(
            concat!(
                "Add {file}.\n",
                "---\n",
                " {file} | 1 +\n",
                " 1 file changed, 1 insertion(+)\n",
                " create mode 100644 {file}\n",
                "\n",
                "diff --git a/{file} b/{file}\n",
                "new file mode 100644\n",
                "--- /dev/null\n",
                "+++ b/{file}\n",
                "@@ -0,0 +1 @@\n",
                "+{content}\n",
                "-- \n",
                "2.45.0\n",
            ),
            file = filename,
            content = content
        )
    };
    let mut tx = handle.db().begin_immediate().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    for (id, msg_id, file, rev_num, created_at) in [
        ("item-sec", "<sec@example.org>", "sec.txt", 1i64, 200),
        ("item-pri", "<pri@example.org>", "pri.txt", 2i64, 100),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: id.to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: format!("ext:{id}"),
                role: ItemRole::ToReview,
                title: id.to_owned(),
                author_name: "Ada".to_owned(),
                author_email: Some("ada@example.org".to_owned()),
                latest_revision: format!("v{rev_num}"),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at,
                updated_at: created_at,
            },
        )
        .await
        .expect("item");
        upsert_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: format!("msg-{id}"),
                item_id: id.to_owned(),
                message_id: msg_id.to_owned(),
                in_reply_to: None,
                references_json: "[]".to_owned(),
                series_version: Some(rev_num),
                patch_index: Some(1),
                patch_total: Some(1),
                from_name: "Ada".to_owned(),
                from_addr: "ada@example.org".to_owned(),
                to_json: "[]".to_owned(),
                cc_json: "[]".to_owned(),
                subject: format!("[PATCH v{rev_num} 1/1] add file"),
                body_text: make_patch_body(file, id),
                raw_headers_json:
                    r#"{"is_reply":false,"is_cover_letter":false,"has_diff_hunk":true}"#.to_owned(),
                sent_at: created_at,
                created_at,
            },
        )
        .await
        .expect("msg");
    }
    tx.commit().await.expect("commit");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;

    // 1. Prepare a worktree on `item-sec` before merge.
    let wt_sec_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-sec/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(wt_sec_resp.status, 200, "{}", wt_sec_resp.body);
    let wt_sec: WorktreeDto = serde_json::from_str(&wt_sec_resp.body).expect("wt_sec");
    assert!(Path::new(&wt_sec.path).exists());

    // 2. Merge `item-sec` into `item-pri`; `wt_sec` is reparented to `item-pri`.
    let mut merge_tx = handle.db().begin_immediate().await.expect("begin merge");
    coranto_db::store::merge_items_tx(&mut merge_tx, "item-pri", "item-sec", 300)
        .await
        .expect("merge");
    merge_tx.commit().await.expect("commit merge");

    // 3. Preparing a worktree on `item-pri` MUST create its own leaf path instead
    //    of hijacking and orphaning `wt_sec`'s directory.
    let wt_pri_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pri/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(wt_pri_resp.status, 200, "{}", wt_pri_resp.body);
    let wt_pri: WorktreeDto = serde_json::from_str(&wt_pri_resp.body).expect("wt_pri");
    assert_ne!(wt_pri.id, wt_sec.id);
    assert_ne!(wt_pri.path, wt_sec.path);
    assert!(Path::new(&wt_sec.path).exists());
    assert!(Path::new(&wt_pri.path).exists());

    // 4. Deleting the reparented `wt_sec` succeeds using `origin_item_id`,
    //    leaving `wt_pri` untouched.
    let del_sec = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt_sec.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_sec.status, 204, "{}", del_sec.body);
    assert!(!Path::new(&wt_sec.path).exists());
    assert!(Path::new(&wt_pri.path).exists());

    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/worktrees",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: WorktreeListResponse = serde_json::from_str(&list_resp.body).expect("list");
    assert_eq!(list.worktrees.len(), 1);
    assert_eq!(list.worktrees[0].id, wt_pri.id);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn delete_repo_rejects_prepared_worktree_active_lease_and_running_sync() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let db_path = tmp.path().join("coranto.db");
    let (_base_sha, pr_sha) = init_test_repo(&repo_dir);

    let ready_flag = tmp.path().join("sync-ready");
    let release_fifo = tmp.path().join("sync-release");
    let status = std::process::Command::new("mkfifo")
        .arg(&release_fifo)
        .status()
        .expect("mkfifo");
    assert!(status.success());

    let mock_gh = tmp.path().join("mock-gh.sh");
    fs::write(
        &mock_gh,
        format!(
            // One release covers repository discovery and the explicit subscription.
            r#"#!/bin/sh
if [ ! -f "{ready}" ]; then
  echo ready > "{ready}"
  cat "{release}" > /dev/null
fi
case "$*" in
  *CorantoSearch*) echo '{{"data":{{"viewer":{{"login":"me-user"}},"search":{{"nodes":[],"totalCount":0,"pageInfo":{{"hasNextPage":false}}}}}}}}'; exit 0 ;;
  *CorantoOpenPrs*) echo '{{"data":{{"viewer":{{"login":"me"}},"repository":{{"pullRequests":{{"nodes":[],"pageInfo":{{"hasNextPage":false}}}}}}}}}}' ;;
  *) echo '[]' ;;
esac
"#,
            ready = ready_flag.display(),
            release = release_fifo.display()
        ),
    )
    .expect("write mock gh");
    let mut perms = fs::metadata(&mock_gh).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&mock_gh, perms).expect("chmod");

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        worktree_root: Some(wt_root),
        gh_bin: mock_gh,
        static_dir: tmp.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-wt".to_owned(),
            slug: "org/repo-wt".to_owned(),
            display_name: "RepoWT".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo wt");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-sync".to_owned(),
            slug: "org/repo-sync".to_owned(),
            display_name: "RepoSync".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo sync");
    coranto_db::inbox::insert_subscription_tx(
        &mut tx,
        &coranto_db::SubscriptionRecord {
            id: "sub-sync".to_owned(),
            repo_id: "repo-sync".to_owned(),
            kind: "github_pr_query".to_owned(),
            query: "is:open".to_owned(),
            enabled: true,
            last_synced_at: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("sub sync");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-wt".to_owned(),
            repo_id: "repo-wt".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "WT item".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: pr_sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item wt");
    tx.commit().await.expect("commit");

    // 1. Prepare a worktree; DELETE repo must return 409 and preserve the worktree row.
    let wt_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-wt/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(wt_resp.status, 200, "{}", wt_resp.body);
    let wt: WorktreeDto = serde_json::from_str(&wt_resp.body).expect("wt dto");

    let del_with_wt = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-wt",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_with_wt.status, 409, "{}", del_with_wt.body);
    assert!(handle
        .db()
        .get_worktree(&wt.id)
        .await
        .expect("get wt")
        .is_some());

    // 2. Active lease returns 409 repo_has_active_worktree_lease.
    let lease = handle
        .worktrees()
        .leases()
        .acquire(&wt.id, Path::new(&wt.path))
        .expect("acquire lease");
    let del_with_lease = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-wt",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_with_lease.status, 409, "{}", del_with_lease.body);
    assert!(del_with_lease
        .body
        .contains("repo_has_active_worktree_lease"));
    drop(lease);

    // 3. In-flight sync returns 409 repo_sync_in_progress until sync finishes.
    let origin_sync = origin.clone();
    let cookie_sync = cookie.clone();
    let csrf_sync = csrf.clone();
    let sync_task = tokio::spawn(async move {
        send_http(
            addr,
            "POST",
            "/api/v1/repos/repo-sync/sync",
            &[
                ("Cookie", &cookie_sync),
                ("Origin", &origin_sync),
                ("X-Coranto-Csrf", &csrf_sync),
            ],
            None,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !ready_flag.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("wait sync ready");

    let del_during_sync = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-sync",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_during_sync.status, 409, "{}", del_during_sync.body);
    assert!(del_during_sync.body.contains("repo_sync_in_progress"));

    // Release FIFO barrier and await sync completion.
    fs::write(&release_fifo, "go\n").expect("release fifo");
    let sync_resp = sync_task.await.expect("join sync");
    assert_eq!(sync_resp.status, 200, "{}", sync_resp.body);

    let del_after_sync = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-sync",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_after_sync.status, 204, "{}", del_after_sync.body);

    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_cancels_in_flight_worktree_prepare_and_delete() {
    use std::os::unix::fs::PermissionsExt;

    for operation in ["prepare", "delete"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let ready_flag = dir.path().join("git-started");
        let mock_git = dir.path().join("mock-git");
        let repo_dir = dir.path().join("repo");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");
        if operation == "delete" {
            let init = Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&repo_dir)
                .output()
                .expect("git init repo");
            assert!(init.status.success(), "git init failed");
        }

        let wt_root = dir.path().join("wt");
        let real_git = "/usr/bin/git";
        // For "prepare", block inside rev-parse; for "delete", block inside worktree remove.
        let trigger_arg = if operation == "prepare" {
            "rev-parse"
        } else {
            "remove"
        };
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"{trigger_arg}\" ]; then\n    echo started > '{}'\n    exec sleep 30\n  fi\ndone\nexec {real_git} \"$@\"\n",
            ready_flag.display()
        );
        fs::write(&mock_git, script).expect("write mock git");
        fs::set_permissions(&mock_git, fs::Permissions::from_mode(0o755)).expect("chmod");

        let handle = start_server(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("addr"),
            db_path: Some(dir.path().join("coranto.db")),
            worktree_root: Some(wt_root.clone()),
            git_bin: mock_git,
            cli_timeout: std::time::Duration::from_secs(30),
            ..DaemonConfig::default()
        })
        .await
        .expect("start server");

        let mut tx = handle.db().begin().await.expect("begin");
        upsert_repository_tx(
            &mut tx,
            &RepositoryRecord {
                id: "repo-c".to_owned(),
                slug: "org/cancel".to_owned(),
                display_name: "Cancel".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: Some(repo_dir.display().to_string()),
                pinned_slot: None,
                created_at: 1,
                updated_at: 1,
            },
        )
        .await
        .expect("repo");
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: "item-c".to_owned(),
                repo_id: "repo-c".to_owned(),
                protocol: ProtocolKind::GithubPr,
                external_id: "pr:1".to_owned(),
                role: ItemRole::ToReview,
                title: "Cancel test".to_owned(),
                author_name: "Dev".to_owned(),
                author_email: None,
                latest_revision: "abcdef1".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 1,
                updated_at: 1,
            },
        )
        .await
        .expect("item");

        if operation == "delete" {
            let planned = handle
                .worktrees()
                .planned_path("org/cancel", "item-c")
                .expect("planned path");
            fs::create_dir_all(&planned).expect("mkdir planned");
            upsert_worktree_tx(
                &mut tx,
                &WorktreeRecord {
                    id: "wt-c".to_owned(),
                    item_id: "item-c".to_owned(),
                    repo_id: "repo-c".to_owned(),
                    path: planned.display().to_string(),
                    base_commit: "abcdef1".to_owned(),
                    applied_revision: "abcdef1".to_owned(),
                    status: WorktreeStatus::Ready,
                    disk_bytes: 0,
                    last_used_at: 1,
                    created_at: 1,
                    updated_at: 1,
                },
            )
            .await
            .expect("wt");
        }
        tx.commit().await.expect("commit");

        let addr = handle.addr();
        let (origin, cookie, csrf) = login(&handle).await;
        let op_task = tokio::spawn(async move {
            if operation == "prepare" {
                send_http(
                    addr,
                    "POST",
                    "/api/v1/items/item-c/worktree",
                    &[
                        ("Cookie", &cookie),
                        ("Origin", &origin),
                        ("X-Coranto-Csrf", &csrf),
                    ],
                    Some("{}"),
                )
                .await
            } else {
                send_http(
                    addr,
                    "DELETE",
                    "/api/v1/worktrees/wt-c",
                    &[
                        ("Cookie", &cookie),
                        ("Origin", &origin),
                        ("X-Coranto-Csrf", &csrf),
                    ],
                    None,
                )
                .await
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !ready_flag.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{operation}: mock git did not start"));

        // Daemon shutdown must cancel the in-flight operation promptly (well under 30s).
        let start = std::time::Instant::now();
        handle.shutdown().await.expect("shutdown");
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "{operation}: shutdown took too long ({elapsed:?}); command was not cancelled"
        );
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), op_task).await;
    }
}

#[tokio::test]
async fn prepare_worktree_reuse_preserves_ml_base_commit_and_reconciles_existing_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Dev"],
        vec!["config", "user.email", "dev@example.org"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .output()
            .expect("git init");
        assert!(out.status.success());
    }
    fs::write(repo_dir.join("base.txt"), "base\n").expect("write base");
    for args in [vec!["add", "."], vec!["commit", "-m", "initial"]] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .output()
            .expect("git commit");
        assert!(out.status.success());
    }
    let base_sha = String::from_utf8_lossy(
        &Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo_dir)
            .output()
            .expect("rev-parse")
            .stdout,
    )
    .trim()
    .to_owned();

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(dir.path().join("coranto.db")),
        worktree_root: Some(dir.path().join("wt")),
        cli_timeout: std::time::Duration::from_secs(15),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "org/ml".to_owned(),
            display_name: "ML".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Series".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-1".to_owned(),
            item_id: "item-ml".to_owned(),
            message_id: "<p1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Ada".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v1 1/1] add feature".to_owned(),
            body_text: concat!(
                "Add feature file.\n",
                "---\n",
                "diff --git a/feat.txt b/feat.txt\n",
                "new file mode 100644\n",
                "--- /dev/null\n",
                "+++ b/feat.txt\n",
                "@@ -0,0 +1 @@\n",
                "+feature\n",
            )
            .to_owned(),
            raw_headers_json: r#"{"has_diff_hunk":true}"#.to_owned(),
            sent_at: 10,
            created_at: 10,
        },
    )
    .await
    .expect("mail");
    tx.commit().await.expect("commit");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;

    // 1. Initial prepare records original pre-patch base_commit.
    let first = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(first.status, 200, "{}", first.body);
    let wt1: WorktreeDto = serde_json::from_str(&first.body).expect("wt1");
    assert_eq!(wt1.base_commit, base_sha);

    // 2. Second prepare (reuse) preserves the original pre-patch base_commit (not patched HEAD).
    let second = send_http(
        addr,
        "POST",
        "/api/v1/items/item-ml/worktree",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(second.status, 200, "{}", second.body);
    let wt2: WorktreeDto = serde_json::from_str(&second.body).expect("wt2");
    assert_eq!(wt2.id, wt1.id);
    assert_eq!(
        wt2.base_commit, base_sha,
        "reused worktree must preserve pre-patch base_commit"
    );

    // 3. Concurrent prepare requests racing on initial creation both succeed or return 409 cleanly
    //    without leaving duplicate or stale worktree IDs.
    let del = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt1.id),
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del.status, 204, "{}", del.body);

    let (o1, c1, t1) = (origin.clone(), cookie.clone(), csrf.clone());
    let (o2, c2, t2) = (origin.clone(), cookie.clone(), csrf.clone());
    let h1 = [
        ("Cookie", c1.as_str()),
        ("Origin", o1.as_str()),
        ("X-Coranto-Csrf", t1.as_str()),
    ];
    let h2 = [
        ("Cookie", c2.as_str()),
        ("Origin", o2.as_str()),
        ("X-Coranto-Csrf", t2.as_str()),
    ];
    let (r1, r2) = tokio::join!(
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-ml/worktree",
            &h1,
            Some("{}")
        ),
        send_http(
            addr,
            "POST",
            "/api/v1/items/item-ml/worktree",
            &h2,
            Some("{}")
        ),
    );
    assert!(
        (r1.status == 200 && (r2.status == 200 || r2.status == 409))
            || (r2.status == 200 && r1.status == 409),
        "unexpected concurrent statuses: r1={} ({}), r2={} ({})",
        r1.status,
        r1.body,
        r2.status,
        r2.body
    );
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/worktrees",
        &[("Cookie", &cookie), ("Origin", &origin)],
        None,
    )
    .await;
    let list: WorktreeListResponse = serde_json::from_str(&list_resp.body).expect("list");
    assert_eq!(list.worktrees.len(), 1);
    assert_eq!(list.worktrees[0].base_commit, base_sha);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn workbench_keeps_index_and_snapshots_separate() {
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let (handle, repo, _, base, head) = seeded_review_items(&tmp).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let headers = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let addr = handle.addr();
    let call = |body: Value, status| async move {
        let r = send_http(
            addr,
            "POST",
            "/api/v1/repos/repo-gh/workbench",
            &headers,
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(r.status, status, "{}", r.body);
        serde_json::from_str::<Value>(&r.body).unwrap()
    };
    let inspect = |scope: &str| json!({"scope":scope,"operation":{"action":"inspect"}});
    git(&repo, &["branch", "--set-upstream-to=pr-42", "main"]);
    let status = call(inspect("staged"), 200).await;
    assert_eq!(status["upstream"], "pr-42");
    assert_eq!(status["ahead"], 0);
    assert_eq!(status["behind"], 1);
    assert!(status["local_branches"]
        .as_array()
        .unwrap()
        .contains(&json!("pr-42")));
    let mut branch = inspect("branch");
    branch["target"] = json!("pr-42");
    branch["base"] = json!("main");
    assert_eq!(call(branch.clone(), 200).await["target"], head);
    branch["scope"] = json!("merge");
    assert_eq!(call(branch, 200).await["files"][0]["display_path"], "app.c");
    let mut commit = inspect("commit");
    commit["target"] = json!(head);
    assert_eq!(call(commit, 200).await["base"], base);
    // Simulate a same-size edit within one filesystem timestamp tick.
    git(&repo, &["config", "core.trustctime", "false"]);
    let tick = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let stamp = |path: &Path| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(tick)
            .unwrap()
    };
    let app = repo.join("app.c");
    stamp(&app);
    git(&repo, &["update-index", "--really-refresh"]);
    stamp(&repo.join(".git/index"));
    fs::write(&app, "int main(void) { return 2; }\n").unwrap();
    stamp(&app);
    let counts = handle.db().list_pinned_repo_tiles(200).await.unwrap();
    let old = call(inspect("unstaged"), 200).await;
    assert_eq!(old["files"][0]["display_path"], "app.c");
    let stage = json!({"scope":"unstaged","operation":{"action":"stage","file":0,"hunk":0,"fingerprint":old["fingerprint"]}});
    call(stage.clone(), 200).await;
    call(stage, 409).await;
    let staged = call(inspect("staged"), 200).await;
    fs::write(repo.join("app.c"), "int main(void) { return 3; }\n").unwrap();
    fs::write(repo.join("new file.c"), "// hello\n").unwrap();
    let pending = call(inspect("unstaged"), 200).await;
    assert_eq!(pending["files"].as_array().unwrap().len(), 2);
    let snap=call(json!({"scope":"unstaged","operation":{"action":"snapshot","fingerprint":pending["fingerprint"]}}),200).await;
    let id = snap["item_id"].as_str().unwrap();
    let sha = snap["revision"].as_str().unwrap();
    assert!(git(&repo, &["show", &format!("{sha}^:app.c")]).contains("return 2"));
    assert!(git(&repo, &["show", &format!("{sha}:app.c")]).contains("return 3"));
    assert_eq!(
        git(&repo, &["show", &format!("{sha}:new file.c")]),
        "// hello"
    );
    assert_eq!(
        handle.db().list_pinned_repo_tiles(200).await.unwrap(),
        counts
    );
    assert!(handle.db().get_pr_record(id).await.unwrap().is_none());
    run_local_review(&handle, id, "Review this patch", sha).await;
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), base);
    assert!(git(&repo, &["show", ":app.c"]).contains("return 2"));
    call(json!({"scope":"staged","operation":{"action":"unstage","file":0,"hunk":null,"fingerprint":staged["fingerprint"]}}),200).await;
    assert!(git(&repo, &["diff", "--cached"]).is_empty());
    assert!(fs::read_to_string(repo.join("app.c"))
        .unwrap()
        .contains("return 3"));
    let open =
        |name: &str| json!({"scope":"working","operation":{"action":"open_branch","name":name}});
    call(open("missing"), 400).await;
    call(open("main"), 400).await;
    let linked = call(open("pr-42"), 200).await;
    assert_eq!(linked["head"], head);
    assert_eq!(
        git(
            Path::new(linked["checkout"].as_str().unwrap()),
            &["branch", "--show-current"]
        ),
        "pr-42"
    );
    assert!(fs::read_to_string(repo.join("app.c"))
        .unwrap()
        .contains("return 3"));
    let made = call(
        json!({"scope":"working","operation":{"action":"create","name":"test/check"}}),
        200,
    )
    .await;
    assert!(Path::new(made["checkout"].as_str().unwrap())
        .join("app.c")
        .exists());
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn workbench_source_edits_are_scoped_and_versioned() {
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let (handle, repo, _, _, _) = seeded_review_items(&tmp).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let headers = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let addr = handle.addr();
    let call = |path: &str, operation: Value, status| {
        let body = json!({"checkout":null,"path":path,"operation":operation}).to_string();
        async move {
            let r = send_http(
                addr,
                "POST",
                "/api/v1/repos/repo-gh/workbench/source",
                &headers,
                Some(&body),
            )
            .await;
            assert_eq!(r.status, status, "{}", r.body);
            serde_json::from_str::<Value>(&r.body).unwrap()
        }
    };
    let read = json!({"action":"read","known_version":null});
    let list = json!({"action":"list"});
    fs::create_dir(repo.join("src")).unwrap();
    fs::write(repo.join("src/new file.c"), "int x;\r\n").unwrap();
    fs::write(repo.join(".env"), "dummy").unwrap();
    fs::write(repo.join("binary"), [0u8]).unwrap();
    let root = call("", list.clone(), 200).await;
    assert_eq!(root["directories"], json!(["src"]));
    assert_eq!(root["files"], json!(["app.c", "binary"]));
    assert_eq!(
        call("NEW FILE", json!({"action":"find"}), 200).await["files"],
        json!(["src/new file.c"])
    );
    for name in [
        "../outside",
        ".git/config",
        ".env",
        "binary",
        "/absolute",
        "src/../../app.c",
    ] {
        call(name, read.clone(), 400).await;
        call(name, json!({"action":"analyze","content":"int x;"}), 400).await;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(repo.join("app.c"), repo.join("linked")).unwrap();
        std::os::unix::fs::symlink(&repo, repo.join("linked_dir")).unwrap();
        call("linked", read.clone(), 400).await;
        call("linked_dir", list, 400).await;
    }
    let old = call("src/new file.c", read, 200).await;
    assert_eq!(old["content"], "int x;\r\n");
    let version = old["version"].clone();
    assert!(call(
        "src/new file.c",
        json!({"action":"read","known_version":version}),
        200
    )
    .await["content"]
        .is_null());
    let save = json!({"action":"write","version":version,"content":"int y;\r\n"});
    call("src/new file.c", save.clone(), 200).await;
    assert_eq!(
        fs::read_to_string(repo.join("src/new file.c")).unwrap(),
        "int y;\r\n"
    );
    fs::write(repo.join("src/new file.c"), "external").unwrap();
    call("src/new file.c", save, 409).await;
    assert_eq!(
        fs::read_to_string(repo.join("src/new file.c")).unwrap(),
        "external"
    );
    assert!(git(&repo, &["diff", "--cached"]).is_empty());
    let records:Vec<String>=sqlx::query_scalar("SELECT payload_json FROM audit_log WHERE json_extract(payload_json, '$.operation')='source_save'").fetch_all(handle.db().pool()).await.unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].contains("src/new file.c"));
    assert!(!records[0].contains("int y"));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn workbench_source_write_runs_file_io_outside_sqlite_write_lock() {
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let (handle, repo, _, _, _) = seeded_review_items(&tmp).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let addr = handle.addr();

    let read_body = json!({
        "checkout": null,
        "path": "app.c",
        "operation": {"action": "read", "known_version": null}
    })
    .to_string();
    let read_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-gh/workbench/source",
        &[
            ("Origin", origin.as_str()),
            ("Cookie", cookie.as_str()),
            ("X-Coranto-Csrf", csrf.as_str()),
        ],
        Some(&read_body),
    )
    .await;
    assert_eq!(read_resp.status, 200, "{}", read_resp.body);
    let version = serde_json::from_str::<Value>(&read_resp.body).unwrap()["version"].clone();

    // Acquire the SQLite write lock before triggering the source save.
    let mut lock_tx = handle
        .db()
        .begin_immediate()
        .await
        .expect("begin_immediate");
    coranto_db::store::append_audit_log_tx(
        &mut lock_tx,
        &coranto_db::NewAuditLogEntry {
            created_at: 1_700_000_001,
            actor: "test".to_owned(),
            event_type: coranto_core::AuditEventKind::HumanDraftEdit,
            item_id: None,
            payload_json: r#"{"operation":"lock_holder"}"#.to_owned(),
        },
    )
    .await
    .expect("hold write lock");

    let write_body = json!({
        "checkout": null,
        "path": "app.c",
        "operation": {"action": "write", "version": version, "content": "int saved_outside_tx;\n"}
    })
    .to_string();
    let origin_owned = origin.clone();
    let cookie_owned = cookie.clone();
    let csrf_owned = csrf.clone();
    let write_task = tokio::spawn(async move {
        send_http(
            addr,
            "POST",
            "/api/v1/repos/repo-gh/workbench/source",
            &[
                ("Origin", origin_owned.as_str()),
                ("Cookie", cookie_owned.as_str()),
                ("X-Coranto-Csrf", csrf_owned.as_str()),
            ],
            Some(&write_body),
        )
        .await
    });

    // The atomic file replace must complete even while `lock_tx` holds SQLite's
    // write lock, proving blocking file I/O runs outside the write transaction.
    let app_path = repo.join("app.c");
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if fs::read_to_string(&app_path).ok().as_deref() == Some("int saved_outside_tx;\n") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("file write should not wait on the SQLite write lock");

    // Audit row is not committed yet because the write lock is still held.
    let pending_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE json_extract(payload_json, '$.operation')='source_save'",
    )
    .fetch_one(handle.db().pool())
    .await
    .unwrap();
    assert_eq!(pending_audits, 0);

    lock_tx.commit().await.expect("release write lock");

    let write_resp = write_task.await.expect("join write task");
    assert_eq!(write_resp.status, 200, "{}", write_resp.body);

    let saved_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE json_extract(payload_json, '$.operation')='source_save'",
    )
    .fetch_one(handle.db().pool())
    .await
    .unwrap();
    assert_eq!(saved_audits, 1);
    let holder_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE json_extract(payload_json, '$.operation')='lock_holder'",
    )
    .fetch_one(handle.db().pool())
    .await
    .unwrap();
    assert_eq!(holder_audits, 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn workbench_live_chat_binds_checkout_and_branch() {
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let (handle, repo, _, _, _) = seeded_review_items(&tmp).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let headers = [
        ("Origin", origin.as_str()),
        ("Cookie", cookie.as_str()),
        ("X-Coranto-Csrf", csrf.as_str()),
    ];
    let addr = handle.addr();
    let call = |suffix: &'static str, body: Value, status| async move {
        let r = send_http(
            addr,
            "POST",
            &format!("/api/v1/repos/repo-gh/workbench/chat{suffix}"),
            &headers,
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(r.status, status, "{}", r.body);
        serde_json::from_str::<Value>(&r.body).unwrap()
    };
    let agent = json!({"checkout":repo});
    let session = call("", agent.clone(), 200).await;
    assert_eq!(session, call("", agent.clone(), 200).await);
    call("", json!({"checkout":tmp.path()}), 400).await;
    let run = json!({"revision":session["revision"],"provider":"codex","prompt":"Review this PR","contexts":[]});
    let turn = json!({"workspace":agent,"run":run});
    let result = call("/run", turn.clone(), 202).await;
    assert_eq!(result["worktree_path"], json!(repo));
    git(&repo, &["switch", "-c", "new-branch"]);
    call("/run", turn, 409).await;
    handle.shutdown().await.unwrap();
}
