use coranto_core::{AuditEventKind, ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{
    append_audit_log_tx, delete_item_tx, set_file_viewed_tx, upsert_draft_tx, upsert_item_tx,
    upsert_mail_message_tx, upsert_pr_check_tx, upsert_pr_comment_tx, upsert_pr_record_tx,
    upsert_repository_tx, upsert_subscription_tx,
};
use coranto_db::{
    sha256_hex, Database, DbError, DraftRecord, FileViewedStateRecord, ItemRecord,
    MailMessageRecord, NewAuditLogEntry, PrCheckRecord, PrCommentRecord, PrRecord,
    RepositoryRecord, SubscriptionRecord,
};

fn sample_repo(
    id: &str,
    slug: &str,
    protocol: ProtocolKind,
    pinned_slot: Option<i64>,
) -> RepositoryRecord {
    RepositoryRecord {
        id: id.to_owned(),
        slug: slug.to_owned(),
        display_name: slug.to_owned(),
        protocol,
        local_git_path: Some(format!("/tmp/{slug}")),
        pinned_slot,
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
    }
}

fn sample_item(
    id: &str,
    repo_id: &str,
    protocol: ProtocolKind,
    external_id: &str,
    title: &str,
) -> ItemRecord {
    ItemRecord {
        id: id.to_owned(),
        repo_id: repo_id.to_owned(),
        protocol,
        external_id: external_id.to_owned(),
        role: ItemRole::ToReview,
        title: title.to_owned(),
        author_name: "Ada Lovelace".to_owned(),
        author_email: Some("ada@example.org".to_owned()),
        latest_revision: "v1".to_owned(),
        status: "open".to_owned(),
        triage_state: TriageState::Inbox,
        snooze_until: None,
        created_at: 1_700_000_001,
        updated_at: 1_700_000_002,
    }
}

#[tokio::test]
async fn opens_with_wal_foreign_keys_and_private_parent_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_dir = dir.path().join("private");
    let db_path = db_dir.join("coranto.db");

    let db = Database::open(&db_path).await.expect("open db");
    assert_eq!(db.journal_mode().await.expect("journal_mode"), "wal");
    assert!(db.foreign_keys_enabled().await.expect("foreign_keys"));
    assert!(db
        .recursive_triggers_enabled()
        .await
        .expect("recursive_triggers"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&db_dir)
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "database parent dir must be created with 0700");
    }

    db.close().await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let symlink_path = dir.path().join("symlink.db");
        std::os::unix::fs::symlink(&db_path, &symlink_path).expect("create symlink");
        let err = Database::open(&symlink_path)
            .await
            .expect_err("symlink db path must be refused");
        assert!(matches!(err, DbError::InvalidConfig(_)));

        // Direct symlinked database parent directory must be refused.
        let real_parent = dir.path().join("real-parent");
        std::fs::create_dir_all(&real_parent).expect("real parent");
        let symlink_parent = dir.path().join("link-parent");
        std::os::unix::fs::symlink(&real_parent, &symlink_parent).expect("link parent");
        let err = Database::open(&symlink_parent.join("coranto.db"))
            .await
            .expect_err("symlink direct parent must be refused");
        assert!(matches!(err, DbError::InvalidConfig(_)));
        let err = Database::open_private(&symlink_parent.join("coranto.db"))
            .await
            .expect_err("open_private must refuse symlink direct parent");
        assert!(matches!(err, DbError::InvalidConfig(_)));

        // Symlinked WAL/SHM sidecar files must be refused.
        for suffix in ["-wal", "-shm"] {
            let sidecar_dir = dir.path().join(format!("sidecar{suffix}"));
            std::fs::create_dir_all(&sidecar_dir).expect("sidecar dir");
            let sidecar_db = sidecar_dir.join("coranto.db");
            let target = dir.path().join(format!("target{suffix}"));
            std::fs::write(&target, b"").expect("write target");
            std::os::unix::fs::symlink(&target, sidecar_dir.join(format!("coranto.db{suffix}")))
                .expect("symlink sidecar");
            let err = Database::open(&sidecar_db)
                .await
                .expect_err("symlink sidecar must be refused");
            assert!(
                matches!(err, DbError::InvalidConfig(_)),
                "expected InvalidConfig for {suffix} symlink, got {err:?}"
            );
        }

        // Upstream OS/home symlink ancestors (e.g. macOS `/tmp -> /private/tmp`
        // or Linux `/home -> /var/home`) must be allowed for both open and open_private.
        let real_home = dir.path().join("var-home").join("user");
        std::fs::create_dir_all(&real_home).expect("real home");
        let symlink_home = dir.path().join("home-link");
        std::os::unix::fs::symlink(&real_home, &symlink_home).expect("symlink home");

        let nested_under_symlink = symlink_home.join("state").join("coranto.db");
        let db = Database::open(&nested_under_symlink)
            .await
            .expect("open must allow upstream symlink ancestor");
        assert_eq!(db.journal_mode().await.expect("journal_mode"), "wal");
        assert_eq!(
            std::fs::metadata(real_home.join("state"))
                .expect("state meta")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        db.close().await;

        let private_under_symlink = symlink_home.join(".coranto").join("coranto.db");
        let db = Database::open_private(&private_under_symlink)
            .await
            .expect("open_private must allow upstream symlink ancestor");
        assert_eq!(
            std::fs::metadata(real_home.join(".coranto"))
                .expect("private meta")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        db.close().await;

        // Re-opening when Coranto's dir already exists with 0755 under a symlinked
        // home must still tighten permissions to 0700.
        std::fs::set_permissions(
            real_home.join(".coranto"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("chmod 0755");
        let db = Database::open_private(&private_under_symlink)
            .await
            .expect("reopen open_private under symlink home");
        assert_eq!(
            std::fs::metadata(real_home.join(".coranto"))
                .expect("tightened private meta")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        db.close().await;

        // A symlinked `.coranto` inside a symlinked home must still be rejected.
        let evil_dir = dir.path().join("evil-dir");
        std::fs::create_dir_all(&evil_dir).expect("evil dir");
        std::os::unix::fs::symlink(&evil_dir, real_home.join(".coranto-link"))
            .expect("symlink .coranto-link");
        let err = Database::open_private(&symlink_home.join(".coranto-link").join("coranto.db"))
            .await
            .expect_err("symlinked state dir under symlink home must be refused");
        assert!(matches!(err, DbError::InvalidConfig(_)));

        // Dangling upstream symlink ancestor must be rejected.
        let dangling_home = dir.path().join("dangling-home");
        std::os::unix::fs::symlink(dir.path().join("does-not-exist"), &dangling_home)
            .expect("dangling symlink");
        let err = Database::open(&dangling_home.join(".coranto").join("coranto.db"))
            .await
            .expect_err("dangling upstream symlink must be refused");
        assert!(matches!(err, DbError::InvalidConfig(_)));

        // Default private directory with pre-existing 0755 permissions must be tightened to 0700.
        let loose_dir = dir.path().join("loose-private");
        std::fs::create_dir_all(&loose_dir).expect("create loose dir");
        std::fs::set_permissions(&loose_dir, std::fs::Permissions::from_mode(0o755))
            .expect("chmod 0755");
        let loose_db = Database::open_private(&loose_dir.join("coranto.db"))
            .await
            .expect("open_private tightens 0755");
        let tightened_mode = std::fs::metadata(&loose_dir)
            .expect("loose dir meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            tightened_mode, 0o700,
            "open_private must tighten 0755 -> 0700"
        );
        loose_db.close().await;
    }
}

#[tokio::test]
async fn forward_migrations_are_idempotent_and_preserve_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto.db");

    let db = Database::open(&db_path).await.expect("open db");
    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("repo-ml", "linux-riscv", ProtocolKind::MailingList, Some(0)),
    )
    .await
    .expect("repo");
    upsert_subscription_tx(
        &mut tx,
        &SubscriptionRecord {
            id: "sub-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            kind: "lei".to_owned(),
            query: "l:linux-riscv".to_owned(),
            enabled: true,
            last_synced_at: Some(1_700_000_010),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_010,
        },
    )
    .await
    .expect("sub");
    upsert_item_tx(
        &mut tx,
        &sample_item(
            "item-1",
            "repo-ml",
            ProtocolKind::MailingList,
            "msg-root-1",
            "[PATCH] riscv: fix irq",
        ),
    )
    .await
    .expect("item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "mail-1".to_owned(),
            item_id: "item-1".to_owned(),
            message_id: "<msg-1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(1),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Ada Lovelace".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            to_json: "[\"list@example.org\"]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH] riscv: fix irq".to_owned(),
            body_text: "Fix spurious interrupt handling.".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 1_700_000_005,
            created_at: 1_700_000_005,
        },
    )
    .await
    .expect("mail");
    set_file_viewed_tx(
        &mut tx,
        &FileViewedStateRecord {
            item_id: "item-1".to_owned(),
            revision: "v1".to_owned(),
            file_path: "arch/riscv/kernel/irq.c".to_owned(),
            viewed: true,
            updated_at: 1_700_000_006,
        },
    )
    .await
    .expect("viewed");
    upsert_draft_tx(
        &mut tx,
        &DraftRecord {
            id: "draft-1".to_owned(),
            item_id: "item-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v1".to_owned()),
            target_message_id: Some("<msg-1@example.org>".to_owned()),
            reply_to_addr: Some("ada@example.org".to_owned()),
            subject: Some("Re: [PATCH] riscv: fix irq".to_owned()),
            to_json: "[\"ada@example.org\"]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Looks good to me.".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: true,
            trailers_json: "[]".to_owned(),
            updated_at: 1_700_000_007,
        },
    )
    .await
    .expect("draft");
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 1_700_000_007,
            actor: "human".to_owned(),
            event_type: AuditEventKind::HumanDraftEdit,
            item_id: Some("item-1".to_owned()),
            payload_json: "{\"body\":\"Looks good to me.\"}".to_owned(),
        },
    )
    .await
    .expect("audit");
    tx.commit().await.expect("commit");
    db.close().await;

    // Re-open database and run migrations again explicitly.
    let reopened = Database::open(&db_path).await.expect("reopen db");
    reopened.run_migrations().await.expect("idempotent migrate");

    assert_eq!(reopened.list_repositories().await.expect("repos").len(), 1);
    assert_eq!(
        reopened
            .list_subscriptions("repo-ml")
            .await
            .expect("subs")
            .len(),
        1
    );
    assert!(reopened.get_item("item-1").await.expect("item").is_some());
    assert_eq!(
        reopened
            .list_mail_messages("item-1")
            .await
            .expect("mails")
            .len(),
        1
    );
    assert_eq!(
        reopened
            .list_file_viewed_states("item-1", "v1")
            .await
            .expect("viewed")
            .len(),
        1
    );
    assert!(reopened
        .get_draft("draft-1")
        .await
        .expect("draft")
        .is_some());
    assert_eq!(reopened.list_audit_logs().await.expect("audits").len(), 1);
    reopened.close().await;
}

#[tokio::test]
async fn multi_step_transaction_rolls_back_atomically_on_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let mut setup_tx = db.begin().await.expect("begin setup");
    upsert_repository_tx(
        &mut setup_tx,
        &sample_repo("repo-1", "qemu", ProtocolKind::MailingList, None),
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut setup_tx,
        &sample_item(
            "existing-item",
            "repo-1",
            ProtocolKind::MailingList,
            "dup-ext",
            "Existing",
        ),
    )
    .await
    .expect("existing item");
    setup_tx.commit().await.expect("commit setup");

    // Transaction writes item + mail + draft + audit_log, then violates UNIQUE(repo_id, external_id).
    let mut tx = db.begin().await.expect("begin failing tx");
    upsert_item_tx(
        &mut tx,
        &sample_item(
            "rollback-item",
            "repo-1",
            ProtocolKind::MailingList,
            "unique-ext",
            "RollbackMe",
        ),
    )
    .await
    .expect("insert item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "rollback-mail".to_owned(),
            item_id: "rollback-item".to_owned(),
            message_id: "<rb@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: None,
            patch_index: None,
            patch_total: None,
            from_name: "Bob".to_owned(),
            from_addr: "bob@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "RollbackSubject".to_owned(),
            body_text: "RollbackBody".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 1_700_000_010,
            created_at: 1_700_000_010,
        },
    )
    .await
    .expect("insert mail");
    upsert_draft_tx(
        &mut tx,
        &DraftRecord {
            id: "rollback-draft".to_owned(),
            item_id: "rollback-item".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: None,
            target_message_id: None,
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 1_700_000_010,
        },
    )
    .await
    .expect("insert draft");
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: 1_700_000_010,
            actor: "human".to_owned(),
            event_type: AuditEventKind::HumanDraftEdit,
            item_id: Some("rollback-item".to_owned()),
            payload_json: "{\"draft\":\"rollback\"}".to_owned(),
        },
    )
    .await
    .expect("insert audit");

    let conflict = upsert_item_tx(
        &mut tx,
        &sample_item(
            "conflicting-item",
            "repo-1",
            ProtocolKind::MailingList,
            "dup-ext",
            "Conflict",
        ),
    )
    .await;
    assert!(
        conflict.is_err(),
        "duplicate (repo_id, external_id) must fail"
    );
    tx.rollback().await.expect("rollback");

    assert!(db.get_item("rollback-item").await.expect("get").is_none());
    assert!(db
        .list_mail_messages("rollback-item")
        .await
        .expect("mails")
        .is_empty());
    assert!(db
        .get_draft("rollback-draft")
        .await
        .expect("draft")
        .is_none());
    assert!(db.list_audit_logs().await.expect("audit").is_empty());
    assert!(db.search("RollbackBody", 10).await.expect("fts").is_empty());
    db.close().await;
}

#[tokio::test]
async fn enforces_foreign_keys_and_pinned_slot_uniqueness() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    // FK violation: nonexistent repo_id.
    let mut tx = db.begin().await.expect("begin");
    let fk_err = upsert_item_tx(
        &mut tx,
        &sample_item(
            "orphan",
            "missing-repo",
            ProtocolKind::GithubPr,
            "pr-1",
            "Orphan",
        ),
    )
    .await;
    assert!(fk_err.is_err(), "foreign key must reject missing repo");
    tx.rollback().await.expect("rollback");

    // Pinned slot uniqueness.
    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("r1", "linux", ProtocolKind::MailingList, Some(0)),
    )
    .await
    .expect("r1");
    let slot_err = upsert_repository_tx(
        &mut tx,
        &sample_repo("r2", "llvm", ProtocolKind::GithubPr, Some(0)),
    )
    .await;
    assert!(slot_err.is_err(), "duplicate pinned_slot must be rejected");
    tx.rollback().await.expect("rollback");
    db.close().await;
}

#[tokio::test]
async fn audit_log_is_immutable_and_supports_on_delete_set_null() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("repo-pr", "llvm", ProtocolKind::GithubPr, Some(1)),
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &sample_item(
            "item-pr",
            "repo-pr",
            ProtocolKind::GithubPr,
            "pr-99",
            "Fix codegen",
        ),
    )
    .await
    .expect("item");
    tx.commit().await.expect("commit");

    let payload = "{\"decision\":\"comment\",\"body\":\"LGTM\"}";
    let audit_id = db
        .save_draft_with_audit(
            &DraftRecord {
                id: "draft-pr".to_owned(),
                item_id: "item-pr".to_owned(),
                protocol: ProtocolKind::GithubPr,
                draft_kind: coranto_db::DraftKind::Reply,
                target_revision: Some("abc123".to_owned()),
                target_message_id: None,
                reply_to_addr: None,
                subject: None,
                to_json: "[]".to_owned(),
                cc_json: "[]".to_owned(),
                review_decision: Some("comment".to_owned()),
                body_text: "LGTM".to_owned(),
                inline_comments_json: "[]".to_owned(),
                trim_context: false,
                trailers_json: "[]".to_owned(),
                updated_at: 1_700_000_020,
            },
            "human",
            payload,
        )
        .await
        .expect("save_draft_with_audit");

    let audits = db.list_audit_logs().await.expect("list audits");
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].id, audit_id);
    assert_eq!(audits[0].payload_sha256, sha256_hex(payload));
    assert_eq!(audits[0].item_id.as_deref(), Some("item-pr"));

    // Direct UPDATE on payload must fail.
    let update_payload =
        sqlx::query("UPDATE audit_log SET payload_json = 'tampered' WHERE id = ?1")
            .bind(audit_id)
            .execute(db.pool())
            .await;
    assert!(
        update_payload.is_err(),
        "UPDATE payload_json must be aborted"
    );

    // Manual UPDATE clearing item_id while item still exists must fail.
    let update_item = sqlx::query("UPDATE audit_log SET item_id = NULL WHERE id = ?1")
        .bind(audit_id)
        .execute(db.pool())
        .await;
    assert!(
        update_item.is_err(),
        "manual item_id nullification while item exists must be aborted"
    );

    // Direct DELETE must fail.
    let delete_res = sqlx::query("DELETE FROM audit_log WHERE id = ?1")
        .bind(audit_id)
        .execute(db.pool())
        .await;
    assert!(delete_res.is_err(), "DELETE on audit_log must be aborted");

    // INSERT OR REPLACE targeting an existing audit_log id must fail and preserve original row.
    let replace_res = sqlx::query(
        r#"
        INSERT OR REPLACE INTO audit_log (id, created_at, actor, event_type, item_id, payload_sha256, payload_json)
        VALUES (?1, 1, 'attacker', 'human_draft_edit', NULL, 'deadbeef', '{"tampered":true}')
        "#,
    )
    .bind(audit_id)
    .execute(db.pool())
    .await;
    assert!(
        replace_res.is_err(),
        "INSERT OR REPLACE on existing audit_log id must be aborted"
    );
    let audits_still_intact = db.list_audit_logs().await.expect("list audits intact");
    assert_eq!(audits_still_intact.len(), 1);
    assert_eq!(audits_still_intact[0].payload_json, payload);
    assert_eq!(audits_still_intact[0].actor, "human");

    // Deleting parent item executes ON DELETE SET NULL and preserves audit record.
    let mut del_tx = db.begin().await.expect("begin delete");
    delete_item_tx(&mut del_tx, "item-pr")
        .await
        .expect("delete item");
    del_tx.commit().await.expect("commit delete");

    let audits_after = db
        .list_audit_logs()
        .await
        .expect("list audits after delete");
    assert_eq!(audits_after.len(), 1);
    assert_eq!(audits_after[0].item_id, None);
    assert_eq!(audits_after[0].payload_json, payload);
    assert_eq!(audits_after[0].payload_sha256, sha256_hex(payload));
    db.close().await;
}

#[tokio::test]
async fn fts5_cross_protocol_search_ranking_sync_and_safe_queries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("r-ml", "linux", ProtocolKind::MailingList, Some(0)),
    )
    .await
    .expect("repo ml");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("r-gh", "zephyr", ProtocolKind::GithubPr, Some(1)),
    )
    .await
    .expect("repo gh");

    // Mailing List item with keyword in title (higher bm25 weight).
    upsert_item_tx(
        &mut tx,
        &sample_item(
            "ml-item",
            "r-ml",
            ProtocolKind::MailingList,
            "ml-1",
            "hartid barrier cleanup",
        ),
    )
    .await
    .expect("ml item");
    upsert_mail_message_tx(
        &mut tx,
        &MailMessageRecord {
            id: "ml-msg-1".to_owned(),
            item_id: "ml-item".to_owned(),
            message_id: "<ml-1@example.org>".to_owned(),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: Some(2),
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Palmer".to_owned(),
            from_addr: "palmer@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "hartid synchronization".to_owned(),
            body_text: "Contains oldtoken and hartid details in patch body.".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 1_700_000_100,
            created_at: 1_700_000_100,
        },
    )
    .await
    .expect("ml msg");

    // GitHub PR item with keyword only in comment body (lower bm25 weight than title).
    upsert_item_tx(
        &mut tx,
        &sample_item(
            "pr-item",
            "r-gh",
            ProtocolKind::GithubPr,
            "pr-10",
            "Timer refactor",
        ),
    )
    .await
    .expect("pr item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "pr-item".to_owned(),
            pr_number: 10,
            author_login: "ada".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "basebeef".to_owned(),
            head_ref: "fix/timer".to_owned(),
            head_sha: "deadbeef".to_owned(),
            mergeable_state: Some("clean".to_owned()),
            ci_summary: Some("passed".to_owned()),
            body_markdown: "Refactors timer registration path for drivers/riscv/cpu.c:42."
                .to_owned(),
            updated_at: 1_700_000_101,
            is_draft: false,
            mergeable: None,
            review_decision: None,
            additions: 0,
            deletions: 0,
            labels_json: "[]".to_owned(),
            approval_count: 0,
            review_requested_for_me: false,
        },
    )
    .await
    .expect("pr record");
    upsert_pr_comment_tx(
        &mut tx,
        &PrCommentRecord {
            id: "pr-c-1".to_owned(),
            item_id: "pr-item".to_owned(),
            external_comment_id: "c-1".to_owned(),
            thread_id: Some("t-1".to_owned()),
            in_reply_to_id: None,
            author_login: "reviewer".to_owned(),
            file_path: Some("drivers/riscv/cpu.c".to_owned()),
            diff_side: Some("RIGHT".to_owned()),
            start_line: Some(42),
            end_line: Some(42),
            body_markdown: "Please check hartid ordering on secondary boot.".to_owned(),
            is_resolved: false,
            is_outdated: false,
            created_at: 1_700_000_102,
            updated_at: 1_700_000_102,
        },
    )
    .await
    .expect("pr comment");
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-1".to_owned(),
            item_id: "pr-item".to_owned(),
            external_check_id: "gh-chk-1".to_owned(),
            name: "twister".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("success".to_owned()),
            details_url: None,
            updated_at: 1_700_000_103,
        },
    )
    .await
    .expect("pr check");
    tx.commit().await.expect("commit");

    // Cross-protocol search returns both protocols with title match ranked first.
    let hits = db.search("hartid", 20).await.expect("search hartid");
    assert!(
        hits.iter().any(|h| h.protocol == ProtocolKind::MailingList),
        "expected mailing_list hit in {hits:?}"
    );
    assert!(
        hits.iter().any(|h| h.protocol == ProtocolKind::GithubPr),
        "expected github_pr hit in {hits:?}"
    );
    assert_eq!(hits[0].source_kind, "item");
    assert_eq!(hits[0].item_id, "ml-item");
    assert!(
        hits[0].score <= hits[hits.len() - 1].score,
        "bm25 scores should be ordered ascending (most relevant first)"
    );

    // Update sync: oldtoken disappears, newtoken appears.
    assert_eq!(db.search("oldtoken", 10).await.expect("oldtoken").len(), 1);
    sqlx::query(
        "UPDATE mail_messages SET body_text = 'Updated to newtoken content.' WHERE id = 'ml-msg-1'",
    )
    .execute(db.pool())
    .await
    .expect("update mail");
    assert!(db
        .search("oldtoken", 10)
        .await
        .expect("oldtoken gone")
        .is_empty());
    assert_eq!(db.search("newtoken", 10).await.expect("newtoken").len(), 1);

    // Renaming a PR's items.title without modifying pr_records must remove the old
    // title token from FTS5 and leave other PRs unaffected.
    let mut rename_tx = db.begin().await.expect("begin rename");
    upsert_item_tx(
        &mut rename_tx,
        &sample_item(
            "pr-item-other",
            "r-gh",
            ProtocolKind::GithubPr,
            "pr-11",
            "Oldprtitle sibling",
        ),
    )
    .await
    .expect("other pr");
    upsert_item_tx(
        &mut rename_tx,
        &sample_item(
            "pr-item",
            "r-gh",
            ProtocolKind::GithubPr,
            "pr-10",
            "Oldprtitle original",
        ),
    )
    .await
    .expect("rename old");
    upsert_item_tx(
        &mut rename_tx,
        &sample_item(
            "pr-item",
            "r-gh",
            ProtocolKind::GithubPr,
            "pr-10",
            "Newprtitle updated",
        ),
    )
    .await
    .expect("rename new");
    rename_tx.commit().await.expect("commit rename");

    let old_hits = db.search("Oldprtitle", 10).await.expect("search old title");
    assert_eq!(
        old_hits.len(),
        1,
        "only sibling PR should match Oldprtitle: {old_hits:?}"
    );
    assert_eq!(old_hits[0].item_id, "pr-item-other");
    assert!(
        db.search("refactor", 10)
            .await
            .expect("search initial title")
            .is_empty(),
        "initial title token from pr_record creation must not linger after rename"
    );
    let new_hits = db.search("Newprtitle", 10).await.expect("search new title");
    assert_eq!(new_hits.len(), 1);
    assert_eq!(new_hits[0].item_id, "pr-item");

    // Special / adversarial queries (including embedded NUL) never error or panic.
    for tricky in [
        "",
        "   ",
        "\"unclosed",
        "AND OR NOT",
        "***",
        "foo:bar^2",
        "()[]{}",
        "drivers/riscv/cpu.c:42",
        "a\0b",
        "\0",
        "old\0new",
    ] {
        let res = db.search(tricky, 10).await;
        assert!(res.is_ok(), "query `{tricky:?}` must not fail: {res:?}");
    }
    assert!(
        !db.search("drivers/riscv/cpu.c:42", 10)
            .await
            .expect("path query")
            .is_empty(),
        "path:line phrase should match pr_record body"
    );

    // Title and author matches must return highlighted non-empty snippets (#136).
    let title_hits = db.search("timer", 10).await.expect("title query");
    let title_hit = title_hits
        .iter()
        .find(|h| h.item_id == "pr-item")
        .expect("title hit for pr-item");
    assert!(
        !title_hit.snippet.is_empty() && title_hit.snippet.contains('['),
        "expected highlighted title snippet, got {:?}",
        title_hit.snippet
    );

    let author_hits = db.search("palmer", 10).await.expect("author query");
    let author_hit = author_hits
        .iter()
        .find(|h| h.item_id == "ml-item")
        .expect("author hit for ml-item");
    assert!(
        !author_hit.snippet.is_empty() && author_hit.snippet.contains('['),
        "expected highlighted author snippet, got {:?}",
        author_hit.snippet
    );

    // Delete item cleans up ALL child FTS rows (no orphans even with default recursive_triggers=OFF).
    let mut del_tx = db.begin().await.expect("begin del");
    delete_item_tx(&mut del_tx, "pr-item")
        .await
        .expect("delete pr item");
    del_tx.commit().await.expect("commit del");

    let orphan_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM search_index_fts WHERE item_id = 'pr-item'")
            .fetch_one(db.pool())
            .await
            .expect("count orphans");
    assert_eq!(
        orphan_count, 0,
        "deleted item must leave zero FTS orphan rows"
    );
    db.close().await;
}

#[tokio::test]
async fn migration_0013_pr_inbox_metadata_backfills_and_queries_checks() {
    use coranto_core::{InboxTriageFilter, InboxView, PrChecksState};
    use coranto_db::InboxQueryParams;

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("mig0013.db");
    let db = Database::open(&db_path).await.expect("open db");

    // Verify all 0013 columns exist on pr_records.
    let col_rows: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('pr_records')")
            .fetch_all(db.pool())
            .await
            .expect("pragma_table_info");
    let col_names: Vec<&str> = col_rows.iter().map(|(n,)| n.as_str()).collect();
    for expected in [
        "is_draft",
        "mergeable",
        "review_decision",
        "additions",
        "deletions",
        "labels_json",
        "approval_count",
        "review_requested_for_me",
    ] {
        assert!(
            col_names.contains(&expected),
            "missing column `{expected}` on pr_records: {col_names:?}"
        );
    }

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("r-gh", "org/repo", ProtocolKind::GithubPr, Some(0)),
    )
    .await
    .expect("gh repo");
    upsert_repository_tx(
        &mut tx,
        &sample_repo("r-ml", "linux-riscv", ProtocolKind::MailingList, Some(1)),
    )
    .await
    .expect("ml repo");

    // Rich PR item with draft=false, conflict, labels, diff stats, approvals, review request, and mixed checks.
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "pr-rich".to_owned(),
            repo_id: "r-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:70".to_owned(),
            role: ItemRole::ToReview,
            title: "Auto populate PR queues".to_owned(),
            author_name: "Ada".to_owned(),
            author_email: None,
            latest_revision: "abcdef123456".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 200,
        },
    )
    .await
    .expect("pr item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "pr-rich".to_owned(),
            pr_number: 70,
            author_login: "ada".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "base70".to_owned(),
            head_ref: "feat/auto-queues".to_owned(),
            head_sha: "abcdef123456".to_owned(),
            mergeable_state: Some("CONFLICTING".to_owned()),
            ci_summary: Some("failed (1 failed, 1 passed, 0 pending)".to_owned()),
            body_markdown: "body".to_owned(),
            updated_at: 200,
            is_draft: true,
            mergeable: Some("CONFLICTING".to_owned()),
            review_decision: Some("CHANGES_REQUESTED".to_owned()),
            additions: 142,
            deletions: 37,
            labels_json: r#"["enhancement","ux"]"#.to_owned(),
            approval_count: 2,
            review_requested_for_me: true,
        },
    )
    .await
    .expect("pr rec");
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-1".to_owned(),
            item_id: "pr-rich".to_owned(),
            external_check_id: "CR_1".to_owned(),
            name: "clippy".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("success".to_owned()),
            details_url: None,
            updated_at: 200,
        },
    )
    .await
    .expect("chk 1");
    upsert_pr_check_tx(
        &mut tx,
        &PrCheckRecord {
            id: "chk-2".to_owned(),
            item_id: "pr-rich".to_owned(),
            external_check_id: "CR_2".to_owned(),
            name: "test".to_owned(),
            status: "completed".to_owned(),
            conclusion: Some("failure".to_owned()),
            details_url: None,
            updated_at: 201,
        },
    )
    .await
    .expect("chk 2");

    // Mailing list item must have None for all PR-specific metadata fields.
    upsert_item_tx(
        &mut tx,
        &sample_item(
            "ml-clean",
            "r-ml",
            ProtocolKind::MailingList,
            "series:clean",
            "riscv: clean series",
        ),
    )
    .await
    .expect("ml item");
    tx.commit().await.expect("commit");

    let (rows, total) = db
        .query_inbox(&InboxQueryParams {
            filters: Default::default(),
            view: InboxView::All,
            repo_id: None,
            triage: InboxTriageFilter::Active,
            q: None,
            limit: 10,
            offset: 0,
            now_unix_secs: 300,
        })
        .await
        .expect("query inbox");
    assert_eq!(total, 2);

    let pr_row = rows.iter().find(|r| r.id == "pr-rich").expect("pr row");
    assert_eq!(pr_row.pr_number, Some(70));
    assert_eq!(pr_row.is_draft, Some(true));
    assert_eq!(pr_row.has_conflicts, Some(true));
    assert_eq!(pr_row.review_decision.as_deref(), Some("CHANGES_REQUESTED"));
    assert_eq!(
        pr_row.labels_json.as_deref(),
        Some(r#"["enhancement","ux"]"#)
    );
    assert_eq!(pr_row.additions, Some(142));
    assert_eq!(pr_row.deletions, Some(37));
    assert_eq!(pr_row.checks_state, Some(PrChecksState::Failing));
    assert_eq!(pr_row.checks_passed, Some(1));
    assert_eq!(pr_row.checks_total, Some(2));
    assert_eq!(pr_row.approval_count, Some(2));
    assert_eq!(pr_row.review_requested_for_me, Some(true));

    let ml_row = rows.iter().find(|r| r.id == "ml-clean").expect("ml row");
    assert_eq!(ml_row.pr_number, None);
    assert_eq!(ml_row.is_draft, None);
    assert_eq!(ml_row.has_conflicts, None);
    assert_eq!(ml_row.review_decision, None);
    assert_eq!(ml_row.labels_json, None);
    assert_eq!(ml_row.additions, None);
    assert_eq!(ml_row.deletions, None);
    assert_eq!(ml_row.checks_state, None);
    assert_eq!(ml_row.checks_passed, None);
    assert_eq!(ml_row.checks_total, None);
    assert_eq!(ml_row.approval_count, None);
    assert_eq!(ml_row.review_requested_for_me, None);

    // Running migrations a second time must be idempotent and preserve data.
    db.run_migrations().await.expect("rerun migrations");
    let rec = db
        .get_pr_record("pr-rich")
        .await
        .expect("get pr")
        .expect("some pr");
    assert_eq!(rec.additions, 142);
    assert_eq!(rec.approval_count, 2);
    assert!(rec.review_requested_for_me);

    db.close().await;
}
