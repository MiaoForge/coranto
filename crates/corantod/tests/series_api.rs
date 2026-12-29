use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use coranto_approval::canonical_payload_sha256;
use coranto_core::{
    AuditEventKind, ItemRole, ProtocolKind, SaveCoverLetterRequest, SaveCoverLetterResponse,
    SeriesCheckpatchResponse, SeriesMaintainersResponse, SeriesPreflightResponse,
    SeriesPrepResponse, SeriesReorderRequest, SeriesReorderResponse, TriageState, WorktreeStatus,
};
use coranto_db::{ItemRecord, RepositoryRecord, WorktreeRecord};
use coranto_worktree::build_worktree_path;
use corantod::{start_server, DaemonConfig, DaemonHandle};
use http::{header, Method, StatusCode};
use serde_json::json;
use tempfile::TempDir;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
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

fn write_mock_b4(dir: &Path, log_path: &Path) -> PathBuf {
    let path = dir.join("mock-b4");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n  --version) echo '0.14.2'; exit 0 ;;\n  prep) echo 'branch: b4/api-test'; exit 0 ;;\n  send) exit 99 ;;\n  *) exit 1 ;;\nesac\n",
        log_path.display()
    );
    fs::write(&path, body).expect("write mock b4");
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
    }
    path
}

async fn start_test_daemon(tmp: &TempDir, b4_bin: PathBuf) -> (DaemonHandle, String, String) {
    let wt_root = tmp.path().join("wt");
    fs::create_dir_all(&wt_root).expect("mkdir wt root");

    let cfg = DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(tmp.path().join("test.db")),
        worktree_root: Some(wt_root),
        static_dir: tmp.path().join("missing-static"),
        b4_bin,
        ..DaemonConfig::default()
    };
    let handle = start_server(cfg).await.expect("start server");
    let base_url = format!("http://{}", handle.addr());

    let (status, headers, body) = raw_request(
        &base_url,
        Method::POST,
        "/api/v1/auth/session",
        None,
        None,
        Some(json!({ "bootstrap_secret": handle.bootstrap_secret() }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let cookie = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v.split(';').next().unwrap_or("").to_owned())
        .expect("set-cookie");
    let parsed: serde_json::Value = serde_json::from_str(&body).expect("session json");
    let csrf = parsed["csrf_token"].as_str().expect("csrf").to_owned();
    (handle, cookie, csrf)
}

async fn raw_request(
    base_url: &str,
    method: Method,
    path: &str,
    cookie: Option<&str>,
    csrf: Option<&str>,
    json_body: Option<String>,
) -> (StatusCode, Vec<(String, String)>, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let host_port = base_url.strip_prefix("http://").expect("http url");
    let mut stream = TcpStream::connect(host_port).await.expect("connect");

    let body_bytes = json_body.unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nOrigin: {base_url}\r\nConnection: close\r\n"
    );
    if let Some(c) = cookie {
        req.push_str(&format!("{}: {c}\r\n", header::COOKIE));
    }
    if let Some(t) = csrf {
        req.push_str(&format!("X-Coranto-Csrf: {t}\r\n"));
    }
    if !body_bytes.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");
    req.push_str(&body_bytes);

    stream.write_all(req.as_bytes()).await.expect("write");
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.expect("read");
    let resp_str = String::from_utf8_lossy(&resp).into_owned();
    let (head, body) = resp_str.split_once("\r\n\r\n").expect("http split");
    let mut lines = head.lines();
    let status_line = lines.next().expect("status line");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("code")
        .parse()
        .expect("parse code");
    let headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_owned(), v.trim().to_owned()))
        })
        .collect();
    (
        StatusCode::from_u16(code).expect("status"),
        headers,
        body.to_owned(),
    )
}

async fn seed_mail_item_with_worktree(handle: &DaemonHandle) -> (String, String, PathBuf, String) {
    let repo_slug = "linux/kernel";
    let item_id = "ml-item-1";
    let wt_path =
        build_worktree_path(handle.worktrees().root(), repo_slug, item_id).expect("worktree path");
    fs::create_dir_all(&wt_path).expect("mkdir wt");

    run_git(&wt_path, &["init", "-b", "main"]);
    run_git(&wt_path, &["config", "user.name", "Author"]);
    run_git(&wt_path, &["config", "user.email", "author@example.com"]);
    fs::write(wt_path.join("base.txt"), "base\n").expect("base");
    run_git(&wt_path, &["add", "base.txt"]);
    run_git(&wt_path, &["commit", "-m", "base"]);
    let base_oid = run_git(&wt_path, &["rev-parse", "HEAD"]);
    run_git(&wt_path, &["checkout", "--detach", &base_oid]);

    fs::create_dir_all(wt_path.join("scripts")).expect("mkdir scripts");
    fs::write(
        wt_path.join("scripts/get_maintainer.pl"),
        "#!/usr/bin/perl\nprint \"Alice Maint <alice\\@example.com> (maintainer:SUB)\\n\";\nprint \"linux-dev\\@vger.kernel.org (open list:SUB)\\n\";\n",
    )
    .expect("get_maintainer");
    fs::write(
        wt_path.join("scripts/checkpatch.pl"),
        "#!/usr/bin/perl\nprint \"CHECK:STYLE: check spacing\\n#8: FILE: p1.c:1:\\n\";\nexit 1;\n",
    )
    .expect("checkpatch");
    run_git(&wt_path, &["add", "scripts"]);
    run_git(&wt_path, &["commit", "-m", "scripts: add mock tools"]);
    let scripts_base = run_git(&wt_path, &["rev-parse", "HEAD"]);

    fs::write(wt_path.join("p1.c"), "int p1(void) { return 1; }\n").expect("p1");
    run_git(&wt_path, &["add", "p1.c"]);
    run_git(&wt_path, &["commit", "-m", "p1: first patch"]);

    fs::write(wt_path.join("p2.c"), "int p2(void) { return 2; }\n").expect("p2");
    run_git(&wt_path, &["add", "p2.c"]);
    run_git(&wt_path, &["commit", "-m", "p2: second patch"]);

    let mut tx = handle.db().begin().await.expect("begin");
    coranto_db::store::upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: repo_slug.to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(wt_path.display().to_string()),
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("upsert repo");

    coranto_db::store::upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: item_id.to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series-26".to_owned(),
            role: ItemRole::Authored,
            title: "Series #26".to_owned(),
            author_name: "Author".to_owned(),
            author_email: Some("author@example.com".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("upsert item");

    let wt_id = "wt-ml-26".to_owned();
    coranto_db::worktree::upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: wt_id.clone(),
            item_id: item_id.to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: wt_path.display().to_string(),
            base_commit: scripts_base.clone(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 100,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("upsert wt");
    tx.commit().await.expect("commit");

    (item_id.to_owned(), wt_id, wt_path, scripts_base)
}

#[tokio::test]
async fn series_api_full_flow_auth_lease_and_audit() {
    let tmp = TempDir::new().expect("tempdir");
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log);
    let (handle, cookie, csrf) = start_test_daemon(&tmp, b4_bin).await;
    let base_url = format!("http://{}", handle.addr());

    let (item_id, wt_id, wt_path, _base_oid) = seed_mail_item_with_worktree(&handle).await;

    // 1. Unauthenticated request rejected.
    let (status, _, _) = raw_request(
        &base_url,
        Method::GET,
        &format!("/api/v1/items/{item_id}/series/prep"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 2. GET /series/prep returns commits and tool statuses.
    let (status, _, body) = raw_request(
        &base_url,
        Method::GET,
        &format!("/api/v1/items/{item_id}/series/prep"),
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let prep: SeriesPrepResponse = serde_json::from_str(&body).expect("prep dto");
    assert!(prep.worktree_available);
    assert!(prep.tools.b4.available);
    assert!(prep.tools.get_maintainer.available);
    assert!(prep.tools.checkpatch.available);
    assert_eq!(prep.commits.len(), 2);

    // 3. PUT /series/cover-letter requires CSRF and persists draft + audit_log.
    let cover_req = SaveCoverLetterRequest {
        subject: "Series #26 v2".to_owned(),
        version: 2,
        body_72col: "Summary paragraph within 72 columns.".to_owned(),
        changelog: Vec::new(),
        to: vec!["Alice Maint <alice@example.com>".to_owned()],
        cc: vec!["linux-dev@vger.kernel.org".to_owned()],
        trailers: Vec::new(),
        base_ref: None,
    };
    let (status, _, _) = raw_request(
        &base_url,
        Method::PUT,
        &format!("/api/v1/items/{item_id}/series/cover-letter"),
        Some(&cookie),
        None,
        Some(serde_json::to_string(&cover_req).expect("ser")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, body) = raw_request(
        &base_url,
        Method::PUT,
        &format!("/api/v1/items/{item_id}/series/cover-letter"),
        Some(&cookie),
        Some(&csrf),
        Some(serde_json::to_string(&cover_req).expect("ser")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let saved: SaveCoverLetterResponse = serde_json::from_str(&body).expect("saved dto");
    assert_eq!(saved.cover_letter.version, 2);

    // 4. POST /series/reorder rejects when a worktree lease is held.
    let lease = handle
        .worktrees()
        .leases()
        .acquire(&wt_id, &wt_path)
        .expect("acquire lease");
    let reorder_req = SeriesReorderRequest {
        ordered_oids: vec![prep.commits[1].oid.clone(), prep.commits[0].oid.clone()],
        base_commit: None,
    };
    let (status, _, _) = raw_request(
        &base_url,
        Method::POST,
        &format!("/api/v1/items/{item_id}/series/reorder"),
        Some(&cookie),
        Some(&csrf),
        Some(serde_json::to_string(&reorder_req).expect("ser")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    drop(lease);

    // 5. POST /series/reorder succeeds once lease is released.
    let (status, _, body) = raw_request(
        &base_url,
        Method::POST,
        &format!("/api/v1/items/{item_id}/series/reorder"),
        Some(&cookie),
        Some(&csrf),
        Some(serde_json::to_string(&reorder_req).expect("ser")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let reordered: SeriesReorderResponse = serde_json::from_str(&body).expect("reordered dto");
    assert_eq!(reordered.method, "git_cherry_pick");
    assert!(reordered.b4_prep_detected);
    assert_eq!(reordered.commits[0].subject, "p2: second patch");
    assert_eq!(reordered.commits[1].subject, "p1: first patch");

    // 6. POST /series/maintainers and /series/checkpatch.
    let (status, _, body) = raw_request(
        &base_url,
        Method::POST,
        &format!("/api/v1/items/{item_id}/series/maintainers"),
        Some(&cookie),
        Some(&csrf),
        Some("{}".to_owned()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let maint: SeriesMaintainersResponse = serde_json::from_str(&body).expect("maint dto");
    assert!(maint.available);
    assert_eq!(maint.to.len(), 1);
    assert_eq!(maint.cc.len(), 1);

    let (status, _, body) = raw_request(
        &base_url,
        Method::POST,
        &format!("/api/v1/items/{item_id}/series/checkpatch"),
        Some(&cookie),
        Some(&csrf),
        Some("{}".to_owned()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let cp: SeriesCheckpatchResponse = serde_json::from_str(&body).expect("cp dto");
    assert!(cp.available);
    assert_eq!(cp.check_count, 2);

    // 7. POST /series/preflight persists immutable DryRunSnapshot in audit_log.
    let (status, _, body) = raw_request(
        &base_url,
        Method::POST,
        &format!("/api/v1/items/{item_id}/series/preflight"),
        Some(&cookie),
        Some(&csrf),
        Some("{}".to_owned()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let preflight: SeriesPreflightResponse = serde_json::from_str(&body).expect("preflight dto");
    assert!(preflight.ok);
    assert_eq!(
        preflight.payload_sha256,
        canonical_payload_sha256(&preflight.payload)
    );

    let audits = handle.db().list_audit_logs().await.expect("audits");
    assert!(audits
        .iter()
        .any(|a| a.item_id.as_deref() == Some(item_id.as_str())
            && a.event_type == AuditEventKind::HumanDraftEdit.as_str()));
    assert!(audits.iter().any(|a| a.id == preflight.dry_run_audit_id
        && a.item_id.as_deref() == Some(item_id.as_str())
        && a.event_type == AuditEventKind::DryRunSnapshot.as_str()));

    let b4_logged = fs::read_to_string(&b4_log).unwrap_or_default();
    assert!(!b4_logged.contains("send"));

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn series_endpoints_reject_non_ready_worktrees() {
    let tmp = TempDir::new().expect("tempdir");
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log);
    let (handle, cookie, csrf) = start_test_daemon(&tmp, b4_bin).await;
    let base_url = format!("http://{}", handle.addr());
    let (item_id, wt_id, wt_path, base_oid) = seed_mail_item_with_worktree(&handle).await;

    for bad_status in [
        WorktreeStatus::Preparing,
        WorktreeStatus::Error,
        WorktreeStatus::Removing,
    ] {
        let mut tx = handle.db().begin().await.expect("begin");
        coranto_db::worktree::upsert_worktree_tx(
            &mut tx,
            &WorktreeRecord {
                id: wt_id.clone(),
                item_id: item_id.clone(),
                repo_id: "repo-ml".to_owned(),
                path: wt_path.display().to_string(),
                base_commit: base_oid.clone(),
                applied_revision: "v1".to_owned(),
                status: bad_status,
                disk_bytes: 0,
                last_used_at: 200,
                created_at: 100,
                updated_at: 200,
            },
        )
        .await
        .expect("update status");
        tx.commit().await.expect("commit");

        for (endpoint, body) in [
            (
                format!("/api/v1/items/{item_id}/series/reorder"),
                json!({ "ordered_oids": ["deadbeef"] }).to_string(),
            ),
            (
                format!("/api/v1/items/{item_id}/series/maintainers"),
                "{}".to_owned(),
            ),
            (
                format!("/api/v1/items/{item_id}/series/checkpatch"),
                "{}".to_owned(),
            ),
            (
                format!("/api/v1/items/{item_id}/series/preflight"),
                "{}".to_owned(),
            ),
        ] {
            let (status, _, resp_body) = raw_request(
                &base_url,
                Method::POST,
                &endpoint,
                Some(&cookie),
                Some(&csrf),
                Some(body),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::CONFLICT,
                "endpoint={endpoint}, status={bad_status}, body={resp_body}"
            );
            assert!(
                resp_body.contains("worktree_not_ready"),
                "endpoint={endpoint}, status={bad_status}, body={resp_body}"
            );
        }
    }

    handle.shutdown().await.expect("shutdown");
}
