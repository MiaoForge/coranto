use sqlx::{Connection, Executor, SqliteConnection};

#[tokio::test]
async fn listing_cache_preserves_legacy_items_and_follows_deletions() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("PRAGMA foreign_keys=ON; CREATE TABLE items(id TEXT PRIMARY KEY); INSERT INTO items VALUES('old');").await.unwrap();
    db.execute(include_str!("../migrations/0018_pr_list_cache.sql"))
        .await
        .unwrap();
    let row: (String, Option<bool>) =
        sqlx::query_as("SELECT id,detail_pending FROM items LEFT JOIN pr_list_cache ON id=item_id")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert_eq!(row, ("old".into(), None));
    db.execute("INSERT INTO pr_list_cache VALUES('old','v','[]','none',0,1); DELETE FROM items;")
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pr_list_cache")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        0
    );
}
