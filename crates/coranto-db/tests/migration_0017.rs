use sqlx::{Connection, Executor, SqliteConnection};

#[tokio::test]
async fn existing_comments_survive_without_invented_permalinks() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("CREATE TABLE pr_comments(id TEXT PRIMARY KEY, review_id TEXT, body_markdown TEXT); INSERT INTO pr_comments VALUES('node','review','prior text');").await.unwrap();
    db.execute(include_str!("../migrations/0017_review_permalinks.sql"))
        .await
        .unwrap();
    let row: (String, String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT review_id,body_markdown,review_url,comment_url FROM pr_comments WHERE id='node'",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(row, ("review".into(), "prior text".into(), None, None));
}
