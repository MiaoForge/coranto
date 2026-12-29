use std::sync::Arc;

use coranto_core::AuditEventKind;
use coranto_db::store::append_audit_log_tx;
use coranto_db::{Database, DbError, NewAuditLogEntry};
use tokio::sync::{Barrier, Notify};

#[tokio::test]
async fn deferred_read_then_write_hits_sqlite_busy_immediately() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto-deferred.db");
    let db = Database::open(&db_path).await.expect("open wal db");

    let both_read = Arc::new(Barrier::new(2));
    let writer_locked = Arc::new(Notify::new());
    let reader_failed = Arc::new(Notify::new());

    let db_a = db.clone();
    let both_read_a = Arc::clone(&both_read);
    let writer_locked_a = Arc::clone(&writer_locked);
    let reader_failed_a = Arc::clone(&reader_failed);
    let task_a = tokio::spawn(async move {
        let mut tx = db_a.begin().await.expect("task A begin deferred");
        let _count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log")
            .fetch_one(&mut *tx)
            .await
            .expect("task A read");
        both_read_a.wait().await;

        append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: 1_700_000_001,
                actor: "test".to_owned(),
                event_type: AuditEventKind::HumanDraftEdit,
                item_id: None,
                payload_json: r#"{"writer":"A"}"#.to_owned(),
            },
        )
        .await
        .expect("task A acquires write lock first");
        writer_locked_a.notify_one();
        reader_failed_a.notified().await;
        tx.commit().await.expect("task A commit");
    });

    let db_b = db.clone();
    let both_read_b = Arc::clone(&both_read);
    let writer_locked_b = Arc::clone(&writer_locked);
    let reader_failed_b = Arc::clone(&reader_failed);
    let task_b = tokio::spawn(async move {
        let mut tx = db_b.begin().await.expect("task B begin deferred");
        let _count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log")
            .fetch_one(&mut *tx)
            .await
            .expect("task B read");
        both_read_b.wait().await;
        writer_locked_b.notified().await;

        let err = append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: 1_700_000_002,
                actor: "test".to_owned(),
                event_type: AuditEventKind::HumanDraftEdit,
                item_id: None,
                payload_json: r#"{"writer":"B"}"#.to_owned(),
            },
        )
        .await
        .expect_err("upgrading a deferred WAL snapshot must fail immediately with SQLITE_BUSY");
        reader_failed_b.notify_one();
        err
    });

    task_a.await.expect("join task A");
    let busy_err = task_b.await.expect("join task B");
    match busy_err {
        DbError::Sqlx(sqlx::Error::Database(db_err)) => {
            assert_eq!(
                db_err.code().as_deref(),
                Some("5"),
                "expected SQLITE_BUSY (code 5), got {db_err:?}"
            );
        }
        other => panic!("expected SQLITE_BUSY database error, got {other:?}"),
    }

    let logs = db.list_audit_logs().await.expect("list logs");
    assert_eq!(logs.len(), 1);
    db.close().await;
}

#[tokio::test]
async fn begin_immediate_serializes_concurrent_read_then_write_transactions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto-immediate.db");
    let db = Database::open(&db_path).await.expect("open wal db");

    const WORKERS: usize = 2;
    let start = Arc::new(Barrier::new(WORKERS));
    let mut handles = Vec::with_capacity(WORKERS);

    for worker in 0..WORKERS {
        let db = db.clone();
        let start = Arc::clone(&start);
        handles.push(tokio::spawn(async move {
            start.wait().await;
            let mut tx = db.begin_immediate().await.expect("begin_immediate");
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log")
                .fetch_one(&mut *tx)
                .await
                .expect("read count");
            append_audit_log_tx(
                &mut tx,
                &NewAuditLogEntry {
                    created_at: 1_700_000_010 + count,
                    actor: format!("worker-{worker}"),
                    event_type: AuditEventKind::HumanDraftEdit,
                    item_id: None,
                    payload_json: format!(r#"{{"seq":{count}}}"#),
                },
            )
            .await
            .expect("insert audit row");
            tx.commit().await.expect("commit");
            count
        }));
    }

    let mut observed_counts = Vec::with_capacity(WORKERS);
    for handle in handles {
        observed_counts.push(handle.await.expect("join worker"));
    }
    observed_counts.sort_unstable();
    assert_eq!(
        observed_counts,
        vec![0, 1],
        "BEGIN IMMEDIATE must serialize read-then-write snapshots without SQLITE_BUSY"
    );

    let logs = db.list_audit_logs().await.expect("list logs");
    assert_eq!(logs.len(), WORKERS);
    db.close().await;
}

#[tokio::test]
async fn begin_immediate_rolls_back_on_drop_and_releases_write_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coranto-rollback.db");
    let db = Database::open(&db_path).await.expect("open wal db");

    {
        let mut tx = db.begin_immediate().await.expect("begin_immediate");
        append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: 1_700_000_100,
                actor: "dropped".to_owned(),
                event_type: AuditEventKind::HumanDraftEdit,
                item_id: None,
                payload_json: r#"{"rolled_back":true}"#.to_owned(),
            },
        )
        .await
        .expect("insert before drop");
        // Drop `tx` without calling `commit()`.
    }

    // Subsequent immediate writer succeeds and sees zero uncommitted rows.
    let mut tx = db.begin_immediate().await.expect("second begin_immediate");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log")
        .fetch_one(&mut *tx)
        .await
        .expect("count after rollback");
    assert_eq!(count, 0);
    tx.commit().await.expect("commit second tx");

    db.close().await;
}
