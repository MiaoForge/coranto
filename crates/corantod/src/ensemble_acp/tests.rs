use super::parsing::*;
use super::permissions::*;
use super::sandbox::*;
use super::*;

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use coranto_acp::{
    AcpClient, AcpClientConfig, PermissionHandler, PermissionRequest,
    SandboxBackend as AcpSandboxBackend, SandboxWrapper,
};
use coranto_acp::{MockAcpTransport, MockPromptStep};
use coranto_core::{AcpPermissionDecision, EnsembleStance, ProviderKind};
use coranto_ensemble::{EnsembleReviewRequest, MAX_DIFF_PROMPT_BYTES};
use coranto_mcp::McpEnsembleFinding;
use coranto_sandbox::SandboxConfig;

#[tokio::test]
async fn execute_review_session_parses_structured_findings_from_mock_acp() {
    let json_output = r#"```json
{"findings":[{"id":"f-1","file_path":"mm/tlb.c","hunk_index":0,"start_line":42,"end_line":43,"category":"correctness","severity":"high","stance":"defect","title":"Unsigned underflow","rationale":"end <= start underflows before PAGE_SHIFT","evidence_snippet":"nr_pages = (end - start) >> PAGE_SHIFT;"}]}
```"#;
    let transport = MockAcpTransport::new("sess-ens-1").with_steps(vec![
        MockPromptStep::TextChunk {
            text: "analyzing diff...".to_owned(),
            is_thought: true,
        },
        MockPromptStep::TextChunk {
            text: json_output.to_owned(),
            is_thought: false,
        },
    ]);
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(ReadOnlyReviewPermissionHandler::new("/tmp/wt")),
        AcpClientConfig::default(),
    );
    let req = EnsembleReviewRequest {
        run_id: "ens-1".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v2".to_owned(),
        diff_text: "+ unsigned long nr_pages = (end - start) >> PAGE_SHIFT;".to_owned(),
    };

    let findings =
        execute_review_session(&mut client, ProviderKind::Codex, Path::new("/tmp/wt"), &req)
            .await
            .expect("structured findings parsed");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].provider, "codex");
    assert_eq!(findings[0].file_path, "mm/tlb.c");
    assert_eq!(findings[0].start_line, 42);
    assert_eq!(findings[0].end_line, 43);
    assert_eq!(findings[0].stance, EnsembleStance::Defect);
}

#[tokio::test]
async fn execute_review_session_rejects_non_json_output_cleanly() {
    let transport =
        MockAcpTransport::new("sess-ens-bad").with_steps(vec![MockPromptStep::TextChunk {
            text: "Looks good to me!".to_owned(),
            is_thought: false,
        }]);
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(ReadOnlyReviewPermissionHandler::new("/tmp/wt")),
        AcpClientConfig::default(),
    );
    let req = EnsembleReviewRequest {
        run_id: "ens-bad".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v2".to_owned(),
        diff_text: String::new(),
    };

    let err = execute_review_session(&mut client, ProviderKind::Omp, Path::new("/tmp/wt"), &req)
        .await
        .expect_err("non-JSON must fail closed");
    assert!(matches!(err, EnsembleProviderError::InvalidOutput(_)));
}

#[test]
fn permission_handler_blocks_mutations_and_path_escapes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wt_root = dir.path().join("wt");
    let wt_dir = wt_root.join("item-1");
    std::fs::create_dir_all(wt_dir.join("mm")).expect("create wt/mm");
    std::fs::write(wt_dir.join("mm/tlb.c"), "int x;\n").expect("write tlb.c");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/passwd", wt_dir.join("escape_link"))
            .expect("create escaping symlink");
        std::os::unix::fs::symlink(wt_dir.join("nonexistent_target"), wt_dir.join("dangling"))
            .expect("create dangling symlink");
    }

    let handler = ReadOnlyReviewPermissionHandler::new(&wt_dir);

    std::fs::create_dir_all(wt_dir.join("src")).expect("create wt/src");
    std::fs::write(wt_dir.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");

    for cmd in [
        "git grep -nOsh PATTERN -- probe.sh",
        "git grep -iOsh PATTERN",
        "git grep -n --open-files-in-pager=sh PATTERN",
        "git diff -O/etc/passwd",
        "git -cfoo=bar status",
        "git -c core.sshCommand=evil fetch",
        "git -C /tmp push",
        "git grep -S foo",
        "git diff -C",
        "git grep -C foo bar",
        "git grep -A",
        "git 'push' origin main",
        "'git' push origin main",
        "git \"push\" origin main",
        "git p\\ush origin main",
        "git push origin main",
        "git diff --output=.git HEAD",
        "git diff --output .git HEAD",
        "git diff --no-index /etc/passwd /dev/null",
        "git diff --ext-diff HEAD",
        "cat /etc/passwd",
        "cat -nA src/lib.rs",
        "head -n foo src/lib.rs",
        "git status; git push origin main",
        "git status && rm tracked.c",
        "git diff | tee out.txt",
        "sh -c 'git status'",
        "echo $(whoami)",
        "find . -exec rm {} +",
        "sed -i 's/a/b/' mm/tlb.c",
        "python3 -c 'print(1)'",
        "git status &&",
        "/tmp/git status",
        "rg -n --pre=sh foo",
        "rg -f /etc/passwd foo src/lib.rs",
        "rg -ni foo src/lib.rs",
        "grep -e foo /etc/passwd",
    ] {
        let req = PermissionRequest {
            session_id: "sess-1".to_owned(),
            tool_call_id: "tc-bad".to_owned(),
            title: Some("cmd".to_owned()),
            kind: Some("execute".to_owned()),
            command: Some(cmd.to_owned()),
            paths: Vec::new(),
            raw_input: None,
            options: Vec::new(),
        };
        assert!(
            matches!(handler.evaluate(&req), AcpPermissionDecision::Deny { .. }),
            "expected command `{cmd}` to be denied"
        );
    }

    for cmd in [
        "git status",
        "git --no-pager diff --stat",
        "git diff --stat",
        "git status && git diff --stat",
        "git show --stat HEAD",
        "git grep -n foo -- src/lib.rs",
        "git grep -n -C 3 foo -- src/lib.rs",
        "git log -n 5 --oneline",
        "git diff -U3 HEAD",
        "cat -n src/lib.rs",
        "head -n 20 src/lib.rs",
        "rg -n nr_pages mm/tlb.c",
    ] {
        let req = PermissionRequest {
            session_id: "sess-1".to_owned(),
            tool_call_id: "tc-ok".to_owned(),
            title: Some("read".to_owned()),
            kind: Some("read".to_owned()),
            command: Some(cmd.to_owned()),
            paths: Vec::new(),
            raw_input: None,
            options: Vec::new(),
        };
        assert!(
            matches!(
                handler.evaluate(&req),
                AcpPermissionDecision::AllowOnce { .. }
            ),
            "expected command `{cmd}` to be allowed"
        );
    }

    let bad_abs = PermissionRequest {
        session_id: "sess-1".to_owned(),
        tool_call_id: "tc-2".to_owned(),
        title: Some("read".to_owned()),
        kind: Some("read".to_owned()),
        command: None,
        paths: vec!["/etc/passwd".to_owned()],
        raw_input: None,
        options: Vec::new(),
    };
    assert!(matches!(
        handler.evaluate(&bad_abs),
        AcpPermissionDecision::Deny { .. }
    ));

    #[cfg(unix)]
    for rel in ["escape_link", "dangling", "../outside"] {
        let req = PermissionRequest {
            session_id: "sess-1".to_owned(),
            tool_call_id: "tc-sym".to_owned(),
            title: Some("read".to_owned()),
            kind: Some("read".to_owned()),
            command: None,
            paths: vec![rel.to_owned()],
            raw_input: None,
            options: Vec::new(),
        };
        assert!(
            matches!(handler.evaluate(&req), AcpPermissionDecision::Deny { .. }),
            "expected relative escape `{rel}` to be denied"
        );
    }

    let safe_read = PermissionRequest {
        session_id: "sess-1".to_owned(),
        tool_call_id: "tc-3".to_owned(),
        title: Some("read".to_owned()),
        kind: Some("read".to_owned()),
        command: Some("git status && git diff --stat".to_owned()),
        paths: vec!["mm/tlb.c".to_owned()],
        raw_input: None,
        options: Vec::new(),
    };
    assert!(matches!(
        handler.evaluate(&safe_read),
        AcpPermissionDecision::AllowOnce { .. }
    ));
}

#[tokio::test]
async fn read_only_handler_denies_write_kinds_checks_raw_input_and_records_audit_log() {
    use coranto_core::{ItemRole, ProtocolKind, TriageState};
    use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
    use coranto_db::{ItemRecord, RepositoryRecord};

    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("ens-audit.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-151".to_owned(),
            slug: "repo-151".to_owned(),
            display_name: "Repo 151".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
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
            id: "item-151".to_owned(),
            repo_id: "repo-151".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:151".to_owned(),
            role: ItemRole::ToReview,
            title: "issue 151".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: None,
            latest_revision: "abc123".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    tx.commit().await.expect("commit");
    let wt_dir = dir.path().join("wt");
    std::fs::create_dir_all(wt_dir.join("src")).expect("create src");
    std::fs::write(wt_dir.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");

    let handler = ReadOnlyReviewPermissionHandler::with_audit(
        &wt_dir,
        db.clone(),
        "codex".to_owned(),
        Some("item-151".to_owned()),
    );

    // Non-read / write / unknown tool kinds must fail closed even with in-worktree paths.
    for kind in [
        Some("edit"),
        Some("write"),
        Some("delete"),
        Some("apply_patch"),
        Some("move"),
        Some("create"),
        Some("unknown"),
        None,
    ] {
        let req = PermissionRequest {
            session_id: "sess-151".to_owned(),
            tool_call_id: "tc-kind".to_owned(),
            title: Some("mutate".to_owned()),
            kind: kind.map(str::to_owned),
            command: None,
            paths: vec!["src/lib.rs".to_owned()],
            raw_input: Some(serde_json::json!({"file_path": "src/lib.rs", "content": "bad"})),
            options: Vec::new(),
        };
        assert!(
            matches!(
                handler.handle_permission(&req).await,
                AcpPermissionDecision::Deny { .. }
            ),
            "expected kind {kind:?} to be denied in read-only ensemble review"
        );
    }

    // Hidden escape, conflict, or command in raw_input must fail closed.
    for (kind, cmd, raw_input) in [
        (
            "read",
            None,
            serde_json::json!({"file_path": "/etc/passwd", "offset": 1}),
        ),
        (
            "read",
            None,
            serde_json::json!({"path": "src/lib.rs", "file_path": "../outside"}),
        ),
        (
            "read",
            None,
            serde_json::json!({"command": "git push origin main"}),
        ),
        (
            "execute",
            Some("git status"),
            serde_json::json!({"command": "git push origin main"}),
        ),
        (
            "execute",
            Some("git status"),
            serde_json::json!({"argv": ["git", "push"]}),
        ),
        (
            "execute",
            None,
            serde_json::json!({"command": "git", "args": ["status"], "cwd": "/etc"}),
        ),
        (
            "execute",
            None,
            serde_json::json!({"command": "git status", "env": {"TOKEN": "super_secret_val"}}),
        ),
    ] {
        let req = PermissionRequest {
            session_id: "sess-151".to_owned(),
            tool_call_id: "tc-raw".to_owned(),
            title: Some("check".to_owned()),
            kind: Some(kind.to_owned()),
            command: cmd.map(str::to_owned),
            paths: Vec::new(),
            raw_input: Some(raw_input.clone()),
            options: Vec::new(),
        };
        assert!(
            matches!(
                handler.handle_permission(&req).await,
                AcpPermissionDecision::Deny { .. }
            ),
            "expected raw_input {raw_input} to be denied"
        );
    }

    // Benign read with metadata in raw_input succeeds.
    let ok_read = PermissionRequest {
        session_id: "sess-151".to_owned(),
        tool_call_id: "tc-ok".to_owned(),
        title: Some("read".to_owned()),
        kind: Some("read".to_owned()),
        command: None,
        paths: Vec::new(),
        raw_input: Some(serde_json::json!({"file_path": "src/lib.rs", "offset": 1, "limit": 20})),
        options: Vec::new(),
    };
    assert!(matches!(
        handler.handle_permission(&ok_read).await,
        AcpPermissionDecision::AllowOnce { .. }
    ));

    // All 15 denials must be persisted to audit_log without leaking sensitive raw_input values.
    let rows = db.list_audit_logs().await.expect("list audit logs");
    assert_eq!(rows.len(), 15);
    assert!(rows.iter().all(|r| r.event_type == "permission_denied"));
    assert!(rows
        .iter()
        .all(|r| !r.payload_json.contains("super_secret_val")));
    assert!(rows
        .iter()
        .all(|r| r.item_id.as_deref() == Some("item-151")));

    db.close().await;
}

#[test]
fn parse_findings_from_response_rejects_gate2_trailers_and_bad_paths() {
    let bad_path_json = r#"{"findings":[{"id":"f-1","file_path":"/etc/passwd","start_line":1,"title":"t","rationale":"r"}]}"#;
    assert!(matches!(
        parse_findings_from_response("codex", bad_path_json),
        Err(EnsembleProviderError::InvalidOutput(_))
    ));

    let bad_trailer_json = r#"{"findings":[{"id":"f-2","file_path":"src/lib.rs","start_line":1,"title":"t","rationale":"ok\n> Signed\u200b-off-by: Bot <b@e>"}]}"#;
    assert!(matches!(
        parse_findings_from_response("codex", bad_trailer_json),
        Err(EnsembleProviderError::InvalidOutput(_))
    ));
}

#[tokio::test]
async fn sandbox_wrapper_preserves_env_clear_and_isolation_env_set() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wt_root = dir.path().join("wt");
    let wt_dir = wt_root.join("repo").join("item-1");
    std::fs::create_dir_all(&wt_dir).expect("create wt");

    let config = SandboxConfig::default();
    let wrapper = match CorantoSandboxWrapper::try_new_async(config, wt_root).await {
        Ok(w) => w,
        Err(EnsembleProviderError::Unavailable(_)) => {
            // Host environment has neither bwrap nor Landlock; nothing to wrap here.
            return;
        }
        Err(other) => panic!("unexpected error: {other}"),
    };

    let wrapped = wrapper
        .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
        .expect("wrap succeeded");
    assert!(wrapped.env_clear, "env_clear must be propagated");
    for required_key in ["HOME", "TMPDIR", "TMP", "TEMP", "GIT_CONFIG_NOSYSTEM"] {
        assert!(
            wrapped
                .extra_env_set
                .iter()
                .any(|(k, _)| k == OsStr::new(required_key)),
            "expected `{required_key}` in extra_env_set"
        );
    }
    assert!(wrapped
        .extra_env_set
        .iter()
        .any(|(k, v)| k == OsStr::new("GIT_CONFIG_NOSYSTEM") && v == OsStr::new("1")));
}

#[tokio::test]
async fn sandbox_wrapper_mounts_worktree_read_only_for_ensemble() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wt_root = dir.path().join("wt");
    let wt_dir = wt_root.join("repo").join("item-ro");
    std::fs::create_dir_all(&wt_dir).expect("create wt");
    let canon_wt = std::fs::canonicalize(&wt_dir).expect("canon wt");

    let config = SandboxConfig::default();
    let wrapper = match CorantoSandboxWrapper::try_new_async(config, wt_root).await {
        Ok(w) => w,
        Err(EnsembleProviderError::Unavailable(_)) => {
            // Host environment has neither bwrap nor Landlock; nothing to wrap here.
            return;
        }
        Err(other) => panic!("unexpected error: {other}"),
    };

    let proof = wrapper.proof();
    assert!(
        !proof.writable_roots.contains(&canon_wt) && !proof.writable_roots.contains(&wt_dir),
        "read-only ensemble proof must not list worktree as writable: {:?}",
        proof.writable_roots
    );
    assert_eq!(proof.writable_roots.len(), 1);

    let wrapped = wrapper
        .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
        .expect("wrap succeeded");
    match proof.backend {
        AcpSandboxBackend::Bubblewrap => {
            assert!(
                wrapped.args.windows(3).any(|w| {
                    w[0] == "--ro-bind"
                        && w[1] == canon_wt.as_os_str()
                        && w[2] == canon_wt.as_os_str()
                }),
                "bwrap args must mount worktree with --ro-bind: {:?}",
                wrapped.args
            );
            assert!(
                !wrapped.args.windows(3).any(|w| {
                    w[0] == "--bind" && w[1] == canon_wt.as_os_str() && w[2] == canon_wt.as_os_str()
                }),
                "bwrap args must not mount worktree read-write: {:?}",
                wrapped.args
            );
        }
        AcpSandboxBackend::Seatbelt => {
            assert_eq!(wrapped.program, "/usr/bin/sandbox-exec");
            assert!(wrapped.args.iter().any(|a| a
                .to_string_lossy()
                .contains(r#"(deny file-write* (subpath (param "WT")))"#)));
        }
        AcpSandboxBackend::Landlock => {
            assert!(
                wrapped.args.iter().any(|a| a == "--ro-worktree"),
                "landlock args must include --ro-worktree: {:?}",
                wrapped.args
            );
        }
    }
}

#[tokio::test]
async fn run_live_fails_closed_when_worktree_applied_revision_mismatches() {
    use coranto_acp::CodexDriver;
    use coranto_core::{ItemRole, ProtocolKind, TriageState};
    use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
    use coranto_db::worktree::upsert_worktree_tx;
    use coranto_db::{ItemRecord, RepositoryRecord, WorktreeRecord};

    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");
    let wt_root = dir.path().join("wt");
    let ml_wt = wt_root.join("linux-mm").join("item-ml");
    let pr_wt = wt_root.join("llvm").join("item-pr");
    std::fs::create_dir_all(&ml_wt).expect("create ml wt");
    std::fs::create_dir_all(&pr_wt).expect("create pr wt");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-mm".to_owned(),
            display_name: "Linux MM".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo ml");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "mm: patch".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: None,
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item ml");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-ml".to_owned(),
            item_id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: ml_wt.display().to_string(),
            base_commit: "base1".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 100,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("wt ml");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-pr".to_owned(),
            slug: "llvm".to_owned(),
            display_name: "LLVM".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo pr");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr".to_owned(),
            repo_id: "repo-pr".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::ToReview,
            title: "clang: fix".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "deadbeef2222".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item pr");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-pr".to_owned(),
            item_id: "item-pr".to_owned(),
            repo_id: "repo-pr".to_owned(),
            path: pr_wt.display().to_string(),
            base_commit: "base2".to_owned(),
            applied_revision: "aaaa1111aaaa".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 100,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("wt pr");
    tx.commit().await.expect("commit");

    let provider = AcpEnsembleProvider::new(
        Arc::new(CodexDriver::new()),
        db.clone(),
        wt_root,
        ActiveWorktreeLeases::new(),
        SandboxConfig::default(),
    );

    let ml_err = provider
        .run_live(&EnsembleReviewRequest {
            run_id: "ens-ml".to_owned(),
            item_id: "item-ml".to_owned(),
            revision: "v2".to_owned(),
            diff_text: String::new(),
        })
        .await
        .expect_err("mismatched ML revision must fail closed");
    let ml_msg = ml_err.to_string();
    assert!(
        matches!(ml_err, EnsembleProviderError::Unavailable(_))
            && ml_msg.contains("v1")
            && ml_msg.contains("v2"),
        "unexpected ML error: {ml_msg}"
    );

    let pr_err = provider
        .run_live(&EnsembleReviewRequest {
            run_id: "ens-pr".to_owned(),
            item_id: "item-pr".to_owned(),
            revision: "deadbeef2222".to_owned(),
            diff_text: String::new(),
        })
        .await
        .expect_err("mismatched PR SHA must fail closed");
    let pr_msg = pr_err.to_string();
    assert!(
        matches!(pr_err, EnsembleProviderError::Unavailable(_))
            && pr_msg.contains("aaaa1111aaaa")
            && pr_msg.contains("deadbeef2222"),
        "unexpected PR error: {pr_msg}"
    );

    db.close().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sandbox_wrapper_deduplicates_and_caches_bwrap_probes() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let wt_root = dir.path().join("wt");
    let wt_dir = wt_root.join("repo").join("item-probe-cache");
    std::fs::create_dir_all(&wt_dir).expect("create wt");

    let count_file = dir.path().join("probe_count.txt");
    let fake_bwrap = dir.path().join("fake-bwrap");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  echo x >> \"{}\"\n  echo \"bubblewrap 0.9.0\"\n  exit 0\nfi\nexit 0\n",
        count_file.display()
    );
    std::fs::write(&fake_bwrap, script).expect("write fake bwrap");
    let mut perms = std::fs::metadata(&fake_bwrap)
        .expect("metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_bwrap, perms).expect("chmod fake bwrap");

    let config = SandboxConfig {
        preference: coranto_sandbox::BackendPreference::BwrapOnly,
        bwrap_bin: fake_bwrap,
        ..SandboxConfig::default()
    };

    let wrapper1 = CorantoSandboxWrapper::try_new_async(config.clone(), wt_root.clone())
        .await
        .expect("wrapper1 created");
    let wrapped1 = wrapper1
        .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
        .expect("wrap1 succeeded");
    assert!(
        wrapped1.guard.is_some(),
        "wrapped command must carry RAII lifetime guard"
    );
    drop(wrapped1);
    drop(wrapper1);

    let wrapper2 = CorantoSandboxWrapper::try_new_async(config, wt_root)
        .await
        .expect("wrapper2 created");
    let _wrapped2 = wrapper2
        .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
        .expect("wrap2 succeeded");

    let contents = std::fs::read_to_string(&count_file).expect("read count file");
    assert_eq!(
        contents.lines().count(),
        1,
        "bwrap probe must run exactly once across try_new_async, wrap, and repeated wrappers"
    );
}

#[tokio::test]
async fn execute_review_session_prefers_mcp_findings_over_prose_response() {
    let registry = Arc::new(EnsembleMcpRegistry::new());
    let (_token, guard) = registry
        .register_session(
            "ens-mcp-1",
            "item-1",
            "v2",
            ProviderKind::GenericAcp,
            PathBuf::from("/tmp/wt"),
        )
        .expect("register session");

    registry
        .record_finding(&McpEnsembleFinding {
            run_id: "ens-mcp-1".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            id: "f-mcp-1".to_owned(),
            provider: "generic_acp".to_owned(),
            file_path: "src/lib.rs".to_owned(),
            hunk_index: 0,
            start_line: 12,
            end_line: 14,
            category: "correctness".to_owned(),
            severity: "high".to_owned(),
            stance: EnsembleStance::Defect,
            title: "MCP finding".to_owned(),
            rationale: "Found via structured Coranto MCP tool call.".to_owned(),
            evidence_snippet: Some("unwrap()".to_owned()),
            evidence_symbol: None,
            suggested_patch: None,
        })
        .expect("record mcp finding");

    let transport =
        MockAcpTransport::new("sess-ens-mcp").with_steps(vec![MockPromptStep::TextChunk {
            text: "I reviewed the diff and emitted all findings through MCP.".to_owned(),
            is_thought: false,
        }]);
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(ReadOnlyReviewPermissionHandler::new("/tmp/wt")),
        AcpClientConfig::default(),
    );
    let req = EnsembleReviewRequest {
        run_id: "ens-mcp-1".to_owned(),
        item_id: "item-1".to_owned(),
        revision: "v2".to_owned(),
        diff_text: "+ x.unwrap();\n".to_owned(),
    };
    let findings = execute_review_session_with_mcp(
        &mut client,
        ProviderKind::GenericAcp,
        Path::new("/tmp/wt"),
        &req,
        vec![McpServerSpec {
            name: "coranto".to_owned(),
            command: "coranto-mcp-stdio".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }],
        Some(guard),
        None,
    )
    .await
    .expect("mcp findings returned despite prose final message");

    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].id, "f-mcp-1");
    assert_eq!(findings[0].provider, "generic_acp");
}

#[test]
fn parse_findings_from_response_extracts_json_from_prose() {
    let fenced_in_prose = "Here is my analysis.\n\n```json\n{\"findings\":[{\"id\":\"f-1\",\"file_path\":\"src/a.rs\",\"start_line\":3,\"title\":\"Bug\",\"rationale\":\"Null deref\"}]}\n```\n\nHope that helps!";
    let parsed = parse_findings_from_response("codex", fenced_in_prose)
        .expect("extract fenced json from prose");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].file_path, "src/a.rs");

    let bare_in_prose = "Summary: {\"findings\":[{\"id\":\"f-2\",\"file_path\":\"src/b.rs\",\"start_line\":9,\"title\":\"Race\",\"rationale\":\"Missing lock {here}\"}]} done.";
    let parsed_bare = parse_findings_from_response("omp", bare_in_prose)
        .expect("extract bare json object from prose");
    assert_eq!(parsed_bare.len(), 1);
    assert_eq!(parsed_bare[0].file_path, "src/b.rs");
}

#[test]
fn build_review_prompt_discloses_partial_diff_and_omitted_files() {
    let diff = format!(
        "diff --git a/first.c b/first.c\n@@ -1,1 +1,1 @@\n+{}\n\
         diff --git a/omitted.c b/omitted.c\n@@ -1,1 +1,1 @@\n+{}\n",
        "x".repeat(MAX_DIFF_PROMPT_BYTES / 2),
        "y".repeat(MAX_DIFF_PROMPT_BYTES),
    );
    let req = EnsembleReviewRequest {
        run_id: "ens-p".to_owned(),
        item_id: "item-p".to_owned(),
        revision: "v1".to_owned(),
        diff_text: diff,
    };
    let prompt = build_review_prompt(&req);
    assert!(prompt.contains("WARNING: PARTIAL DIFF"));
    assert!(prompt.contains("omitted.c"));
    assert!(prompt.contains("Do NOT claim full-diff coverage"));
}

#[tokio::test]
async fn generic_acp_unconfigured_fails_closed_with_actionable_guidance() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("gen.db"))
        .await
        .expect("open db");
    let providers = build_default_acp_providers(
        db.clone(),
        dir.path().join("wt"),
        ActiveWorktreeLeases::new(),
        SandboxConfig::default(),
        None,
        None,
        Arc::new(EnsembleMcpRegistry::new()),
    );
    let generic = providers
        .iter()
        .find(|p| p.name() == "generic_acp")
        .expect("generic_acp registered");
    assert!(
        generic.driver.acp_executable().is_empty(),
        "must not hardcode phantom binary `acp-agent`"
    );
    let err = generic
        .run_live(&EnsembleReviewRequest {
            run_id: "ens-gen".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v1".to_owned(),
            diff_text: String::new(),
        })
        .await
        .expect_err("unconfigured generic_acp must fail closed");
    let msg = err.to_string();
    assert!(msg.contains("--generic-acp-bin"), "msg: {msg}");
    assert!(msg.contains("CORANTO_GENERIC_ACP_BIN"), "msg: {msg}");
    db.close().await;
}

#[cfg(unix)]
#[test]
fn resolve_provider_executable_supports_absolute_path_and_rejects_relative() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("custom-acp");
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write bin");
    let mut perms = std::fs::metadata(&bin).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod");

    assert_eq!(
        resolve_provider_executable(&bin.display().to_string(), OsStr::new("")),
        Some(bin)
    );
    assert!(resolve_provider_executable("./custom-acp", OsStr::new("")).is_none());
    assert!(resolve_provider_executable("../custom-acp", OsStr::new("")).is_none());
    assert!(resolve_provider_executable("", OsStr::new("")).is_none());
}
