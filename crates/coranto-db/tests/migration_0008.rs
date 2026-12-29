use coranto_core::{
    GithubReviewDecision, GithubReviewSubmissionStatus, ItemRole, ProtocolKind, TriageState,
};
use coranto_db::github_review::{
    insert_submission_tx, mark_submission_failed_tx, mark_submission_indeterminate_tx,
    mark_submission_submitted_tx,
};
use coranto_db::inbox::repo_has_local_user_state_tx;
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, GithubReviewSubmissionRecord, ItemRecord, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

fn sample_submission(
    id: &str,
    item_id: &str,
    payload_sha256: &str,
    token_id: &str,
    status: GithubReviewSubmissionStatus,
) -> GithubReviewSubmissionRecord {
    GithubReviewSubmissionRecord {
        id: id.to_owned(),
        item_id: item_id.to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 42,
        head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
        decision: GithubReviewDecision::RequestChanges,
        payload_sha256: payload_sha256.to_owned(),
        approval_token_id: token_id.to_owned(),
        status,
        github_review_id: None,
        github_html_url: None,
        inline_comment_count: 2,
        error_message: None,
        created_at: 300,
        updated_at: 300,
    }
}

#[tokio::test]
async fn forward_migration_0001_0005_to_0008_preserves_data_and_enforces_constraints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0001-0005.db");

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

    for version in [1i64, 2i64, 3i64, 4i64, 5i64] {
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

    let mut tx = raw_pool.begin().await.expect("begin raw tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh-1".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::ToReview,
            title: "Add batched PR review submission".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: None,
            latest_revision: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh item");
    tx.commit().await.expect("commit raw tx");
    raw_pool.close().await;

    // Upgrade via Database::open -> applies 0008 cleanly.
    let db = Database::open(&db_path).await.expect("upgrade to 0008");
    assert!(db.get_item("item-gh-1").await.expect("get item").is_some());
    db.run_migrations().await.expect("idempotent migrations");

    // Before any submission, repo has no local user state.
    let mut tx = db.begin().await.expect("begin tx");
    assert!(!repo_has_local_user_state_tx(&mut tx, "repo-gh")
        .await
        .expect("check state"));

    // Seed approval tokens required by the 0010 FK constraint on approval_token_id.
    for tok_id in [
        "atok-1",
        "atok-2",
        "atok-retry",
        "atok-indet",
        "atok-indet-2",
    ] {
        sqlx::query(
            r#"
            INSERT INTO approval_tokens (
              id, token_hash, item_id, protocol, action_kind, payload_sha256,
              created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
            ) VALUES (?1, ?2, 'item-gh-1', 'github_pr', 'github_pr_review', 'sha', 100, 900, 100, 'sess-1', NULL)
            "#,
        )
        .bind(tok_id)
        .bind(format!("hash-{tok_id}"))
        .execute(&mut *tx)
        .await
        .expect("seed approval token");
    }

    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let first = sample_submission(
        "ghr-1",
        "item-gh-1",
        sha,
        "atok-1",
        GithubReviewSubmissionStatus::InProgress,
    );
    insert_submission_tx(&mut tx, &first)
        .await
        .expect("insert first");

    // Duplicate active payload_sha256 rejected by partial unique index.
    let dup = sample_submission(
        "ghr-2",
        "item-gh-1",
        sha,
        "atok-2",
        GithubReviewSubmissionStatus::Submitted,
    );
    let dup_err = insert_submission_tx(&mut tx, &dup)
        .await
        .expect_err("duplicate active submission must fail");
    assert!(dup_err.is_unique_violation());

    // repo_has_local_user_state_tx now reports true.
    assert!(repo_has_local_user_state_tx(&mut tx, "repo-gh")
        .await
        .expect("check state with submission"));

    // Deleting item is restricted while submission history exists.
    let del_err = sqlx::query("DELETE FROM items WHERE id = 'item-gh-1'")
        .execute(&mut *tx)
        .await;
    assert!(
        del_err.is_err(),
        "ON DELETE RESTRICT must prevent deleting item with submissions"
    );

    // CHECK constraints reject invalid decision / status / pr_number.
    let bad_decision = sqlx::query(
        "INSERT INTO github_review_submissions (id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256, approval_token_id, status, inline_comment_count, created_at, updated_at) VALUES ('bad1', 'item-gh-1', 'org/coranto', 1, '0123456789abcdef0123456789abcdef01234567', 'lgtm', 'bbbb', 'atok-x', 'failed', 0, 1, 1)",
    )
    .execute(&mut *tx)
    .await;
    assert!(bad_decision.is_err());

    let bad_status = sqlx::query(
        "INSERT INTO github_review_submissions (id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256, approval_token_id, status, inline_comment_count, created_at, updated_at) VALUES ('bad2', 'item-gh-1', 'org/coranto', 1, '0123456789abcdef0123456789abcdef01234567', 'approve', 'cccc', 'atok-x', 'pending', 0, 1, 1)",
    )
    .execute(&mut *tx)
    .await;
    assert!(bad_status.is_err());

    let bad_pr = sqlx::query(
        "INSERT INTO github_review_submissions (id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256, approval_token_id, status, inline_comment_count, created_at, updated_at) VALUES ('bad3', 'item-gh-1', 'org/coranto', 0, '0123456789abcdef0123456789abcdef01234567', 'approve', 'dddd', 'atok-x', 'failed', 0, 1, 1)",
    )
    .execute(&mut *tx)
    .await;
    assert!(bad_pr.is_err());

    // After marking first submission failed, a retry row with the same sha succeeds.
    let updated = mark_submission_failed_tx(&mut tx, "ghr-1", "HTTP 422 invalid line", 301)
        .await
        .expect("mark failed");
    assert_eq!(updated, 1);

    let retry = sample_submission(
        "ghr-retry",
        "item-gh-1",
        sha,
        "atok-retry",
        GithubReviewSubmissionStatus::InProgress,
    );
    insert_submission_tx(&mut tx, &retry)
        .await
        .expect("retry after failed allowed");
    let submitted = mark_submission_submitted_tx(
        &mut tx,
        "ghr-retry",
        Some("9988"),
        Some("https://github.com/org/coranto/pull/42#pullrequestreview-9988"),
        302,
    )
    .await
    .expect("mark submitted");
    assert_eq!(submitted, 1);

    let sha_indet = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let indet = sample_submission(
        "ghr-indet",
        "item-gh-1",
        sha_indet,
        "atok-indet",
        GithubReviewSubmissionStatus::InProgress,
    );
    insert_submission_tx(&mut tx, &indet)
        .await
        .expect("insert indet");
    let indet_updated = mark_submission_indeterminate_tx(&mut tx, "ghr-indet", "timeout", 303)
        .await
        .expect("mark indeterminate");
    assert_eq!(indet_updated, 1);

    // Duplicate against indeterminate row is rejected by partial unique index.
    let dup_indet = sample_submission(
        "ghr-indet-dup",
        "item-gh-1",
        sha_indet,
        "atok-indet-2",
        GithubReviewSubmissionStatus::InProgress,
    );
    let dup_indet_err = insert_submission_tx(&mut tx, &dup_indet)
        .await
        .expect_err("duplicate after indeterminate must fail");
    assert!(dup_indet_err.is_unique_violation());

    tx.commit().await.expect("commit tx");

    assert!(db
        .find_blocking_github_review_submission(sha_indet)
        .await
        .expect("find blocking indet")
        .is_some());

    let list = db
        .list_github_review_submissions("item-gh-1")
        .await
        .expect("list submissions");
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].id, "ghr-indet");
    assert_eq!(list[0].status, GithubReviewSubmissionStatus::Indeterminate);
    assert_eq!(list[1].id, "ghr-retry");
    assert_eq!(list[1].status, GithubReviewSubmissionStatus::Submitted);
    assert_eq!(list[1].github_review_id.as_deref(), Some("9988"));
    assert_eq!(list[2].id, "ghr-1");
    assert_eq!(list[2].status, GithubReviewSubmissionStatus::Failed);
    assert!(db
        .find_blocking_github_review_submission(sha)
        .await
        .expect("find blocking")
        .is_some());

    db.close().await;
}
