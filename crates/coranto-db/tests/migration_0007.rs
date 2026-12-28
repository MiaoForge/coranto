use coranto_core::{
    ItemRole, OutboundActionKind, OutboundMailDeliveryStatus, OutboundMailMessageStatus,
    OutboundMailTransport, ProtocolKind, TriageState,
};
use coranto_db::inbox::repo_has_local_user_state_tx;
use coranto_db::outbound_mail::{
    insert_delivery_message_tx, insert_delivery_tx, list_deliveries_for_item,
};
use coranto_db::store::{merge_items_tx, upsert_item_tx, upsert_repository_tx};
use coranto_db::{
    Database, ItemRecord, OutboundMailDeliveryMessageRecord, OutboundMailDeliveryRecord,
    RepositoryRecord,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

async fn seed_approval_token(db: &Database, token_id: &str, token_hash: &str, payload_sha: &str) {
    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id
        ) VALUES (?1, ?2, 'item-ml-1', 'mailing_list', 'mailing_list_reply', ?3, 100, 999, 150, 'sess')
        "#,
    )
    .bind(token_id)
    .bind(token_hash)
    .bind(payload_sha)
    .execute(db.pool())
    .await
    .expect("seed approval token");
}

#[tokio::test]
async fn forward_migration_0001_to_0007_preserves_data_and_enforces_constraints() {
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

    for version in [1i64, 2i64, 3i64, 4i64, 5i64, 6i64] {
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
            display_name: "Linux RISC-V".to_owned(),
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
            title: "riscv: fix trap handler".to_owned(),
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

    // Upgrade via Database::open -> applies migration 0007 cleanly on top of 0001..0006.
    let db = Database::open(&db_path).await.expect("upgrade to 0007");
    assert!(db.get_item("item-ml-1").await.expect("get item").is_some());
    db.run_migrations().await.expect("idempotent migrations");

    seed_approval_token(&db, "atok-1", "hash-1", "abc123").await;
    seed_approval_token(&db, "atok-2", "hash-2", "abc123").await;
    seed_approval_token(&db, "atok-3", "hash-3", "retry-sha").await;
    seed_approval_token(&db, "atok-4", "hash-4", "retry-sha").await;

    // Enforce FK on approval_token_id.
    let missing_tok = sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, created_at, updated_at
        ) VALUES ('dlv-fk', 'item-ml-1', 'mailing_list_reply', 'git_send_email', 'h-fk', 'atok-missing', 'failed', 1, 1, 1)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(
        missing_tok.is_err(),
        "non-existent approval_token_id must fail FK constraint"
    );

    // Repo without deliveries has no local user state.
    let mut tx = db.begin().await.expect("begin tx");
    assert!(!repo_has_local_user_state_tx(&mut tx, "repo-ml")
        .await
        .expect("check state before"));

    insert_delivery_tx(
        &mut tx,
        &OutboundMailDeliveryRecord {
            id: "dlv-1".to_owned(),
            item_id: "item-ml-1".to_owned(),
            action_kind: OutboundActionKind::MailingListReply,
            transport: OutboundMailTransport::GitSendEmail,
            payload_sha256: "abc123".to_owned(),
            approval_token_id: "atok-1".to_owned(),
            status: OutboundMailDeliveryStatus::Sent,
            total_messages: 1,
            sent_count: 1,
            failed_count: 0,
            error_summary: None,
            created_at: 200,
            updated_at: 200,
        },
    )
    .await
    .expect("insert delivery");
    insert_delivery_message_tx(
        &mut tx,
        &OutboundMailDeliveryMessageRecord {
            id: "dlv-1-m0".to_owned(),
            delivery_id: "dlv-1".to_owned(),
            sequence_index: 0,
            label: "reply".to_owned(),
            message_id: Some("<dlv-1.0@coranto.invalid>".to_owned()),
            subject: "Re: [PATCH] riscv: fix trap handler".to_owned(),
            recipients_json: r#"["alice@example.org"]"#.to_owned(),
            status: OutboundMailMessageStatus::Sent,
            transport_output: Some("ok".to_owned()),
            error_message: None,
            sent_at: Some(200),
        },
    )
    .await
    .expect("insert delivery msg");

    // Repo with delivery record is now protected against deletion.
    assert!(repo_has_local_user_state_tx(&mut tx, "repo-ml")
        .await
        .expect("check state after"));
    tx.commit().await.expect("commit delivery tx");

    // Enforce UNIQUE on approval_token_id.
    let dup_tok = sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, created_at, updated_at
        ) VALUES ('dlv-dup-tok', 'item-ml-1', 'mailing_list_reply', 'git_send_email', 'other-sha', 'atok-1', 'failed', 1, 201, 201)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(
        dup_tok.is_err(),
        "duplicate approval_token_id must fail UNIQUE constraint"
    );

    // Enforce partial UNIQUE index on active payload_sha256.
    let dup_active_payload = sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, created_at, updated_at
        ) VALUES ('dlv-dup-active', 'item-ml-1', 'mailing_list_reply', 'git_send_email', 'abc123', 'atok-2', 'in_progress', 1, 202, 202)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(
        dup_active_payload.is_err(),
        "duplicate active payload_sha256 must fail partial UNIQUE index"
    );

    // Multiple `failed` rows (0 sent) for the same payload_sha256 with distinct tokens are allowed.
    for (dlv_id, tok_id) in [("dlv-fail-1", "atok-3"), ("dlv-fail-2", "atok-4")] {
        sqlx::query(
            r#"
            INSERT INTO outbound_mail_deliveries (
              id, item_id, action_kind, transport, payload_sha256, approval_token_id,
              status, total_messages, created_at, updated_at
            ) VALUES (?1, 'item-ml-1', 'mailing_list_reply', 'git_send_email', 'retry-sha', ?2, 'failed', 1, 203, 203)
            "#,
        )
        .bind(dlv_id)
        .bind(tok_id)
        .execute(db.pool())
        .await
        .expect("failed retries with distinct tokens allowed");
    }

    // Enforce UNIQUE(delivery_id, sequence_index).
    let dup_msg = sqlx::query(
        r#"
        INSERT INTO outbound_mail_delivery_messages (
          id, delivery_id, sequence_index, label, subject, recipients_json, status
        ) VALUES ('dlv-1-dup', 'dlv-1', 0, 'dup', 'Re: dup', '[]', 'pending')
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(dup_msg.is_err(), "duplicate sequence_index must fail");

    // Enforce CHECK(total_messages >= 1).
    let bad_total = sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, created_at, updated_at
        ) VALUES ('dlv-bad', 'item-ml-1', 'mailing_list_reply', 'git_send_email', 'h', 'atok-2', 'failed', 0, 1, 1)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(bad_total.is_err(), "total_messages=0 must fail CHECK");

    // Enforce ON DELETE RESTRICT on items(id).
    let del_item = sqlx::query("DELETE FROM items WHERE id = 'item-ml-1'")
        .execute(db.pool())
        .await;
    assert!(
        del_item.is_err(),
        "deleting item referenced by outbound_mail_deliveries must fail RESTRICT"
    );

    // Enforce ON DELETE RESTRICT on approval_tokens(id).
    let del_tok = sqlx::query("DELETE FROM approval_tokens WHERE id = 'atok-1'")
        .execute(db.pool())
        .await;
    assert!(
        del_tok.is_err(),
        "deleting approval_token referenced by outbound_mail_deliveries must fail RESTRICT"
    );

    // Enforce ON DELETE CASCADE on outbound_mail_delivery_messages(delivery_id).
    sqlx::query("DELETE FROM outbound_mail_deliveries WHERE id = 'dlv-1'")
        .execute(db.pool())
        .await
        .expect("delete delivery");
    let remaining_msgs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbound_mail_delivery_messages WHERE delivery_id = 'dlv-1'",
    )
    .fetch_one(db.pool())
    .await
    .expect("count msgs");
    assert_eq!(remaining_msgs, 0);

    sqlx::query("DELETE FROM outbound_mail_deliveries WHERE id IN ('dlv-fail-1', 'dlv-fail-2')")
        .execute(db.pool())
        .await
        .expect("cleanup failed deliveries");

    let list = list_deliveries_for_item(db.pool(), "item-ml-1")
        .await
        .expect("list deliveries");
    assert!(list.is_empty());

    db.close().await;
}

#[tokio::test]
async fn merge_items_tx_reparents_outbound_mail_deliveries_without_data_loss() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("merge-deliveries.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin tx");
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
    .expect("upsert repo");
    for (id, ext, created_at) in [
        ("item-cover", "ml:cover", 100),
        ("item-patch", "ml:patch", 200),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: id.to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: ext.to_owned(),
                role: ItemRole::ToReview,
                title: "riscv: series".to_owned(),
                author_name: "Alice".to_owned(),
                author_email: Some("alice@example.org".to_owned()),
                latest_revision: "v1".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at,
                updated_at: created_at,
            },
        )
        .await
        .expect("upsert item");
    }
    tx.commit().await.expect("commit seed");

    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id
        ) VALUES ('atok-merge', 'hash-merge', 'item-patch', 'mailing_list', 'mailing_list_reply', 'sha-merge', 200, 999, 210, 'sess')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("seed token");

    let mut tx = db.begin().await.expect("begin delivery tx");
    insert_delivery_tx(
        &mut tx,
        &OutboundMailDeliveryRecord {
            id: "dlv-merge".to_owned(),
            item_id: "item-patch".to_owned(),
            action_kind: OutboundActionKind::MailingListReply,
            transport: OutboundMailTransport::GitSendEmail,
            payload_sha256: "sha-merge".to_owned(),
            approval_token_id: "atok-merge".to_owned(),
            status: OutboundMailDeliveryStatus::Sent,
            total_messages: 1,
            sent_count: 1,
            failed_count: 0,
            error_summary: None,
            created_at: 210,
            updated_at: 210,
        },
    )
    .await
    .expect("insert delivery on secondary");
    insert_delivery_message_tx(
        &mut tx,
        &OutboundMailDeliveryMessageRecord {
            id: "dlv-merge-m0".to_owned(),
            delivery_id: "dlv-merge".to_owned(),
            sequence_index: 0,
            label: "reply".to_owned(),
            message_id: Some("<dlv-merge.0@coranto.invalid>".to_owned()),
            subject: "Re: [PATCH] riscv: series".to_owned(),
            recipients_json: r#"["alice@example.org"]"#.to_owned(),
            status: OutboundMailMessageStatus::Sent,
            transport_output: Some("sent ok".to_owned()),
            error_message: None,
            sent_at: Some(210),
        },
    )
    .await
    .expect("insert delivery message on secondary");
    tx.commit().await.expect("commit delivery");

    let mut tx = db.begin().await.expect("begin merge tx");
    merge_items_tx(&mut tx, "item-cover", "item-patch", 300)
        .await
        .expect("merge must reparent outbound_mail_deliveries without FK error");
    tx.commit().await.expect("commit merge");

    assert!(db
        .get_item("item-patch")
        .await
        .expect("get secondary")
        .is_none());
    let primary_deliveries = list_deliveries_for_item(db.pool(), "item-cover")
        .await
        .expect("list primary deliveries");
    assert_eq!(primary_deliveries.len(), 1);
    assert_eq!(primary_deliveries[0].0.id, "dlv-merge");
    assert_eq!(primary_deliveries[0].0.item_id, "item-cover");
    assert_eq!(primary_deliveries[0].1.len(), 1);
    assert_eq!(primary_deliveries[0].1[0].id, "dlv-merge-m0");

    // Verify `indeterminate` is accepted in both tables and blocks duplicate
    // active payload_sha256 rows via idx_outbound_mail_deliveries_active_payload.
    sqlx::query(
        r#"
        INSERT INTO approval_tokens (
          id, token_hash, item_id, protocol, action_kind, payload_sha256,
          created_at, expires_at, consumed_at, created_by_session_id
        ) VALUES
          ('atok-ind-1', 'hash-ind-1', 'item-cover', 'mailing_list', 'mailing_list_reply', 'sha-ind', 400, 999, 410, 'sess'),
          ('atok-ind-2', 'hash-ind-2', 'item-cover', 'mailing_list', 'mailing_list_reply', 'sha-ind', 400, 999, 420, 'sess')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("seed indeterminate tokens");

    sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, sent_count, failed_count, created_at, updated_at
        ) VALUES ('dlv-ind-1', 'item-cover', 'mailing_list_reply', 'git_send_email', 'sha-ind', 'atok-ind-1', 'indeterminate', 1, 0, 0, 410, 410)
        "#,
    )
    .execute(db.pool())
    .await
    .expect("insert indeterminate delivery");

    sqlx::query(
        r#"
        INSERT INTO outbound_mail_delivery_messages (
          id, delivery_id, sequence_index, label, subject, recipients_json, status
        ) VALUES ('dlv-ind-1-m0', 'dlv-ind-1', 0, 'reply', 'Re: ambig', '["a@example.org"]', 'indeterminate')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("insert indeterminate message");

    let dup_ind = sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, created_at, updated_at
        ) VALUES ('dlv-ind-2', 'item-cover', 'mailing_list_reply', 'git_send_email', 'sha-ind', 'atok-ind-2', 'in_progress', 1, 420, 420)
        "#,
    )
    .execute(db.pool())
    .await;
    assert!(
        dup_ind.is_err(),
        "indeterminate delivery must block duplicate active payload_sha256"
    );

    db.close().await;
}
