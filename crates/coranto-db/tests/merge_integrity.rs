use coranto_core::{
    EnsembleRunStatus, ItemRole, OutboundActionKind, OutboundMailDeliveryStatus,
    OutboundMailTransport, ProtocolKind, TriageState, VerificationRunStatus, VerificationSource,
    VerificationStepStatus, WorktreeStatus,
};
use coranto_db::build::{
    finalize_verification_run_tx, get_verification_run, insert_verification_run_step_tx,
    insert_verification_run_tx, list_verification_run_steps, VerificationRunFinalUpdate,
};
use coranto_db::ensemble::{insert_ensemble_run_tx, list_ensemble_runs};
use coranto_db::outbound_mail::{finalize_delivery, insert_delivery_tx};
use coranto_db::store::{merge_items_tx, upsert_item_tx, upsert_repository_tx};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{
    Database, EnsembleRunRecord, ItemRecord, OutboundMailDeliveryRecord, RepositoryRecord,
    VerificationRunRecord, VerificationRunStepRecord, WorktreeRecord,
};

#[tokio::test]
async fn merge_items_preserves_build_ensemble_worktrees_and_approval_tokens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("merge.db"))
        .await
        .expect("open db");

    let mut tx = db.begin_immediate().await.expect("begin setup");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux RISC-V".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    for (id, ext, rev, created_at) in [
        ("item-primary", "ml:primary", "v2", 100),
        ("item-secondary", "ml:secondary", "v1", 200),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: id.to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: ext.to_owned(),
                role: ItemRole::ToReview,
                title: id.to_owned(),
                author_name: "Ada".to_owned(),
                author_email: Some("ada@example.org".to_owned()),
                latest_revision: rev.to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at,
                updated_at: created_at,
            },
        )
        .await
        .expect("item");
    }

    // Both items own separate worktrees (#100): primary has `error`, secondary has `ready`.
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-primary".to_owned(),
            item_id: "item-primary".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: "/tmp/wt/linux-riscv/item-primary".to_owned(),
            base_commit: "aaa".to_owned(),
            applied_revision: "v2".to_owned(),
            status: WorktreeStatus::Error,
            disk_bytes: 100,
            last_used_at: 300,
            created_at: 110,
            updated_at: 300,
        },
    )
    .await
    .expect("wt-primary");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-secondary".to_owned(),
            item_id: "item-secondary".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: "/tmp/wt/linux-riscv/item-secondary".to_owned(),
            base_commit: "bbb".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 200,
            last_used_at: 250,
            created_at: 210,
            updated_at: 250,
        },
    )
    .await
    .expect("wt-secondary");

    // Completed verification run + step on secondary item (#98).
    insert_verification_run_tx(
        &mut tx,
        &VerificationRunRecord {
            id: "run-sec".to_owned(),
            item_id: "item-secondary".to_owned(),
            repo_id: "repo-ml".to_owned(),
            recipe_id: None,
            recipe_name: "cargo-test".to_owned(),
            worktree_id: Some("wt-secondary".to_owned()),
            worktree_path: "/tmp/wt/linux-riscv/item-secondary".to_owned(),
            revision: "v1".to_owned(),
            git_head_sha: "bbb".to_owned(),
            worktree_tree_digest: "digest-v1".to_owned(),
            post_tree_digest: Some("digest-v1".to_owned()),
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Passed,
            source: VerificationSource::DaemonRecipeRunner,
            started_at: 220,
            completed_at: Some(230),
            summary_text: "all green".to_owned(),
            failure_attribution: None,
        },
    )
    .await
    .expect("run-sec");
    insert_verification_run_step_tx(
        &mut tx,
        &VerificationRunStepRecord {
            id: "step-sec-0".to_owned(),
            run_id: "run-sec".to_owned(),
            step_index: 0,
            step_id: "s0".to_owned(),
            name: "test".to_owned(),
            program: "cargo".to_owned(),
            args_json: "[\"test\"]".to_owned(),
            status: VerificationStepStatus::Passed,
            exit_code: Some(0),
            duration_ms: 50,
            stdout_log: "ok".to_owned(),
            stderr_log: String::new(),
            started_at: Some(220),
            completed_at: Some(230),
        },
    )
    .await
    .expect("step-sec-0");

    // Ensemble run on secondary item (#99).
    insert_ensemble_run_tx(
        &mut tx,
        &EnsembleRunRecord {
            id: "ens-sec".to_owned(),
            item_id: "item-secondary".to_owned(),
            revision: "v1".to_owned(),
            status: EnsembleRunStatus::Partial,
            providers_json: "[\"claude\",\"codex\"]".to_owned(),
            result_json: Some("{\"clusters\":[]}".to_owned()),
            error_message: Some("codex timed out".to_owned()),
            created_at: 240,
            completed_at: Some(245),
        },
    )
    .await
    .expect("ens-sec");

    // Approval token bound to secondary item (#135).
    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-sec', 'hash-sec', 'item-secondary', 'mailing_list', 'mailing_list_reply', 'sha-sec',
          200, 900, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("approval token");

    merge_items_tx(&mut tx, "item-primary", "item-secondary", 400)
        .await
        .expect("merge_items_tx");
    tx.commit().await.expect("commit merge");

    // Secondary item row is gone.
    assert!(db.get_item("item-secondary").await.expect("sec").is_none());

    // #98: Verification run and step preserved with original revision `v1` and worktree_id.
    let run = get_verification_run(db.pool(), "run-sec")
        .await
        .expect("get run")
        .expect("run preserved after merge");
    assert_eq!(run.item_id, "item-primary");
    assert_eq!(run.revision, "v1");
    assert_eq!(run.worktree_id.as_deref(), Some("wt-secondary"));
    assert_eq!(
        list_verification_run_steps(db.pool(), "run-sec")
            .await
            .expect("steps")
            .len(),
        1
    );

    // #99: Ensemble run preserved with original revision, status, and error attribution.
    let ens = list_ensemble_runs(db.pool(), "item-primary", None)
        .await
        .expect("list ens");
    assert_eq!(ens.len(), 1);
    assert_eq!(ens[0].id, "ens-sec");
    assert_eq!(ens[0].revision, "v1");
    assert_eq!(ens[0].status, EnsembleRunStatus::Partial);
    assert_eq!(ens[0].error_message.as_deref(), Some("codex timed out"));

    // #100: Both worktrees retained; `get_worktree_by_item` deterministically prefers `ready`;
    // `origin_item_id` stays bound to each worktree's original directory item.
    let all_wts = db
        .list_worktrees_by_item("item-primary")
        .await
        .expect("list wts");
    assert_eq!(all_wts.len(), 2);
    let preferred = db
        .get_worktree_by_item("item-primary")
        .await
        .expect("preferred")
        .expect("present");
    assert_eq!(preferred.id, "wt-secondary");
    assert_eq!(
        db.get_worktree_origin_item_id("wt-secondary")
            .await
            .expect("origin sec")
            .as_deref(),
        Some("item-secondary")
    );
    assert_eq!(
        db.get_worktree_origin_item_id("wt-primary")
            .await
            .expect("origin prim")
            .as_deref(),
        Some("item-primary")
    );

    // #135: approval_tokens.item_id reparented instead of cleared to NULL.
    let tok_item: Option<String> =
        sqlx::query_scalar("SELECT item_id FROM approval_tokens WHERE id = 'tok-sec'")
            .fetch_one(db.pool())
            .await
            .expect("token item_id");
    assert_eq!(tok_item.as_deref(), Some("item-primary"));

    db.close().await;
}

#[tokio::test]
async fn terminal_state_guards_reject_overwrites_for_builds_and_deliveries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("guards.db"))
        .await
        .expect("open db");

    let mut tx = db.begin_immediate().await.expect("begin setup");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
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
            id: "item-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "item".to_owned(),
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
    .expect("item");
    insert_verification_run_tx(
        &mut tx,
        &VerificationRunRecord {
            id: "run-term".to_owned(),
            item_id: "item-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            recipe_id: None,
            recipe_name: "test".to_owned(),
            worktree_id: None,
            worktree_path: "/tmp/wt".to_owned(),
            revision: "v1".to_owned(),
            git_head_sha: "abc".to_owned(),
            worktree_tree_digest: "d1".to_owned(),
            post_tree_digest: None,
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Running,
            source: VerificationSource::DaemonRecipeRunner,
            started_at: 100,
            completed_at: None,
            summary_text: String::new(),
            failure_attribution: None,
        },
    )
    .await
    .expect("run");

    // First finalize succeeds (running -> passed).
    let rows = finalize_verification_run_tx(
        &mut tx,
        &VerificationRunFinalUpdate {
            run_id: "run-term",
            status: VerificationRunStatus::Passed,
            post_tree_digest: Some("d1"),
            worktree_mutated_during_run: false,
            completed_at: 110,
            summary_text: "passed",
            failure_attribution: None,
        },
    )
    .await
    .expect("finalize 1");
    assert_eq!(rows, 1);

    // Second finalize is a no-op (must NOT overwrite terminal `passed` with `cancelled`).
    let rows2 = finalize_verification_run_tx(
        &mut tx,
        &VerificationRunFinalUpdate {
            run_id: "run-term",
            status: VerificationRunStatus::Cancelled,
            post_tree_digest: None,
            worktree_mutated_during_run: true,
            completed_at: 120,
            summary_text: "cancelled late",
            failure_attribution: Some("late"),
        },
    )
    .await
    .expect("finalize 2");
    assert_eq!(rows2, 0);

    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-deliv', 'hash-deliv', 'item-1', 'mailing_list', 'mailing_list_reply', 'sha-deliv',
          100, 900, 105, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("tok-deliv");

    insert_delivery_tx(
        &mut tx,
        &OutboundMailDeliveryRecord {
            id: "deliv-1".to_owned(),
            item_id: "item-1".to_owned(),
            action_kind: OutboundActionKind::MailingListReply,
            transport: OutboundMailTransport::GitSendEmail,
            payload_sha256: "sha-deliv".to_owned(),
            approval_token_id: "tok-deliv".to_owned(),
            status: OutboundMailDeliveryStatus::InProgress,
            total_messages: 1,
            sent_count: 0,
            failed_count: 0,
            error_summary: None,
            created_at: 105,
            updated_at: 105,
        },
    )
    .await
    .expect("insert delivery");
    tx.commit().await.expect("commit setup");

    let run = get_verification_run(db.pool(), "run-term")
        .await
        .expect("get run")
        .expect("present");
    assert_eq!(run.status, VerificationRunStatus::Passed);
    assert_eq!(run.summary_text, "passed");

    // First finalize_delivery succeeds (in_progress -> sent).
    let d_rows = finalize_delivery(
        db.pool(),
        "deliv-1",
        OutboundMailDeliveryStatus::Sent,
        1,
        0,
        None,
        115,
    )
    .await
    .expect("finalize delivery 1");
    assert_eq!(d_rows, 1);

    // Second finalize_delivery is a no-op (must NOT overwrite terminal `sent` with `failed`).
    let d_rows2 = finalize_delivery(
        db.pool(),
        "deliv-1",
        OutboundMailDeliveryStatus::Failed,
        0,
        1,
        Some("late failure"),
        125,
    )
    .await
    .expect("finalize delivery 2");
    assert_eq!(d_rows2, 0);

    let deliveries = db
        .list_outbound_mail_deliveries_for_item("item-1")
        .await
        .expect("deliveries");
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].0.status, OutboundMailDeliveryStatus::Sent);
    assert_eq!(deliveries[0].0.sent_count, 1);
    assert_eq!(deliveries[0].0.failed_count, 0);

    db.close().await;
}
