use std::path::Path;
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_core::{ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{
    set_file_viewed_tx, update_item_triage_tx, upsert_draft_tx, upsert_repository_tx,
    upsert_subscription_tx,
};
use coranto_db::{
    Database, DraftRecord, FileViewedStateRecord, RepositoryRecord, SubscriptionRecord,
};
use coranto_github::{
    parse_rfc3339_unix_secs, GhClient, GhConfig, GithubError, GithubIngestRequest, GithubIngestor,
    GithubRepoSlug,
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // Write and chmod the mock executable inside a short-lived child process so
    // the parent test binary never holds an open writable fd to `path`. On
    // Linux, concurrent `fork()` calls in sibling tests can inherit parent
    // writable fds briefly before `execve()`, causing spurious `ETXTBSY`.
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

#[cfg(unix)]
struct ReadyPipe {
    rx: tokio::io::BufReader<tokio::net::unix::pipe::Receiver>,
    _keepalive_tx: tokio::net::unix::pipe::Sender,
}

#[cfg(unix)]
impl ReadyPipe {
    fn create(path: &Path) -> Self {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let c_path = CString::new(path.as_os_str().as_bytes()).expect("fifo cstring");
        // SAFETY: `c_path` is a valid NUL-terminated path in a temporary directory.
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
        let rx = tokio::net::unix::pipe::OpenOptions::new()
            .open_receiver(path)
            .expect("open receiver");
        let keepalive_tx = tokio::net::unix::pipe::OpenOptions::new()
            .open_sender(path)
            .expect("open keepalive sender");
        Self {
            rx: tokio::io::BufReader::new(rx),
            _keepalive_tx: keepalive_tx,
        }
    }

    async fn wait_ready(&mut self) {
        use tokio::io::AsyncBufReadExt;
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), self.rx.read_line(&mut line))
            .await
            .expect("timed out waiting for mock ready")
            .expect("read ready");
    }
}

fn core_pr_v1_json() -> &'static str {
    r#"{
      "data": {
        "repository": {
          "pullRequest": {
            "number": 42,
            "title": "Fix riscv timer skew",
            "body": "Resolves timer_skew_fts_marker in scheduler tick.",
            "state": "OPEN",
            "isDraft": false,
            "baseRefName": "main",
            "baseRefOid": "base-v1",
            "headRefName": "fix/timer-skew",
            "headRefOid": "sha-v1",
            "mergeable": "MERGEABLE",
            "createdAt": "2026-12-28T01:00:00Z",
            "updatedAt": "2026-12-28T01:10:00Z",
            "author": { "login": "ada", "name": "Ada Lovelace" },
            "commits": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                {
                  "commit": {
                    "oid": "c1-sha",
                    "messageHeadline": "sched: clamp delta",
                    "messageBody": "Prevent negative wrap.",
                    "committedDate": "2026-12-28T01:05:00Z",
                    "author": { "name": "Ada Lovelace", "email": "ada@example.org" }
                  }
                }
              ]
            },
            "reviewThreads": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                {
                  "id": "thread-1",
                  "path": "kernel/time/timer.c",
                  "diffSide": "RIGHT",
                  "startLine": 120,
                  "line": 122,
                  "isResolved": false,
                  "isOutdated": false,
                  "comments": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                      {
                        "id": "rc-1",
                        "body": "Initial review comment old_comment_marker.",
                        "createdAt": "2026-12-28T01:06:00Z",
                        "updatedAt": "2026-12-28T01:06:00Z",
                        "author": { "login": "reviewer" },
                        "replyTo": null
                      },
                      {
                        "id": "rc-2",
                        "body": "Good catch, will update.",
                        "createdAt": "2026-12-28T01:07:00Z",
                        "updatedAt": "2026-12-28T01:07:00Z",
                        "author": { "login": "ada" },
                        "replyTo": { "id": "rc-1" }
                      }
                    ]
                  }
                }
              ]
            },
            "comments": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                {
                  "id": "ic-1",
                  "body": "Top-level discussion note.",
                  "createdAt": "2026-12-28T01:08:00Z",
                  "updatedAt": "2026-12-28T01:08:00Z",
                  "author": { "login": "maintainer" }
                }
              ]
            },
            "statusCheckRollup": {
              "nodes": [
                {
                  "commit": {
                    "statusCheckRollup": {
                      "contexts": {
                        "pageInfo": { "hasNextPage": false, "endCursor": null },
                        "nodes": [
                          {
                            "__typename": "CheckRun",
                            "id": "chk-1",
                            "name": "build-riscv",
                            "status": "COMPLETED",
                            "conclusion": "SUCCESS",
                            "detailsUrl": "https://ci.example.org/1",
                            "completedAt": "2026-12-28T01:09:00Z"
                          },
                          {
                            "__typename": "StatusContext",
                            "id": "chk-2",
                            "context": "legacy-lint",
                            "state": "PENDING",
                            "targetUrl": "https://ci.example.org/2",
                            "createdAt": "2026-12-28T01:09:30Z"
                          }
                        ]
                      }
                    }
                  }
                }
              ]
            }
          }
        }
      }
    }"#
}

fn core_pr_v2_json() -> &'static str {
    r#"{
      "data": {
        "repository": {
          "pullRequest": {
            "number": 42,
            "title": "Fix riscv timer skew (v2)",
            "body": "Resolves timer_skew_fts_marker in scheduler tick.",
            "state": "OPEN",
            "isDraft": false,
            "baseRefName": "main",
            "baseRefOid": "base-v2",
            "headRefName": "fix/timer-skew",
            "headRefOid": "sha-v2",
            "mergeable": "MERGEABLE",
            "createdAt": "2026-12-28T01:00:00Z",
            "updatedAt": "2026-12-28T02:00:00Z",
            "author": { "login": "ada", "name": "Ada Lovelace" },
            "commits": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                {
                  "commit": {
                    "oid": "c1-sha",
                    "messageHeadline": "sched: clamp delta",
                    "messageBody": "",
                    "committedDate": "2026-12-28T01:05:00Z",
                    "author": { "name": "Ada Lovelace", "email": "ada@example.org" }
                  }
                },
                {
                  "commit": {
                    "oid": "c2-sha",
                    "messageHeadline": "sched: add regression test",
                    "messageBody": "",
                    "committedDate": "2026-12-28T01:55:00Z",
                    "author": { "name": "Ada Lovelace", "email": "ada@example.org" }
                  }
                }
              ]
            },
            "reviewThreads": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                {
                  "id": "thread-1",
                  "path": "kernel/time/timer.c",
                  "diffSide": "RIGHT",
                  "startLine": 120,
                  "line": 122,
                  "isResolved": true,
                  "isOutdated": true,
                  "comments": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                      {
                        "id": "rc-1",
                        "body": "Edited review comment edited_comment_marker.",
                        "createdAt": "2026-12-28T01:06:00Z",
                        "updatedAt": "2026-12-28T01:58:00Z",
                        "author": { "login": "reviewer" },
                        "replyTo": null
                      },
                      {
                        "id": "rc-2",
                        "body": "Good catch, will update.",
                        "createdAt": "2026-12-28T01:07:00Z",
                        "updatedAt": "2026-12-28T01:07:00Z",
                        "author": { "login": "ada" },
                        "replyTo": { "id": "rc-1" }
                      }
                    ]
                  }
                }
              ]
            },
            "comments": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                {
                  "id": "ic-1",
                  "body": "Top-level discussion note.",
                  "createdAt": "2026-12-28T01:08:00Z",
                  "updatedAt": "2026-12-28T01:08:00Z",
                  "author": { "login": "maintainer" }
                }
              ]
            },
            "statusCheckRollup": {
              "nodes": [
                {
                  "commit": {
                    "statusCheckRollup": {
                      "contexts": {
                        "pageInfo": { "hasNextPage": false, "endCursor": null },
                        "nodes": [
                          {
                            "__typename": "CheckRun",
                            "id": "chk-1",
                            "name": "build-riscv",
                            "status": "COMPLETED",
                            "conclusion": "SUCCESS",
                            "detailsUrl": "https://ci.example.org/1",
                            "completedAt": "2026-12-28T01:59:00Z"
                          },
                          {
                            "__typename": "CheckRun",
                            "id": "chk-3",
                            "name": "qemu-smoke",
                            "status": "COMPLETED",
                            "conclusion": "SUCCESS",
                            "detailsUrl": "https://ci.example.org/3",
                            "completedAt": "2026-12-28T01:59:30Z"
                          }
                        ]
                      }
                    }
                  }
                }
              ]
            }
          }
        }
      }
    }"#
}

async fn setup_repo_db(dir: &Path) -> Database {
    let db = Database::open(&dir.join("coranto.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "example/coranto-fixture".to_owned(),
            display_name: "Fixture Repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    tx.commit().await.expect("commit");
    db
}

#[test]
fn validates_repo_slug_and_rfc3339_timestamps() {
    let ok = GithubRepoSlug::parse("llvm/llvm-project").expect("valid slug");
    assert_eq!(ok.owner(), "llvm");
    assert_eq!(ok.repo(), "llvm-project");
    assert_eq!(ok.full_name(), "llvm/llvm-project");
    assert_eq!(
        "example/123".parse::<GithubRepoSlug>().expect("from str"),
        GithubRepoSlug::parse("example/123").expect("parse")
    );

    for bad in [
        "",
        "llvm",
        "a/b/c",
        "-owner/repo",
        "owner/-repo",
        "owner/../repo",
        "owner/repo;rm",
        "owner/ repo",
    ] {
        assert!(
            GithubRepoSlug::parse(bad).is_err(),
            "slug `{bad}` must be rejected"
        );
    }

    assert_eq!(
        parse_rfc3339_unix_secs("1970-01-01T00:00:00Z").expect("epoch"),
        0
    );
    assert_eq!(
        parse_rfc3339_unix_secs("2026-12-28T09:00:00+08:00").expect("offset"),
        parse_rfc3339_unix_secs("2026-12-28T01:00:00Z").expect("utc")
    );
    assert!(parse_rfc3339_unix_secs("2024-02-29T12:00:00Z").is_ok());

    for bad_ts in [
        "2026-01-01T00:00:1éZ",
        "2025-02-29T00:00:00Z",
        "2024-04-31T00:00:00Z",
        "2026-01-01T00:00:00.Z",
        "2026-01-01T00:00:00.+08:00",
    ] {
        assert!(
            parse_rfc3339_unix_secs(bad_ts).is_err(),
            "timestamp `{bad_ts}` must be rejected"
        );
    }
}

#[tokio::test]
#[cfg(unix)]
async fn fetches_ingests_full_pr_and_resyncs_preserving_local_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;
    let args_log = dir.path().join("gh.args");
    let json_file = dir.path().join("pr.json");
    let diff_file = dir.path().join("pr.diff");
    std::fs::write(&json_file, core_pr_v1_json()).expect("write v1 json");
    std::fs::write(
        &diff_file,
        "diff --git a/kernel/time/timer.c b/kernel/time/timer.c\n@@ -120,2 +120,2 @@\n-old();\n+new();\n",
    )
    .expect("write diff");

    let mock_gh = dir.path().join("mock-gh");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"pr\" ] && [ \"$2\" = \"diff\" ]; then\n  cat '{}'\nelse\n  cat '{}'\nfi\n",
            args_log.display(),
            diff_file.display(),
            json_file.display()
        ),
    );

    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");

    // Initial v1 fetch + ingest.
    let pr_v1 = client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect("fetch v1");
    assert_eq!(pr_v1.ci_summary, "pending (1 pending, 1 passed)");

    let sum_v1 = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 1_700_000_000,
        },
        &pr_v1,
    )
    .await
    .expect("ingest v1");
    assert_eq!(sum_v1.commits_count, 1);
    assert_eq!(sum_v1.comments_upserted, 3);
    assert_eq!(sum_v1.checks_upserted, 2);
    assert_eq!(sum_v1.checks_pruned, 0);

    // Ensure strictly read-only CLI invocations and non-colored diff output.
    let logged = std::fs::read_to_string(&args_log).expect("args");
    assert!(
        logged
            .lines()
            .any(|line| line == "pr diff 42 -R example/coranto-fixture --color never"),
        "expected gh pr diff to explicitly pass --color never, got:\n{logged}"
    );
    let lower = logged.to_ascii_lowercase();
    assert!(!lower.contains("mutation "));
    assert!(!lower.contains("pr review"));
    assert!(!lower.contains("pr comment"));
    assert!(!lower.contains("pr merge"));
    assert!(!lower.contains("-x post"));
    assert!(!lower.contains("-x patch"));
    assert!(!lower.contains("-x put"));
    assert!(!lower.contains("-x delete"));

    // Verify FTS5 indexes title, PR body, and review comment.
    assert!(!db
        .search("timer_skew_fts_marker", 10)
        .await
        .expect("fts body")
        .is_empty());
    assert!(!db
        .search("old_comment_marker", 10)
        .await
        .expect("fts comment")
        .is_empty());

    // Attach local draft, viewed state, Snoozed + snooze_until, and Authored role.
    let mut stx = db.begin().await.expect("begin state");
    upsert_draft_tx(
        &mut stx,
        &DraftRecord {
            id: "draft-gh".to_owned(),
            item_id: sum_v1.item_id.clone(),
            protocol: ProtocolKind::GithubPr,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("sha-v1".to_owned()),
            target_message_id: None,
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: Some("comment".to_owned()),
            body_text: "My PR draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 1_700_000_010,
        },
    )
    .await
    .expect("draft");
    set_file_viewed_tx(
        &mut stx,
        &FileViewedStateRecord {
            item_id: sum_v1.item_id.clone(),
            revision: "sha-v1".to_owned(),
            file_path: "kernel/time/timer.c".to_owned(),
            viewed: true,
            updated_at: 1_700_000_010,
        },
    )
    .await
    .expect("viewed");
    update_item_triage_tx(
        &mut stx,
        &sum_v1.item_id,
        TriageState::Snoozed,
        Some(99999),
        1_700_000_010,
    )
    .await
    .expect("snooze");
    stx.commit().await.expect("commit state");

    let cached = db
        .get_pr_diff(&sum_v1.item_id, "sha-v1")
        .await
        .unwrap()
        .unwrap();
    let same = client
        .fetch_with_cached_diff(&slug, 42, Some(cached.clone()), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(same.raw_diff, pr_v1.raw_diff);
    assert_eq!(
        std::fs::read_to_string(&args_log)
            .unwrap()
            .matches("pr diff 42")
            .count(),
        1
    );
    let mut moved_base = cached.clone();
    moved_base.base_sha = "unrelated-base".to_owned();
    client
        .fetch_with_cached_diff(&slug, 42, Some(moved_base), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&args_log)
            .unwrap()
            .matches("pr diff 42")
            .count(),
        2
    );

    // Incremental v2 sync: new head_sha, extra commit, edited comment, resolved+outdated, pruned check.
    std::fs::write(&json_file, core_pr_v2_json()).expect("write v2 json");
    let pr_v2 = client
        .fetch_with_cached_diff(&slug, 42, Some(cached), CancellationToken::new())
        .await
        .expect("fetch v2");
    assert_eq!(
        std::fs::read_to_string(&args_log)
            .unwrap()
            .matches("pr diff 42")
            .count(),
        3
    );
    assert_eq!(pr_v2.ci_summary, "passed (2/2)");
    let sum_v2 = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 1_700_000_100,
        },
        &pr_v2,
    )
    .await
    .expect("ingest v2");
    assert_eq!(sum_v2.item_id, sum_v1.item_id);
    assert_eq!(sum_v2.commits_count, 2);
    assert_eq!(sum_v2.checks_pruned, 1, "chk-2 must be pruned");

    let item = db
        .get_item(&sum_v1.item_id)
        .await
        .expect("get")
        .expect("item");
    assert_eq!(item.latest_revision, "sha-v2");
    assert_eq!(item.triage_state, TriageState::Snoozed);
    assert_eq!(item.snooze_until, Some(99999));

    assert!(db.get_draft("draft-gh").await.expect("draft").is_some());
    assert_eq!(
        db.list_file_viewed_states(&sum_v1.item_id, "sha-v1")
            .await
            .expect("viewed")
            .len(),
        1
    );
    assert_eq!(
        db.list_pr_commits(&sum_v1.item_id)
            .await
            .expect("commits")
            .len(),
        2
    );
    assert!(db
        .get_pr_diff(&sum_v1.item_id, "sha-v2")
        .await
        .expect("diff")
        .is_some());

    let comments = db
        .list_pr_comments(&sum_v1.item_id)
        .await
        .expect("comments");
    assert_eq!(
        comments.len(),
        3,
        "comments must update in place without duplicates"
    );
    let rc1 = comments
        .iter()
        .find(|c| c.external_comment_id == "rc-1")
        .expect("rc-1");
    assert!(rc1.is_resolved);
    assert!(rc1.is_outdated);
    assert!(rc1.body_markdown.contains("edited_comment_marker"));

    assert!(db
        .search("old_comment_marker", 10)
        .await
        .expect("old gone")
        .is_empty());
    assert_eq!(
        db.search("edited_comment_marker", 10)
            .await
            .expect("edited hit")
            .len(),
        1
    );

    let checks = db.list_pr_checks(&sum_v1.item_id).await.expect("checks");
    assert_eq!(checks.len(), 2);
    assert!(checks.iter().any(|c| c.external_check_id == "chk-3"));
    assert!(!checks.iter().any(|c| c.external_check_id == "chk-2"));

    let item_before_unchanged = db
        .get_item(&sum_v1.item_id)
        .await
        .expect("get")
        .expect("item");
    let expected_remote_updated_at =
        parse_rfc3339_unix_secs("2026-12-28T02:00:00Z").expect("v2 ts");
    assert_eq!(
        item_before_unchanged.updated_at, expected_remote_updated_at,
        "items.updated_at must reflect remote PR activity, not synced_at"
    );
    let pr_rec_v2 = db
        .get_pr_record(&sum_v1.item_id)
        .await
        .expect("pr_record")
        .expect("present");
    assert_eq!(pr_rec_v2.base_sha, "base-v2");
    assert_eq!(pr_rec_v2.updated_at, expected_remote_updated_at);
    let diff_v2 = db
        .get_pr_diff(&sum_v1.item_id, "sha-v2")
        .await
        .expect("diff")
        .expect("present");
    assert_eq!(diff_v2.base_sha, "base-v2");

    // Verify Archived state and remote updated_at are preserved on an unchanged resync.
    let mut atx = db.begin().await.expect("begin archive");
    update_item_triage_tx(
        &mut atx,
        &sum_v1.item_id,
        TriageState::Archived,
        None,
        1_700_000_200,
    )
    .await
    .expect("archive");
    atx.commit().await.expect("commit archive");
    GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 1_900_000_000,
        },
        &pr_v2,
    )
    .await
    .expect("resync archived");
    let item_arch = db
        .get_item(&sum_v1.item_id)
        .await
        .expect("get")
        .expect("item");
    assert_eq!(item_arch.triage_state, TriageState::Archived);
    assert_eq!(item_arch.role, ItemRole::ToReview);
    assert_eq!(
        item_arch.updated_at, expected_remote_updated_at,
        "unchanged resync must not bump items.updated_at"
    );

    // Remote-deleted comment disappears from pr_comments and FTS while local state persists.
    let mut pr_v3 = pr_v2.clone();
    pr_v3.issue_comments.clear();
    let sum_v3 = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 1_900_000_100,
        },
        &pr_v3,
    )
    .await
    .expect("ingest v3 with deleted comment");
    assert_eq!(sum_v3.comments_pruned, 1);
    assert_eq!(
        db.list_pr_comments(&sum_v1.item_id)
            .await
            .expect("comments")
            .len(),
        2
    );
    assert!(db
        .search("Top-level discussion note", 10)
        .await
        .expect("deleted comment fts")
        .is_empty());
    assert!(db.get_draft("draft-gh").await.expect("draft").is_some());
    assert_eq!(
        db.list_file_viewed_states(&sum_v1.item_id, "sha-v1")
            .await
            .expect("viewed")
            .len(),
        1
    );
    let item_v3 = db
        .get_item(&sum_v1.item_id)
        .await
        .expect("get")
        .expect("item");
    assert_eq!(item_v3.triage_state, TriageState::Archived);
    assert_eq!(item_v3.role, ItemRole::ToReview);

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn paginates_all_connections_and_enforces_max_pages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock_gh = dir.path().join("mock-gh-pages");

    let args_log = dir.path().join("pages.args");
    let script = r#"#!/bin/sh
printf '%s\n' "$*" >> '__ARGS_LOG__'
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  printf 'diff --git a/x.c b/x.c\n'
  exit 0
fi
ARGS="$*"
case "$ARGS" in
  *CorantoPrCore*)
    cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":7,"title":"Paginated","body":"b","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"base7","headRefName":"h","headRefOid":"sha7","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"pageInfo":{"hasNextPage":true,"endCursor":"c-cur-1"},"nodes":[{"commit":{"oid":"c1","messageHeadline":"h1","messageBody":"","committedDate":"2026-12-28T01:00:00Z","author":{"name":"A","email":"a@e"}}}]},"reviewThreads":{"pageInfo":{"hasNextPage":true,"endCursor":"t-cur-1"},"nodes":[{"id":"t1","path":"a.c","diffSide":"RIGHT","startLine":1,"line":1,"isResolved":false,"isOutdated":false,"comments":{"pageInfo":{"hasNextPage":true,"endCursor":"tc-cur-1"},"nodes":[{"id":"rc1","body":"b1","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"r"},"replyTo":null}]}}]},"comments":{"pageInfo":{"hasNextPage":true,"endCursor":"ic-cur-1"},"nodes":[{"id":"ic1","body":"i1","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"m"}}]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":true,"endCursor":"chk-cur-1"},"nodes":[{"__typename":"CheckRun","id":"k1","name":"n1","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":null,"completedAt":"2026-12-28T01:00:00Z"}]}}}}]}}}}}
JSON
    ;;
  *CorantoPrSnapshot*)
    echo '{"data":{"repository":{"pullRequest":{"baseRefOid":"base7","headRefOid":"sha7"}}}}'
    ;;
  *CorantoPrCommits*)
    echo '{"data":{"repository":{"pullRequest":{"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"commit":{"oid":"c2","messageHeadline":"h2","messageBody":"","committedDate":"2026-12-28T01:01:00Z","author":{"name":"A","email":"a@e"}}}]}}}}}'
    ;;
  *CorantoPrThreads*)
    echo '{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"t2","path":"b.c","diffSide":"RIGHT","startLine":2,"line":2,"isResolved":false,"isOutdated":false,"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"rc3","body":"b3","createdAt":"2026-12-28T01:02:00Z","updatedAt":"2026-12-28T01:02:00Z","author":{"login":"r"},"replyTo":null}]}}]}}}}}'
    ;;
  *CorantoPrThreadComments*)
    case "$ARGS" in
      *owner=*|*name=*|*number=*)
        echo "unexpected unused vars passed to CorantoPrThreadComments: $ARGS" >&2
        exit 3
        ;;
    esac
    echo '{"data":{"node":{"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"rc2","body":"b2","createdAt":"2026-12-28T01:01:00Z","updatedAt":"2026-12-28T01:01:00Z","author":{"login":"a"},"replyTo":{"id":"rc1"}}]}}}}'
    ;;
  *CorantoPrIssueComments*)
    echo '{"data":{"repository":{"pullRequest":{"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"ic2","body":"i2","createdAt":"2026-12-28T01:01:00Z","updatedAt":"2026-12-28T01:01:00Z","author":{"login":"m"}}]}}}}} '
    ;;
  *CorantoPrChecks*)
    echo '{"data":{"repository":{"pullRequest":{"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"__typename":"StatusContext","id":"k2","context":"n2","state":"SUCCESS","targetUrl":null,"createdAt":"2026-12-28T01:01:00Z"}]}}}}]}}}}} '
    ;;
  *)
    echo "unexpected query: $ARGS" >&2
    exit 2
    ;;
esac
"#
    .replace("__ARGS_LOG__", &args_log.display().to_string());
    write_exec_script(&mock_gh, &script);

    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh.clone(),
            timeout: Duration::from_secs(5),
            max_pages: 5,
            ..GhConfig::default()
        },
    );
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");
    let pr = client
        .fetch_pull_request(&slug, 7, CancellationToken::new())
        .await
        .expect("paginated fetch");
    assert_eq!(pr.commits.len(), 2);
    assert_eq!(pr.review_threads.len(), 2);
    assert_eq!(pr.review_threads[0].comments.len(), 2);
    assert_eq!(pr.issue_comments.len(), 2);
    assert_eq!(pr.checks.len(), 2);
    assert_eq!(pr.ci_summary, "passed (2/2)");

    // max_pages = 1 rejects further pagination instead of looping.
    let limited = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            max_pages: 1,
            ..GhConfig::default()
        },
    );
    let err = limited
        .fetch_pull_request(&slug, 7, CancellationToken::new())
        .await
        .expect_err("must hit pagination limit");
    assert!(matches!(err, GithubError::PaginationLimitExceeded { .. }));
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn auth_and_rate_limit_errors_never_corrupt_cached_pr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;
    let runner = CliRunner::new();
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");

    // Seed valid cached PR first.
    let ok_gh = dir.path().join("ok-gh");
    let json_file = dir.path().join("ok.json");
    std::fs::write(&json_file, core_pr_v1_json()).expect("write ok json");
    write_exec_script(
        &ok_gh,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"pr\" ]; then echo 'diff --git a/a b/a'; else cat '{}'; fi\n",
            json_file.display()
        ),
    );
    let ok_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: ok_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let pr = ok_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect("ok fetch");
    let summary = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 100,
        },
        &pr,
    )
    .await
    .expect("seed ingest");

    // Auth required CLI failure.
    let auth_gh = dir.path().join("auth-gh");
    write_exec_script(
        &auth_gh,
        "#!/bin/sh\necho 'To get started with GitHub CLI, please run: gh auth login' >&2\nexit 1\n",
    );
    let auth_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: auth_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let err = auth_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect_err("auth must fail");
    assert!(matches!(err, GithubError::AuthRequired(_)));

    // Rate limited CLI failure.
    let rate_gh = dir.path().join("rate-gh");
    write_exec_script(
        &rate_gh,
        "#!/bin/sh\necho 'HTTP 429 Too Many Requests: API rate limit exceeded' >&2\nexit 1\n",
    );
    let rate_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: rate_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let err = rate_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect_err("rate limit must fail");
    assert!(
        matches!(err, GithubError::RateLimited(_)),
        "expected RateLimited, got: {err:?}"
    );

    // GraphQL 200 payload with RATE_LIMITED error.
    let gql_rate_gh = dir.path().join("gql-rate-gh");
    write_exec_script(
        &gql_rate_gh,
        r#"#!/bin/sh
echo '{"errors":[{"type":"RATE_LIMITED","message":"API rate limit already exceeded"}]}'
"#,
    );
    let gql_rate_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: gql_rate_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let err = gql_rate_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect_err("gql rate limit must fail");
    assert!(
        matches!(err, GithubError::RateLimited(_)),
        "expected RateLimited from GraphQL error, got: {err:?}"
    );

    // Cached data remains completely untouched.
    assert!(db.get_item(&summary.item_id).await.expect("get").is_some());
    assert_eq!(
        db.list_pr_commits(&summary.item_id)
            .await
            .expect("commits")
            .len(),
        1
    );
    assert_eq!(
        db.list_pr_comments(&summary.item_id)
            .await
            .expect("comments")
            .len(),
        3
    );
    assert_eq!(
        db.list_pr_checks(&summary.item_id)
            .await
            .expect("checks")
            .len(),
        2
    );

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn gh_timeout_uses_ready_pipe_and_paused_clock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("slow-gh.fifo");
    let gate_fifo = dir.path().join("gate-gh.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);
    let _gate = ReadyPipe::create(&gate_fifo);
    let slow_gh = dir.path().join("slow-gh");
    write_exec_script(
        &slow_gh,
        &format!(
            "#!/bin/sh\ntrap 'exit 143' TERM\nprintf 'ready\\n' > '{}'\ncat < '{}'\n",
            ready_fifo.display(),
            gate_fifo.display()
        ),
    );

    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: slow_gh,
            timeout: Duration::from_secs(5),
            kill_grace: Duration::from_millis(500),
            ..GhConfig::default()
        },
    );
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");
    let task = tokio::spawn(async move {
        client
            .fetch_pull_request(&slug, 42, CancellationToken::new())
            .await
    });
    ready.wait_ready().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    let err = task
        .await
        .expect("task join")
        .expect_err("timeout must fail");
    assert!(matches!(err, GithubError::Timeout(_)));
    tokio::time::resume();
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn mismatched_subscription_repo_rolls_back_pr_ingest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-other".to_owned(),
            slug: "other/repo".to_owned(),
            display_name: "Other".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo other");
    upsert_subscription_tx(
        &mut tx,
        &SubscriptionRecord {
            id: "sub-other".to_owned(),
            repo_id: "repo-other".to_owned(),
            kind: "github_pr".to_owned(),
            query: "is:pr".to_owned(),
            enabled: true,
            last_synced_at: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("sub other");
    tx.commit().await.expect("commit");

    let json_file = dir.path().join("pr.json");
    std::fs::write(&json_file, core_pr_v1_json()).expect("json");
    let mock_gh = dir.path().join("mock-gh");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"pr\" ]; then echo 'diff'; else cat '{}'; fi\n",
            json_file.display()
        ),
    );
    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");
    let pr = client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect("fetch");

    let err = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: Some("sub-other".to_owned()),
            synced_at: 999,
        },
        &pr,
    )
    .await
    .expect_err("cross-repo subscription must fail");
    assert!(matches!(err, GithubError::InvalidInput(_)));

    assert!(db.list_items(None).await.expect("items").is_empty());
    assert_eq!(
        db.list_subscriptions("repo-other").await.expect("subs")[0].last_synced_at,
        None
    );

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn string_graphql_vars_use_lowercase_f_for_numeric_and_bool_slugs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("slug.args");
    let json_file = dir.path().join("pr.json");
    std::fs::write(&json_file, core_pr_v1_json()).expect("write json");
    let mock_gh = dir.path().join("mock-gh");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"pr\" ]; then echo 'diff'; else cat '{}'; fi\n",
            args_log.display(),
            json_file.display()
        ),
    );
    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let slug = GithubRepoSlug::parse("true/123").expect("valid slug");
    let _ = client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect("fetch numeric/bool slug");

    let logged = std::fs::read_to_string(&args_log).expect("args");
    assert!(logged.contains("-f owner=true"), "args: {logged}");
    assert!(logged.contains("-f name=123"), "args: {logged}");
    assert!(logged.contains("-F number=42"), "args: {logged}");
    assert!(!logged.contains("-F owner="), "args: {logged}");
    assert!(!logged.contains("-F name="), "args: {logged}");
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn mid_sync_sha_change_fails_without_modifying_cached_pr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;
    let runner = CliRunner::new();
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");

    let ok_json = dir.path().join("ok.json");
    std::fs::write(&ok_json, core_pr_v1_json()).expect("write v1 json");
    let ok_gh = dir.path().join("ok-gh");
    write_exec_script(
        &ok_gh,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"pr\" ]; then echo 'diff-v1'; else cat '{}'; fi\n",
            ok_json.display()
        ),
    );
    let ok_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: ok_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let pr_v1 = ok_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect("fetch v1");
    let sum = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 100,
        },
        &pr_v1,
    )
    .await
    .expect("seed ingest");

    let v2_json = dir.path().join("v2.json");
    std::fs::write(&v2_json, core_pr_v2_json()).expect("write v2 json");
    let racing_gh = dir.path().join("racing-gh");
    write_exec_script(
        &racing_gh,
        &format!(
            r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff-v2-mutated'
  exit 0
fi
case "$*" in
  *CorantoPrSnapshot*)
    echo '{{"data":{{"repository":{{"pullRequest":{{"baseRefOid":"base-v2","headRefOid":"sha-pushed-mid-sync"}}}}}}}}'
    ;;
  *)
    cat '{}'
    ;;
esac
"#,
            v2_json.display()
        ),
    );
    let racing_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: racing_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let err = racing_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect_err("mid-sync SHA change must fail");
    assert!(matches!(err, GithubError::SnapshotMismatch(_)));

    let item = db.get_item(&sum.item_id).await.expect("get").expect("item");
    assert_eq!(item.latest_revision, "sha-v1");
    assert!(db
        .get_pr_diff(&sum.item_id, "sha-v2")
        .await
        .expect("no v2 diff")
        .is_none());
    let cached_diff = db
        .get_pr_diff(&sum.item_id, "sha-v1")
        .await
        .expect("v1 diff")
        .expect("present");
    assert!(cached_diff.raw_diff.contains("diff-v1"));

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn rejects_mismatched_repo_slug_and_protocol_on_ingest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;
    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "example/coranto-ml".to_owned(),
            display_name: "ML".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    upsert_subscription_tx(
        &mut tx,
        &SubscriptionRecord {
            id: "sub-gh".to_owned(),
            repo_id: "repo-gh".to_owned(),
            kind: "github_pr".to_owned(),
            query: "is:pr".to_owned(),
            enabled: true,
            last_synced_at: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("sub gh");
    tx.commit().await.expect("commit");

    let json_file = dir.path().join("pr.json");
    std::fs::write(&json_file, core_pr_v1_json()).expect("json");
    let mock_gh = dir.path().join("mock-gh");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"pr\" ]; then echo 'diff'; else cat '{}'; fi\n",
            json_file.display()
        ),
    );
    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );

    // Seed valid repo-gh#42.
    let gh_slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");
    let pr_valid = client
        .fetch_pull_request(&gh_slug, 42, CancellationToken::new())
        .await
        .expect("fetch valid");
    let sum = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: Some("sub-gh".to_owned()),
            synced_at: 100,
        },
        &pr_valid,
    )
    .await
    .expect("ingest valid");

    // Attempt to ingest other/repo#42 under repo-gh with both None and repo-gh's subscription.
    let other_slug = GithubRepoSlug::parse("other/repo").expect("other slug");
    let mut pr_other = client
        .fetch_pull_request(&other_slug, 42, CancellationToken::new())
        .await
        .expect("fetch other");
    pr_other.title = "POISONED".to_owned();

    for sub in [None, Some("sub-gh".to_owned())] {
        let err = GithubIngestor::ingest_pull_request(
            &db,
            &GithubIngestRequest {
                repo_id: "repo-gh".to_owned(),
                subscription_id: sub,
                synced_at: 999,
            },
            &pr_other,
        )
        .await
        .expect_err("mismatched repo slug must fail");
        assert!(matches!(err, GithubError::InvalidInput(_)));
    }

    // Wrong protocol repo must also be rejected.
    let err = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 999,
        },
        &pr_valid,
    )
    .await
    .expect_err("non-github repo must fail");
    assert!(matches!(err, GithubError::InvalidInput(_)));

    let preserved = db.get_item(&sum.item_id).await.expect("get").expect("item");
    assert_eq!(preserved.title, "Fix riscv timer skew");
    assert_eq!(
        db.list_subscriptions("repo-gh").await.expect("subs")[0].last_synced_at,
        Some(100)
    );

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn exit_code_4_stdout_errors_and_missing_connection_fields_fail_safely() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;
    let runner = CliRunner::new();
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");

    // Seed valid PR cache.
    let ok_json = dir.path().join("ok.json");
    std::fs::write(&ok_json, core_pr_v1_json()).expect("ok json");
    let ok_gh = dir.path().join("ok-gh");
    write_exec_script(
        &ok_gh,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"pr\" ]; then echo 'diff'; else cat '{}'; fi\n",
            ok_json.display()
        ),
    );
    let ok_client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: ok_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let pr = ok_client
        .fetch_pull_request(&slug, 42, CancellationToken::new())
        .await
        .expect("ok fetch");
    let sum = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 100,
        },
        &pr,
    )
    .await
    .expect("seed ingest");

    // Exit code 4 with completely empty stderr/stdout -> AuthRequired.
    let exit4_gh = dir.path().join("exit4-gh");
    write_exec_script(&exit4_gh, "#!/bin/sh\nexit 4\n");
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: exit4_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("exit 4 must fail as AuthRequired");
    assert!(matches!(err, GithubError::AuthRequired(_)));

    // Generic stderr + structured stdout GraphQL rate-limit error -> RateLimited.
    let dual_gh = dir.path().join("dual-gh");
    write_exec_script(
        &dual_gh,
        r#"#!/bin/sh
echo '{"errors":[{"type":"RATE_LIMITED","message":"secondary rate limit hit"}]}'
echo 'gh: exit status 1' >&2
exit 1
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: dual_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("stdout error must classify as RateLimited");
    assert!(matches!(err, GithubError::RateLimited(_)));

    // Generic stderr + structured stdout REST 404 -> NotFound.
    let rest_404_gh = dir.path().join("rest-404-gh");
    write_exec_script(
        &rest_404_gh,
        r#"#!/bin/sh
echo '{"message":"Not Found","status":"404"}'
echo 'gh: exit status 1' >&2
exit 1
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: rest_404_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("stdout REST 404 must classify as NotFound");
    assert!(matches!(err, GithubError::NotFound(_)));

    // Missing `pageInfo` on commits connection -> ParseFailed.
    let no_page_info = dir.path().join("no-pageinfo-gh");
    write_exec_script(
        &no_page_info,
        r#"#!/bin/sh
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":42,"title":"t","body":"","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b","headRefName":"h","headRefOid":"s","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: no_page_info,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("missing pageInfo must fail");
    assert!(matches!(err, GithubError::ParseFailed(_)));

    // Missing `nodes` on comments connection -> ParseFailed.
    let no_nodes = dir.path().join("no-nodes-gh");
    write_exec_script(
        &no_nodes,
        r#"#!/bin/sh
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":42,"title":"t","body":"","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b","headRefName":"h","headRefOid":"s","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null}},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: no_nodes,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("missing nodes must fail");
    assert!(matches!(err, GithubError::ParseFailed(_)));

    // Missing outer `statusCheckRollup` field -> ParseFailed (must not wipe cached checks).
    let no_outer_rollup = dir.path().join("no-outer-rollup-gh");
    write_exec_script(
        &no_outer_rollup,
        r#"#!/bin/sh
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":42,"title":"t","body":"","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b","headRefName":"h","headRefOid":"s","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"commit":{"oid":"c1","messageHeadline":"h1","messageBody":"","committedDate":"2026-12-28T01:00:00Z","author":{"name":"A","email":"a@e"}}}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]}}}}}
JSON
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: no_outer_rollup,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("missing outer statusCheckRollup must fail");
    assert!(matches!(err, GithubError::ParseFailed(_)));

    // Missing inner `commit.statusCheckRollup` key -> ParseFailed (must not wipe cached checks).
    let no_inner_rollup = dir.path().join("no-inner-rollup-gh");
    write_exec_script(
        &no_inner_rollup,
        r#"#!/bin/sh
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":42,"title":"t","body":"","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b","headRefName":"h","headRefOid":"s","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"commit":{"oid":"c1","messageHeadline":"h1","messageBody":"","committedDate":"2026-12-28T01:00:00Z","author":{"name":"A","email":"a@e"}}}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{}}]}}}}}
JSON
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: no_inner_rollup,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("missing inner commit.statusCheckRollup must fail");
    assert!(matches!(err, GithubError::ParseFailed(_)));

    // Empty `statusCheckRollup.nodes` when PR has commits -> ParseFailed.
    let empty_rollup_nodes = dir.path().join("empty-rollup-nodes-gh");
    write_exec_script(
        &empty_rollup_nodes,
        r#"#!/bin/sh
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":42,"title":"t","body":"","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b","headRefName":"h","headRefOid":"s","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"commit":{"oid":"c1","messageHeadline":"h1","messageBody":"","committedDate":"2026-12-28T01:00:00Z","author":{"name":"A","email":"a@e"}}}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[]}}}}}
JSON
"#,
    );
    let err = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: empty_rollup_nodes,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect_err("empty statusCheckRollup.nodes with non-empty commits must fail");
    assert!(matches!(err, GithubError::ParseFailed(_)));

    // Cached commits/checks/comments remain untouched after all error cases.
    assert_eq!(
        db.list_pr_commits(&sum.item_id)
            .await
            .expect("commits")
            .len(),
        1
    );
    assert_eq!(
        db.list_pr_checks(&sum.item_id).await.expect("checks").len(),
        2
    );
    assert_eq!(
        db.list_pr_comments(&sum.item_id)
            .await
            .expect("comments")
            .len(),
        3
    );

    // Explicit inner `"statusCheckRollup": null` -> valid empty check list, clears stale checks.
    let null_inner_rollup = dir.path().join("null-inner-rollup-gh");
    write_exec_script(
        &null_inner_rollup,
        r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  echo 'diff --git a/a b/a'
  exit 0
fi
cat <<'JSON'
{"data":{"repository":{"pullRequest":{"number":42,"title":"t","body":"","state":"OPEN","isDraft":false,"baseRefName":"main","baseRefOid":"b","headRefName":"h","headRefOid":"s","mergeable":"MERGEABLE","createdAt":"2026-12-28T01:00:00Z","updatedAt":"2026-12-28T01:00:00Z","author":{"login":"a"},"commits":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"commit":{"oid":"c1","messageHeadline":"h1","messageBody":"","committedDate":"2026-12-28T01:00:00Z","author":{"name":"A","email":"a@e"}}}]},"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"comments":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]},"statusCheckRollup":{"nodes":[{"commit":{"statusCheckRollup":null}}]}}}}}
JSON
"#,
    );
    let pr_no_checks = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: null_inner_rollup,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    )
    .fetch_pull_request(&slug, 42, CancellationToken::new())
    .await
    .expect("explicit null inner statusCheckRollup must succeed");
    assert!(pr_no_checks.checks.is_empty());
    assert_eq!(pr_no_checks.ci_summary, "none");

    let cleared = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &pr_no_checks,
    )
    .await
    .expect("ingest empty checks");
    assert_eq!(cleared.checks_pruned, 2);
    assert!(db
        .list_pr_checks(&sum.item_id)
        .await
        .expect("checks cleared")
        .is_empty());

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn ingests_top_level_reviews_outdated_anchors_and_skips_null_nodes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_repo_db(dir.path()).await;
    let runner = CliRunner::new();
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");

    let payload = r#"{
      "data": {
        "repository": {
          "pullRequest": {
            "number": 77,
            "title": "Add review summaries",
            "body": "PR description",
            "state": "OPEN",
            "isDraft": false,
            "baseRefName": "main",
            "baseRefOid": "base77",
            "headRefName": "feat",
            "headRefOid": "head77",
            "mergeable": "MERGEABLE",
            "createdAt": "2026-12-28T01:00:00Z",
            "updatedAt": "2026-12-28T02:00:00Z",
            "author": { "login": "alice", "name": "Alice" },
            "commits": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                null,
                {
                  "commit": {
                    "oid": "head77",
                    "messageHeadline": "feat: reviews",
                    "messageBody": "",
                    "committedDate": "2026-12-28T01:30:00Z",
                    "author": { "name": "Alice", "email": "a@example.com" }
                  }
                }
              ]
            },
            "reviews": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                null,
                {
                  "id": "PRR_approved",
                  "databaseId": 101,
                  "author": { "login": "bob" },
                  "body": "",
                  "state": "APPROVED",
                  "submittedAt": "2026-12-28T01:40:00Z",
                  "createdAt": "2026-12-28T01:40:00Z",
                  "updatedAt": "2026-12-28T01:40:00Z",
                  "commit": { "oid": "head77" },
                  "url": "https://github.com/example/coranto-fixture/pull/77#pullrequestreview-101"
                },
                {
                  "id": "PRR_changes",
                  "databaseId": 102,
                  "author": { "login": "carol" },
                  "body": "Please handle overflow.",
                  "state": "CHANGES_REQUESTED",
                  "submittedAt": "2026-12-28T01:45:00Z",
                  "createdAt": "2026-12-28T01:45:00Z",
                  "updatedAt": "2026-12-28T01:45:00Z",
                  "commit": { "oid": "head77" },
                  "url": null
                },
                {
                  "id": "PRR_comment_body",
                  "databaseId": 103,
                  "author": { "login": "dave" },
                  "body": "Looks promising overall.",
                  "state": "COMMENTED",
                  "submittedAt": "2026-12-28T01:50:00Z",
                  "createdAt": "2026-12-28T01:50:00Z",
                  "updatedAt": "2026-12-28T01:50:00Z",
                  "commit": null,
                  "url": null
                },
                {
                  "id": "PRR_comment_empty",
                  "databaseId": 104,
                  "author": { "login": "dave" },
                  "body": "   ",
                  "state": "COMMENTED",
                  "submittedAt": "2026-12-28T01:51:00Z",
                  "createdAt": "2026-12-28T01:51:00Z",
                  "updatedAt": "2026-12-28T01:51:00Z",
                  "commit": null,
                  "url": null
                },
                {
                  "id": "PRR_pending",
                  "databaseId": 105,
                  "author": { "login": "eve" },
                  "body": "draft note",
                  "state": "PENDING",
                  "submittedAt": null,
                  "createdAt": "2026-12-28T01:52:00Z",
                  "updatedAt": "2026-12-28T01:52:00Z",
                  "commit": null,
                  "url": null
                }
              ]
            },
            "reviewThreads": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                null,
                {
                  "id": "RT_outdated",
                  "path": "src/lib.rs",
                  "diffSide": "RIGHT",
                  "startLine": null,
                  "originalStartLine": 40,
                  "line": null,
                  "originalLine": 42,
                  "isResolved": false,
                  "isOutdated": true,
                  "comments": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                      null,
                      {
                        "id": "PRRC_outdated",
                        "body": "Old anchor comment",
                        "createdAt": "2026-12-28T01:41:00Z",
                        "updatedAt": "2026-12-28T01:41:00Z",
                        "author": { "login": "bob" },
                        "replyTo": null
                      }
                    ]
                  }
                },
                {
                  "id": "RT_live",
                  "path": "src/main.rs",
                  "diffSide": "RIGHT",
                  "startLine": null,
                  "originalStartLine": 90,
                  "line": 10,
                  "originalLine": 95,
                  "isResolved": false,
                  "isOutdated": false,
                  "comments": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                      {
                        "id": "PRRC_live",
                        "url": "https://github.com/org/repo/pull/77#discussion_r123",
                        "pullRequestReview": {"id":"PRR_live","url":"https://github.com/org/repo/pull/77#pullrequestreview-42"},
                        "body": "Live anchor comment",
                        "createdAt": "2026-12-28T01:42:00Z",
                        "updatedAt": "2026-12-28T01:42:00Z",
                        "author": { "login": "carol" },
                        "replyTo": null
                      }
                    ]
                  }
                }
              ]
            },
            "comments": {
              "pageInfo": { "hasNextPage": false, "endCursor": null },
              "nodes": [
                null,
                {
                  "id": "IC_1",
                  "body": "Top-level issue comment",
                  "createdAt": "2026-12-28T01:43:00Z",
                  "updatedAt": "2026-12-28T01:43:00Z",
                  "author": { "login": "frank" }
                }
              ]
            },
            "statusCheckRollup": {
              "nodes": [
                null,
                {
                  "commit": {
                    "statusCheckRollup": {
                      "contexts": {
                        "pageInfo": { "hasNextPage": false, "endCursor": null },
                        "nodes": [
                          null,
                          {
                            "__typename": "CheckRun",
                            "id": "CR_1",
                            "name": "ci",
                            "status": "COMPLETED",
                            "conclusion": "SUCCESS",
                            "detailsUrl": "https://example.com/ci",
                            "completedAt": "2026-12-28T01:44:00Z",
                            "startedAt": "2026-12-28T01:40:00Z"
                          }
                        ]
                      }
                    }
                  }
                }
              ]
            }
          }
        }
      }
    }"#;

    let json_path = dir.path().join("pr77.json");
    std::fs::write(&json_path, payload).expect("write json");
    let mock_gh = dir.path().join("mock-gh-137");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"pr\" ] && [ \"$2\" = \"diff\" ]; then echo 'diff --git a/src/lib.rs b/src/lib.rs'; exit 0; fi\ncat '{}'\n",
            json_path.display()
        ),
    );
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );

    let pr = client
        .fetch_pull_request(&slug, 77, CancellationToken::new())
        .await
        .expect("fetch pr 77");
    assert_eq!(pr.commits.len(), 1);
    assert_eq!(pr.checks.len(), 1);
    assert_eq!(pr.issue_comments.len(), 1);
    assert_eq!(pr.reviews.len(), 3, "empty COMMENTED and PENDING skipped");
    assert_eq!(pr.review_threads.len(), 2);

    let outdated_thread = pr
        .review_threads
        .iter()
        .find(|t| t.id == "RT_outdated")
        .expect("outdated thread");
    assert_eq!(outdated_thread.start_line, Some(40));
    assert_eq!(outdated_thread.line, Some(42));

    let live_thread = pr
        .review_threads
        .iter()
        .find(|t| t.id == "RT_live")
        .expect("live thread");
    assert_eq!(
        live_thread.start_line, None,
        "must not mix originalStartLine with live line"
    );
    assert_eq!(live_thread.line, Some(10));
    assert_eq!(
        live_thread.comments[0].comment_url.as_deref(),
        Some("https://github.com/org/repo/pull/77#discussion_r123")
    );
    assert_eq!(
        live_thread.comments[0].review_url.as_deref(),
        Some("https://github.com/org/repo/pull/77#pullrequestreview-42")
    );

    let sum = GithubIngestor::ingest_pull_request(
        &db,
        &GithubIngestRequest {
            repo_id: "repo-gh".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &pr,
    )
    .await
    .expect("ingest pr 77");

    let comments = db.list_pr_comments(&sum.item_id).await.expect("comments");
    let approved = comments
        .iter()
        .find(|c| c.external_comment_id == "PRR_approved")
        .expect("approved review persisted");
    assert!(approved.body_markdown.contains("APPROVED"));
    let changes = comments
        .iter()
        .find(|c| c.external_comment_id == "PRR_changes")
        .expect("changes requested review persisted");
    assert!(changes.body_markdown.contains("CHANGES_REQUESTED"));
    assert!(changes.body_markdown.contains("Please handle overflow."));
    let comment_body = comments
        .iter()
        .find(|c| c.external_comment_id == "PRR_comment_body")
        .expect("commented review with body persisted");
    assert_eq!(comment_body.body_markdown, "Looks promising overall.");
    assert!(comments
        .iter()
        .all(|c| c.external_comment_id != "PRR_comment_empty"
            && c.external_comment_id != "PRR_pending"));

    let outdated_row = comments
        .iter()
        .find(|c| c.external_comment_id == "PRRC_outdated")
        .expect("outdated comment");
    assert_eq!(outdated_row.start_line, Some(40));
    assert_eq!(outdated_row.end_line, Some(42));
    assert!(outdated_row.is_outdated);

    let live_row = comments
        .iter()
        .find(|c| c.external_comment_id == "PRRC_live")
        .expect("live comment");
    assert_eq!(live_row.start_line, Some(10));
    assert_eq!(live_row.end_line, Some(10));

    db.close().await;
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn search_query_allows_negation_filters_using_equals_flag_syntax() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("args.log");
    let mock_gh = dir.path().join("mock-gh-search");
    write_exec_script(
        &mock_gh,
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\necho '[]'\n",
            args_log.display()
        ),
    );
    let runner = CliRunner::new();
    let client = GhClient::new(
        runner.clone(),
        GhConfig {
            bin: mock_gh,
            timeout: Duration::from_secs(5),
            ..GhConfig::default()
        },
    );
    let slug = GithubRepoSlug::parse("example/coranto-fixture").expect("slug");

    let items = client
        .list_pull_requests_with_search(
            &slug,
            Some("-is:draft -label:wip"),
            20,
            CancellationToken::new(),
        )
        .await
        .expect("negation query must succeed");
    assert!(items.is_empty());

    let logged = std::fs::read_to_string(&args_log).expect("args log");
    let lines: Vec<&str> = logged.lines().collect();
    assert!(
        lines.contains(&"--search=-is:draft -label:wip"),
        "expected single --search= arg, got {lines:?}"
    );

    let err = client
        .list_pull_requests_with_search(&slug, Some("foo\nbar"), 20, CancellationToken::new())
        .await
        .expect_err("control chars must be rejected");
    assert!(matches!(err, GithubError::InvalidInput(_)));

    let too_long = "a".repeat(coranto_github::MAX_PR_SEARCH_QUERY_LEN + 1);
    let err = client
        .list_pull_requests_with_search(&slug, Some(&too_long), 20, CancellationToken::new())
        .await
        .expect_err("oversized query must be rejected");
    assert!(matches!(err, GithubError::InvalidInput(_)));

    runner.shutdown().await;
}
