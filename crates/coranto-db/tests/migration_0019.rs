use sqlx::{Connection, Executor, SqliteConnection};

#[tokio::test]
async fn page_and_personal_metadata_follow_repository_lifetime() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("PRAGMA foreign_keys=ON;CREATE TABLE repositories(id TEXT PRIMARY KEY); INSERT INTO repositories VALUES('r');").await.unwrap();
    db.execute(include_str!("../migrations/0019_pr_pages.sql"))
        .await
        .unwrap();
    db.execute(
        "INSERT INTO pr_pages VALUES('r','key','{}',1);
        INSERT INTO pr_personal VALUES('r',1,'requested'),('r',1,'involved');
        DELETE FROM repositories;",
    )
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM pr_personal)+(SELECT COUNT(*) FROM pr_pages)",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(count, 0);
}
