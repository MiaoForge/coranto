use sqlx::{Connection, Executor, SqliteConnection};
#[tokio::test]
async fn usage_upgrade_preserves_agent_history_without_importing_it() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("CREATE TABLE items(id TEXT PRIMARY KEY); INSERT INTO items VALUES('i');")
        .await
        .unwrap();
    db.execute(include_str!("../migrations/0015_agent_runs.sql"))
        .await
        .unwrap();
    db.execute("INSERT INTO agent_runs VALUES('r','i','v',1,'{}')")
        .await
        .unwrap();
    db.execute(include_str!("../migrations/0022_provider_usage.sql"))
        .await
        .unwrap();
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM agent_runs),(SELECT COUNT(*) FROM provider_usage)",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(counts, (1, 0));
}
