use coranto_core::{AuditEventKind, ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{append_audit_log_tx, upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, DraftKind, ItemRecord, NewAuditLogEntry, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Executor, Row};

#[tokio::test]
async fn forward_migration_0011_to_0012_backfills_draft_kind_and_indexes_ai_suggestions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0011.db");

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
        include_str!("../migrations/0011_item_role_override.sql"),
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

    for version in 1i64..=11i64 {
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
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "linux/mm".to_owned(),
            display_name: "Linux MM".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::Authored,
            title: "mm: cleanup".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: Some("ada@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("seed item");

    // Seed legacy drafts using pre-0012 schema (without `draft_kind` column).
    for (id, body, ts) in [
        ("reply-draft:item-ml", "reply body", 100i64),
        ("cover-letter:item-ml", "cover body", 200i64),
        ("draft-author-item-ml", "author body", 300i64),
    ] {
        sqlx::query(
            "INSERT INTO drafts (id, item_id, protocol, body_text, inline_comments_json, trim_context, trailers_json, updated_at) VALUES (?1, 'item-ml', 'mailing_list', ?2, '[]', 0, '[]', ?3)",
        )
        .bind(id)
        .bind(body)
        .bind(ts)
        .execute(&mut *tx)
        .await
        .expect("seed legacy draft");
    }

    // Seed AI suggestion rows plus an author suggestion row lacking `suggestion_id`.
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 100,
            actor: "agent:codex".to_owned(),
            event_type: AuditEventKind::AiSuggestion,
            item_id: Some("item-ml".to_owned()),
            payload_json: r#"{"suggestion_id":"sug-target","item_id":"item-ml","title":"first"}"#
                .to_owned(),
        },
    )
    .await
    .expect("seed target suggestion");
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 101,
            actor: "author_agent".to_owned(),
            event_type: AuditEventKind::AiSuggestion,
            item_id: Some("item-ml".to_owned()),
            payload_json: r#"{"kind":"author_iteration_ai_suggestion","item_id":"item-ml"}"#
                .to_owned(),
        },
    )
    .await
    .expect("seed author suggestion");
    tx.commit().await.expect("commit seed");
    raw_pool.close().await;

    // Re-open with Database::open to apply migration 0012.
    let db = Database::open(&db_path).await.expect("open migrated db");

    // Verify backfilled draft_kind values.
    let reply = db
        .get_draft("reply-draft:item-ml")
        .await
        .expect("get reply")
        .expect("reply present");
    assert_eq!(reply.draft_kind, DraftKind::Reply);
    let cover = db
        .get_draft("cover-letter:item-ml")
        .await
        .expect("get cover")
        .expect("cover present");
    assert_eq!(cover.draft_kind, DraftKind::CoverLetter);
    let author = db
        .get_draft("draft-author-item-ml")
        .await
        .expect("get author")
        .expect("author present");
    assert_eq!(author.draft_kind, DraftKind::AuthorIteration);

    // Latest reply draft ignores newer cover_letter / author_iteration rows.
    let latest = db
        .get_latest_draft_for_item("item-ml")
        .await
        .expect("latest reply")
        .expect("reply returned");
    assert_eq!(latest.id, "reply-draft:item-ml");

    // Deleting latest reply draft removes ONLY the reply draft.
    let (deleted_id, _) = db
        .delete_latest_draft_for_item_with_audit("item-ml", "human", 400, |id| {
            format!(r#"{{"deleted":"{id}"}}"#)
        })
        .await
        .expect("delete reply");
    assert_eq!(deleted_id.as_deref(), Some("reply-draft:item-ml"));
    assert!(db
        .get_draft("cover-letter:item-ml")
        .await
        .expect("get cover after del")
        .is_some());
    assert!(db
        .get_draft("draft-author-item-ml")
        .await
        .expect("get author after del")
        .is_some());

    // Bounded suggestion lookup returns the exact row and uses the partial expression index.
    let found = db
        .find_latest_ai_suggestion_by_id("sug-target")
        .await
        .expect("lookup")
        .expect("target found");
    assert!(found.payload_json.contains("sug-target"));
    assert!(db
        .find_latest_ai_suggestion_by_id("does-not-exist")
        .await
        .expect("missing lookup")
        .is_none());

    let plan_rows = sqlx::query(
        r#"
        EXPLAIN QUERY PLAN
        SELECT id, created_at, actor, event_type, item_id, payload_sha256, payload_json
        FROM audit_log
        WHERE event_type = 'ai_suggestion'
          AND json_valid(payload_json) = 1
          AND json_extract(payload_json, '$.suggestion_id') = 'sug-target'
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .fetch_all(db.pool())
    .await
    .expect("explain query plan");
    let details: Vec<String> = plan_rows
        .iter()
        .map(|r| r.try_get::<String, _>("detail").unwrap_or_default())
        .collect();
    assert!(
        details
            .iter()
            .any(|d| d.contains("idx_audit_log_ai_suggestion_id")),
        "expected query plan to use idx_audit_log_ai_suggestion_id, got {details:?}"
    );

    db.close().await;
}
