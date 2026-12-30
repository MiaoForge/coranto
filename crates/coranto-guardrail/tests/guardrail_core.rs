use std::fs;
use std::path::PathBuf;

use coranto_core::{AuditEventKind, ItemRole, MailTrailer, ProtocolKind, TriageState};
use coranto_db::store::{sha256_hex, upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, ItemRecord, RepositoryRecord};
use coranto_guardrail::{
    redact_json_secrets, AgentLaunchGuard, AuditActor, AuditRecorder, GuardrailViolation,
    LaunchReadinessError, ProofSource, SandboxBackend, SandboxProof, TrailerActor, TrailerGuard,
    VerifiedBuildProof, WorktreeConfinement, WorktreePolicy, WorktreeSnapshot,
};
use tempfile::TempDir;

async fn setup_test_db() -> (TempDir, PathBuf, Database) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("coranto-test.db");
    let db = Database::open(&db_path).await.expect("open sqlite db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "linux/net".to_owned(),
            display_name: "Linux Net".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-22".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "msg-22".to_owned(),
            role: ItemRole::ToReview,
            title: "Guardrail test series".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert item");
    tx.commit().await.expect("commit");

    (dir, db_path, db)
}

fn setup_worktree() -> (TempDir, PathBuf, PathBuf) {
    let root = TempDir::new().expect("tempdir");
    let wt = root
        .path()
        .canonicalize()
        .expect("temp root")
        .join("wt-item-22");
    let outside = root.path().join("outside");
    let sibling = root.path().join("wt-item-220");
    fs::create_dir_all(wt.join("src")).expect("create wt/src");
    fs::create_dir_all(&outside).expect("create outside");
    fs::create_dir_all(&sibling).expect("create sibling");
    fs::write(wt.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");
    fs::write(outside.join("secret.txt"), "top-secret").expect("write secret");
    fs::write(sibling.join("other.txt"), "other-worktree").expect("write sibling");
    (root, wt, outside)
}

#[test]
fn path_policy_requires_an_existing_directory() {
    let (_tmp, wt, _) = setup_worktree();
    assert!(WorktreePolicy::new(&wt.join("missing")).is_err());
    assert!(WorktreePolicy::new(&wt.join("src/lib.rs")).is_err());
    let policy = WorktreePolicy::new(&wt.join("src/..")).expect("canonical root");
    assert_eq!(policy.worktree_root(), wt.canonicalize().expect("worktree"));
}

#[test]
fn gate1_allows_confined_file_ops_and_internal_symlinks() {
    let (_tmp, wt, _outside) = setup_worktree();
    let engine = WorktreePolicy::new(&wt).expect("policy engine");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(wt.join("src/lib.rs"), wt.join("internal_link.rs"))
            .expect("create internal symlink");
    }

    let src = wt.join("src");
    for (base, path, expected) in [
        (&wt, PathBuf::from("src/lib.rs"), src.join("lib.rs")),
        (
            &wt,
            src.join("new_module/nested.rs"),
            src.join("new_module/nested.rs"),
        ),
        (&src, PathBuf::from("obsolete.rs"), src.join("obsolete.rs")),
        (&src, PathBuf::from("../src/lib.rs"), src.join("lib.rs")),
        #[cfg(unix)]
        (&wt, PathBuf::from("internal_link.rs"), src.join("lib.rs")),
    ] {
        assert_eq!(engine.resolve(base, &path).expect("read"), expected);
        assert_eq!(engine.resolve_write(base, &path).expect("write"), expected);
    }
}

#[cfg(unix)]
#[test]
fn gitfile_inode_aliases_are_read_only() {
    let (_tmp, wt, _) = setup_worktree();
    let policy = WorktreePolicy::new(&wt).expect("policy");
    fs::write(wt.join(".git"), "gitdir: /repo/.git/worktrees/item\n").expect("gitfile");
    fs::hard_link(wt.join(".git"), wt.join("alias")).expect("hard link");
    std::os::unix::fs::symlink("alias", wt.join("indirect")).expect("symlink");
    for name in [".git", "alias", "indirect"] {
        let path = wt.join(name);
        assert!(policy.resolve(&wt, &path).is_ok());
        assert!(matches!(
            policy.resolve_write(&wt, &path),
            Err(GuardrailViolation::PathEscape { .. })
        ));
    }
}

#[test]
fn gate1_blocks_path_escapes_and_symlink_escapes() {
    let (tmp, wt, outside) = setup_worktree();
    let engine = WorktreePolicy::new(&wt).expect("policy engine");
    let sibling_file = tmp.path().join("wt-item-220/other.txt");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret.txt"), wt.join("link_secret"))
            .expect("create symlink to outside file");
        std::os::unix::fs::symlink(&outside, wt.join("escape_dir"))
            .expect("create symlink to outside dir");
        std::os::unix::fs::symlink(outside.join("missing.rs"), wt.join("dangling_escape"))
            .expect("create dangling symlink outside");
        std::os::unix::fs::symlink(wt.join("loop_b"), wt.join("loop_a")).expect("loop a");
        std::os::unix::fs::symlink(wt.join("loop_a"), wt.join("loop_b")).expect("loop b");
    }

    let mut denied_paths = vec![
        (PathBuf::from("../outside/secret.txt"), None),
        (PathBuf::from("src/../../outside/secret.txt"), None),
        (PathBuf::from("missing_dir/../../outside/secret.txt"), None),
        (PathBuf::from("/etc/passwd"), None),
        (sibling_file, None),
        (PathBuf::from("src/lib.rs"), Some(outside.clone())),
        (PathBuf::from("file\0name"), None),
        (PathBuf::from(""), None),
        (PathBuf::from(".git"), None),
        (PathBuf::from(".git/config"), None),
    ];

    #[cfg(unix)]
    {
        denied_paths.extend([
            (PathBuf::from("link_secret"), None),
            (PathBuf::from("escape_dir/new_dir/deep/leaf.rs"), None),
            (PathBuf::from("dangling_escape"), None),
            (PathBuf::from("escape_dir/../wt-item-220/other.txt"), None),
            (PathBuf::from("loop_a"), None),
        ]);
    }

    for (path, cwd) in denied_paths {
        let result = engine.resolve_write(cwd.as_deref().unwrap_or(&wt), &path);
        assert!(
            matches!(result, Err(GuardrailViolation::PathEscape { .. })),
            "{path:?}: {result:?}"
        );
    }
}

#[test]
fn gate2_blocks_agent_signed_off_by_and_allows_human() {
    let guard = TrailerGuard::new();
    let agent = TrailerActor::Agent {
        provider: "codex".to_owned(),
    };
    let human = TrailerActor::Human;

    let cases = [
        "Fix race\n\nSigned-off-by: Agent Bot <bot@example.org>\n",
        "Fix race\n\nSIGNED-OFF-BY: Human Name <human@example.org>\n",
        "Fix race\n\nsIgNeD-oFf-By:Agent <a@example.org>\n",
        "Body mentions\nSigned-off-by: Embedded <e@example.org>\n---\n diff --git a/x b/x\n",
        "Trailer with quotes\n\"Signed-off-by\" : Quoted <q@example.org>\n",
        "Folded trailer\nSigned-off-by:\n  Agent Name <agent@example.org>\n",
        "Prefixed quote\n> Signed-off-by: Sneaky <s@example.org>\n",
        "Empty value\nSigned-off-by:\n",
        // Unicode BOM, zero-width, fullwidth colon, Unicode dash, diff-added lines
        "\u{FEFF}Signed-off-by: BOM <b@example.org>\n",
        "Signed\u{200B}-off-by: ZeroWidth <z@example.org>\n",
        "Signed-off-by\u{FF1A} Fullwidth <f@example.org>\n",
        "Signed\u{2011}off\u{2011}by: UnicodeDash <u@example.org>\n",
        "Signed\u{FF0D}off\u{FE63}by\u{FE55} FullwidthDashColon <f@example.org>\n",
        "+Signed-off-by: DiffAdded <d@example.org>\n",
    ];

    for text in cases {
        let res = guard.check_text(text, &agent, None, None);
        assert!(
            !res.is_allowed(),
            "expected agent Signed-off-by rejection for `{text}`"
        );
        assert!(
            res.violations
                .iter()
                .all(|v| matches!(v, GuardrailViolation::AgentSignedOffByForbidden { .. })),
            "unexpected violations: {:?}",
            res.violations
        );
    }

    // Structured trailer list check for agent (including trailing colon & Unicode variants).
    for bad_key in [
        "Signed-Off-By",
        "Signed-off-by:",
        "\u{FEFF}Signed-off-by",
        "Signed\u{200B}-off-by",
        "Signed-off-by\u{FF1A}",
        "Signed\u{2011}off\u{2011}by",
    ] {
        let list_res = guard.check_trailers(
            &[MailTrailer {
                key: bad_key.to_owned(),
                value: "Agent <agent@example.org>".to_owned(),
            }],
            &agent,
            None,
            None,
        );
        assert!(
            !list_res.is_allowed(),
            "expected rejection for structured trailer key `{bad_key}`"
        );
    }

    // Human-authored Signed-off-by is allowed.
    let human_res = guard.check_text(
        "Fix race\n\nSigned-off-by: Alice Maintainer <alice@example.org>\n",
        &human,
        None,
        None,
    );
    assert!(
        human_res.is_allowed(),
        "expected human Signed-off-by allowed"
    );
}

#[test]
fn gate2_requires_fresh_daemon_build_proof_for_tested_by() {
    let guard = TrailerGuard::new();
    let agent = TrailerActor::Agent {
        provider: "agy".to_owned(),
    };
    let human = TrailerActor::Human;

    let snapshot = WorktreeSnapshot {
        item_id: "item-22".to_owned(),
        head_sha: "abc123head".to_owned(),
        tree_hash: "tree999".to_owned(),
    };
    let valid_proof = VerifiedBuildProof {
        item_id: "item-22".to_owned(),
        worktree_head_sha: "abc123head".to_owned(),
        worktree_tree_hash: "tree999".to_owned(),
        passed: true,
        source: ProofSource::DaemonRecipeRunner,
        recipe_id: "cargo-test".to_owned(),
        completed_at: 1_700_000_000,
    };

    let msg = "Looks good.\n\nTESTED-BY:\n  Alice <alice@example.org>\n";

    // Missing proof blocked for both agent and human.
    assert!(!guard
        .check_text(msg, &agent, None, Some(&snapshot))
        .is_allowed());
    assert!(!guard
        .check_text(msg, &human, None, Some(&snapshot))
        .is_allowed());

    // Self-reported proof blocked.
    let self_reported = VerifiedBuildProof {
        source: ProofSource::AgentSelfReported,
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&self_reported), Some(&snapshot))
        .is_allowed());

    // Failed build proof blocked.
    let failed = VerifiedBuildProof {
        passed: false,
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&failed), Some(&snapshot))
        .is_allowed());

    // Stale HEAD SHA blocked.
    let stale_head = VerifiedBuildProof {
        worktree_head_sha: "oldhead000".to_owned(),
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&stale_head), Some(&snapshot))
        .is_allowed());

    // Stale tree hash (worktree modified after build) blocked.
    let stale_tree = VerifiedBuildProof {
        worktree_tree_hash: "oldtree000".to_owned(),
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&stale_tree), Some(&snapshot))
        .is_allowed());

    // Wrong item_id blocked.
    let wrong_item = VerifiedBuildProof {
        item_id: "item-99".to_owned(),
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&wrong_item), Some(&snapshot))
        .is_allowed());

    // Missing snapshot blocked.
    assert!(!guard
        .check_text(msg, &agent, Some(&valid_proof), None)
        .is_allowed());

    // Matching non-stale daemon proof allows Tested-by.
    assert!(guard
        .check_text(msg, &agent, Some(&valid_proof), Some(&snapshot))
        .is_allowed());
    assert!(guard
        .check_text(msg, &human, Some(&valid_proof), Some(&snapshot))
        .is_allowed());
}

#[tokio::test]
async fn gate4_persists_immutable_redacted_audit_records_across_reload() {
    let (_db_dir, db_path, db) = setup_test_db().await;
    let (_wt_dir, wt, _outside) = setup_worktree();
    let engine = WorktreePolicy::new(&wt).expect("policy engine");
    let recorder = AuditRecorder::new();
    let trailer_guard = TrailerGuard::new();

    // 1. Persist a real path denial through the core audit API.
    let violation = engine
        .resolve_write(&wt, &wt.join(".git"))
        .expect_err("protected");
    recorder
        .record_permission_denial(
            &db,
            1001,
            &AuditActor::Agent {
                provider: "codex".to_owned(),
            },
            Some("item-22"),
            &violation,
            serde_json::json!({"kind":"file","operation":"write","path":".git"}),
        )
        .await
        .expect("audit denial");

    // 2. Trailer rejection audited.
    let tr_res = trailer_guard.check_text(
        "Signed-off-by: Bot <bot@example.org>\n",
        &TrailerActor::Agent {
            provider: "omp".to_owned(),
        },
        None,
        None,
    );
    assert!(!tr_res.is_allowed());
    recorder
        .record_trailer_rejection(
            &db,
            1002,
            &AuditActor::Agent {
                provider: "omp".to_owned(),
            },
            Some("item-22"),
            &tr_res.violations,
            serde_json::json!({
                "gh_token": "ghp_supersecret123456",
                "note": "Authorization: Bearer tok_secret_value"
            }),
        )
        .await
        .expect("record trailer rejection");

    // 3. AI suggestion, human adoption, human return, human edit, dry-run snapshot.
    recorder
        .record_ai_suggestion(
            &db,
            1003,
            "agy",
            Some("item-22"),
            serde_json::json!({
                "file": "src/lib.rs",
                "line": 1,
                "suggestion": "add error check",
                "smtp_url": "smtps://alice:hunter2@smtp.example.org:465"
            }),
        )
        .await
        .expect("ai suggestion");
    recorder
        .record_human_adoption(
            &db,
            1004,
            Some("item-22"),
            serde_json::json!({ "suggestion_id": 3 }),
        )
        .await
        .expect("human adoption");
    recorder
        .record_human_return(
            &db,
            1005,
            Some("item-22"),
            serde_json::json!({ "suggestion_id": 3, "reason": "revert" }),
        )
        .await
        .expect("human return");
    recorder
        .record_human_edit(
            &db,
            1006,
            Some("item-22"),
            serde_json::json!({ "draft_id": "d-1", "approval_token": "raw-token-value" }),
        )
        .await
        .expect("human edit");
    recorder
        .record_dry_run_snapshot(
            &db,
            1007,
            &AuditActor::Daemon,
            Some("item-22"),
            serde_json::json!({
                "payload_sha256": "deadbeef",
                "transport": "git send-email --dry-run"
            }),
        )
        .await
        .expect("dry run snapshot");

    // Verify immutability trigger rejects UPDATE and DELETE.
    let update_err = sqlx::query("UPDATE audit_log SET actor = 'tampered' WHERE id = 1")
        .execute(db.pool())
        .await;
    assert!(update_err.is_err(), "audit_log UPDATE must fail");
    let delete_err = sqlx::query("DELETE FROM audit_log WHERE id = 1")
        .execute(db.pool())
        .await;
    assert!(delete_err.is_err(), "audit_log DELETE must fail");

    db.close().await;

    // Reload from disk and verify every record survived with valid SHA-256 and redacted secrets.
    let reopened = Database::open(&db_path).await.expect("reopen sqlite db");
    let logs = reopened.list_audit_logs().await.expect("list audit logs");
    assert_eq!(logs.len(), 7);

    let expected = [
        ("agent:codex", AuditEventKind::PermissionDenied.as_str()),
        ("agent:omp", AuditEventKind::TrailerRejected.as_str()),
        ("agent:agy", AuditEventKind::AiSuggestion.as_str()),
        ("human", AuditEventKind::HumanAdoption.as_str()),
        ("human", AuditEventKind::HumanReturn.as_str()),
        ("human", AuditEventKind::HumanDraftEdit.as_str()),
        ("daemon", AuditEventKind::DryRunSnapshot.as_str()),
    ];

    for (row, (exp_actor, exp_event)) in logs.iter().zip(expected.iter()) {
        assert_eq!(row.actor, *exp_actor);
        assert_eq!(row.event_type, *exp_event);
        assert_eq!(row.item_id.as_deref(), Some("item-22"));
        assert_eq!(row.payload_sha256, sha256_hex(&row.payload_json));

        assert!(!row.payload_json.contains("ghp_supersecret123456"));
        assert!(!row.payload_json.contains("tok_secret_value"));
        assert!(!row.payload_json.contains("hunter2"));
        assert!(!row.payload_json.contains("raw-token-value"));
    }
    // Non-secret hash field must remain intact.
    assert!(logs[6].payload_json.contains("deadbeef"));

    reopened.close().await;
}

#[tokio::test]
async fn gate4_redacts_cross_element_argv_flag_secrets_in_audit_log() {
    let (_db_dir, _db_path, db) = setup_test_db().await;
    let recorder = AuditRecorder::new();
    for (ts, argv) in [
        (
            2001,
            vec!["git", "send-email", "--smtp-pass", "plain_secret_123"],
        ),
        (
            2002,
            vec![
                "curl",
                "-H",
                "Authorization: Bearer super_secret_tok",
                "--token",
                "tok_xyz_999",
                "/etc/passwd",
            ],
        ),
    ] {
        recorder
            .record_event(
                &db,
                ts,
                &AuditActor::Agent {
                    provider: "codex".to_owned(),
                },
                AuditEventKind::PermissionDenied,
                Some("item-22"),
                serde_json::json!({
                    "request": {"kind": "command", "command": argv.join(" "), "argv": argv}
                }),
            )
            .await
            .expect("audit argv");
    }

    let logs = db.list_audit_logs().await.expect("list audit logs");
    assert_eq!(logs.len(), 2);
    for row in &logs {
        assert!(row.payload_json.contains("[REDACTED]"));
        assert!(
            !row.payload_json.contains("plain_secret_123"),
            "leaked --smtp-pass value in {}",
            row.payload_json
        );
        assert!(
            !row.payload_json.contains("super_secret_tok"),
            "leaked Authorization header in {}",
            row.payload_json
        );
        assert!(
            !row.payload_json.contains("tok_xyz_999"),
            "leaked --token value in {}",
            row.payload_json
        );
    }

    db.close().await;
}

#[test]
fn gate4_redacts_adversarial_secret_patterns_without_false_positives() {
    // Verify secret redaction handles all adversarial patterns without mangling non-secrets.
    let mut sample = serde_json::json!({
        "auth_multi": "Bearer   secret123",
        "auth_tab": "Bearer\tsecret456",
        "auth_upper": "BEARER secret789",
        "auth_basic": "Authorization: Basic dXNlcjpwYXNz",
        "auth_custom": "Authorization: CustomScheme custom_auth_secret",
        "auth_token_scheme": "Token tok_scheme_999",
        "csrf_header": "X-Coranto-Csrf: inline_csrf_hdr_secret",
        "csrf_kv": "X_CORANTO_CSRF=inline_csrf_kv_secret",
        "inline_kv": "GH_TOKEN=gh_kv_secret SMTP_PASSWORD=\"smtp_kv_secret\" API_KEY='api_kv_secret'",
        "cli_flags": "git send-email --smtp-pass=flag_secret1 --smtp-password=flag_pw_eq --smtp-password flag_pw_sp --password flag_secret2 --token=flag_secret3",
        "url_no_colon": "https://raw_oauth_token@github.com/org/repo.git",
        "x-api-key": "header_api_secret",
        "X-Auth-Token": "header_auth_secret",
        "set-cookie": "session=cookie_secret",
        "proxy-authorization": "Basic proxy_secret",
        "gpg_passphrase": "gpg_secret_phrase",
        "client_secret": "oauth_client_secret",
        "csrf": "csrf_secret_val",
        "pem": "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc123PRIVATEKEYBODY\n-----END OPENSSH PRIVATE KEY-----\nafter",
        "safe_words": "task-123 and disk-info.c",
    });
    redact_json_secrets(&mut sample);
    let once = sample.clone();
    redact_json_secrets(&mut sample);
    assert_eq!(sample, once, "redaction must be idempotent");
    let dumped = sample.to_string();
    for secret in [
        "secret123",
        "secret456",
        "secret789",
        "dXNlcjpwYXNz",
        "custom_auth_secret",
        "tok_scheme_999",
        "inline_csrf_hdr_secret",
        "inline_csrf_kv_secret",
        "gh_kv_secret",
        "smtp_kv_secret",
        "api_kv_secret",
        "flag_secret1",
        "flag_pw_eq",
        "flag_pw_sp",
        "flag_secret2",
        "flag_secret3",
        "raw_oauth_token",
        "header_api_secret",
        "header_auth_secret",
        "cookie_secret",
        "proxy_secret",
        "gpg_secret_phrase",
        "oauth_client_secret",
        "csrf_secret_val",
        "abc123PRIVATEKEYBODY",
    ] {
        assert!(
            !dumped.contains(secret),
            "secret `{secret}` leaked in {dumped}"
        );
    }
    assert!(
        dumped.contains("task-123") && dumped.contains("disk-info.c"),
        "non-secret substrings were mangled: {dumped}"
    );
}

#[test]
fn launch_guard_requires_m2_1a_m2_3_and_m2_5a_bound_to_same_worktree() {
    let (_tmp, wt, outside) = setup_worktree();
    let policy = WorktreePolicy::new(&wt).expect("policy");

    let valid_conf = WorktreeConfinement {
        item_id: "item-22".to_owned(),
        worktree_root: wt.clone(),
        is_detached_worktree: true,
    };
    let valid_sandbox = SandboxProof {
        backend: SandboxBackend::Bwrap,
        worktree_root: wt.clone(),
        credentials_stripped: true,
        verified_at: 2000,
    };

    // Ready when all three gates match the canonical worktree.
    let guard = AgentLaunchGuard::new(valid_conf.clone(), valid_sandbox.clone(), policy.clone())
        .expect("launch guard ready");
    assert_eq!(
        guard
            .policy()
            .resolve(guard.worktree_root(), &PathBuf::from("src/lib.rs"))
            .expect("read"),
        wt.join("src/lib.rs")
    );

    // Reject non-detached worktree.
    let non_detached = WorktreeConfinement {
        is_detached_worktree: false,
        ..valid_conf.clone()
    };
    assert!(matches!(
        AgentLaunchGuard::new(non_detached, valid_sandbox.clone(), policy.clone()),
        Err(LaunchReadinessError::WorktreeNotReady(_))
    ));

    // Reject unstripped credentials.
    let leaky_sandbox = SandboxProof {
        credentials_stripped: false,
        ..valid_sandbox.clone()
    };
    assert!(matches!(
        AgentLaunchGuard::new(valid_conf.clone(), leaky_sandbox, policy.clone()),
        Err(LaunchReadinessError::SandboxNotReady(_))
    ));

    // Reject sandbox bound to a different directory.
    let wrong_sandbox = SandboxProof {
        worktree_root: outside.clone(),
        ..valid_sandbox.clone()
    };
    assert!(matches!(
        AgentLaunchGuard::new(valid_conf.clone(), wrong_sandbox, policy),
        Err(LaunchReadinessError::SandboxNotReady(_))
    ));

    // Reject policy bound to a different directory.
    let wrong_policy = WorktreePolicy::new(&outside).expect("outside policy");
    assert!(matches!(
        AgentLaunchGuard::new(valid_conf, valid_sandbox, wrong_policy),
        Err(LaunchReadinessError::PolicyMismatch(_))
    ));
}

#[tokio::test]
async fn gate4_preserves_utf8_boundaries_in_inline_assignments() {
    let payload = serde_json::json!({
        "ordinary": "说明：x=1",
        "github": "说明：GH_TOKEN=ghp_1234567890abcdef",
        "api": "键：api_key=secret123",
        "mixed": "📝说明：x=1，🔐api_key='密钥🔑'；完成✅",
        "short": "éTOKEN=private",
    });
    let expected = serde_json::json!({
        "ordinary": "说明：x=1",
        "github": "说明：GH_TOKEN=[REDACTED]",
        "api": "键：api_key=[REDACTED]",
        "mixed": "📝说明：x=1，🔐api_key='[REDACTED]'；完成✅",
        "short": "éTOKEN=[REDACTED]",
    });
    let mut redacted = payload.clone();
    redact_json_secrets(&mut redacted);
    assert_eq!(redacted, expected);
    redact_json_secrets(&mut redacted);
    assert_eq!(redacted, expected);

    let (_dir, path, db) = setup_test_db().await;
    AuditRecorder::new()
        .record_human_edit(&db, 1001, Some("item-22"), payload)
        .await
        .expect("record Unicode edit");
    db.close().await;
    let reopened = Database::open(&path).await.expect("reopen audit database");
    let rows = reopened.list_audit_logs().await.expect("list edits");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].event_type, AuditEventKind::HumanDraftEdit.as_str());
    let stored: serde_json::Value = serde_json::from_str(&rows[0].payload_json).expect("payload");
    assert_eq!(stored, expected);
    assert_eq!(rows[0].payload_sha256, sha256_hex(&rows[0].payload_json));
    reopened.close().await;
}

#[test]
fn compiler_token_prose_preserves_chinese_but_masks_credentials() {
    assert_eq!(
        coranto_guardrail::redact_string_secrets("两种 token 序列，未编译 HEAD。 Token abc123"),
        "两种 token 序列，未编译 HEAD。 Token [REDACTED]"
    );
}
