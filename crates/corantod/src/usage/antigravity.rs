//! Read only usage fields from local Antigravity metadata. See the pinned schema
//! observations in docs/provider-usage.md. Unknown protobuf fields are skipped.
use super::*;
use futures_util::TryStreamExt;
use prost::Message;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::path::Path;

#[derive(Clone, PartialEq, Message)]
struct Usage {
    #[prost(uint64, tag = "2")]
    input: u64,
    #[prost(uint64, tag = "3")]
    output: u64,
    #[prost(uint64, tag = "4")]
    write: u64,
    #[prost(uint64, tag = "5")]
    read: u64,
    #[prost(uint64, tag = "9")]
    reasoning: u64,
    #[prost(uint64, tag = "10")]
    other: u64,
    #[prost(bytes, tag = "11")]
    request: Vec<u8>,
    #[prost(bytes, tag = "12")]
    response: Vec<u8>,
    #[prost(bytes, tag = "7")]
    alternate: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
struct Retry {
    #[prost(message, optional, tag = "2")]
    usage: Option<Usage>,
}
#[derive(Clone, PartialEq, Message)]
struct Timestamp {
    #[prost(int64, tag = "1")]
    seconds: i64,
}
#[derive(Clone, PartialEq, Message)]
struct TimeWrapper {
    #[prost(message, optional, tag = "4")]
    time: Option<Timestamp>,
}
#[derive(Clone, PartialEq, Message)]
struct Generation {
    #[prost(string, tag = "19")]
    name: String,
    #[prost(string, tag = "21")]
    alternate: String,
    #[prost(message, optional, tag = "4")]
    usage: Option<Usage>,
    #[prost(message, repeated, tag = "17")]
    retries: Vec<Retry>,
    #[prost(message, optional, tag = "9")]
    time: Option<TimeWrapper>,
}
#[derive(Clone, PartialEq, Message)]
struct Metadata {
    #[prost(message, optional, tag = "1")]
    generation: Option<Generation>,
}
#[derive(Clone, PartialEq, Message)]
struct Model {
    #[prost(string, tag = "12")]
    name: String,
    #[prost(string, tag = "8")]
    alternate: String,
}
#[derive(Clone, PartialEq, Message)]
struct Step {
    #[prost(message, optional, tag = "24")]
    model: Option<Model>,
    #[prost(message, optional, tag = "9")]
    usage: Option<Usage>,
    #[prost(message, repeated, tag = "28")]
    retries: Vec<Retry>,
    #[prost(message, optional, tag = "8")]
    time: Option<Timestamp>,
    #[prost(message, optional, tag = "1")]
    start: Option<Timestamp>,
}

fn decode(bytes: &[u8], step: bool) -> Option<(Option<String>, i64, Vec<Usage>)> {
    let (name, alt, time, usage, retries) = if step {
        let s = Step::decode(bytes).ok()?;
        let m = s.model.unwrap_or_default();
        (m.name, m.alternate, s.time.or(s.start), s.usage, s.retries)
    } else {
        let g = Metadata::decode(bytes).ok()?.generation?;
        (
            g.name,
            g.alternate,
            g.time.and_then(|v| v.time),
            g.usage,
            g.retries,
        )
    };
    let name = [name, alt]
        .into_iter()
        .find(|s| !s.is_empty())
        .map(|s| safe_label(&s));
    let usages: Vec<_> = usage
        .into_iter()
        .chain(retries.into_iter().filter_map(|r| r.usage))
        .collect();
    let at = if usages.is_empty() { 0 } else { time?.seconds };
    Some((name, at, usages))
}

pub(super) async fn read(path: &Path, scan: &mut history::Scan) -> Result<bool, sqlx::Error> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false);
    let mut conn = SqliteConnection::connect_with(&opts).await?;
    let session = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut found = false;
    // Pin identifiers in the query and avoid loading large or unrelated blobs.
    const TABLES: [(&str, &str); 2] = [
        (
            "steps",
            "SELECT idx, CASE WHEN length(metadata)<=1048576 THEN metadata END
                   FROM steps ORDER BY rowid DESC LIMIT 10001",
        ),
        (
            "gen_metadata",
            "SELECT idx, CASE WHEN length(data)<=1048576 THEN data END
                          FROM gen_metadata ORDER BY rowid DESC LIMIT 10001",
        ),
    ];
    for (table, query) in TABLES {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        )
        .bind(table)
        .fetch_one(&mut conn)
        .await?;
        if !exists {
            continue;
        }
        found = true;
        let mut rows = sqlx::query_as::<_, (i64, Option<Vec<u8>>)>(query).fetch(&mut conn);
        let mut count = 0;
        while let Some((idx, data)) = rows.try_next().await? {
            count += 1;
            if count > MAX_ROWS || scan.report.records.len() >= MAX_ROWS {
                scan.report.partial = true;
                break;
            }
            let Some((model, at, usages)) = data.and_then(|d| decode(&d, table == "steps")) else {
                scan.report.partial = true;
                continue;
            };
            for (i, u) in usages.into_iter().enumerate() {
                let input = u.input.saturating_add(u.read).saturating_add(u.write);
                let output = u.output.max(u.reasoning.saturating_add(u.other));
                let counts = TokenCounts {
                    total_tokens: input.saturating_add(output),
                    input_tokens: Some(input),
                    output_tokens: Some(output),
                    cached_read_tokens: Some(u.read),
                    cached_write_tokens: Some(u.write),
                    thought_tokens: Some(u.reasoning),
                };
                let id = [u.request, u.response, u.alternate]
                    .into_iter()
                    .find(|v| !v.is_empty())
                    .map(|v| hex::encode(Sha256::digest(v)))
                    .unwrap_or_else(|| format!("{session}:{idx}:{i}"));
                scan.add(
                    id,
                    &session,
                    TokenSample {
                        model: model.clone(),
                        counts,
                        at,
                    },
                    None,
                );
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn usage_trajectory_reads_retries_and_avoids_double_counting() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.db");
        let opts = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let mut db = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("CREATE TABLE steps(idx INTEGER, metadata BLOB)")
            .execute(&mut db)
            .await
            .unwrap();
        let usage = Usage {
            read: 600,
            write: 100,
            input: 300,
            reasoning: 40,
            other: 160,
            request: vec![1],
            ..Default::default()
        };
        let data = Step {
            usage: Some(usage),
            time: Some(Timestamp { seconds: 123 }),
            retries: vec![Retry {
                usage: Some(Usage {
                    input: 30,
                    request: vec![2],
                    ..Default::default()
                }),
            }],
            ..Default::default()
        }
        .encode_to_vec();
        sqlx::query("INSERT INTO steps VALUES(1,?),(2,?)")
            .bind(&data)
            .bind(&data)
            .execute(&mut db)
            .await
            .unwrap();
        db.close().await.unwrap();
        let mut scan = history::Scan::default();
        assert!(read(&path, &mut scan).await.unwrap());
        assert_eq!(
            scan.report
                .records
                .iter()
                .map(|r| r.sample.counts.total_tokens)
                .sum::<u64>(),
            1230
        );
    }
}
