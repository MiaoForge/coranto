use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use coranto_build::{probe_sandbox, SandboxConfig};
use coranto_cli::CliRunner;
use coranto_core::{
    AuditEventKind, BuildRecipeKind, BuildRecipeStepDto, ItemRole, ProtocolKind, TriageState,
    VerificationRunStatus, VerificationSource, WorktreeStatus, WsServerEvent,
};
use coranto_db::build::insert_build_recipe_tx;
use coranto_db::store::{
    upsert_item_tx, upsert_mail_message_tx, upsert_pr_check_tx, upsert_pr_comment_tx,
    upsert_pr_record_tx, upsert_repository_tx,
};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{
    BuildRecipeRecord, Database, ItemRecord, MailMessageRecord, PrCheckRecord, PrCommentRecord,
    PrRecord, RepositoryRecord, WorktreeRecord,
};
use coranto_worktree::{ActiveWorktreeLeases, WorktreeConfig, WorktreeManager};
use corantod::{
    build_author_checklist, build_registry, BuildOrchestrator, BuildTaskTracker, EventBus,
};
use tokio_util::sync::CancellationToken;

fn init_git_repo(path: &Path) {
    fs::create_dir_all(path).expect("create repo dir");
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(path)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.org")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.org")
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-b", "main"]);
    fs::write(path.join("hello.txt"), "hello\n").expect("write hello");
    run(&["add", "hello.txt"]);
    run(&["commit", "-m", "initial"]);
}

#[tokio::test]
async fn build_author_checklist_works_directly_without_http_for_pr_and_mail() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&tmp.path().join("coranto.db"))
        .await
        .expect("open db");

    let pr_item = ItemRecord {
        id: "item-pr-1".to_owned(),
        repo_id: "repo-pr-1".to_owned(),
        protocol: ProtocolKind::GithubPr,
        external_id: "42".to_owned(),
        role: ItemRole::Authored,
        title: "Fix lock ordering".to_owned(),
        author_name: "Author Display".to_owned(),
        author_email: None,
        latest_revision: "abc123".to_owned(),
        status: "open".to_owned(),
        triage_state: TriageState::Inbox,
        snooze_until: None,
        created_at: 10,
        updated_at: 20,
    };
    let ml_item = ItemRecord {
        id: "item-ml-1".to_owned(),
        repo_id: "repo-ml-1".to_owned(),
        protocol: ProtocolKind::MailingList,
        external_id: "msg-0@example.org".to_owned(),
        role: ItemRole::Authored,
        title: "[PATCH v2] mm: fix leak".to_owned(),
        author_name: "Alice Author".to_owned(),
        author_email: Some("alice@example.org".to_owned()),
        latest_revision: "v2".to_owned(),
        status: "open".to_owned(),
        triage_state: TriageState::Inbox,
        snooze_until: None,
        created_at: 10,
        updated_at: 20,
    };

    let mut tx = db.begin_immediate().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-pr-1".to_owned(),
            slug: "org/repo".to_owned(),
            display_name: "org/repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("repo pr");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml-1".to_owned(),
            slug: "linux-mm".to_owned(),
            display_name: "linux-mm".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("repo ml");
    upsert_item_tx(&mut tx, &pr_item).await.expect("item pr");
    upsert_item_tx(&mut tx, &ml_item).await.expect("item ml");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: pr_item.id.clone(),
            pr_number: 42,
            author_login: "alice-dev".to_owned(),
            body_markdown: "body".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base".to_owned(),
            head_ref: "feat".to_owned(),
            head_sha: "abc123".to_owned(),
            mergeable_state: None,
            ci_summary: None,
            updated_at: 20,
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
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-fail".to_owned(),
            item_id: pr_item.id.clone(),
            external_check_id: "ext-1".to_owned(),
            name: "clippy".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("failure".to_owned()),
            details_url: Some("https://ci.example/1".to_owned()),
            updated_at: 30,
        },
    )
    .await
    .expect("chk fail");
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-pass".to_owned(),
            item_id: pr_item.id.clone(),
            external_check_id: "ext-2".to_owned(),
            name: "fmt".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("success".to_owned()),
            details_url: None,
            updated_at: 30,
        },
    )
    .await
    .expect("chk pass");
    // Self-comment by PR author login must be excluded.
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-self".to_owned(),
            item_id: pr_item.id.clone(),
            external_comment_id: "ec-self".to_owned(),
            author_login: "alice-dev".to_owned(),
            thread_id: None,
            in_reply_to_id: None,
            file_path: None,
            diff_side: None,
            start_line: None,
            end_line: None,
            body_markdown: "self note".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 31,
            updated_at: 31,
        },
    )
    .await
    .expect("c-self");
    // Connector status post must be excluded.
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-status".to_owned(),
            item_id: pr_item.id.clone(),
            external_comment_id: "ec-status".to_owned(),
            author_login: "chatgpt-codex-connector".to_owned(),
            thread_id: None,
            in_reply_to_id: None,
            file_path: None,
            diff_side: None,
            start_line: None,
            end_line: None,
            body_markdown: "<!-- codex-pull-request-review-summary --> Running".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 31,
            updated_at: 31,
        },
    )
    .await
    .expect("c-status");
    // Unresolved reviewer comment must be included.
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-rev".to_owned(),
            item_id: pr_item.id.clone(),
            external_comment_id: "ec-rev".to_owned(),
            author_login: "bob-reviewer".to_owned(),
            thread_id: None,
            in_reply_to_id: None,
            file_path: Some("src/lib.rs".to_owned()),
            diff_side: None,
            start_line: Some(12),
            end_line: Some(12),
            body_markdown: "Please handle error.".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 32,
            updated_at: 32,
        },
    )
    .await
    .expect("c-rev");
    // Resolved reviewer comment must be excluded.
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "c-resolved".to_owned(),
            item_id: pr_item.id.clone(),
            external_comment_id: "ec-res".to_owned(),
            author_login: "bob-reviewer".to_owned(),
            thread_id: None,
            in_reply_to_id: None,
            file_path: None,
            diff_side: None,
            start_line: None,
            end_line: None,
            body_markdown: "already done".to_owned(),
            is_resolved: true,
            is_outdated: false,
            created_at: 33,
            updated_at: 33,
        },
    )
    .await
    .expect("c-resolved");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "m-author".to_owned(),
            item_id: ml_item.id.clone(),
            message_id: "<patch1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Alice Author".to_owned(),
            from_addr: "alice@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 1/1] mm: fix leak".to_owned(),
            body_text: "patch body".to_owned(),
            raw_headers_json: r#"{"is_reply":false,"file_line_refs":[]}"#.to_owned(),
            sent_at: 100,
            created_at: 100,
        },
    )
    .await
    .expect("m-author");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "m-rev".to_owned(),
            item_id: ml_item.id.clone(),
            message_id: "<reply1@example.org>".to_owned(),
            in_reply_to: Some("<patch1@example.org>".to_owned()),
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: None,
            patch_total: None,
            from_name: "Bob Reviewer".to_owned(),
            from_addr: "bob@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "Re: [PATCH v2 1/1] mm: fix leak".to_owned(),
            body_text: "Please check mm/leak.c:42.".to_owned(),
            raw_headers_json:
                r#"{"is_reply":true,"file_line_refs":[{"path":"mm/leak.c","start_line":42}]}"#
                    .to_owned(),
            sent_at: 110,
            created_at: 110,
        },
    )
    .await
    .expect("m-rev");
    tx.commit().await.expect("commit");

    let pr_checklist = build_author_checklist(&db, &pr_item)
        .await
        .expect("pr checklist");
    assert_eq!(pr_checklist.failing_check_count, 1);
    assert_eq!(pr_checklist.feedback_comment_count, 1);
    let ids: Vec<&str> = pr_checklist.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["check:chk-fail", "comment:c-rev"]);

    let ml_checklist = build_author_checklist(&db, &ml_item)
        .await
        .expect("ml checklist");
    assert_eq!(ml_checklist.failing_check_count, 0);
    assert_eq!(ml_checklist.feedback_comment_count, 1);
    assert_eq!(ml_checklist.entries[0].id, "mail:m-rev");
    assert_eq!(
        ml_checklist.entries[0].file_path.as_deref(),
        Some("mm/leak.c")
    );
    assert_eq!(ml_checklist.entries[0].start_line, Some(42));

    db.close().await;
}

#[tokio::test]
async fn build_orchestrator_runs_cancels_persists_and_reconciles_without_http() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wt_root = tmp.path().join("wt");
    let wt_dir = wt_root.join("repo-1").join("item-1");
    init_git_repo(&wt_dir);

    let db = Database::open(&tmp.path().join("coranto.db"))
        .await
        .expect("open db");
    let sandbox_config = SandboxConfig::default();
    let sandbox_available = probe_sandbox(&sandbox_config).backend.is_some();

    let mut tx = db.begin_immediate().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "org/repo".to_owned(),
            display_name: "org/repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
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
            id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "1".to_owned(),
            role: ItemRole::ToReview,
            title: "Build test".to_owned(),
            author_name: "dev".to_owned(),
            author_email: None,
            latest_revision: "HEAD".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("item");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            path: wt_dir.display().to_string(),
            base_commit: "HEAD".to_owned(),
            applied_revision: "HEAD".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 1,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("worktree");
    let ok_steps = serde_json::to_string(&vec![BuildRecipeStepDto {
        id: "s1".to_owned(),
        name: "echo ok".to_owned(),
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "echo orchestrator-ok".to_owned()],
        env: Default::default(),
        timeout_secs: 30,
        continue_on_error: false,
    }])
    .expect("steps json");
    let slow_steps = serde_json::to_string(&vec![BuildRecipeStepDto {
        id: "s1".to_owned(),
        name: "sleep".to_owned(),
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "sleep 30".to_owned()],
        env: Default::default(),
        timeout_secs: 60,
        continue_on_error: false,
    }])
    .expect("slow steps json");
    insert_build_recipe_tx(
        &mut tx,
        &BuildRecipeRecord {
            id: "rec-ok".to_owned(),
            repo_id: "repo-1".to_owned(),
            name: "ok".to_owned(),
            kind: BuildRecipeKind::Custom,
            steps_json: ok_steps,
            enabled: true,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("rec-ok");
    insert_build_recipe_tx(
        &mut tx,
        &BuildRecipeRecord {
            id: "rec-slow".to_owned(),
            repo_id: "repo-1".to_owned(),
            name: "slow".to_owned(),
            kind: BuildRecipeKind::Custom,
            steps_json: slow_steps,
            enabled: true,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("rec-slow");
    tx.commit().await.expect("commit");

    let events = EventBus::new();
    let mut rx = events.subscribe();
    let cli_runner = CliRunner::new();
    let worktrees = WorktreeManager::new(
        WorktreeConfig::new(wt_root, "git".into(), Duration::from_secs(10)),
        cli_runner.clone(),
        ActiveWorktreeLeases::new(),
    );
    let build_tasks = BuildTaskTracker::new();
    let orch = BuildOrchestrator::new(
        db.clone(),
        worktrees,
        cli_runner,
        "git".into(),
        Duration::from_secs(10),
        sandbox_config,
        events,
        build_registry(),
        build_tasks.clone(),
        CancellationToken::new(),
    );

    // 1. Run build directly without HTTP.
    let started = orch
        .start_build("item-1", "rec-ok")
        .await
        .expect("start_build");
    assert_eq!(started.status, VerificationRunStatus::Running);
    assert_eq!(started.source, VerificationSource::DaemonRecipeRunner);

    orch.wait_all().await;
    assert_eq!(build_tasks.active_count(), 0);

    let finished = orch
        .get_build_run(&started.id)
        .await
        .expect("get_build_run");
    if sandbox_available {
        assert_eq!(finished.status, VerificationRunStatus::Passed);
        assert!(finished.tested_by_eligible);
        assert!(finished.steps[0].stdout.contains("orchestrator-ok"));
    } else {
        // Fails closed without sandbox.
        assert_eq!(finished.status, VerificationRunStatus::Error);
        assert!(!finished.tested_by_eligible);
    }

    let mut saw_running_event = false;
    let mut saw_terminal_event = false;
    while let Ok(ev) = rx.try_recv() {
        if let WsServerEvent::BuildRunUpdated { run_id, status, .. } = ev {
            if run_id == started.id {
                if status == VerificationRunStatus::Running {
                    saw_running_event = true;
                } else {
                    saw_terminal_event = true;
                }
            }
        }
    }
    assert!(saw_running_event, "expected WS Running event");
    assert!(saw_terminal_event, "expected WS terminal event");

    let audits: Vec<_> = db
        .list_audit_logs()
        .await
        .expect("audits")
        .into_iter()
        .filter(|a| a.item_id.as_deref() == Some("item-1"))
        .collect();
    assert!(audits
        .iter()
        .any(|a| a.event_type == AuditEventKind::BuildRunStarted.as_str()));
    assert!(audits
        .iter()
        .any(|a| a.event_type == AuditEventKind::BuildRunCompleted.as_str()));

    // 2. Start slow build and cancel directly.
    if sandbox_available {
        let slow = orch
            .start_build("item-1", "rec-slow")
            .await
            .expect("start slow build");
        let _ = orch.cancel_build(&slow.id).await.expect("cancel build");
        orch.wait_all().await;
        assert_eq!(build_tasks.active_count(), 0);
        let slow_final = orch.get_build_run(&slow.id).await.expect("get slow");
        assert_eq!(slow_final.status, VerificationRunStatus::Cancelled);
        assert!(!slow_final.tested_by_eligible);
    }

    // 3. Startup reconciliation helper works directly.
    let reconciled = BuildOrchestrator::reconcile_interrupted_on_startup(&db, 999)
        .await
        .expect("reconcile");
    assert_eq!(reconciled, 0);

    db.close().await;
}
