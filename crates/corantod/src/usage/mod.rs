//! Authenticated, explicit reads. Never accept a filesystem path or command from a browser.

mod history;
mod limits;

use crate::{error::HttpError, handlers::require_mutation_auth, server::AppState};
use axum::{extract::State, http::HeaderMap, Json};
use coranto_core::usage::{QuotaWindow, SessionUsage, TokenCounts, TokenSample, UsageReport};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn opaque(value: &str) -> String {
    hex::encode(&Sha256::digest(value.as_bytes())[..10])
}
fn timestamp(value: &Value) -> Option<i64> {
    coranto_github::parse_rfc3339_unix_secs(value.as_str()?).ok()
}
fn safe_label(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric() || " .-_:/()".contains(*c))
        .take(120)
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    source: String,
    scope: String,
}

fn failure(_: impl std::fmt::Display) -> HttpError {
    HttpError::internal("usage_read", "Unable to read local usage")
}
const MAX_ROWS: usize = 10000;
const HISTORY: i64 = 91 * 86400;

pub(crate) async fn report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<Request>,
) -> Result<Json<UsageReport>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let now = crate::session::unix_secs_now() as i64;
    let provider = req.source.as_str();
    let pool = state.db.pool();
    if provider == "coranto" && req.scope == "tokens" {
        return local(pool, now).await.map(Json);
    }
    if req.scope != "limits" || !matches!(provider, "codex" | "agy") {
        return Err(HttpError::bad_request(
            "usage_source",
            "Unsupported source or scope",
        ));
    }
    let source = format!("limits:{provider}");
    let result = limits::read(&state.cli_runner, provider).await;
    let source = match result.as_ref().and_then(|r| r.account.as_deref()) {
        Some(account) => format!("{source}:{account}"),
        None => source,
    };
    let result = result.filter(|r| !r.windows.is_empty());
    let response = cache(pool, &source, &req.scope, now, result).await?;
    Ok(Json(response))
}

// A failed limits probe can only show a marked reading from the same account.
async fn cache(
    pool: &sqlx::SqlitePool,
    source: &str,
    scope: &str,
    now: i64,
    result: Option<UsageReport>,
) -> Result<UsageReport, HttpError> {
    if let Some(mut report) = result {
        report.checked_at = Some(now);
        let json = serde_json::to_string(&report).map_err(failure)?;
        sqlx::query(
            "INSERT INTO provider_usage(source,scope,checked_at,report) VALUES(?,?,?,?)
             ON CONFLICT(source,scope) DO UPDATE SET
               checked_at=excluded.checked_at,report=excluded.report
             WHERE excluded.checked_at>=provider_usage.checked_at",
        )
        .bind(source)
        .bind(scope)
        .bind(now)
        .bind(json)
        .execute(pool)
        .await
        .map_err(failure)?;
        return Ok(report);
    }
    let mut report = stored_report(pool, source, scope).await?;
    report.partial = true;
    Ok(report)
}

async fn stored_report(
    pool: &sqlx::SqlitePool,
    source: &str,
    scope: &str,
) -> Result<UsageReport, HttpError> {
    let stored: Option<String> =
        sqlx::query_scalar("SELECT report FROM provider_usage WHERE source=? AND scope=?")
            .bind(source)
            .bind(scope)
            .fetch_optional(pool)
            .await
            .map_err(failure)?;
    let report: UsageReport = stored
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(failure)?
        .unwrap_or_default();
    Ok(report)
}

async fn local(pool: &sqlx::SqlitePool, now: i64) -> Result<UsageReport, HttpError> {
    let mut report = UsageReport {
        checked_at: Some(now),
        ..Default::default()
    };
    // Each ACP turn has a fresh Coranto id. Group resumed turns by the native
    // session, but expose only an opaque fingerprint to the browser.
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT coalesce(json_extract(native_session,'$.id'),json_extract(snapshot_json,'$.session_id')),
                json_extract(snapshot_json,'$.provider'), j.value
         FROM agent_runs JOIN json_each(snapshot_json,'$.token_usage') j
         WHERE started_at>=? ORDER BY started_at DESC LIMIT 10001",
    )
    .bind(now - HISTORY)
    .fetch_all(pool)
    .await
    .map_err(failure)?;
    report.partial = rows.len() > MAX_ROWS;
    let mut seen = std::collections::HashSet::new();
    for (session, provider, json) in rows.into_iter().take(MAX_ROWS) {
        let value: Value = serde_json::from_str(&json).map_err(failure)?;
        if let Some(id) = value["event_id"].as_str() {
            if !seen.insert((provider.clone(), id.to_owned())) {
                continue;
            }
        }
        let reported_usd = value["reported_usd"].as_f64();
        let sample: TokenSample = serde_json::from_value(value).map_err(failure)?;
        report.records.push(SessionUsage {
            provider,
            session: opaque(&session),
            sample,
            reported_usd,
        });
    }
    Ok(report)
}

// The only fallback to ACP counters is the private snapshot for this turn.
// Never walk provider home directories, even for a missing or expired handle.
pub(crate) async fn archive(
    home: Option<&std::path::Path>,
    native: Option<&coranto_mcp::NativeSession>,
    started: i64,
    acp: &[TokenSample],
) -> Option<(coranto_mcp::NativeSession, Vec<Value>)> {
    let mut session = native?.clone();
    let acp = acp.to_vec();
    let home = home?.to_owned();
    let result = tokio::task::spawn_blocking(move || {
        let dir = session.persist(&home)?;
        let rows = history::samples(
            session.provider_name(),
            &dir,
            started,
            session.session_id(),
            &acp,
        );
        session.mark_usage_indexed();
        Ok::<_, std::io::Error>((session, rows))
    })
    .await;
    match result {
        Ok(Ok(data)) => Some(data),
        _ => {
            tracing::warn!("Could not archive isolated agent session");
            None
        }
    }
}

pub(crate) async fn migrate_sessions(
    pool: &sqlx::SqlitePool,
    home: &std::path::Path,
) -> Result<(), sqlx::Error> {
    let rows: Vec<(String, String, i64, String)> = sqlx::query_as(
        "SELECT run_id,native_session,started_at,coalesce(json_extract(snapshot_json,'$.token_usage'),'[]')
         FROM agent_runs WHERE native_session IS NOT NULL AND json_valid(native_session)
         AND json_extract(native_session,'$.usage_indexed') IS NOT 1",
    )
    .fetch_all(pool)
    .await?;
    for (id, raw, started, counters) in rows {
        let Ok(acp) = serde_json::from_str::<Vec<TokenSample>>(&counters) else {
            continue;
        };
        let Ok(cursor) = serde_json::from_str(&raw) else {
            continue;
        };
        let Some((stored, usage)) = archive(Some(home), Some(&cursor), started, &acp).await else {
            continue;
        };
        let Ok(json) = serde_json::to_string(&stored) else {
            continue;
        };
        let changed = sqlx::query(
            "UPDATE agent_runs SET native_session=?,
                snapshot_json=CASE WHEN ? THEN json_set(snapshot_json,'$.token_usage',json(?))
                ELSE snapshot_json END WHERE run_id=? AND native_session=?",
        )
        .bind(json)
        .bind(!usage.is_empty())
        .bind(Value::Array(usage).to_string())
        .bind(id)
        .bind(raw)
        .execute(pool)
        .await?;
        if changed.rows_affected() == 1 {
            stored.remove_staging(home);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn usage_migration_only_reads_bound_sessions_and_preserves_acp_counts() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(":memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE agent_runs(run_id TEXT PRIMARY KEY,started_at INTEGER,native_session TEXT,snapshot_json TEXT)").execute(&pool).await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let at = timestamp(&serde_json::json!("2026-12-29T00:00:00Z")).unwrap();
        let mut staged = Vec::new();
        for id in ["a", "b", "c"] {
            let mut builder = tempfile::Builder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let dir = builder
                .prefix("coranto-native-")
                .rand_bytes(24)
                .tempdir()
                .unwrap();
            let sessions = dir.path().join("sessions");
            std::fs::create_dir(&sessions).unwrap();
            let row = serde_json::json!({"type":"token_usage_record","timestamp":"2026-12-29T00:00:00Z","payload":{"response_id":if id=="c" {"other"}else{"same"},"usage":{"input_tokens":9,"output_tokens":1}}});
            let meta = serde_json::json!({"type":"session_meta","payload":{"id":"isolated"}});
            std::fs::write(sessions.join("turn.jsonl"), format!("{meta}\n{row}\n")).unwrap();
            let cursor = serde_json::json!({"id":"isolated","provider":"codex","cache":dir.path().file_name().unwrap().to_str().unwrap(),"cwd":null});
            let mut run = serde_json::json!({"provider":"codex","session_id":id});
            if id == "c" {
                run["token_usage"] = serde_json::json!([{"counts":{"totalTokens":3},"at":at}]);
            }
            sqlx::query("INSERT INTO agent_runs VALUES(?,?,?,?)")
                .bind(id)
                .bind(at)
                .bind(cursor.to_string())
                .bind(run.to_string())
                .execute(&pool)
                .await
                .unwrap();
            staged.push(dir.keep());
        }
        for _ in 0..2 {
            migrate_sessions(&pool, home.path()).await.unwrap();
            assert!(staged.iter().all(|dir| !dir.exists()));
            let report = local(&pool, at).await.unwrap();
            assert_eq!(report.records.len(), 2);
            assert_eq!(report.records[0].session, report.records[1].session);
            assert_ne!(report.records[0].session, "isolated");
            assert_eq!(
                report
                    .records
                    .iter()
                    .map(|r| r.sample.counts.total_tokens)
                    .sum::<u64>(),
                13
            );
        }
    }

    #[tokio::test]
    async fn usage_refresh_replaces_and_failed_probe_marks_only_its_own_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let db = coranto_db::Database::open(&tmp.path().join("usage.db"))
            .await
            .unwrap();
        let pool = db.pool();
        for at in [100, 200] {
            let reading = UsageReport {
                windows: vec![QuotaWindow {
                    label: "5h".into(),
                    remaining: 30.,
                    resets_at: None,
                }],
                ..Default::default()
            };
            cache(pool, "codex:A", "limits", at, Some(reading))
                .await
                .unwrap();
        }
        let stored = stored_report(pool, "codex:A", "limits").await.unwrap();
        assert!(!stored.partial);
        assert_eq!(stored.checked_at, Some(200));
        let stale = cache(pool, "codex:A", "limits", 300, None).await.unwrap();
        assert!(stale.partial);
        assert_eq!(stale.checked_at, Some(200));
        assert_eq!(stale.windows.len(), 1);
        assert!(cache(pool, "codex:B", "limits", 300, None)
            .await
            .unwrap()
            .windows
            .is_empty());
        assert!(local(pool, 300).await.unwrap().records.is_empty());
    }
}
