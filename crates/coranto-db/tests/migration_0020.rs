use sqlx::{Connection, Executor, SqliteConnection};
#[tokio::test]
async fn storage_policy_preserves_existing_data_and_follows_owner() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("PRAGMA foreign_keys=ON; CREATE TABLE repositories(id TEXT PRIMARY KEY); CREATE TABLE worktrees(id TEXT PRIMARY KEY); INSERT INTO repositories VALUES('r'); INSERT INTO worktrees VALUES('w');").await.unwrap();
    db.execute(include_str!("../migrations/0020_storage_policy.sql"))
        .await
        .unwrap();
    assert!(db
        .execute("INSERT INTO storage_limits VALUES('r',-1)")
        .await
        .is_err());
    db.execute("INSERT INTO storage_limits VALUES('r',200); INSERT INTO storage_pins VALUES('w'); DELETE FROM repositories; DELETE FROM worktrees;").await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM storage_limits)+(SELECT COUNT(*) FROM storage_pins)",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(count, 0);
}
#[tokio::test]
async fn storage_output_upgrade_does_not_enroll_old_worktrees() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("PRAGMA foreign_keys=ON; CREATE TABLE repositories(id TEXT PRIMARY KEY); CREATE TABLE worktrees(id TEXT PRIMARY KEY); INSERT INTO repositories VALUES('r'); INSERT INTO worktrees VALUES('w');").await.unwrap();
    db.execute(include_str!("../migrations/0020_storage_policy.sql"))
        .await
        .unwrap();
    db.execute("INSERT INTO storage_limits VALUES('r',100)")
        .await
        .unwrap();
    db.execute(include_str!("../migrations/0021_storage_outputs.sql"))
        .await
        .unwrap();
    let count:i64=sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM storage_output_limits)+(SELECT COUNT(*) FROM storage_output_approvals)").fetch_one(&mut db).await.unwrap();
    assert_eq!(count, 0);
    db.execute("INSERT INTO storage_output_limits VALUES('r',200);INSERT INTO storage_output_approvals VALUES('w','abc');DELETE FROM worktrees;").await.unwrap();
    let count:i64=sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM storage_output_approvals)+(SELECT limit_mb FROM storage_limits)").fetch_one(&mut db).await.unwrap();
    assert_eq!(count, 100);
}
