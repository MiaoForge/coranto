use coranto_core::{ItemRole, ProtocolKind, TriageState};
use coranto_db::inbox::{list_role_overrides_tx, repo_has_local_user_state_tx};
use coranto_db::store::{
    append_audit_log_tx, update_item_role_tx, upsert_item_tx, upsert_repository_tx,
    upsert_synced_item_tx,
};
use coranto_db::{Database, ItemRecord, NewAuditLogEntry, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0010_to_0011_tracks_synced_role_and_clears_reverted_override() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0010.db");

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
        include_str!("../migrations/0010_merge_integrity_and_submission_constraints.sql"),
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

    for version in 1i64..=10i64 {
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

    let mut tx = raw_pool.begin().await.expect("begin seed");
    for (id, slug) in [("repo-clean", "org/clean"), ("repo-ovr", "org/ovr")] {
        upsert_repository_tx(
            &mut tx,
            &RepositoryRecord {
                id: id.to_owned(),
                slug: slug.to_owned(),
                display_name: slug.to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("seed repo");
    }
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-clean".to_owned(),
            repo_id: "repo-clean".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:1".to_owned(),
            role: ItemRole::Authored,
            title: "Clean authored PR".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: "sha1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed clean item");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-legacy-ovr".to_owned(),
            repo_id: "repo-ovr".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:2".to_owned(),
            role: ItemRole::ToReview,
            title: "Legacy overridden PR".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "sha2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed ovr item");
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 150,
            actor: "human".to_owned(),
            event_type: coranto_core::AuditEventKind::RoleChanged,
            item_id: Some("item-legacy-ovr".to_owned()),
            payload_json: r#"{"role":"to_review"}"#.to_owned(),
        },
    )
    .await
    .expect("seed role_changed audit");
    tx.commit().await.expect("commit seed");
    raw_pool.close().await;

    // Upgrade via Database::open (applies 0011).
    let db = Database::open(&db_path).await.expect("open upgraded db");

    let mut check = db.begin().await.expect("begin check");
    assert!(
        !repo_has_local_user_state_tx(&mut check, "repo-clean")
            .await
            .expect("clean state"),
        "clean item must have synced_role = role after migration 0011"
    );
    assert!(
        repo_has_local_user_state_tx(&mut check, "repo-ovr")
            .await
            .expect("ovr state"),
        "legacy item with human role_changed audit must remain overridden after 0011"
    );
    let overrides = list_role_overrides_tx(&mut check).await.expect("overrides");
    assert_eq!(overrides.len(), 1);
    assert_eq!(overrides[0].id, "item-legacy-ovr");
    check.commit().await.expect("commit check");

    // Flip clean item's role away from synced_role -> becomes overridden; revert -> clears.
    let mut t1 = db.begin_immediate().await.expect("begin t1");
    update_item_role_tx(&mut t1, "item-clean", ItemRole::Watching, 200)
        .await
        .expect("override role");
    assert!(repo_has_local_user_state_tx(&mut t1, "repo-clean")
        .await
        .expect("overridden"));
    update_item_role_tx(&mut t1, "item-clean", ItemRole::Authored, 210)
        .await
        .expect("revert role");
    assert!(
        !repo_has_local_user_state_tx(&mut t1, "repo-clean")
            .await
            .expect("reverted"),
        "reverting role back to synced_role must clear override state"
    );
    t1.commit().await.expect("commit t1");

    // Re-syncing legacy overridden item populates synced_role from upstream while
    // keeping user's `role = to_review`.
    let mut t2 = db.begin_immediate().await.expect("begin t2");
    upsert_synced_item_tx(
        &mut t2,
        &ItemRecord {
            id: "ignored-id".to_owned(),
            repo_id: "repo-ovr".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:2".to_owned(),
            role: ItemRole::Authored,
            title: "Legacy overridden PR".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "sha2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 250,
        },
    )
    .await
    .expect("resync legacy item");
    assert!(repo_has_local_user_state_tx(&mut t2, "repo-ovr")
        .await
        .expect("still overridden after resync"));
    // Reverting to upstream's `Authored` now clears override cleanly.
    update_item_role_tx(&mut t2, "item-legacy-ovr", ItemRole::Authored, 260)
        .await
        .expect("revert legacy");
    assert!(!repo_has_local_user_state_tx(&mut t2, "repo-ovr")
        .await
        .expect("legacy reverted"));
    assert!(list_role_overrides_tx(&mut t2)
        .await
        .expect("empty overrides")
        .is_empty());
    t2.commit().await.expect("commit t2");

    db.close().await;
}
