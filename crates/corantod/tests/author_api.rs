use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_acp::{AcpClient, AcpClientConfig, MockAcpTransport, MockPromptStep};
use coranto_author::{AuthorError, AuthorPermissionGuard, VerifyHook};
use coranto_core::{
    AuditEventKind, AuthorIterationRequest, AuthorIterationResultDto, B4TrailersUpdateRequest,
    B4TrailersUpdateResponse, CreateSessionRequest, ItemRole, ProtocolKind, TrailerProvenance,
    TriageState, WorktreeStatus,
};
use coranto_db::store::{upsert_item_tx, upsert_mail_message_tx, upsert_repository_tx};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{ItemRecord, MailMessageRecord, RepositoryRecord, WorktreeRecord};
use corantod::handlers_author::AuthorAgentFactory;
use corantod::{start_server, DaemonConfig, DaemonHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

type PreEditHook = Arc<dyn Fn(&Path) + Send + Sync>;

struct ScriptedAuthorAgentFactory {
    steps: Vec<MockPromptStep>,
    pre_edit: Option<PreEditHook>,
    handles: Mutex<Vec<coranto_acp::MockAcpHandle>>,
}

impl ScriptedAuthorAgentFactory {
    fn new(steps: Vec<MockPromptStep>, pre_edit: Option<PreEditHook>) -> Self {
        Self {
            steps,
            pre_edit,
            handles: Mutex::new(Vec::new()),
        }
    }
}

impl AuthorAgentFactory for ScriptedAuthorAgentFactory {
    fn open_client(
        &self,
        worktree_path: &Path,
        guard: AuthorPermissionGuard,
    ) -> Result<AcpClient, AuthorError> {
        let mut transport = MockAcpTransport::new("author-sess").with_steps(self.steps.clone());
        if let Some(ref edit) = self.pre_edit {
            let wt = worktree_path.to_path_buf();
            let edit = Arc::clone(edit);
            transport = transport.with_on_prompt(Arc::new(move || {
                edit(&wt);
            }));
        }
        let (client, handle) =
            AcpClient::from_mock(transport, Arc::new(guard), AcpClientConfig::default());
        self.handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(handle);
        Ok(client)
    }
}

fn run_git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed");
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, Vec<(String, String)>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
        addr.port()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(body);

    stream.write_all(req.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("http response split");
    let mut lines = head.lines();
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("parse status");
    let resp_headers = lines
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    (status, resp_body.to_owned(), resp_headers)
}

async fn authenticate(handle: &DaemonHandle) -> (String, String) {
    let addr = handle.addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(handle.bootstrap_secret().to_owned()),
    })
    .expect("json");
    let (status, resp_body, headers) = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        &body,
    )
    .await;
    assert_eq!(status, 200, "auth failed: {resp_body}");
    let cookie = headers
        .iter()
        .find(|(k, _)| k == "set-cookie")
        .map(|(_, v)| v.split(';').next().unwrap_or(v).to_owned())
        .expect("session cookie");
    let json: serde_json::Value = serde_json::from_str(&resp_body).expect("parse session");
    let csrf = json["csrf_token"].as_str().expect("csrf").to_owned();
    (cookie, csrf)
}

fn setup_repo_and_worktree(
    tmp: &Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let repo_dir = tmp.join("repo");
    // Mirror production layout (`~/.coranto/coranto.db` + `~/.coranto/wt/...`
    // with the user's git repository living outside `coranto_home`).
    let wt_root = tmp.join(".coranto").join("wt");
    let wt_path = wt_root.join("linux").join("ml-authored-1");
    fs::create_dir_all(&repo_dir).expect("repo dir");
    fs::create_dir_all(wt_path.parent().expect("parent")).expect("wt parent");

    run_git(&repo_dir, &["init"]);
    run_git(&repo_dir, &["config", "user.name", "Test Author"]);
    run_git(&repo_dir, &["config", "user.email", "author@example.org"]);
    run_git(&repo_dir, &["config", "commit.gpgsign", "false"]);
    fs::write(repo_dir.join("driver.c"), "int probe(void) { return 0; }\n").expect("write");
    run_git(&repo_dir, &["add", "driver.c"]);
    run_git(&repo_dir, &["commit", "-m", "initial"]);
    run_git(
        &repo_dir,
        &[
            "worktree",
            "add",
            "--detach",
            wt_path.to_str().expect("utf8"),
            "HEAD",
        ],
    );
    (repo_dir, wt_root, wt_path)
}

async fn seed_authored_ml_item(
    handle: &DaemonHandle,
    repo_dir: &Path,
    wt_path: &Path,
    role: ItemRole,
) {
    let mut tx = handle.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-linux".to_owned(),
            slug: "linux".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some(repo_dir.display().to_string()),
            pinned_slot: Some(0),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "ml-authored-1".to_owned(),
            repo_id: "repo-linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series-1".to_owned(),
            role,
            title: "riscv: fix probe return code".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v3".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_100,
        },
    )
    .await
    .expect("item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "m1".to_owned(),
            item_id: "ml-authored-1".to_owned(),
            message_id: "reply-1@example.org".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(3),
            patch_index: None,
            patch_total: None,
            from_name: "Palmer Dabbelt".to_owned(),
            from_addr: "palmer@dabbelt.com".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "Re: [PATCH v3 1/1] riscv: fix probe return code".to_owned(),
            body_text: "Please return -EINVAL on error in driver.c:1.".to_owned(),
            raw_headers_json: r#"{"is_reply":true}"#.to_owned(),
            sent_at: 1_700_000_050,
            created_at: 1_700_000_050,
        },
    )
    .await
    .expect("mail");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "ml-authored-1".to_owned(),
            repo_id: "repo-linux".to_owned(),
            path: wt_path.display().to_string(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v3".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 1_700_000_100,
            created_at: 1_700_000_100,
            updated_at: 1_700_000_100,
        },
    )
    .await
    .expect("wt");
    tx.commit().await.expect("commit");
}

#[tokio::test]
async fn author_iterate_persists_draft_audit_and_b4_trailers_preserves_provenance() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (repo_dir, wt_root, wt_path) = setup_repo_and_worktree(dir.path());

    let verify_script = dir.path().join("verify.sh");
    write_executable(
        &verify_script,
        "#!/bin/sh\necho 'unit tests passed'\nexit 0\n",
    );

    let mock_b4 = dir.path().join("mock-b4");
    write_executable(
        &mock_b4,
        r#"#!/bin/sh
echo "Reviewed-by: Palmer Dabbelt <palmer@dabbelt.com>"
echo "Acked-by: Guo Ren <guoren@kernel.org>"
echo "Tested-by: Community Lab <lab@linux.org>"
"#,
    );

    let factory = Arc::new(ScriptedAuthorAgentFactory::new(
        vec![MockPromptStep::TextChunk {
            text: "Updated driver.c to return -EINVAL on invalid input.".to_owned(),
            is_thought: false,
        }],
        Some(Arc::new(|wt: &Path| {
            fs::write(wt.join("driver.c"), "int probe(void) { return -22; }\n")
                .expect("agent edit");
        })),
    ));

    let cfg = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join(".coranto").join("coranto.db")),
        worktree_root: Some(wt_root),
        b4_bin: mock_b4,
        author_verify_hook: VerifyHook::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".to_owned(), "echo 'unit tests passed'".to_owned()],
            label: "kernel self-test".to_owned(),
            timeout: Duration::from_secs(10),
        },
        author_agent_factory: Some(factory),
        ..DaemonConfig::default()
    };

    let handle = start_server(cfg).await.expect("start server");
    seed_authored_ml_item(&handle, &repo_dir, &wt_path, ItemRole::Authored).await;
    let (cookie, csrf) = authenticate(&handle).await;
    let origin = format!("http://127.0.0.1:{}", handle.addr().port());

    let iter_req = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: vec!["mail:m1".to_owned()],
        extra_instruction: None,
        explicit_confirm: false,
        recipe_id: None,
    })
    .expect("req json");

    let (status, body, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &iter_req,
    )
    .await;
    assert_eq!(status, 200, "iterate failed: {body}");
    let res: AuthorIterationResultDto = serde_json::from_str(&body).expect("decode result");
    assert_eq!(res.version_bump.previous_revision, "v3");
    assert_eq!(res.version_bump.next_revision, "v4");
    assert!(res.changelog_text.contains("Changes since v3:"));
    assert!(res.changelog_text.contains("Palmer Dabbelt"));
    assert!(res.never_pushed_or_sent);
    assert_eq!(
        res.verification.as_ref().map(|v| v.provenance),
        Some(TrailerProvenance::LocalDaemonVerified)
    );

    // Verify SQLite draft and audit_log entries exist.
    let draft = handle
        .db()
        .get_draft(&res.draft_id)
        .await
        .expect("get draft")
        .expect("draft exists");
    assert_eq!(draft.target_revision.as_deref(), Some("v4"));
    assert!(draft.body_text.contains("Changes since v3:"));

    let logs = handle.db().list_audit_logs().await.expect("audit logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::AiSuggestion.as_str()));
    assert!(logs.iter().any(
        |l| l.event_type == AuditEventKind::AuthorIterationRun.as_str() && l.actor == "daemon"
    ));
    // Automated prefill must NOT forge a HumanDraftEdit with actor "human".
    assert!(!logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::HumanDraftEdit.as_str()));

    // Trigger second iteration and verify non-destructive draft merge preserves prior human edits!
    let mut tx = handle.db().begin().await.expect("begin draft edit");
    coranto_db::store::upsert_draft_tx(
        &mut tx,
        &coranto_db::DraftRecord {
            id: res.draft_id.clone(),
            item_id: "ml-authored-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::AuthorIteration,
            target_revision: Some("v4".to_owned()),
            target_message_id: Some("root@example.org".to_owned()),
            reply_to_addr: Some("list@example.org".to_owned()),
            subject: Some("Custom human subject".to_owned()),
            to_json: r#"["maintainer@example.org"]"#.to_owned(),
            cc_json: r#"["list@example.org"]"#.to_owned(),
            review_decision: None,
            body_text: "My hand-written intro paragraph.".to_owned(),
            inline_comments_json: r#"[{"line":1}]"#.to_owned(),
            trim_context: true,
            trailers_json: r#"["Acked-by: Human"]"#.to_owned(),
            updated_at: 1_700_000_200,
        },
    )
    .await
    .expect("seed human draft");
    tx.commit().await.expect("commit human draft");

    // Clean worktree before the second iteration (dirty worktrees are rejected fail-closed).
    run_git(&wt_path, &["checkout", "--", "driver.c"]);

    let (status_merge, body_merge, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &iter_req,
    )
    .await;
    assert_eq!(status_merge, 200, "second iterate failed: {body_merge}");
    let merged_draft = handle
        .db()
        .get_draft(&res.draft_id)
        .await
        .expect("get merged")
        .expect("exists");
    assert_eq!(
        merged_draft.subject.as_deref(),
        Some("Custom human subject")
    );
    assert_eq!(merged_draft.to_json, r#"["maintainer@example.org"]"#);
    assert_eq!(merged_draft.cc_json, r#"["list@example.org"]"#);
    assert_eq!(merged_draft.inline_comments_json, r#"[{"line":1}]"#);
    assert_eq!(merged_draft.trailers_json, r#"["Acked-by: Human"]"#);
    assert!(merged_draft.trim_context);
    assert!(merged_draft
        .body_text
        .contains("My hand-written intro paragraph."));
    assert!(merged_draft.body_text.contains("Changes since v3:"));

    // Reset modified driver.c so b4 trailers -u runs on a clean worktree.
    run_git(&wt_path, &["checkout", "--", "driver.c"]);

    // Trigger b4 trailers -u update.
    let b4_req = serde_json::to_string(&B4TrailersUpdateRequest::default()).expect("b4 req");
    let (b4_status, b4_body, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/trailers/update",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &b4_req,
    )
    .await;
    assert_eq!(b4_status, 200, "b4 failed: {b4_body}");
    let b4_res: B4TrailersUpdateResponse = serde_json::from_str(&b4_body).expect("decode b4");
    assert_eq!(b4_res.community_count, 3);
    assert_eq!(b4_res.local_verified_count, 0);
    assert!(b4_res
        .trailers
        .iter()
        .all(|t| t.provenance == TrailerProvenance::CommunityCollectedViaB4));

    let logs_after = handle
        .db()
        .list_audit_logs()
        .await
        .expect("audit logs after");
    assert!(logs_after
        .iter()
        .any(|l| l.event_type == AuditEventKind::B4TrailersCollected.as_str()));

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn author_iterate_blocks_non_authored_without_confirm_and_rejects_git_push() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (repo_dir, wt_root, wt_path) = setup_repo_and_worktree(dir.path());

    let factory = Arc::new(ScriptedAuthorAgentFactory::new(
        vec![MockPromptStep::RequestPermission {
            request_id: "p-push".to_owned(),
            tool_call_id: "tc-push".to_owned(),
            title: "Push branch".to_owned(),
            command: "git push origin HEAD".to_owned(),
            paths: Vec::new(),
        }],
        None,
    ));

    let cfg = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        db_path: Some(dir.path().join(".coranto").join("coranto.db")),
        worktree_root: Some(wt_root),
        author_agent_factory: Some(factory),
        ..DaemonConfig::default()
    };

    let handle = start_server(cfg).await.expect("start server");
    seed_authored_ml_item(&handle, &repo_dir, &wt_path, ItemRole::ToReview).await;
    let (cookie, csrf) = authenticate(&handle).await;
    let origin = format!("http://127.0.0.1:{}", handle.addr().port());

    let unconfirmed_req = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: Vec::new(),
        extra_instruction: Some("Try fixing".to_owned()),
        explicit_confirm: false,
        recipe_id: None,
    })
    .expect("json");
    let (status1, body1, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &unconfirmed_req,
    )
    .await;
    assert_eq!(status1, 403, "expected 403 for unconfirmed role: {body1}");
    assert!(body1.contains("authored_role_required"));

    let confirmed_req = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: Vec::new(),
        extra_instruction: Some("Try fixing".to_owned()),
        explicit_confirm: true,
        recipe_id: None,
    })
    .expect("json");
    let (status2, body2, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &confirmed_req,
    )
    .await;
    assert_eq!(status2, 403, "expected 403 for git push: {body2}");
    assert!(body2.contains("author_gate_blocked"));

    // Dirty worktree must be rejected with 409 dirty_worktree without touching human edits.
    let human_edit = "int probe(void) { return 123; /* human wip */ }\n";
    fs::write(wt_path.join("driver.c"), human_edit).expect("human dirty edit");
    let (dirty_status, dirty_body, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &confirmed_req,
    )
    .await;
    assert_eq!(
        dirty_status, 409,
        "expected 409 for dirty worktree: {dirty_body}"
    );
    assert!(dirty_body.contains("dirty_worktree"));
    assert_eq!(
        fs::read_to_string(wt_path.join("driver.c")).expect("read driver.c"),
        human_edit,
        "pre-existing human edit must remain intact"
    );
    run_git(&wt_path, &["checkout", "--", "driver.c"]);

    // Confirm blocked attempt is recorded in audit_log!
    let logs = handle.db().list_audit_logs().await.expect("audit logs");
    assert!(logs.iter().any(|l| {
        l.event_type == AuditEventKind::AuthorIterationRun.as_str()
            && l.payload_json.contains("gate_blocked")
    }));

    // b4 trailers -u also requires authored role or explicit_confirm=true.
    let b4_unconfirmed = serde_json::to_string(&B4TrailersUpdateRequest::default()).expect("json");
    let (status3, body3, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/trailers/update",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &b4_unconfirmed,
    )
    .await;
    assert_eq!(status3, 403, "expected 403 for unconfirmed b4: {body3}");
    assert!(body3.contains("authored_role_required"));

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn author_endpoints_reject_non_ready_busy_dirty_and_out_of_root_before_spawning_acp() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingAuthorFactory {
        calls: Arc<AtomicUsize>,
    }

    impl AuthorAgentFactory for CountingAuthorFactory {
        fn open_client(
            &self,
            _worktree_path: &Path,
            _guard: AuthorPermissionGuard,
        ) -> Result<AcpClient, AuthorError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(AuthorError::InvalidConfig(
                "factory must not be called when validation fails".to_owned(),
            ))
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let (repo_dir, wt_root, wt_path) = setup_repo_and_worktree(dir.path());
    let calls = Arc::new(AtomicUsize::new(0));
    let factory: Arc<dyn AuthorAgentFactory> = Arc::new(CountingAuthorFactory {
        calls: Arc::clone(&calls),
    });

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        bootstrap_secret: Some("secret-157".to_owned()),
        db_path: Some(dir.path().join("coranto.db")),
        worktree_root: Some(wt_root),
        author_agent_factory: Some(factory),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    seed_authored_ml_item(&handle, &repo_dir, &wt_path, ItemRole::Authored).await;
    let origin = format!("http://127.0.0.1:{}", handle.addr().port());
    let (cookie, csrf) = authenticate(&handle).await;
    let req_body = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: Vec::new(),
        extra_instruction: Some("fix probe".to_owned()),
        explicit_confirm: false,
        recipe_id: None,
    })
    .expect("json");
    let b4_body = serde_json::to_string(&B4TrailersUpdateRequest::default()).expect("b4 json");

    // 1. Non-Ready status rejects BOTH author/iterate and b4/trailers/update with 409 worktree_not_ready.
    for bad_status in [
        WorktreeStatus::Preparing,
        WorktreeStatus::Error,
        WorktreeStatus::Removing,
    ] {
        let mut tx = handle.db().begin().await.expect("begin");
        upsert_worktree_tx(
            &mut tx,
            &WorktreeRecord {
                id: "wt-1".to_owned(),
                item_id: "ml-authored-1".to_owned(),
                repo_id: "repo-linux".to_owned(),
                path: wt_path.display().to_string(),
                base_commit: "deadbeef".to_owned(),
                applied_revision: "v3".to_owned(),
                status: bad_status,
                disk_bytes: 1024,
                last_used_at: 1_700_000_100,
                created_at: 1_700_000_100,
                updated_at: 1_700_000_100,
            },
        )
        .await
        .expect("wt");
        tx.commit().await.expect("commit");

        let (s1, b1, _) = send_http(
            handle.addr(),
            "POST",
            "/api/v1/items/ml-authored-1/author/iterate",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            &req_body,
        )
        .await;
        assert_eq!(s1, 409, "status={bad_status}: {b1}");
        assert!(b1.contains("worktree_not_ready"), "{b1}");

        let (s2, b2, _) = send_http(
            handle.addr(),
            "POST",
            "/api/v1/items/ml-authored-1/author/trailers/update",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            &b4_body,
        )
        .await;
        assert_eq!(s2, 409, "status={bad_status}: {b2}");
        assert!(b2.contains("worktree_not_ready"), "{b2}");
    }

    // Restore Ready status.
    let mut tx = handle.db().begin().await.expect("begin");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "ml-authored-1".to_owned(),
            repo_id: "repo-linux".to_owned(),
            path: wt_path.display().to_string(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v3".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 1_700_000_100,
            created_at: 1_700_000_100,
            updated_at: 1_700_000_100,
        },
    )
    .await
    .expect("wt ready");
    tx.commit().await.expect("commit");

    // 2. Shared lease blocks BOTH author/iterate and b4/trailers/update with 409 worktree_busy.
    let shared_lease = handle
        .worktrees()
        .leases()
        .acquire("wt-1", &wt_path)
        .expect("acquire shared lease");
    let (sb1, bb1, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &req_body,
    )
    .await;
    assert_eq!(sb1, 409, "{bb1}");
    assert!(bb1.contains("worktree_busy"), "{bb1}");

    let (sb2, bb2, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/trailers/update",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &b4_body,
    )
    .await;
    assert_eq!(sb2, 409, "{bb2}");
    assert!(bb2.contains("worktree_busy"), "{bb2}");
    drop(shared_lease);

    // 3. Dirty worktree fails with 409 dirty_worktree BEFORE spawning ACP client.
    fs::write(wt_path.join("driver.c"), "int dirty(void) { return 9; }\n").expect("dirty");
    let (sd, bd, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &req_body,
    )
    .await;
    assert_eq!(sd, 409, "{bd}");
    assert!(bd.contains("dirty_worktree"), "{bd}");
    run_git(&wt_path, &["checkout", "--", "driver.c"]);

    // 4. Out-of-root worktree path fails with 400 invalid_worktree BEFORE spawning ACP client.
    let mut tx = handle.db().begin().await.expect("begin");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "ml-authored-1".to_owned(),
            repo_id: "repo-linux".to_owned(),
            path: repo_dir.display().to_string(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v3".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 1_700_000_100,
            created_at: 1_700_000_100,
            updated_at: 1_700_000_100,
        },
    )
    .await
    .expect("wt out-of-root");
    tx.commit().await.expect("commit");

    let (so, bo, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &req_body,
    )
    .await;
    assert_eq!(so, 400, "{bo}");
    assert!(bo.contains("invalid_worktree"), "{bo}");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "author ACP factory must never be invoked when pre-validation fails"
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn author_iterate_strips_existing_patch_prefix_from_draft_subject() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (repo_dir, wt_root, wt_path) = setup_repo_and_worktree(dir.path());
    let factory = Arc::new(ScriptedAuthorAgentFactory::new(
        vec![MockPromptStep::TextChunk {
            text: "Updated driver.c.".to_owned(),
            is_thought: false,
        }],
        Some(Arc::new(|wt: &Path| {
            fs::write(wt.join("driver.c"), "int probe(void) { return -22; }\n")
                .expect("agent edit");
        })),
    ));
    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        bootstrap_secret: Some("secret-145".to_owned()),
        db_path: Some(dir.path().join(".coranto").join("coranto.db")),
        worktree_root: Some(wt_root),
        author_verify_hook: VerifyHook::Command {
            program: "/bin/sh".into(),
            args: vec!["-c".to_owned(), "echo ok".to_owned()],
            label: "verify".to_owned(),
            timeout: Duration::from_secs(10),
        },
        author_agent_factory: Some(factory),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    seed_authored_ml_item(&handle, &repo_dir, &wt_path, ItemRole::Authored).await;
    // Update item title to include an existing `[PATCH v3 0/2]` prefix and seed patch_total=2.
    sqlx::query("UPDATE items SET title = ?1 WHERE id = 'ml-authored-1'")
        .bind("[PATCH v3 0/2] riscv: fix probe return code")
        .execute(handle.db().pool())
        .await
        .expect("update title");
    sqlx::query("UPDATE mail_messages SET patch_total = 2 WHERE id = 'm1'")
        .execute(handle.db().pool())
        .await
        .expect("update patch_total");

    let origin = format!("http://127.0.0.1:{}", handle.addr().port());
    let (cookie, csrf) = authenticate(&handle).await;
    let req_body = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: Vec::new(),
        extra_instruction: Some("address review".to_owned()),
        explicit_confirm: false,
        recipe_id: None,
    })
    .expect("json");
    let (status, body, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &req_body,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let res: AuthorIterationResultDto = serde_json::from_str(&body).expect("json");
    let draft = handle
        .db()
        .get_draft(&res.draft_id)
        .await
        .expect("get draft")
        .expect("draft exists");
    assert_eq!(
        draft.subject.as_deref(),
        Some("[PATCH v4 0/2] riscv: fix probe return code")
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn author_iterate_runs_repository_build_recipes_and_validates_recipe_id() {
    use coranto_core::{BuildRecipeKind, BuildRecipeStepDto};
    use coranto_db::build::insert_build_recipe_tx;
    use coranto_db::BuildRecipeRecord;
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().expect("tempdir");
    let (repo_dir, wt_root, wt_path) = setup_repo_and_worktree(dir.path());
    let factory = Arc::new(ScriptedAuthorAgentFactory::new(
        vec![MockPromptStep::TextChunk {
            text: "Adjusted probe return code.".to_owned(),
            is_thought: false,
        }],
        Some(Arc::new(|wt: &Path| {
            fs::write(wt.join("driver.c"), "int probe(void) { return -22; }\n")
                .expect("agent edit");
        })),
    ));

    let handle = start_server(DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        bootstrap_secret: Some("secret-130".to_owned()),
        db_path: Some(dir.path().join(".coranto").join("coranto.db")),
        worktree_root: Some(wt_root),
        author_verify_hook: VerifyHook::None,
        author_agent_factory: Some(factory),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    seed_authored_ml_item(&handle, &repo_dir, &wt_path, ItemRole::Authored).await;

    let pass_steps = serde_json::to_string(&vec![BuildRecipeStepDto {
        id: "step-pass".to_owned(),
        name: "check driver".to_owned(),
        program: "/bin/sh".to_owned(),
        args: vec![
            "-c".to_owned(),
            "grep -q -- -22 driver.c && echo recipe-pass-ok".to_owned(),
        ],
        env: BTreeMap::new(),
        timeout_secs: 15,
        continue_on_error: false,
    }])
    .expect("pass steps json");

    let fail_steps = serde_json::to_string(&vec![BuildRecipeStepDto {
        id: "step-fail".to_owned(),
        name: "strict check".to_owned(),
        program: "/bin/sh".to_owned(),
        args: vec![
            "-c".to_owned(),
            "echo 'token=ghp_supersecret12345 failed check' >&2; exit 7".to_owned(),
        ],
        env: BTreeMap::new(),
        timeout_secs: 15,
        continue_on_error: false,
    }])
    .expect("fail steps json");

    let mut tx = handle.db().begin_immediate().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-other".to_owned(),
            slug: "other".to_owned(),
            display_name: "Other".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("other repo");
    insert_build_recipe_tx(
        &mut tx,
        &BuildRecipeRecord {
            id: "rcp-default-pass".to_owned(),
            repo_id: "repo-linux".to_owned(),
            name: "01-default-build".to_owned(),
            kind: BuildRecipeKind::Test,
            steps_json: pass_steps.clone(),
            enabled: true,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("insert pass recipe");
    insert_build_recipe_tx(
        &mut tx,
        &BuildRecipeRecord {
            id: "rcp-fail".to_owned(),
            repo_id: "repo-linux".to_owned(),
            name: "02-strict-fail".to_owned(),
            kind: BuildRecipeKind::Test,
            steps_json: fail_steps,
            enabled: true,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("insert fail recipe");
    insert_build_recipe_tx(
        &mut tx,
        &BuildRecipeRecord {
            id: "rcp-disabled".to_owned(),
            repo_id: "repo-linux".to_owned(),
            name: "03-disabled".to_owned(),
            kind: BuildRecipeKind::Test,
            steps_json: pass_steps.clone(),
            enabled: false,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("insert disabled recipe");
    insert_build_recipe_tx(
        &mut tx,
        &BuildRecipeRecord {
            id: "rcp-other-repo".to_owned(),
            repo_id: "repo-other".to_owned(),
            name: "other-build".to_owned(),
            kind: BuildRecipeKind::Build,
            steps_json: pass_steps,
            enabled: true,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        },
    )
    .await
    .expect("insert other repo recipe");
    tx.commit().await.expect("commit recipes");

    let origin = format!("http://127.0.0.1:{}", handle.addr().port());
    let (cookie, csrf) = authenticate(&handle).await;

    // 1. Default enabled repository build recipe runs automatically when recipe_id is omitted.
    let default_req = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: vec!["mail:m1".to_owned()],
        extra_instruction: None,
        explicit_confirm: false,
        recipe_id: None,
    })
    .expect("json");
    let (status, body, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &default_req,
    )
    .await;
    assert_eq!(status, 200, "default recipe iterate failed: {body}");
    let res: AuthorIterationResultDto = serde_json::from_str(&body).expect("decode result");
    let verification = res
        .verification
        .expect("default repo recipe must populate verification");
    assert!(verification.passed, "expected pass: {verification:?}");
    assert_eq!(verification.command_label, "01-default-build");
    assert_eq!(verification.exit_code, Some(0));
    assert_eq!(
        verification.provenance,
        TrailerProvenance::LocalDaemonVerified
    );
    assert!(verification.summary.contains("1/1 steps passed"));

    // Reset worktree so next iteration starts clean.
    run_git(&wt_path, &["checkout", "--", "driver.c"]);

    // 2. Explicit failing recipe_id runs that recipe, surfaces passed=false and redacts secrets.
    let fail_req = serde_json::to_string(&AuthorIterationRequest {
        selected_feedback_ids: vec!["mail:m1".to_owned()],
        extra_instruction: None,
        explicit_confirm: false,
        recipe_id: Some("rcp-fail".to_owned()),
    })
    .expect("json");
    let (fail_status, fail_body, _) = send_http(
        handle.addr(),
        "POST",
        "/api/v1/items/ml-authored-1/author/iterate",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        &fail_req,
    )
    .await;
    assert_eq!(
        fail_status, 200,
        "failing recipe should return outcome: {fail_body}"
    );
    let fail_res: AuthorIterationResultDto =
        serde_json::from_str(&fail_body).expect("decode fail result");
    let fail_ver = fail_res
        .verification
        .expect("explicit recipe must populate verification");
    assert!(!fail_ver.passed);
    assert_eq!(fail_ver.command_label, "02-strict-fail");
    assert_eq!(fail_ver.exit_code, Some(7));
    assert!(!fail_ver.summary.contains("ghp_supersecret12345"));
    assert!(fail_ver.summary.contains("[REDACTED]"));

    run_git(&wt_path, &["checkout", "--", "driver.c"]);

    // 3. Missing, wrong-repo, and disabled recipe_ids are rejected cleanly.
    for (bad_id, expected_status, expected_code) in [
        ("rcp-missing", 404, "recipe_not_found"),
        ("rcp-other-repo", 400, "recipe_repo_mismatch"),
        ("rcp-disabled", 409, "recipe_disabled"),
    ] {
        let bad_req = serde_json::to_string(&AuthorIterationRequest {
            selected_feedback_ids: vec!["mail:m1".to_owned()],
            extra_instruction: None,
            explicit_confirm: false,
            recipe_id: Some(bad_id.to_owned()),
        })
        .expect("json");
        let (st, resp, _) = send_http(
            handle.addr(),
            "POST",
            "/api/v1/items/ml-authored-1/author/iterate",
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            &bad_req,
        )
        .await;
        assert_eq!(st, expected_status, "recipe {bad_id}: {resp}");
        assert!(resp.contains(expected_code), "recipe {bad_id}: {resp}");
    }

    handle.shutdown().await.expect("shutdown");
}
