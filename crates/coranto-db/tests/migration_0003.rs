use coranto_core::{ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, ItemRecord, RepositoryRecord};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Executor;

#[tokio::test]
async fn forward_migration_0001_to_0002_to_0003_normalizes_subscriptions_and_preserves_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-0001-0002.db");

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
    let sql_0002 = include_str!("../migrations/0002_github_pr_commits_and_diffs.sql");
    raw_pool.execute(sql_0001).await.expect("apply 0001");
    raw_pool.execute(sql_0002).await.expect("apply 0002");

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

    for version in [1i64, 2i64] {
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
            local_git_path: None,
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
            local_git_path: None,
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
            id: "item-gh".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::Authored,
            title: "Legacy PR".to_owned(),
            author_name: "Jane Doe".to_owned(),
            author_email: None,
            latest_revision: "sha7".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Archived,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");

    sqlx::query(
        r#"
        INSERT INTO pr_records (
          item_id, pr_number, base_ref, base_sha, head_ref, head_sha,
          mergeable_state, ci_summary, body_markdown, updated_at
        ) VALUES ('item-gh', 7, 'main', 'base7', 'h', 'sha7', 'MERGEABLE', 'passed', 'body', 100)
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("pr_record");

    // Seed duplicate legacy + canonical subscriptions on same (repo_id, kind, query):
    // - On repo-ml: disabled legacy vs enabled canonical with later updated_at.
    // - On repo-gh: disabled legacy WITH last_synced_at=100, updated_at=101 vs
    //   enabled canonical WITH last_synced_at=NULL, updated_at=200.
    // Survivor MUST remain enabled AND preserve MAX(last_synced_at)=100 and MAX(updated_at)=200.
    sqlx::query(
        r#"
        INSERT INTO subscriptions (id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at)
        VALUES
          ('sub-ml-old', 'repo-ml', 'lei', 's:tlbflush', 1, 100, 100, 100),
          ('sub-ml-new', 'repo-ml', 'lei_query', 's:tlbflush', 1, 200, 100, 200),
          ('sub-gh-dis', 'repo-gh', 'github_pr', 'is:pr', 0, 100, 100, 101),
          ('sub-gh-ena', 'repo-gh', 'github_pr_query', 'is:pr', 1, NULL, 100, 200)
        "#,
    )
    .execute(&mut *tx)
    .await
    .expect("legacy subs");

    tx.commit().await.expect("commit raw tx");
    raw_pool.close().await;

    // Upgrade via Database::open -> runs migration 0003.
    let db = Database::open(&db_path).await.expect("upgrade to 0003");

    let pr = db
        .get_pr_record("item-gh")
        .await
        .expect("get pr")
        .expect("present");
    assert_eq!(pr.author_login, "");

    let subs = db.list_all_subscriptions().await.expect("subs");
    assert_eq!(subs.len(), 2);
    let ml_sub = subs.iter().find(|s| s.repo_id == "repo-ml").expect("ml");
    assert_eq!(ml_sub.id, "sub-ml-new");
    assert_eq!(ml_sub.kind, "lei_query");
    assert_eq!(ml_sub.last_synced_at, Some(200));

    let gh_sub = subs.iter().find(|s| s.repo_id == "repo-gh").expect("gh");
    assert_eq!(gh_sub.id, "sub-gh-ena");
    assert_eq!(gh_sub.kind, "github_pr_query");
    assert!(gh_sub.enabled, "survivor must remain enabled");
    assert_eq!(
        gh_sub.last_synced_at,
        Some(100),
        "survivor must preserve merged last_synced_at"
    );
    assert_eq!(gh_sub.updated_at, 200);

    // Unique index prevents duplicate (repo_id, kind, query).
    let mut tx2 = db.begin().await.expect("begin tx2");
    let dup = coranto_db::inbox::insert_subscription_tx(
        &mut tx2,
        &coranto_db::SubscriptionRecord {
            id: "sub-dup".to_owned(),
            repo_id: "repo-ml".to_owned(),
            kind: "lei_query".to_owned(),
            query: "s:tlbflush".to_owned(),
            enabled: true,
            last_synced_at: None,
            created_at: 300,
            updated_at: 300,
        },
    )
    .await;
    assert!(dup.expect_err("duplicate must fail").is_unique_violation());

    // Partial unique index trigger enforces case-insensitive GitHub slug uniqueness.
    let dup_repo = coranto_db::inbox::insert_repository_tx(
        &mut tx2,
        &RepositoryRecord {
            id: "repo-gh-dup".to_owned(),
            slug: "LLVM/LLVM-PROJECT".to_owned(),
            display_name: "LLVM Dup".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 300,
            updated_at: 300,
        },
    )
    .await;
    assert!(dup_repo
        .expect_err("case-insensitive duplicate github slug must fail")
        .is_unique_violation());
    tx2.rollback().await.expect("rollback");

    db.close().await;
}

#[tokio::test]
async fn migration_0003_preserves_preexisting_mixed_case_github_repos_and_blocks_new_dups() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-case-repos.db");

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
    for version in [1i64, 2i64] {
        let m = sqlx::migrate!("./migrations")
            .iter()
            .find(|m| m.version == version)
            .expect("migration")
            .clone();
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?1, ?2, 1, ?3, 1)",
        )
        .bind(m.version)
        .bind(&*m.description)
        .bind(&*m.checksum)
        .execute(&raw_pool)
        .await
        .expect("seed migration");
    }

    let mut tx = raw_pool.begin().await.expect("begin raw");
    for (id, slug, item_id) in [
        ("repo-upper", "Org/Repo", "item-upper"),
        ("repo-lower", "org/repo", "item-lower"),
    ] {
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
        .expect("insert legacy repo");
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: item_id.to_owned(),
                repo_id: id.to_owned(),
                protocol: ProtocolKind::GithubPr,
                external_id: "pr:1".to_owned(),
                role: ItemRole::ToReview,
                title: format!("PR in {slug}"),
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
        .expect("insert legacy item");
    }
    tx.commit().await.expect("commit raw");
    raw_pool.close().await;

    // Upgrade MUST succeed and preserve BOTH legacy repos and their items.
    let db = Database::open(&db_path).await.expect("upgrade to 0003");
    let repos = db.list_repositories().await.expect("repos");
    assert_eq!(repos.len(), 2);
    assert!(db.get_item("item-upper").await.expect("upper").is_some());
    assert!(db.get_item("item-lower").await.expect("lower").is_some());

    // Inserting a new conflicting mixed-case GitHub slug MUST fail with unique violation.
    let mut tx2 = db.begin().await.expect("begin tx2");
    let ins_err = coranto_db::inbox::insert_repository_tx(
        &mut tx2,
        &RepositoryRecord {
            id: "repo-third".to_owned(),
            slug: "ORG/REPO".to_owned(),
            display_name: "Third".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: None,
            created_at: 200,
            updated_at: 200,
        },
    )
    .await;
    assert!(ins_err
        .expect_err("new duplicate slug must fail")
        .is_unique_violation());

    // Updating another repo's slug/protocol to collide MUST also fail with unique violation.
    coranto_db::inbox::insert_repository_tx(
        &mut tx2,
        &RepositoryRecord {
            id: "repo-other".to_owned(),
            slug: "other/repo".to_owned(),
            display_name: "Other".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 200,
            updated_at: 200,
        },
    )
    .await
    .expect("insert other");
    let upd_err = sqlx::query(
        "UPDATE repositories SET protocol = 'github_pr', slug = 'org/repo' WHERE id = 'repo-other'",
    )
    .execute(&mut *tx2)
    .await
    .map_err(coranto_db::DbError::from);
    assert!(upd_err
        .expect_err("conflicting update must fail")
        .is_unique_violation());
    tx2.rollback().await.expect("rollback");

    db.close().await;
}
