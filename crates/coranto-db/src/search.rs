use std::str::FromStr;

use coranto_core::ProtocolKind;
use sqlx::{Row, SqlitePool};

use crate::error::DbError;
use crate::models::SearchHit;

/// Converts raw user input into a safe FTS5 `MATCH` expression by quoting each
/// whitespace-delimited token that contains at least one alphanumeric character.
///
/// This prevents FTS5 syntax errors or operator injection from inputs such as
/// unclosed quotes, `NOT`/`AND`/`OR`, `*`, `:`, `^`, or punctuation-only queries.
pub fn sanitize_fts_query(raw: &str) -> Option<String> {
    let mut terms = Vec::new();
    // Treat embedded NUL bytes as delimiters so SQLite's C API cannot truncate a quoted token.
    for piece in raw.split(|c: char| c.is_whitespace() || c == '\0') {
        if !piece.chars().any(char::is_alphanumeric) {
            continue;
        }
        let escaped = piece.replace('"', "\"\"");
        terms.push(format!("\"{escaped}\""));
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// Performs a cross-protocol FTS5 search ordered by weighted `bm25()` relevance
/// (title > author > body).
pub async fn search_fts(
    pool: &SqlitePool,
    raw_query: &str,
    limit: u32,
) -> Result<Vec<SearchHit>, DbError> {
    let Some(fts_query) = sanitize_fts_query(raw_query) else {
        return Ok(Vec::new());
    };
    let clamped_limit = i64::from(limit.min(500));

    let rows = sqlx::query(
        r#"
        SELECT
          source_kind,
          source_id,
          item_id,
          protocol,
          title,
          author,
          snippet(search_index_fts, -1, '[', ']', '...', 24) AS snippet,
          bm25(search_index_fts, 0.0, 0.0, 0.0, 0.0, 3.0, 1.5, 1.0) AS score
        FROM search_index_fts
        WHERE search_index_fts MATCH ?1
        ORDER BY score ASC
        LIMIT ?2
        "#,
    )
    .bind(fts_query)
    .bind(clamped_limit)
    .fetch_all(pool)
    .await?;

    let mut hits = Vec::with_capacity(rows.len());
    for row in rows {
        let protocol_raw: String = row.try_get("protocol")?;
        let protocol = ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?;
        hits.push(SearchHit {
            source_kind: row.try_get("source_kind")?,
            source_id: row.try_get("source_id")?,
            item_id: row.try_get("item_id")?,
            protocol,
            title: row.try_get("title")?,
            author: row.try_get("author")?,
            snippet: row.try_get("snippet")?,
            score: row.try_get("score")?,
        });
    }
    Ok(hits)
}
