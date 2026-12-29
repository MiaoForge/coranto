use coranto_core::{AuditEventKind, ItemRole, ProtocolKind, TriageState, WorktreeStatus};
use coranto_db::store::{
    append_audit_log_tx, upsert_item_tx, upsert_mail_message_tx, upsert_repository_tx,
};
use coranto_db::worktree::{delete_worktree_tx, upsert_worktree_tx};
use coranto_db::{
    Database, ItemRecord, MailMessageRecord, NewAuditLogEntry, RepositoryRecord, WorktreeRecord,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0001_to_0004_preserves_m1_data_and_enforces_worktree_constraints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0001-0003.db");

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

    for version in [1i64, 2i64, 3i64] {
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
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: Some("/tmp/linux".to_owned()),
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "llvm/llvm-project".to_owned(),
            display_name: "LLVM".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some("/tmp/llvm".to_owned()),
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tlb".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: fix tlbflush".to_owned(),
            author_name: "Ada Lovelace".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("ml item");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::Authored,
            title: "Fix InstCombine crash".to_owned(),
            author_name: "Grace Hopper".to_owned(),
            author_email: None,
            latest_revision: "abc123".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Archived,
            snooze_until: None,
            created_at: 100,
            updated_at: 250,
        },
    )
    .await
    .expect("gh item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "msg-1".to_owned(),
            item_id: "item-ml".to_owned(),
            message_id: "<patch1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Ada Lovelace".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH v2 1/1] riscv: fix tlbflush".to_owned(),
            body_text: "body".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 200,
            created_at: 200,
        },
    )
    .await
    .expect("mail message");
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 200,
            actor: "human".to_owned(),
            event_type: AuditEventKind::ItemIngested,
            item_id: Some("item-ml".to_owned()),
            payload_json: "{\"preserved\":true}".to_owned(),
        },
    )
    .await
    .expect("audit log");
    tx.commit().await.expect("commit raw tx");
    raw_pool.close().await;

    // Upgrade via Database::open -> runs migration 0004.
    let db = Database::open(&db_path).await.expect("upgrade to 0004");

    // Verify foreign_key_check is completely clean.
    let fk_violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(db.pool())
        .await
        .expect("foreign_key_check");
    assert!(
        fk_violations.is_empty(),
        "unexpected FK violations: {fk_violations:?}"
    );

    // Verify all M1 data is intact.
    assert_eq!(db.list_repositories().await.expect("repos").len(), 2);
    assert_eq!(
        db.get_item("item-ml")
            .await
            .expect("item-ml")
            .expect("present")
            .latest_revision,
        "v2"
    );
    assert_eq!(
        db.get_item("item-gh")
            .await
            .expect("item-gh")
            .expect("present")
            .triage_state,
        TriageState::Archived
    );
    assert_eq!(
        db.list_mail_messages("item-ml").await.expect("msgs").len(),
        1
    );
    assert_eq!(db.list_audit_logs().await.expect("audit").len(), 1);
    assert!(db.list_worktrees().await.expect("worktrees").is_empty());

    // Insert a valid worktree and confirm round-trip + upsert preserves id/created_at.
    let mut tx2 = db.begin().await.expect("begin tx2");
    let inserted = upsert_worktree_tx(
        &mut tx2,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: "/tmp/coranto-wt/linux/item-ml".to_owned(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v2".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 4096,
            last_used_at: 300,
            created_at: 300,
            updated_at: 300,
        },
    )
    .await
    .expect("insert worktree");
    assert_eq!(inserted.id, "wt-1");
    assert_eq!(inserted.status, WorktreeStatus::Ready);

    let updated = upsert_worktree_tx(
        &mut tx2,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "item-ml".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: "/tmp/coranto-wt/linux/item-ml".to_owned(),
            base_commit: "cafebabe".to_owned(),
            applied_revision: "v3".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 8192,
            last_used_at: 400,
            created_at: 400,
            updated_at: 400,
        },
    )
    .await
    .expect("upsert worktree");
    assert_eq!(updated.id, "wt-1");
    assert_eq!(updated.created_at, 300);
    assert_eq!(updated.base_commit, "cafebabe");
    assert_eq!(updated.disk_bytes, 8192);
    tx2.commit().await.expect("commit tx2");

    // Raw duplicate path violates UNIQUE constraint (UNIQUE(item_id) was dropped in 0010).
    let dup_path = sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, origin_item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES ('wt-dup', 'item-ml', 'item-ml', 'repo-ml', '/tmp/coranto-wt/linux/item-ml', '', '', 'ready', 0, 1, 1, 1)
        "#,
    )
    .execute(db.pool())
    .await
    .map_err(coranto_db::DbError::from);
    assert!(dup_path
        .expect_err("duplicate path must fail")
        .is_unique_violation());

    // Invalid status violates CHECK constraint.
    let bad_status = sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES ('wt-bad', 'item-gh', 'repo-gh', '/tmp/bad', '', '', 'unknown', 0, 1, 1, 1)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(bad_status.is_err(), "invalid status must fail CHECK");

    // Negative disk_bytes violates CHECK constraint.
    let bad_bytes = sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES ('wt-neg', 'item-gh', 'repo-gh', '/tmp/neg', '', '', 'ready', -1, 1, 1, 1)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(bad_bytes.is_err(), "negative disk_bytes must fail CHECK");

    // Deleting an item cascades deletion to its worktree row.
    let mut tx3 = db.begin().await.expect("begin tx3");
    sqlx::query("DELETE FROM items WHERE id = 'item-ml'")
        .execute(&mut *tx3)
        .await
        .expect("delete item-ml");
    tx3.commit().await.expect("commit tx3");
    assert!(db
        .get_worktree_by_item("item-ml")
        .await
        .expect("query after cascade")
        .is_none());

    // Re-insert + explicit delete helper check.
    let mut tx4 = db.begin().await.expect("begin tx4");
    upsert_worktree_tx(
        &mut tx4,
        &WorktreeRecord {
            id: "wt-gh".to_owned(),
            item_id: "item-gh".to_owned(),
            repo_id: "repo-gh".to_owned(),
            path: "/tmp/coranto-wt/llvm/item-gh".to_owned(),
            base_commit: "abc123".to_owned(),
            applied_revision: "abc123".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 1024,
            last_used_at: 500,
            created_at: 500,
            updated_at: 500,
        },
    )
    .await
    .expect("insert wt-gh");
    assert_eq!(delete_worktree_tx(&mut tx4, "wt-gh").await.expect("del"), 1);
    tx4.commit().await.expect("commit tx4");

    // Verify foreign_key_check remains clean after mutations.
    let fk_after: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(db.pool())
        .await
        .expect("foreign_key_check after");
    assert!(fk_after.is_empty());

    db.close().await;

    // Re-opening is idempotent.
    let db_reopen = Database::open(&db_path).await.expect("reopen 0004");
    assert!(db_reopen
        .list_worktrees()
        .await
        .expect("wt list")
        .is_empty());
    db_reopen.close().await;
}
