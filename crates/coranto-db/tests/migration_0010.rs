use coranto_core::{
    EnsembleRunStatus, GithubReviewDecision, GithubReviewSubmissionStatus, ItemRole, ProtocolKind,
    TriageState, VerificationRunStatus, VerificationSource, WorktreeStatus,
};
use coranto_db::build::{get_verification_run, insert_verification_run_tx};
use coranto_db::ensemble::insert_ensemble_run_tx;
use coranto_db::github_review::{get_submission, insert_submission_tx};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{
    Database, EnsembleRunRecord, GithubReviewSubmissionRecord, ItemRecord, RepositoryRecord,
    VerificationRunRecord, WorktreeRecord,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0009_to_0010_preserves_data_and_enforces_constraints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0009.db");

    let opts = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .foreign_keys(true);
    let raw_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("raw connect");

    for sql in [
        include_str!("../migrations/0001_initial_m1_schema.sql"),
        include_str!("../migrations/0002_github_pr_commits_and_diffs.sql"),
        include_str!("../migrations/0003_inbox_api_constraints.sql"),
        include_str!("../migrations/0004_worktrees.sql"),
        include_str!("../migrations/0005_approval_tokens.sql"),
        include_str!("../migrations/0006_build_recipes_and_runs.sql"),
        include_str!("../migrations/0007_outbound_mail_deliveries.sql"),
        include_str!("../migrations/0008_github_review_submissions.sql"),
        include_str!("../migrations/0009_ensemble_runs.sql"),
    ] {
        raw_pool.execute(sql).await.expect("apply legacy migration");
    }

    raw_pool
        .execute(
            r#"
            CREATE TABLE _sqlx_migrations (
              version BIGINT PRIMARY KEY,
              description TEXT NOT NULL,
              installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
              success BOOLEAN NOT NULL,
              checksum BLOB NOT NULL,
              execution_time BIGINT NOT NULL
            );
            "#,
        )
        .await
        .expect("create _sqlx_migrations");

    for version in 1i64..=9i64 {
        let m = sqlx::migrate!("./migrations")
            .iter()
            .find(|m| m.version == version)
            .expect("migration present")
            .clone();
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?1, ?2, 1, ?3, 1)",
        )
        .bind(m.version)
        .bind(&*m.description)
        .bind(&*m.checksum)
        .execute(&raw_pool)
        .await
        .expect("seed migration row");
    }

    let mut tx = raw_pool.begin().await.expect("begin seed tx");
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
    .expect("repo-ml");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "example/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo-gh");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "Patch series".to_owned(),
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
    .expect("item-ml");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-pr".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::ToReview,
            title: "PR 7".to_owned(),
            author_name: "Grace".to_owned(),
            author_email: None,
            latest_revision: "deadbeef".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item-pr");

    // Seed legacy worktree (pre-0010 schema has no `origin_item_id`).
    sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES ('wt-ml', 'item-ml', 'repo-ml', '/tmp/wt/linux-riscv/item-ml', 'abc', 'v1', 'ready', 1234, 150, 150, 150)
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("legacy worktree");

    insert_verification_run_tx(
        &mut tx,
        &VerificationRunRecord {
            id: "run-1".to_owned(),
            item_id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            recipe_id: None,
            recipe_name: "check".to_owned(),
            worktree_id: Some("wt-ml".to_owned()),
            worktree_path: "/tmp/wt/linux-riscv/item-ml".to_owned(),
            revision: "v1".to_owned(),
            git_head_sha: "abc".to_owned(),
            worktree_tree_digest: "tree1".to_owned(),
            post_tree_digest: Some("tree1".to_owned()),
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Passed,
            source: VerificationSource::DaemonRecipeRunner,
            started_at: 160,
            completed_at: Some(170),
            summary_text: "passed".to_owned(),
            failure_attribution: None,
        },
    )
    .await
    .expect("verification run");

    insert_ensemble_run_tx(
        &mut tx,
        &EnsembleRunRecord {
            id: "ens-1".to_owned(),
            item_id: "item-ml".to_owned(),
            revision: "v1".to_owned(),
            status: EnsembleRunStatus::Completed,
            providers_json: "[]".to_owned(),
            result_json: Some("{}".to_owned()),
            error_message: None,
            created_at: 175,
            completed_at: Some(180),
        },
    )
    .await
    .expect("ensemble run");

    // Seed approval token + github_review_submissions row.
    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-pr-1', 'hash-pr-1', 'item-pr', 'github_pr', 'github_pr_review', 'sha-pr-1',
          100, 900, 120, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("approval token");

    insert_submission_tx(
        &mut tx,
        &GithubReviewSubmissionRecord {
            id: "sub-1".to_owned(),
            item_id: "item-pr".to_owned(),
            repo_slug: "example/coranto".to_owned(),
            pr_number: 7,
            head_sha: "deadbeef".to_owned(),
            decision: GithubReviewDecision::Approve,
            payload_sha256: "sha-pr-1".to_owned(),
            approval_token_id: "tok-pr-1".to_owned(),
            status: GithubReviewSubmissionStatus::Submitted,
            github_review_id: Some("rev-1".to_owned()),
            github_html_url: Some("https://github.com/example/coranto/pull/7#review-1".to_owned()),
            inline_comment_count: 0,
            error_message: None,
            created_at: 120,
            updated_at: 125,
        },
    )
    .await
    .expect("submission");

    tx.commit().await.expect("commit seed tx");
    raw_pool.close().await;

    // Upgrade 0009 -> 0010 through Database::open.
    let db = Database::open(&db_path).await.expect("upgrade to 0010");
    assert!(db.foreign_keys_enabled().await.expect("fk enabled"));

    let fk_violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(db.pool())
        .await
        .expect("foreign_key_check");
    assert!(
        fk_violations.is_empty(),
        "unexpected FK violations after 0010: {fk_violations:?}"
    );

    // verification_runs.worktree_id MUST NOT be nulled during worktrees rebuild.
    let run = get_verification_run(db.pool(), "run-1")
        .await
        .expect("get run")
        .expect("run preserved");
    assert_eq!(run.worktree_id.as_deref(), Some("wt-ml"));
    assert_eq!(run.status, VerificationRunStatus::Passed);

    // origin_item_id backfilled from item_id.
    assert_eq!(
        db.get_worktree_origin_item_id("wt-ml")
            .await
            .expect("origin")
            .as_deref(),
        Some("item-ml")
    );

    // Multiple worktrees per item_id are allowed, while duplicate path is rejected.
    let mut tx2 = db.begin_immediate().await.expect("begin tx2");
    coranto_db::worktree::upsert_worktree_tx(
        &mut tx2,
        &WorktreeRecord {
            id: "wt-ml-2".to_owned(),
            item_id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: "/tmp/wt/linux-riscv/item-ml-old".to_owned(),
            base_commit: "def".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Error,
            disk_bytes: 512,
            last_used_at: 200,
            created_at: 200,
            updated_at: 200,
        },
    )
    .await
    .expect("second worktree on same item_id must succeed");
    tx2.commit().await.expect("commit tx2");
    assert_eq!(
        db.list_worktrees_by_item("item-ml")
            .await
            .expect("list")
            .len(),
        2
    );

    let dup_path = sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, origin_item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES ('wt-dup-path', 'item-ml', 'item-ml', 'repo-ml', '/tmp/wt/linux-riscv/item-ml', '', '', 'ready', 0, 1, 1, 1)
        "#,
    )
    .execute(db.pool())
    .await
    .map_err(coranto_db::DbError::from);
    assert!(dup_path
        .expect_err("duplicate worktree path must fail")
        .is_unique_violation());

    // Preserved github_review_submissions row and new constraints.
    let sub = get_submission(db.pool(), "sub-1")
        .await
        .expect("get sub")
        .expect("sub preserved");
    assert_eq!(sub.approval_token_id, "tok-pr-1");

    // Duplicate approval_token_id rejected by UNIQUE.
    let dup_token = sqlx::query(
        r#"
        INSERT INTO github_review_submissions (
          id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256,
          approval_token_id, status, inline_comment_count, created_at, updated_at
        ) VALUES (
          'sub-dup-tok', 'item-pr', 'example/coranto', 7, 'deadbeef', 'comment', 'sha-pr-2',
          'tok-pr-1', 'failed', 0, 130, 130
        )
        "#,
    )
    .execute(db.pool())
    .await
    .map_err(coranto_db::DbError::from);
    assert!(dup_token
        .expect_err("duplicate approval_token_id must fail")
        .is_unique_violation());

    // Unknown approval_token_id rejected by FK.
    let orphan_token = sqlx::query(
        r#"
        INSERT INTO github_review_submissions (
          id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256,
          approval_token_id, status, inline_comment_count, created_at, updated_at
        ) VALUES (
          'sub-orphan', 'item-pr', 'example/coranto', 7, 'deadbeef', 'comment', 'sha-pr-3',
          'tok-missing', 'failed', 0, 130, 130
        )
        "#,
    )
    .execute(db.pool())
    .await
    .map_err(coranto_db::DbError::from);
    assert!(orphan_token
        .expect_err("missing approval_token_id must fail FK")
        .is_foreign_key_violation());

    // Deleting referenced approval_token is blocked by ON DELETE RESTRICT.
    let del_tok = sqlx::query("DELETE FROM approval_tokens WHERE id = 'tok-pr-1'")
        .execute(db.pool())
        .await
        .map_err(coranto_db::DbError::from);
    assert!(del_tok
        .expect_err("deleting referenced token must fail RESTRICT")
        .is_foreign_key_violation());

    // Confirm verification_runs.worktree_id FK still points at rebuilt `worktrees`
    // and applies ON DELETE SET NULL cleanly.
    sqlx::query("DELETE FROM worktrees WHERE id = 'wt-ml'")
        .execute(db.pool())
        .await
        .expect("delete wt-ml");
    let run_after = get_verification_run(db.pool(), "run-1")
        .await
        .expect("get run after wt delete")
        .expect("run still exists");
    assert_eq!(run_after.worktree_id, None);

    db.close().await;

    // Re-opening is idempotent.
    let db2 = Database::open(&db_path).await.expect("reopen 0010");
    assert_eq!(
        db2.list_worktrees_by_item("item-ml")
            .await
            .expect("list2")
            .len(),
        1
    );
    db2.close().await;
}
