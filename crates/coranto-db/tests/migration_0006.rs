use coranto_core::{
    AuditEventKind, BuildRecipeKind, ItemRole, ProtocolKind, TriageState, VerificationRunStatus,
    VerificationSource, VerificationStepStatus,
};
use coranto_db::build::{
    delete_build_recipe_tx, finalize_verification_run_tx, insert_build_recipe_tx,
    insert_verification_run_step_tx, insert_verification_run_tx, list_all_build_recipes_tx,
    update_build_recipe_tx, update_verification_run_step_tx, VerificationRunFinalUpdate,
    VerificationStepUpdate,
};
use coranto_db::store::{append_audit_log_tx, upsert_item_tx, upsert_repository_tx};
use coranto_db::worktree::delete_worktree_tx;
use coranto_db::{
    BuildRecipeRecord, Database, ItemRecord, NewAuditLogEntry, RepositoryRecord,
    VerificationRunRecord, VerificationRunStepRecord,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0001_to_0006_preserves_state_and_enforces_build_constraints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0001-0004.db");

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

    for version in [1i64, 2i64, 3i64, 4i64] {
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
            id: "repo-1".to_owned(),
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
    .expect("seed repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "series:tlb".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: fix tlb".to_owned(),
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
    .expect("seed item");
    // Seed legacy 0004 worktree row (pre-0010 schema has no `origin_item_id`).
    sqlx::query(
        r#"
        INSERT INTO worktrees (
          id, item_id, repo_id, path, base_commit, applied_revision,
          status, disk_bytes, last_used_at, created_at, updated_at
        ) VALUES ('wt-1', 'item-1', 'repo-1', '/tmp/wt/linux/item-1', 'deadbeef', 'v1', 'ready', 1234, 100, 100, 100)
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("seed worktree");
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 100,
            actor: "human".to_owned(),
            event_type: AuditEventKind::ItemIngested,
            item_id: Some("item-1".to_owned()),
            payload_json: "{\"ok\":true}".to_owned(),
        },
    )
    .await
    .expect("seed audit");
    tx.commit().await.expect("commit seed tx");
    raw_pool.close().await;

    // Upgrade via Database::open -> applies 0006 while preserving 0001..0004 state.
    let db = Database::open(&db_path).await.expect("upgrade to 0006");

    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version ASC")
            .fetch_all(db.pool())
            .await
            .expect("query versions");
    for expected in [1i64, 2, 3, 4, 5, 6] {
        assert!(
            versions.contains(&expected),
            "expected migration {expected} in applied versions {versions:?}"
        );
    }

    let fk_check: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(db.pool())
        .await
        .expect("fk check");
    assert!(fk_check.is_empty(), "FK check failed: {fk_check:?}");

    assert_eq!(db.list_repositories().await.expect("repos").len(), 1);
    assert!(db.get_item("item-1").await.expect("item").is_some());
    assert!(db.get_worktree("wt-1").await.expect("wt").is_some());
    assert_eq!(db.list_audit_logs().await.expect("audit").len(), 1);

    // Insert recipe, run, and step.
    let mut tx2 = db.begin().await.expect("begin tx2");
    let recipe = BuildRecipeRecord {
        id: "rec-1".to_owned(),
        repo_id: "repo-1".to_owned(),
        name: "QEMU smoke".to_owned(),
        kind: BuildRecipeKind::Qemu,
        steps_json: "[]".to_owned(),
        enabled: true,
        created_at: 200,
        updated_at: 200,
    };
    insert_build_recipe_tx(&mut tx2, &recipe)
        .await
        .expect("insert recipe");
    let mut updated_recipe = recipe.clone();
    updated_recipe.enabled = false;
    updated_recipe.updated_at = 210;
    assert_eq!(
        update_build_recipe_tx(&mut tx2, &updated_recipe)
            .await
            .expect("update recipe"),
        1
    );

    insert_verification_run_tx(
        &mut tx2,
        &VerificationRunRecord {
            id: "run-1".to_owned(),
            item_id: "item-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            recipe_id: Some("rec-1".to_owned()),
            recipe_name: "QEMU smoke".to_owned(),
            worktree_id: Some("wt-1".to_owned()),
            worktree_path: "/tmp/wt/linux/item-1".to_owned(),
            revision: "v1".to_owned(),
            git_head_sha: "deadbeef".to_owned(),
            worktree_tree_digest: "abc123".to_owned(),
            post_tree_digest: None,
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Running,
            source: VerificationSource::DaemonRecipeRunner,
            started_at: 220,
            completed_at: None,
            summary_text: "running".to_owned(),
            failure_attribution: None,
        },
    )
    .await
    .expect("insert run");
    insert_verification_run_step_tx(
        &mut tx2,
        &VerificationRunStepRecord {
            id: "step-1".to_owned(),
            run_id: "run-1".to_owned(),
            step_index: 0,
            step_id: "s0".to_owned(),
            name: "build".to_owned(),
            program: "echo".to_owned(),
            args_json: "[\"ok\"]".to_owned(),
            status: VerificationStepStatus::Pending,
            exit_code: None,
            duration_ms: 0,
            stdout_log: String::new(),
            stderr_log: String::new(),
            started_at: None,
            completed_at: None,
        },
    )
    .await
    .expect("insert step");
    update_verification_run_step_tx(
        &mut tx2,
        &VerificationStepUpdate {
            id: "step-1",
            status: VerificationStepStatus::Passed,
            exit_code: Some(0),
            duration_ms: 12,
            stdout_log: "ok\n",
            stderr_log: "",
            started_at: Some(220),
            completed_at: Some(221),
        },
    )
    .await
    .expect("update step");
    finalize_verification_run_tx(
        &mut tx2,
        &VerificationRunFinalUpdate {
            run_id: "run-1",
            status: VerificationRunStatus::Passed,
            post_tree_digest: Some("def456"),
            worktree_mutated_during_run: true,
            completed_at: 221,
            summary_text: "1/1 passed",
            failure_attribution: None,
        },
    )
    .await
    .expect("finalize run");
    assert_eq!(
        list_all_build_recipes_tx(&mut tx2)
            .await
            .expect("all")
            .len(),
        1
    );
    tx2.commit().await.expect("commit tx2");

    // Duplicate (repo_id, name) rejected.
    let dup = sqlx::query(
        "INSERT INTO build_recipes (id, repo_id, name, kind, steps_json, enabled, created_at, updated_at) VALUES ('rec-dup', 'repo-1', 'QEMU smoke', 'build', '[]', 1, 1, 1)",
    )
    .execute(db.pool())
    .await
    .map_err(coranto_db::DbError::from);
    assert!(dup
        .expect_err("duplicate name must fail")
        .is_unique_violation());

    // Invalid source rejected by CHECK.
    let bad_src = sqlx::query(
        "INSERT INTO verification_runs (id, item_id, repo_id, recipe_name, worktree_path, revision, git_head_sha, worktree_tree_digest, status, source, started_at) VALUES ('r-bad', 'item-1', 'repo-1', 'x', '/tmp', 'v1', 'a', 'b', 'passed', 'forged_source', 1)",
    )
    .execute(db.pool())
    .await;
    assert!(bad_src.is_err(), "invalid source must fail CHECK");

    // Deleting recipe and worktree sets FKs to NULL without deleting run.
    let mut tx3 = db.begin().await.expect("begin tx3");
    assert_eq!(
        delete_build_recipe_tx(&mut tx3, "rec-1")
            .await
            .expect("del rec"),
        1
    );
    assert_eq!(
        delete_worktree_tx(&mut tx3, "wt-1").await.expect("del wt"),
        1
    );
    tx3.commit().await.expect("commit tx3");
    let run = db
        .get_verification_run("run-1")
        .await
        .expect("get run")
        .expect("run preserved");
    assert!(run.recipe_id.is_none());
    assert!(run.worktree_id.is_none());
    // Pre-run digest must remain untouched even after finalization records a different post digest.
    assert_eq!(run.worktree_tree_digest, "abc123");
    assert_eq!(run.post_tree_digest.as_deref(), Some("def456"));
    assert!(run.worktree_mutated_during_run);

    // audit_log immutability remains enforced.
    let tamper = sqlx::query("UPDATE audit_log SET actor = 'mallory' WHERE item_id = 'item-1'")
        .execute(db.pool())
        .await;
    assert!(tamper.is_err(), "audit_log must remain immutable");

    // Deleting item cascades to verification_runs and verification_run_steps while keeping audit_log.
    let mut tx4 = db.begin().await.expect("begin tx4");
    sqlx::query("DELETE FROM items WHERE id = 'item-1'")
        .execute(&mut *tx4)
        .await
        .expect("delete item");
    tx4.commit().await.expect("commit tx4");
    assert!(db
        .get_verification_run("run-1")
        .await
        .expect("get run after cascade")
        .is_none());
    assert!(db
        .list_verification_run_steps("run-1")
        .await
        .expect("steps after cascade")
        .is_empty());
    let logs = db.list_audit_logs().await.expect("audit after cascade");
    assert_eq!(logs.len(), 1);
    assert!(logs[0].item_id.is_none());

    db.close().await;

    // Re-opening is idempotent.
    let db2 = Database::open(&db_path).await.expect("reopen 0006");
    assert!(db2.list_repositories().await.expect("repos").len() == 1);
    db2.close().await;
}

#[tokio::test]
async fn list_passing_verification_runs_filters_strictly_by_item_revision_status_and_source() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("verify.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "org/repo".to_owned(),
            protocol: ProtocolKind::MailingList,
            display_name: "Repo".to_owned(),
            local_git_path: None,
            pinned_slot: None,
            created_at: 1,
            updated_at: 1,
        },
    )
    .await
    .expect("repo");
    for item_id in ["item-1", "item-2"] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: item_id.to_owned(),
                repo_id: "repo-1".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: format!("ext-{item_id}"),
                title: item_id.to_owned(),
                role: ItemRole::ToReview,
                author_name: "Alice".to_owned(),
                author_email: Some("alice@example.org".to_owned()),
                latest_revision: "v2".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 1,
                updated_at: 1,
            },
        )
        .await
        .expect("item");
    }

    let base_run = |id: &str,
                    item_id: &str,
                    revision: &str,
                    status: VerificationRunStatus,
                    source: VerificationSource,
                    mutated: bool,
                    digest: &str,
                    started_at: i64| VerificationRunRecord {
        id: id.to_owned(),
        item_id: item_id.to_owned(),
        repo_id: "repo-1".to_owned(),
        recipe_id: None,
        recipe_name: "build".to_owned(),
        worktree_id: None,
        worktree_path: "/tmp/wt".to_owned(),
        revision: revision.to_owned(),
        git_head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
        worktree_tree_digest: digest.to_owned(),
        post_tree_digest: Some(digest.to_owned()),
        worktree_mutated_during_run: mutated,
        status,
        source,
        started_at,
        completed_at: Some(started_at + 1),
        summary_text: "ok".to_owned(),
        failure_attribution: None,
    };

    for run in [
        base_run(
            "run-pass-old",
            "item-1",
            "v2",
            VerificationRunStatus::Passed,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-1",
            10,
        ),
        base_run(
            "run-pass-new",
            "item-1",
            "v2",
            VerificationRunStatus::Passed,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-2",
            20,
        ),
        base_run(
            "run-failed",
            "item-1",
            "v2",
            VerificationRunStatus::Failed,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-3",
            30,
        ),
        base_run(
            "run-running",
            "item-1",
            "v2",
            VerificationRunStatus::Running,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-4",
            40,
        ),
        base_run(
            "run-cancelled",
            "item-1",
            "v2",
            VerificationRunStatus::Cancelled,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-5",
            50,
        ),
        base_run(
            "run-error",
            "item-1",
            "v2",
            VerificationRunStatus::Error,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-6",
            60,
        ),
        base_run(
            "run-agent",
            "item-1",
            "v2",
            VerificationRunStatus::Passed,
            VerificationSource::AgentMcpNote,
            false,
            "dig-7",
            70,
        ),
        base_run(
            "run-mutated",
            "item-1",
            "v2",
            VerificationRunStatus::Passed,
            VerificationSource::DaemonRecipeRunner,
            true,
            "dig-8",
            80,
        ),
        base_run(
            "run-empty-digest",
            "item-1",
            "v2",
            VerificationRunStatus::Passed,
            VerificationSource::DaemonRecipeRunner,
            false,
            "",
            90,
        ),
        base_run(
            "run-wrong-rev",
            "item-1",
            "v1",
            VerificationRunStatus::Passed,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-9",
            100,
        ),
        base_run(
            "run-wrong-item",
            "item-2",
            "v2",
            VerificationRunStatus::Passed,
            VerificationSource::DaemonRecipeRunner,
            false,
            "dig-10",
            110,
        ),
    ] {
        insert_verification_run_tx(&mut tx, &run)
            .await
            .expect("insert run");
    }
    tx.commit().await.expect("commit");

    let matches = db
        .list_passing_verification_runs_for_item_and_revision("item-1", "v2")
        .await
        .expect("query passing runs");
    let ids: Vec<&str> = matches.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["run-pass-new", "run-pass-old"]);

    db.close().await;
}
