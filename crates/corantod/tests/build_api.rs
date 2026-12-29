use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use coranto_build::{probe_sandbox, SandboxConfig};
use coranto_core::{
    BuildRecipeDto, BuildRecipeKind, BuildRecipeStepDto, BuildRunListResponse,
    CreateBuildRecipeRequest, CreateSessionRequest, ItemRole, PrepareWorktreeRequest, ProtocolKind,
    SessionInfo, StartBuildRequest, StateExportDto, TriageState, UpdateBuildRecipeRequest,
    VerificationRunDto, VerificationRunStatus, VerificationSource, VerificationStepStatus,
    WorktreeDto, WsServerEvent, REDACTED_VALUE,
};
use coranto_db::build::insert_verification_run_tx;
use coranto_db::store::{upsert_item_tx, upsert_pr_record_tx, upsert_repository_tx};
use coranto_db::{ItemRecord, PrRecord, RepositoryRecord, VerificationRunRecord};
use corantod::{start_server, DaemonConfig, DaemonHandle};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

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

fn write_exec_script(path: &Path, body: &str) {
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("sh")
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(body.as_bytes())?;
            }
            child.wait()
        })
        .expect("write script");
    assert!(status.success(), "script creation failed");
}

fn init_pr_repo(dir: &Path) -> (PathBuf, String) {
    let repo = dir.join("llvm-repo");
    fs::create_dir_all(&repo).expect("create repo dir");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "dev@example.org"],
        vec!["config", "user.name", "Dev"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .expect("git init");
        assert!(out.status.success(), "git {args:?} failed");
    }
    fs::write(repo.join("main.c"), "int main(void) { return 0; }\n").expect("write main.c");
    for args in [vec!["add", "main.c"], vec!["commit", "-m", "initial"]] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .expect("git commit");
        assert!(out.status.success(), "git {args:?} failed");
    }
    let sha = String::from_utf8_lossy(
        &Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .expect("rev-parse")
            .stdout,
    )
    .trim()
    .to_owned();
    (repo, sha)
}

fn new_var_tmp_dir() -> tempfile::TempDir {
    let parent = if Path::new("/var/tmp").is_dir() {
        Path::new("/var/tmp")
    } else {
        Path::new("/tmp")
    };
    tempfile::Builder::new()
        .prefix("coranto-build-api-")
        .tempdir_in(parent)
        .expect("tempdir")
}

fn sandbox_available_for_dir(dir: &Path) -> bool {
    let coranto_home = dir.join(".coranto");
    let _ = fs::create_dir_all(&coranto_home);
    let cfg = SandboxConfig {
        coranto_home: Some(coranto_home),
        ..SandboxConfig::default()
    };
    probe_sandbox(&cfg).backend.is_some()
}

async fn start_test_daemon(dir: &Path) -> DaemonHandle {
    let coranto_home = dir.join(".coranto");
    fs::create_dir_all(&coranto_home).expect("create coranto home");
    let config = DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(coranto_home.join("coranto.db")),
        worktree_root: Some(coranto_home.join("wt")),
        cli_timeout: Duration::from_secs(15),
        ..DaemonConfig::default()
    };
    start_server(config).await.expect("start daemon")
}

async fn seed_pr_item(handle: &DaemonHandle, repo_path: &Path, head_sha: &str) {
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-llvm".to_owned(),
            slug: "llvm/llvm-project".to_owned(),
            display_name: "LLVM".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo_path.display().to_string()),
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr-1".to_owned(),
            repo_id: "repo-llvm".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Fix sema check".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: head_sha.to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-pr-1".to_owned(),
            pr_number: 1,
            author_login: "ada".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: head_sha.to_owned(),
            head_ref: "fix-sema".to_owned(),
            head_sha: head_sha.to_owned(),
            mergeable_state: None,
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
    .expect("pr");
    tx.commit().await.expect("commit");
}

async fn connect_ws(
    addr: SocketAddr,
    origin: &str,
    cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let url = format!("ws://{addr}/api/v1/ws");
    let mut req = url.into_client_request().expect("ws req");
    req.headers_mut()
        .insert("Origin", origin.parse().expect("origin header"));
    req.headers_mut()
        .insert("Cookie", cookie.parse().expect("cookie header"));
    let (mut stream, _resp) = tokio_tungstenite::connect_async(req)
        .await
        .expect("ws connect");
    let ready_msg = stream.next().await.expect("ready msg").expect("ws ok");
    let text = ready_msg.into_text().expect("ready text");
    let ev: WsServerEvent = serde_json::from_str(&text).expect("ready json");
    assert!(matches!(ev, WsServerEvent::Ready { .. }));
    stream
}

async fn wait_for_run_event<F>(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    mut pred: F,
) -> Vec<WsServerEvent>
where
    F: FnMut(&WsServerEvent) -> bool,
{
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let next = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for WS event")
            .expect("ws ended unexpectedly")
            .expect("ws error");
        if let Message::Text(text) = next {
            let ev: WsServerEvent = serde_json::from_str(&text).expect("ws event json");
            let matched = pred(&ev);
            seen.push(ev);
            if matched {
                return seen;
            }
        }
    }
}

#[tokio::test]
async fn recipe_crud_and_export_redact_sensitive_env_and_urls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (repo, sha) = init_pr_repo(dir.path());
    let handle = start_test_daemon(dir.path()).await;
    seed_pr_item(&handle, &repo, &sha).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let addr = handle.addr();

    let mut env = BTreeMap::new();
    env.insert("SAFE_FLAG".to_owned(), "1".to_owned());
    env.insert("GH_TOKEN".to_owned(), "ghp_secret123".to_owned());
    env.insert("SMTP_PASSWORD".to_owned(), "smtp-secret".to_owned());
    env.insert("MY_API_KEY".to_owned(), "apikey-xyz".to_owned());
    env.insert(
        "CORANTO_BOOTSTRAP_SECRET_EXTRA".to_owned(),
        "boot-secret".to_owned(),
    );

    let create_req = CreateBuildRecipeRequest {
        name: "LLVM check".to_owned(),
        kind: BuildRecipeKind::Lit,
        steps: vec![BuildRecipeStepDto {
            id: "s1".to_owned(),
            name: "fetch-and-check".to_owned(),
            program: "echo".to_owned(),
            args: vec![
                "https://user:pass@example.org/repo".to_owned(),
                "--token=inline_secret_abc".to_owned(),
                "--api-key".to_owned(),
                "split_secret_xyz".to_owned(),
            ],
            env,
            timeout_secs: 60,
            continue_on_error: false,
        }],
        enabled: true,
    };

    let created_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-llvm/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&create_req).expect("json")),
    )
    .await;
    assert_eq!(created_resp.status, 201, "{}", created_resp.body);
    let created: BuildRecipeDto = serde_json::from_str(&created_resp.body).expect("dto");
    assert_eq!(created.kind, BuildRecipeKind::Lit);

    // Export redacts all sensitive env values and URL userinfo.
    let export_resp = send_http(addr, "GET", "/api/v1/export", &[("Cookie", &cookie)], None).await;
    assert_eq!(export_resp.status, 200);
    assert!(!export_resp.body.contains("ghp_secret123"));
    assert!(!export_resp.body.contains("smtp-secret"));
    assert!(!export_resp.body.contains("apikey-xyz"));
    assert!(!export_resp.body.contains("boot-secret"));
    assert!(!export_resp.body.contains("user:pass@"));
    assert!(!export_resp.body.contains("inline_secret_abc"));
    assert!(!export_resp.body.contains("split_secret_xyz"));
    let exported: StateExportDto = serde_json::from_str(&export_resp.body).expect("export dto");
    assert_eq!(exported.build_recipes.len(), 1);
    let exp_step = &exported.build_recipes[0].steps[0];
    assert_eq!(exp_step.env.get("SAFE_FLAG").map(String::as_str), Some("1"));
    assert_eq!(
        exp_step.env.get("GH_TOKEN").map(String::as_str),
        Some(REDACTED_VALUE)
    );
    assert_eq!(
        exp_step.env.get("SMTP_PASSWORD").map(String::as_str),
        Some(REDACTED_VALUE)
    );
    assert_eq!(
        exp_step.env.get("MY_API_KEY").map(String::as_str),
        Some(REDACTED_VALUE)
    );
    assert_eq!(
        exp_step
            .env
            .get("CORANTO_BOOTSTRAP_SECRET_EXTRA")
            .map(String::as_str),
        Some(REDACTED_VALUE)
    );
    assert!(exported.build_recipes[0]
        .command
        .contains("https://[REDACTED]@example.org/repo"));

    // Update recipe.
    let patch_resp = send_http(
        addr,
        "PATCH",
        &format!("/api/v1/recipes/{}", created.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&UpdateBuildRecipeRequest {
                name: Some("LLVM check v2".to_owned()),
                enabled: Some(false),
                ..UpdateBuildRecipeRequest::default()
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(patch_resp.status, 200);
    let patched: BuildRecipeDto = serde_json::from_str(&patch_resp.body).expect("patched");
    assert_eq!(patched.name, "LLVM check v2");
    assert!(!patched.enabled);

    // List and delete.
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/repos/repo-llvm/recipes",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: Vec<BuildRecipeDto> = serde_json::from_str(&list_resp.body).expect("list");
    assert_eq!(list.len(), 1);

    // Deleting a repository that owns a build recipe MUST return 409 Conflict.
    let del_repo_busy = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-llvm",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(
        del_repo_busy.status, 409,
        "repo with build recipe must not cascade-delete: {}",
        del_repo_busy.body
    );

    let del_resp = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/recipes/{}", created.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_resp.status, 204);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn build_lifecycle_streaming_invalidation_and_untrusted_source_rejection() {
    let dir = new_var_tmp_dir();
    if !sandbox_available_for_dir(dir.path()) {
        eprintln!("skipping live build_api test (no Linux confinement backend available)");
        return;
    }
    let (repo, sha) = init_pr_repo(dir.path());
    let scripts_tmp = new_var_tmp_dir();
    let scripts_dir = scripts_tmp.path().join("scripts");
    fs::create_dir_all(&scripts_dir).expect("scripts dir");
    let pass_script = scripts_dir.join("pass.sh");
    write_exec_script(
        &pass_script,
        "#!/bin/sh\necho \"step-output-ok\"\necho \"step-stderr-note\" >&2\n",
    );
    let fail_script = scripts_dir.join("fail.sh");
    write_exec_script(
        &fail_script,
        "#!/bin/sh\necho \"fatal: boom\" >&2\nexit 2\n",
    );

    let handle = start_test_daemon(dir.path()).await;
    seed_pr_item(&handle, &repo, &sha).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let addr = handle.addr();

    // Create recipe.
    let create_pass = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-llvm/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&CreateBuildRecipeRequest {
                name: "Pass recipe".to_owned(),
                kind: BuildRecipeKind::Build,
                steps: vec![BuildRecipeStepDto {
                    id: "build".to_owned(),
                    name: "Compile".to_owned(),
                    program: pass_script.display().to_string(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    timeout_secs: 30,
                    continue_on_error: false,
                }],
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(create_pass.status, 201);
    let pass_recipe: BuildRecipeDto = serde_json::from_str(&create_pass.body).expect("dto");

    // Starting without prepared worktree returns 409 worktree_not_prepared.
    let no_wt_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&StartBuildRequest {
                recipe_id: pass_recipe.id.clone(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(no_wt_resp.status, 409, "{}", no_wt_resp.body);
    assert!(no_wt_resp.body.contains("worktree_not_prepared"));

    // Prepare worktree.
    let wt_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/worktree",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&PrepareWorktreeRequest::default()).expect("json")),
    )
    .await;
    assert_eq!(wt_resp.status, 200, "{}", wt_resp.body);
    let wt: WorktreeDto = serde_json::from_str(&wt_resp.body).expect("wt dto");

    let mut ws = connect_ws(addr, &origin, &cookie).await;

    // Trigger passing build.
    let start_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&StartBuildRequest {
                recipe_id: pass_recipe.id.clone(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(start_resp.status, 202, "{}", start_resp.body);
    let started: VerificationRunDto = serde_json::from_str(&start_resp.body).expect("run dto");
    assert_eq!(started.source, VerificationSource::DaemonRecipeRunner);

    let events = wait_for_run_event(&mut ws, |ev| {
        matches!(
            ev,
            WsServerEvent::BuildRunUpdated {
                run_id,
                status: VerificationRunStatus::Passed,
                ..
            } if run_id == &started.id
        )
    })
    .await;
    assert!(events.iter().any(|ev| matches!(
        ev,
        WsServerEvent::BuildStepLog { chunk, .. } if chunk.contains("step-output-ok")
    )));

    // Fetch run: eligible for Tested-by while worktree matches digest.
    let run_resp = send_http(
        addr,
        "GET",
        &format!("/api/v1/builds/{}", started.id),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(run_resp.status, 200);
    let run: VerificationRunDto = serde_json::from_str(&run_resp.body).expect("run");
    assert_eq!(run.status, VerificationRunStatus::Passed);
    assert!(run.tested_by_eligible);
    assert!(run.invalidation_reason.is_none());
    assert!(run.steps[0].stdout.contains("step-output-ok"));
    assert!(run.steps[0].stderr.contains("step-stderr-note"));

    // Untrusted agent_mcp_note with identical matching digest MUST NEVER qualify for Tested-by!
    let mut tx = handle.db().begin().await.expect("tx");
    insert_verification_run_tx(
        &mut tx,
        &VerificationRunRecord {
            id: "run-agent-fake".to_owned(),
            item_id: "item-pr-1".to_owned(),
            repo_id: "repo-llvm".to_owned(),
            recipe_id: None,
            recipe_name: "Agent note".to_owned(),
            worktree_id: Some(wt.id.clone()),
            worktree_path: wt.path.clone(),
            revision: wt.applied_revision.clone(),
            git_head_sha: run.git_head_sha.clone(),
            worktree_tree_digest: run.worktree_tree_digest.clone(),
            post_tree_digest: None,
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Passed,
            source: VerificationSource::AgentMcpNote,
            started_at: run.started_at + 1,
            completed_at: Some(run.started_at + 1),
            summary_text: "I swear it passed".to_owned(),
            failure_attribution: None,
        },
    )
    .await
    .expect("insert agent note");
    tx.commit().await.expect("commit");

    let agent_run_resp = send_http(
        addr,
        "GET",
        "/api/v1/builds/run-agent-fake",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(agent_run_resp.status, 200);
    let agent_run: VerificationRunDto = serde_json::from_str(&agent_run_resp.body).expect("agent");
    assert!(!agent_run.tested_by_eligible);
    assert_eq!(
        agent_run.invalidation_reason.as_deref(),
        Some("untrusted_verification_source")
    );

    // Mutating ANY file in the worktree immediately invalidates Tested-by!
    fs::write(
        Path::new(&wt.path).join("main.c"),
        "int main(void) { return 42; }\n",
    )
    .expect("modify worktree file");
    let invalidated_resp = send_http(
        addr,
        "GET",
        &format!("/api/v1/builds/{}", started.id),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(invalidated_resp.status, 200);
    let invalidated: VerificationRunDto =
        serde_json::from_str(&invalidated_resp.body).expect("invalidated");
    assert!(!invalidated.tested_by_eligible);
    assert_eq!(
        invalidated.invalidation_reason.as_deref(),
        Some("worktree_modified_after_run")
    );

    // Failing recipe skips subsequent steps and records failure_attribution.
    let create_fail = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-llvm/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&CreateBuildRecipeRequest {
                name: "Fail recipe".to_owned(),
                kind: BuildRecipeKind::Test,
                steps: vec![
                    BuildRecipeStepDto {
                        id: "fail".to_owned(),
                        name: "Lit".to_owned(),
                        program: fail_script.display().to_string(),
                        args: Vec::new(),
                        env: BTreeMap::new(),
                        timeout_secs: 30,
                        continue_on_error: false,
                    },
                    BuildRecipeStepDto {
                        id: "after".to_owned(),
                        name: "Should skip".to_owned(),
                        program: pass_script.display().to_string(),
                        args: Vec::new(),
                        env: BTreeMap::new(),
                        timeout_secs: 30,
                        continue_on_error: false,
                    },
                ],
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(create_fail.status, 201);
    let fail_recipe: BuildRecipeDto = serde_json::from_str(&create_fail.body).expect("fail dto");

    let start_fail = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&StartBuildRequest {
                recipe_id: fail_recipe.id,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(start_fail.status, 202);
    let fail_started: VerificationRunDto = serde_json::from_str(&start_fail.body).expect("started");

    wait_for_run_event(&mut ws, |ev| {
        matches!(
            ev,
            WsServerEvent::BuildRunUpdated {
                run_id,
                status: VerificationRunStatus::Failed,
                ..
            } if run_id == &fail_started.id
        )
    })
    .await;

    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/item-pr-1/builds",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: BuildRunListResponse = serde_json::from_str(&list_resp.body).expect("list");
    let fail_run = list
        .runs
        .iter()
        .find(|r| r.id == fail_started.id)
        .expect("fail run");
    assert_eq!(fail_run.status, VerificationRunStatus::Failed);
    assert!(!fail_run.tested_by_eligible);
    assert!(fail_run
        .failure_attribution
        .as_deref()
        .is_some_and(|s| s.contains("fatal: boom")));
    assert_eq!(fail_run.steps[0].status, VerificationStepStatus::Failed);
    assert_eq!(fail_run.steps[1].status, VerificationStepStatus::Skipped);

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn active_build_blocks_worktree_delete_and_cancel_cleans_up_process_group() {
    let dir = new_var_tmp_dir();
    if !sandbox_available_for_dir(dir.path()) {
        eprintln!("skipping live build_api cancel test (no Linux confinement backend available)");
        return;
    }
    let (repo, sha) = init_pr_repo(dir.path());
    let scripts_tmp = new_var_tmp_dir();
    let scripts_dir = scripts_tmp.path().join("scripts");
    fs::create_dir_all(&scripts_dir).expect("scripts dir");
    let slow_script = scripts_dir.join("slow.sh");
    // Spawn a grandchild holding stdout open, emit ready marker, then block until signalled.
    write_exec_script(
        &slow_script,
        r#"#!/bin/sh
echo "READY_MARKER"
sh -c 'trap "exit 0" TERM; while :; do sleep 1; done' &
wait
"#,
    );

    let handle = start_test_daemon(dir.path()).await;
    seed_pr_item(&handle, &repo, &sha).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let addr = handle.addr();

    let wt_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/worktree",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&PrepareWorktreeRequest::default()).expect("json")),
    )
    .await;
    assert_eq!(wt_resp.status, 200);
    let wt: WorktreeDto = serde_json::from_str(&wt_resp.body).expect("wt");

    let rec_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-llvm/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&CreateBuildRecipeRequest {
                name: "Slow build".to_owned(),
                kind: BuildRecipeKind::Qemu,
                steps: vec![BuildRecipeStepDto {
                    id: "slow".to_owned(),
                    name: "Boot QEMU".to_owned(),
                    program: slow_script.display().to_string(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    timeout_secs: 60,
                    continue_on_error: false,
                }],
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(rec_resp.status, 201);
    let recipe: BuildRecipeDto = serde_json::from_str(&rec_resp.body).expect("recipe");

    let mut ws = connect_ws(addr, &origin, &cookie).await;

    let start_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&StartBuildRequest {
                recipe_id: recipe.id.clone(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(start_resp.status, 202);
    let run: VerificationRunDto = serde_json::from_str(&start_resp.body).expect("run");

    // Wait for READY_MARKER streamed over WS (no wall-clock sleep!).
    wait_for_run_event(&mut ws, |ev| {
        matches!(
            ev,
            WsServerEvent::BuildStepLog { run_id, chunk, .. }
            if run_id == &run.id && chunk.contains("READY_MARKER")
        )
    })
    .await;

    // Concurrent DELETE /api/v1/worktrees/:id MUST return 409 Conflict while build runs.
    let del_busy = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_busy.status, 409, "expected 409 busy: {}", del_busy.body);

    // Concurrent build on the same worktree MUST return 409 build_already_running.
    let dup_build = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&StartBuildRequest {
                recipe_id: recipe.id.clone(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(
        dup_build.status, 409,
        "expected 409 build_already_running: {}",
        dup_build.body
    );
    assert!(dup_build.body.contains("build_already_running"));

    // Concurrent DELETE /api/v1/repos/:repo_id MUST return 409 while build is active.
    let del_repo_running = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-llvm",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_repo_running.status, 409);

    // Cancel the running build cleanly.
    let cancel_resp = send_http(
        addr,
        "POST",
        &format!("/api/v1/builds/{}/cancel", run.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(cancel_resp.status, 200, "{}", cancel_resp.body);

    wait_for_run_event(&mut ws, |ev| {
        matches!(
            ev,
            WsServerEvent::BuildRunUpdated {
                run_id,
                status: VerificationRunStatus::Cancelled,
                ..
            } if run_id == &run.id
        )
    })
    .await;

    // Now the lease is released, so deleting the worktree succeeds!
    let del_ok = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/worktrees/{}", wt.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_ok.status, 204, "{}", del_ok.body);

    // Audit log recorded start and cancellation.
    let audit = handle.db().list_audit_logs().await.expect("audit");
    assert!(audit.iter().any(|e| e.event_type == "build_run_started"));
    assert!(audit.iter().any(|e| e.event_type == "build_run_cancelled"));

    // Delete recipe, then confirm verification_run alone still blocks repo deletion.
    let del_rec = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/recipes/{}", recipe.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_rec.status, 204);
    let del_rec_again = send_http(
        addr,
        "DELETE",
        &format!("/api/v1/recipes/{}", recipe.id),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(del_rec_again.status, 404);

    let del_repo_with_run = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-llvm",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(
        del_repo_with_run.status, 409,
        "repo with verification_run must not cascade-delete: {}",
        del_repo_with_run.body
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn mid_build_worktree_edit_preserves_pre_digest_and_invalidates_tested_by() {
    let dir = new_var_tmp_dir();
    if !sandbox_available_for_dir(dir.path()) {
        eprintln!("skipping live build_api mutation test (no Linux confinement backend available)");
        return;
    }
    let (repo, sha) = init_pr_repo(dir.path());
    let scripts_tmp = new_var_tmp_dir();
    let scripts_dir = scripts_tmp.path().join("scripts");
    fs::create_dir_all(&scripts_dir).expect("scripts dir");
    let mutator = scripts_dir.join("mutator.sh");
    write_exec_script(&mutator, "#!/bin/sh\necho 'dirty' >> main.c\nexit 0\n");

    let handle = start_test_daemon(dir.path()).await;
    seed_pr_item(&handle, &repo, &sha).await;
    let (origin, cookie, csrf) = login(&handle).await;
    let addr = handle.addr();

    let wt_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/worktree",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&serde_json::to_string(&PrepareWorktreeRequest::default()).expect("json")),
    )
    .await;
    assert_eq!(wt_resp.status, 200);

    let rec_resp = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-llvm/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&CreateBuildRecipeRequest {
                name: "Mutating step".to_owned(),
                kind: BuildRecipeKind::Build,
                steps: vec![BuildRecipeStepDto {
                    id: "mut".to_owned(),
                    name: "Mutate".to_owned(),
                    program: mutator.display().to_string(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    timeout_secs: 30,
                    continue_on_error: false,
                }],
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(rec_resp.status, 201);
    let recipe: BuildRecipeDto = serde_json::from_str(&rec_resp.body).expect("recipe");

    let mut ws = connect_ws(addr, &origin, &cookie).await;

    let start_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&StartBuildRequest {
                recipe_id: recipe.id.clone(),
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(start_resp.status, 202);
    let started: VerificationRunDto = serde_json::from_str(&start_resp.body).expect("started");
    let pre_digest = started.worktree_tree_digest.clone();

    let events = wait_for_run_event(&mut ws, |ev| {
        matches!(
            ev,
            WsServerEvent::BuildRunUpdated {
                run_id,
                status: VerificationRunStatus::Passed,
                ..
            } if run_id == &started.id
        )
    })
    .await;
    let final_ws = events
        .iter()
        .find_map(|ev| match ev {
            WsServerEvent::BuildRunUpdated {
                run_id,
                status: VerificationRunStatus::Passed,
                tested_by_eligible,
                invalidation_reason,
                ..
            } if run_id == &started.id => Some((*tested_by_eligible, invalidation_reason.clone())),
            _ => None,
        })
        .expect("final WS event");
    assert!(!final_ws.0, "WS must report tested_by_eligible=false");
    assert_eq!(final_ws.1.as_deref(), Some("worktree_modified_during_run"));

    let get_resp = send_http(
        addr,
        "GET",
        &format!("/api/v1/builds/{}", started.id),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(get_resp.status, 200);
    let final_run: VerificationRunDto = serde_json::from_str(&get_resp.body).expect("run");
    assert_eq!(final_run.worktree_tree_digest, pre_digest);
    assert!(final_run.worktree_mutated_during_run);
    assert!(!final_run.tested_by_eligible);
    assert_eq!(
        final_run.invalidation_reason.as_deref(),
        Some("worktree_modified_during_run")
    );
    assert_ne!(
        final_run.post_tree_digest.as_deref(),
        Some(pre_digest.as_str())
    );

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn startup_reconciles_interrupted_running_builds_preserving_logs_and_allowing_new_runs() {
    use coranto_db::build::{insert_verification_run_step_tx, insert_verification_run_tx};
    use coranto_db::{VerificationRunRecord, VerificationRunStepRecord};

    let dir = new_var_tmp_dir();
    let (repo, sha) = init_pr_repo(dir.path());
    let wt_root = dir.path().join("wt");
    let db_path = dir.path().join("coranto.db");

    let handle1 = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path.clone()),
        worktree_root: Some(wt_root.clone()),
        static_dir: dir.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server 1");

    let mut tx = handle1.db().begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-rec".to_owned(),
            slug: "org/rec".to_owned(),
            display_name: "Rec".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some(repo.display().to_string()),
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
            id: "item-rec".to_owned(),
            repo_id: "repo-rec".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Recovery test".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: sha.clone(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    insert_verification_run_tx(
        &mut tx,
        &VerificationRunRecord {
            id: "run-stuck".to_owned(),
            item_id: "item-rec".to_owned(),
            repo_id: "repo-rec".to_owned(),
            recipe_id: None,
            recipe_name: "test-build".to_owned(),
            worktree_id: None,
            worktree_path: wt_root.join("org-rec/item-rec").display().to_string(),
            revision: sha.clone(),
            git_head_sha: sha.clone(),
            worktree_tree_digest: "digest-pre".to_owned(),
            post_tree_digest: None,
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Running,
            source: coranto_core::VerificationSource::DaemonRecipeRunner,
            started_at: 100,
            completed_at: None,
            summary_text: "Running 1 step(s)...".to_owned(),
            failure_attribution: None,
        },
    )
    .await
    .expect("stuck run");
    insert_verification_run_step_tx(
        &mut tx,
        &VerificationRunStepRecord {
            id: "step-stuck".to_owned(),
            run_id: "run-stuck".to_owned(),
            step_index: 0,
            step_id: "s0".to_owned(),
            name: "build".to_owned(),
            program: "make".to_owned(),
            args_json: "[]".to_owned(),
            status: VerificationStepStatus::Running,
            exit_code: None,
            duration_ms: 0,
            stdout_log: "partial stdout preserved\n".to_owned(),
            stderr_log: "partial stderr preserved\n".to_owned(),
            started_at: Some(101),
            completed_at: None,
        },
    )
    .await
    .expect("stuck step");
    tx.commit().await.expect("commit");
    handle1.shutdown().await.expect("shutdown 1");

    // Restart daemon: stuck running build and step must reconcile cleanly.
    let handle2 = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        db_path: Some(db_path),
        worktree_root: Some(wt_root),
        static_dir: dir.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server 2");

    let run = handle2
        .db()
        .get_verification_run("run-stuck")
        .await
        .expect("get run")
        .expect("present");
    assert_eq!(run.status, VerificationRunStatus::Error);
    assert!(run.completed_at.is_some());
    assert_eq!(
        run.failure_attribution.as_deref(),
        Some("interrupted by daemon restart")
    );
    assert!(run.summary_text.contains("interrupted by daemon restart"));
    assert!(run.worktree_mutated_during_run);

    let steps = handle2
        .db()
        .list_verification_run_steps("run-stuck")
        .await
        .expect("steps");
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].status, VerificationStepStatus::Error);
    assert!(steps[0].completed_at.is_some());
    assert_eq!(steps[0].stdout_log, "partial stdout preserved\n");
    assert_eq!(steps[0].stderr_log, "partial stderr preserved\n");

    // Fresh active build registry allows starting a new build for the item.
    assert!(!handle2.worktrees().leases().is_busy("wt-rec", dir.path()));

    handle2.shutdown().await.expect("shutdown 2");
}

#[tokio::test]
async fn build_recipe_and_run_audit_logs_redact_inline_secrets() {
    let dir = new_var_tmp_dir();
    let (_repo_path, _sha) = init_pr_repo(dir.path());
    let db_path = dir.path().join("coranto.db");
    let wt_root = dir.path().join("wt");
    fs::create_dir_all(&wt_root).expect("wt root");

    let handle = start_server(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("addr"),
        bootstrap_secret: Some("test-build-redact-secret".to_owned()),
        db_path: Some(db_path),
        worktree_root: Some(wt_root),
        static_dir: dir.path().join("no-dist"),
        ..DaemonConfig::default()
    })
    .await
    .expect("start server");

    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-redact".to_owned(),
            slug: "org/redact".to_owned(),
            display_name: "Redact".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    tx.commit().await.expect("commit");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let body = serde_json::to_string(&CreateBuildRecipeRequest {
        name: "build ghp_recSecret111 https://u:recPw222@host/r X-Coranto-Csrf: recCsrf333"
            .to_owned(),
        kind: BuildRecipeKind::Build,
        steps: vec![BuildRecipeStepDto {
            id: "s1".to_owned(),
            name: "step".to_owned(),
            program: "true".to_owned(),
            args: Vec::new(),
            env: Default::default(),
            timeout_secs: 10,
            continue_on_error: false,
        }],
        enabled: true,
    })
    .expect("json");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-redact/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);

    let logs = handle.db().list_audit_logs().await.expect("logs");
    let build_logs: Vec<_> = logs
        .iter()
        .filter(|l| l.event_type == coranto_core::AuditEventKind::BuildRecipeChanged.as_str())
        .collect();
    assert_eq!(build_logs.len(), 1);
    for secret in ["recSecret111", "recPw222", "recCsrf333"] {
        assert!(
            !build_logs[0].payload_json.contains(secret),
            "secret `{secret}` leaked in build audit_log: {}",
            build_logs[0].payload_json
        );
    }
    assert_eq!(
        build_logs[0].payload_sha256,
        coranto_db::sha256_hex(&build_logs[0].payload_json)
    );

    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn build_endpoints_reject_out_of_root_and_symlinked_worktree_paths() {
    let dir = new_var_tmp_dir();
    let (outside_repo, head_sha) = init_pr_repo(dir.path());
    let handle = start_test_daemon(dir.path()).await;
    seed_pr_item(&handle, &outside_repo, &head_sha).await;

    let wt_root = handle.worktrees().root().to_path_buf();
    fs::create_dir_all(wt_root.join("repo-seg")).expect("mkdir repo-seg");
    let symlink_wt = wt_root.join("repo-seg").join("sym-wt");
    std::os::unix::fs::symlink(&outside_repo, &symlink_wt).expect("symlink wt");

    let mut tx = handle.db().begin().await.expect("begin tx");
    coranto_db::worktree::upsert_worktree_tx(
        &mut tx,
        &coranto_db::WorktreeRecord {
            id: "wt-escape".to_owned(),
            item_id: "item-pr-1".to_owned(),
            repo_id: "repo-llvm".to_owned(),
            path: outside_repo.display().to_string(),
            base_commit: head_sha.clone(),
            applied_revision: head_sha.clone(),
            status: coranto_core::WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 100,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("upsert escaped wt");
    tx.commit().await.expect("commit");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(&handle).await;
    let create_recipe = send_http(
        addr,
        "POST",
        "/api/v1/repos/repo-llvm/recipes",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&CreateBuildRecipeRequest {
                name: "unit".to_owned(),
                kind: BuildRecipeKind::Test,
                steps: vec![BuildRecipeStepDto {
                    id: "s1".to_owned(),
                    name: "ok".to_owned(),
                    program: "true".to_owned(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    timeout_secs: 10,
                    continue_on_error: false,
                }],
                enabled: true,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(create_recipe.status, 201, "{}", create_recipe.body);
    let recipe: BuildRecipeDto = serde_json::from_str(&create_recipe.body).expect("recipe");

    let start_body = serde_json::to_string(&StartBuildRequest {
        recipe_id: recipe.id.clone(),
    })
    .expect("start body");

    // 1. Out-of-root stored worktree path rejected by POST /items/:id/builds.
    let out_of_root_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&start_body),
    )
    .await;
    assert_eq!(
        out_of_root_resp.status, 400,
        "out-of-root build must fail: {}",
        out_of_root_resp.body
    );
    assert!(out_of_root_resp.body.contains("worktree_path_escape"));

    // 2. Symlinked stored worktree path rejected by POST /items/:id/builds.
    let mut tx = handle.db().begin().await.expect("begin tx");
    coranto_db::worktree::upsert_worktree_tx(
        &mut tx,
        &coranto_db::WorktreeRecord {
            id: "wt-escape".to_owned(),
            item_id: "item-pr-1".to_owned(),
            repo_id: "repo-llvm".to_owned(),
            path: symlink_wt.display().to_string(),
            base_commit: head_sha.clone(),
            applied_revision: head_sha.clone(),
            status: coranto_core::WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 101,
            created_at: 100,
            updated_at: 101,
        },
    )
    .await
    .expect("upsert symlink wt");
    tx.commit().await.expect("commit");

    let symlink_resp = send_http(
        addr,
        "POST",
        "/api/v1/items/item-pr-1/builds",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&start_body),
    )
    .await;
    assert_eq!(
        symlink_resp.status, 400,
        "symlink build must fail: {}",
        symlink_resp.body
    );
    assert!(symlink_resp.body.contains("worktree_path_escape"));

    // 3. hydrate_run_dto must NOT run git on out-of-root or symlinked stored worktree paths.
    for (run_id, bad_path) in [
        ("run-out-of-root", outside_repo.display().to_string()),
        ("run-symlink", symlink_wt.display().to_string()),
    ] {
        let mut tx = handle.db().begin().await.expect("begin tx");
        insert_verification_run_tx(
            &mut tx,
            &VerificationRunRecord {
                id: run_id.to_owned(),
                item_id: "item-pr-1".to_owned(),
                repo_id: "repo-llvm".to_owned(),
                recipe_id: Some(recipe.id.clone()),
                recipe_name: "unit".to_owned(),
                worktree_id: Some("wt-escape".to_owned()),
                worktree_path: bad_path,
                revision: head_sha.clone(),
                git_head_sha: head_sha.clone(),
                worktree_tree_digest: "deadbeef".to_owned(),
                post_tree_digest: Some("deadbeef".to_owned()),
                worktree_mutated_during_run: false,
                status: VerificationRunStatus::Passed,
                source: VerificationSource::DaemonRecipeRunner,
                started_at: 100,
                completed_at: Some(105),
                summary_text: "ok".to_owned(),
                failure_attribution: None,
            },
        )
        .await
        .expect("insert run");
        tx.commit().await.expect("commit");

        let get_resp = send_http(
            addr,
            "GET",
            &format!("/api/v1/builds/{run_id}"),
            &[("Origin", &origin), ("Cookie", &cookie)],
            None,
        )
        .await;
        assert_eq!(get_resp.status, 200, "{}", get_resp.body);
        let dto: VerificationRunDto = serde_json::from_str(&get_resp.body).expect("run dto");
        assert!(
            dto.current_tree_digest.is_none(),
            "escaped path `{}` must not be fingerprinted",
            dto.worktree_path
        );
        assert!(
            !dto.tested_by_eligible,
            "escaped path `{}` must not be Tested-by eligible",
            dto.worktree_path
        );
    }

    handle.shutdown().await.expect("shutdown");
}
