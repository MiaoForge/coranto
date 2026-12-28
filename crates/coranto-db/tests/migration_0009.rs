use coranto_core::{EnsembleRunStatus, ItemRole, ProtocolKind, TriageState};
use coranto_db::ensemble::{
    complete_ensemble_run_tx, get_ensemble_run_tx, insert_ensemble_run_tx, list_ensemble_runs_tx,
};
use coranto_db::inbox::repo_has_local_user_state_tx;
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, EnsembleRunRecord, ItemRecord, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0001_to_0005_to_0009_creates_ensemble_runs_and_preserves_data() {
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

    raw_pool
        .execute(include_str!("../migrations/0001_initial_m1_schema.sql"))
        .await
        .expect("apply 0001");
    raw_pool
        .execute(include_str!(
            "../migrations/0002_github_pr_commits_and_diffs.sql"
        ))
        .await
        .expect("apply 0002");
    raw_pool
        .execute(include_str!("../migrations/0003_inbox_api_constraints.sql"))
        .await
        .expect("apply 0003");
    raw_pool
        .execute(include_str!("../migrations/0004_worktrees.sql"))
        .await
        .expect("apply 0004");
    raw_pool
        .execute(include_str!("../migrations/0005_approval_tokens.sql"))
        .await
        .expect("apply 0005");
    raw_pool
        .execute(include_str!(
            "../migrations/0006_build_recipes_and_runs.sql"
        ))
        .await
        .expect("apply 0006");
    raw_pool
        .execute(include_str!(
            "../migrations/0008_github_review_submissions.sql"
        ))
        .await
        .expect("apply 0008");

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

    for version in [1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 8i64] {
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
            id: "repo-1".to_owned(),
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
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: test fence".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    tx.commit().await.expect("commit raw tx");
    raw_pool.close().await;

    // Upgrade via Database::open -> applies migration 0009 cleanly.
    let db = Database::open(&db_path).await.expect("upgrade to 0009");
    assert!(db.get_item("item-1").await.expect("get item").is_some());
    db.run_migrations().await.expect("idempotent migrations");

    // Verify CHECK constraint rejects invalid status.
    let bad = sqlx::query(
        r#"
        INSERT INTO ensemble_runs (id, item_id, revision, status, providers_json, created_at)
        VALUES ('ens-bad', 'item-1', 'v2', 'bogus', '["codex"]', 200)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(bad.is_err(), "CHECK constraint must reject invalid status");

    // Before inserting ensemble runs, repo has no local user state.
    let mut tx_check = db.begin().await.expect("begin tx_check");
    assert!(!repo_has_local_user_state_tx(&mut tx_check, "repo-1")
        .await
        .expect("check state"));
    tx_check.commit().await.expect("commit check");

    // Insert, complete, get, and list ensemble runs.
    let mut tx2 = db.begin().await.expect("begin tx2");
    insert_ensemble_run_tx(
        &mut tx2,
        &EnsembleRunRecord {
            id: "ens-1".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v1".to_owned(),
            status: EnsembleRunStatus::Running,
            providers_json: r#"["codex","omp"]"#.to_owned(),
            result_json: None,
            error_message: None,
            created_at: 200,
            completed_at: None,
        },
    )
    .await
    .expect("insert ens-1");
    insert_ensemble_run_tx(
        &mut tx2,
        &EnsembleRunRecord {
            id: "ens-2".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            status: EnsembleRunStatus::Running,
            providers_json: r#"["codex","omp","agy"]"#.to_owned(),
            result_json: None,
            error_message: None,
            created_at: 210,
            completed_at: None,
        },
    )
    .await
    .expect("insert ens-2");

    let updated = complete_ensemble_run_tx(
        &mut tx2,
        "ens-2",
        EnsembleRunStatus::Partial,
        Some(r#"{"run_id":"ens-2"}"#),
        Some("agy: timed out"),
        215,
    )
    .await
    .expect("complete ens-2");
    assert_eq!(updated, 1);

    // Second transition from terminal state must not overwrite.
    let ignored = complete_ensemble_run_tx(
        &mut tx2,
        "ens-2",
        EnsembleRunStatus::Cancelled,
        None,
        Some("late cancel"),
        220,
    )
    .await
    .expect("late cancel ignored");
    assert_eq!(ignored, 0);

    let fetched = get_ensemble_run_tx(&mut tx2, "ens-2")
        .await
        .expect("get ens-2")
        .expect("present");
    assert_eq!(fetched.status, EnsembleRunStatus::Partial);
    assert_eq!(fetched.error_message.as_deref(), Some("agy: timed out"));
    assert_eq!(fetched.completed_at, Some(215));

    let all_runs = list_ensemble_runs_tx(&mut tx2, "item-1", None)
        .await
        .expect("list all");
    assert_eq!(all_runs.len(), 2);
    assert_eq!(all_runs[0].id, "ens-2");
    assert_eq!(all_runs[1].id, "ens-1");

    let v1_runs = list_ensemble_runs_tx(&mut tx2, "item-1", Some("v1"))
        .await
        .expect("list v1");
    assert_eq!(v1_runs.len(), 1);
    assert_eq!(v1_runs[0].id, "ens-1");

    // Repo now carries local user state because of ensemble_runs.
    assert!(repo_has_local_user_state_tx(&mut tx2, "repo-1")
        .await
        .expect("check state after insert"));

    // Deleting the item cascades to ensemble_runs.
    sqlx::query("DELETE FROM items WHERE id = 'item-1'")
        .execute(&mut *tx2)
        .await
        .expect("delete item");
    assert!(get_ensemble_run_tx(&mut tx2, "ens-2")
        .await
        .expect("get after cascade")
        .is_none());
    tx2.commit().await.expect("commit tx2");

    db.close().await;
}
