use coranto_core::{ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{
    replace_pr_commits_tx, upsert_item_tx, upsert_pr_diff_tx, upsert_repository_tx,
};
use coranto_db::{Database, ItemRecord, PrCommitRecord, PrDiffRecord, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0001_to_0002_preserves_existing_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0001.db");

    // Bootstrap a database at exactly migration 0001 and insert data.
    let opts = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .foreign_keys(true);
    let raw_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("raw connect");

    let sql_0001 = include_str!("../migrations/0001_initial_m1_schema.sql");
    raw_pool.execute(sql_0001).await.expect("apply 0001");

    // Record migration 1 in _sqlx_migrations so sqlx::migrate! runs only 0002 forward.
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

    let m1 = sqlx::migrate!("./migrations")
        .iter()
        .find(|m| m.version == 1)
        .expect("migration 1 present")
        .clone();
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?1, ?2, 1, ?3, 1)",
    )
    .bind(m1.version)
    .bind(&*m1.description)
    .bind(&*m1.checksum)
    .execute(&raw_pool)
    .await
    .expect("seed migration 1 row");

    let mut tx = raw_pool.begin().await.expect("begin raw tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "llvm/llvm-project".to_owned(),
            display_name: "LLVM".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("insert repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::ToReview,
            title: "Existing PR before 0002".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: "sha0".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Snoozed,
            snooze_until: Some(12345),
            created_at: 101,
            updated_at: 102,
        },
    )
    .await
    .expect("insert item");
    sqlx::query(
        r#"
        INSERT INTO pr_records (
          item_id, pr_number, base_ref, head_ref, head_sha,
          mergeable_state, ci_summary, body_markdown, updated_at
        ) VALUES ('item-1', 42, 'main', 'fix/legacy', 'sha0', 'MERGEABLE', 'passed', 'Legacy PR body', 102)
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("insert legacy pr_record");
    tx.commit().await.expect("commit raw tx");
    raw_pool.close().await;

    // Reopen through Database::open, applying forward migration 0002.
    let db = Database::open(&db_path).await.expect("upgrade to 0002");

    let preserved = db
        .get_item("item-1")
        .await
        .expect("get item")
        .expect("item must survive 0002");
    assert_eq!(preserved.title, "Existing PR before 0002");
    assert_eq!(preserved.triage_state, TriageState::Snoozed);
    assert_eq!(preserved.snooze_until, Some(12345));

    let legacy_pr = db
        .get_pr_record("item-1")
        .await
        .expect("get pr record")
        .expect("pr_record must survive 0002");
    assert_eq!(legacy_pr.base_sha, "");
    assert_eq!(legacy_pr.head_sha, "sha0");
    assert_eq!(legacy_pr.body_markdown, "Legacy PR body");

    // New 0002 tables accept writes cleanly.
    let mut tx2 = db.begin().await.expect("begin 0002 tx");
    replace_pr_commits_tx(
        &mut tx2,
        "item-1",
        &[PrCommitRecord {
            item_id: "item-1".to_owned(),
            commit_sha: "abc123".to_owned(),
            position: 0,
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            message_headline: "Fix bug".to_owned(),
            message_body: "Details".to_owned(),
            committed_at: 200,
        }],
    )
    .await
    .expect("insert commit");
    upsert_pr_diff_tx(
        &mut tx2,
        &PrDiffRecord {
            item_id: "item-1".to_owned(),
            head_sha: "abc123".to_owned(),
            base_sha: "base999".to_owned(),
            base_ref: "main".to_owned(),
            raw_diff: "diff --git a/a.c b/a.c\n".to_owned(),
            updated_at: 200,
        },
    )
    .await
    .expect("insert diff");
    tx2.commit().await.expect("commit 0002 tx");

    assert_eq!(
        db.list_pr_commits("item-1").await.expect("commits").len(),
        1
    );
    let saved_diff = db
        .get_pr_diff("item-1", "abc123")
        .await
        .expect("diff")
        .expect("diff present");
    assert_eq!(saved_diff.base_sha, "base999");
    db.close().await;
}
