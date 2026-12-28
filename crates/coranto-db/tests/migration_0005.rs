use coranto_core::{AuditEventKind, ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{append_audit_log_tx, upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, ItemRecord, NewAuditLogEntry, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Executor, Row};

#[tokio::test]
async fn forward_migration_0001_0002_0003_to_0005_creates_approval_tokens_and_preserves_data() {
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
            slug: "linux-mm".to_owned(),
            display_name: "Linux MM".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "mm: tighten lock".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml item");
    tx.commit().await.expect("commit raw tx");
    raw_pool.close().await;

    // Upgrade via Database::open -> applies migration 0005 cleanly.
    let db = Database::open(&db_path).await.expect("upgrade to 0005");
    assert!(db.get_item("item-ml-1").await.expect("get item").is_some());

    // Running migrations a second time is idempotent.
    db.run_migrations().await.expect("idempotent migrations");

    // Verify approval_tokens constraints and ON DELETE SET NULL on item_id.
    let mut tx2 = db.begin().await.expect("begin tx2");
    let audit_id = append_audit_log_tx(
        &mut tx2,
        &NewAuditLogEntry {
            created_at: 200,
            actor: "human".to_owned(),
            event_type: AuditEventKind::DryRunSnapshot,
            item_id: Some("item-ml-1".to_owned()),
            payload_json: r#"{"ok":true}"#.to_owned(),
        },
    )
    .await
    .expect("insert dry run audit");

    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-1', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
          'item-ml-1', 'mailing_list', 'mailing_list_reply',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 500, NULL, 'sess-1', ?1
        )
        "#,
    )
    .bind(audit_id)
    .execute(&mut *tx2)
    .await
    .expect("insert valid approval token");

    // Duplicate token_hash rejected.
    let dup_err = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-2', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
          'item-ml-1', 'mailing_list', 'mailing_list_reply',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 500, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await
    .map_err(coranto_db::DbError::from);
    assert!(dup_err
        .expect_err("duplicate token_hash must fail")
        .is_unique_violation());

    // Invalid action_kind rejected by CHECK constraint.
    let bad_action = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-3', 'cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc',
          'item-ml-1', 'mailing_list', 'invalid_kind',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 500, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await;
    assert!(bad_action.is_err(), "invalid action_kind must fail CHECK");

    // Invalid protocol rejected by CHECK constraint.
    let bad_protocol = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-4', 'dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd',
          'item-ml-1', 'carrier_pigeon', 'mailing_list_reply',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 500, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await;
    assert!(bad_protocol.is_err(), "invalid protocol must fail CHECK");

    // Non-positive TTL (expires_at <= created_at) rejected by CHECK constraint.
    let bad_expiry_eq = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-5', 'eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee',
          'item-ml-1', 'mailing_list', 'mailing_list_reply',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 200, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await;
    assert!(
        bad_expiry_eq.is_err(),
        "expires_at == created_at must fail CHECK"
    );

    let bad_expiry_lt = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-6', 'ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff',
          'item-ml-1', 'mailing_list', 'mailing_list_reply',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          500, 200, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await;
    assert!(
        bad_expiry_lt.is_err(),
        "expires_at < created_at must fail CHECK"
    );

    // Cross-column mismatch between protocol and action_kind rejected by CHECK constraint.
    let bad_combo_ml = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-7', '1111111111111111111111111111111111111111111111111111111111111111',
          'item-ml-1', 'mailing_list', 'github_pr_review',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 500, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await;
    assert!(
        bad_combo_ml.is_err(),
        "mailing_list + github_pr_review must fail CHECK"
    );

    let bad_combo_gh = sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
        ) VALUES (
          'tok-8', '2222222222222222222222222222222222222222222222222222222222222222',
          'item-ml-1', 'github_pr', 'mailing_list_reply',
          'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
          200, 500, NULL, 'sess-1', NULL
        )
        "#,
    )
    .execute(&mut *tx2)
    .await;
    assert!(
        bad_combo_gh.is_err(),
        "github_pr + mailing_list_reply must fail CHECK"
    );

    // Deleting the item sets approval_tokens.item_id to NULL instead of cascading.
    sqlx::query("DELETE FROM items WHERE id = 'item-ml-1'")
        .execute(&mut *tx2)
        .await
        .expect("delete item");
    let row = sqlx::query("SELECT item_id, consumed_at FROM approval_tokens WHERE id = 'tok-1'")
        .fetch_one(&mut *tx2)
        .await
        .expect("select tok-1");
    let item_id: Option<String> = row.try_get("item_id").expect("item_id col");
    let consumed_at: Option<i64> = row.try_get("consumed_at").expect("consumed_at col");
    assert_eq!(item_id, None);
    assert_eq!(consumed_at, None);

    tx2.commit().await.expect("commit tx2");
    db.close().await;
}
