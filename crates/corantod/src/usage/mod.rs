//! Authenticated usage reads. Never accept a filesystem path or command from a browser.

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
    #[serde(default)]
    mode: Mode,
}

#[derive(Default, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Cached,
    Auto,
    Completed(i64),
    // Older clients only sent explicit requests.
    #[default]
    Manual,
}

#[derive(Default)]
pub(crate) struct Quota {
    codex: Slot,
    agy: Slot,
}

#[derive(Default)]
struct Slot {
    snapshot: tokio::sync::RwLock<Option<UsageReport>>,
    probe: tokio::sync::Mutex<Refresh>,
}

#[derive(Default)]
struct Refresh {
    last_manual: Option<std::time::Instant>,
    failed_at: Option<i64>,
    completed: i64,
}

impl Slot {
    async fn snapshot(
        &self,
        pool: &sqlx::SqlitePool,
        provider: &str,
    ) -> Result<UsageReport, HttpError> {
        if let Some(report) = self.snapshot.read().await.as_ref() {
            return Ok(report.clone());
        }
        let mut slot = self.snapshot.write().await;
        if let Some(report) = slot.as_ref() {
            return Ok(report.clone());
        }
        let key = format!("limits:{provider}");
        let json: Option<String> = sqlx::query_scalar(
            "SELECT report FROM provider_usage WHERE scope='limits' AND (source=? OR source GLOB ?)
             ORDER BY checked_at DESC,rowid DESC LIMIT 1",
        )
        .bind(&key)
        .bind(format!("{key}:*"))
        .fetch_optional(pool)
        .await
        .map_err(failure)?;
        let report: UsageReport = json
            .map(|j| serde_json::from_str(&j))
            .transpose()
            .map_err(failure)?
            .unwrap_or_default();
        *slot = Some(report.clone());
        Ok(report)
    }

    async fn read(
        &self,
        pool: &sqlx::SqlitePool,
        provider: &str,
        mode: Mode,
        clock: impl Fn() -> i64,
        probe: impl std::future::Future<Output = Option<UsageReport>>,
    ) -> Result<UsageReport, HttpError> {
        // Cached readers never queue behind the CLI. Other clients share one probe per provider.
        if mode == Mode::Cached {
            return self.snapshot(pool, provider).await;
        }
        let requested = std::time::Instant::now();
        let mut state = self.probe.lock().await;
        let mut previous = self.snapshot(pool, provider).await?;
        let now = clock();
        let checked = previous.checked_at.unwrap_or_default();
        let reset = previous
            .windows
            .iter()
            .filter_map(|w| w.resets_at)
            .any(|at| at > checked.max(state.failed_at.unwrap_or_default()) && at <= now);
        let skip = match mode {
            Mode::Auto => {
                !reset
                    && state.failed_at.map_or_else(
                        || previous.checked_at.is_some() && (0..300).contains(&(now - checked)),
                        |at| (0..60).contains(&(now - at)),
                    )
            }
            Mode::Completed(at) => at <= state.completed,
            Mode::Manual => state.last_manual.is_some_and(|at| at >= requested),
            Mode::Cached => true,
        };
        if skip {
            return Ok(previous);
        }
        let result = probe.await;
        let now = clock();
        let failed = result.as_ref().is_none_or(|r| r.windows.is_empty());
        let report = if result.is_none() {
            // No identity available. Keep the last historical reading visibly stale.
            previous.partial = true;
            previous
        } else {
            let mut key = format!("limits:{provider}");
            if let Some(account) = result.as_ref().and_then(|r| r.account.as_ref()) {
                key.push(':');
                key.push_str(account);
            }
            cache(pool, &key, "limits", now, result.filter(|_| !failed)).await?
        };
        *self.snapshot.write().await = Some(report.clone());
        state.failed_at = failed.then_some(now);
        match mode {
            Mode::Completed(at) => state.completed = at.min(now),
            Mode::Manual => state.last_manual = Some(std::time::Instant::now()),
            _ => {}
        }
        Ok(report)
    }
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
    let slot = if provider == "codex" {
        &state.quota.codex
    } else {
        &state.quota.agy
    };
    slot.read(
        pool,
        provider,
        req.mode,
        || crate::session::unix_secs_now() as i64,
        limits::read(&state.cli_runner, provider),
    )
    .await
    .map(Json)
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

    let remaining = MAX_ROWS.saturating_sub(report.records.len());
    if remaining > 0 {
        let tx_rows: Vec<String> = match sqlx::query_scalar(
            "SELECT report FROM provider_usage
             WHERE scope='translation_tokens' AND checked_at>=?
             ORDER BY checked_at DESC LIMIT ?",
        )
        .bind(now - HISTORY)
        .bind((remaining + 1) as i64)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(sqlx::Error::Database(db_err))
                if db_err.message().contains("no such table: provider_usage") =>
            {
                Vec::new()
            }
            Err(err) => return Err(failure(err)),
        };
        if tx_rows.len() > remaining {
            report.partial = true;
        }
        for raw in tx_rows.into_iter().take(remaining) {
            if let Ok(record) = serde_json::from_str::<SessionUsage>(&raw) {
                report.records.push(record);
            }
        }
    }

    Ok(report)
}

/// Persists a single native translation token-usage sample into `provider_usage`
/// so it is automatically included in the Coranto AI Usage dashboard.
pub(crate) async fn record_translation_usage(
    pool: &sqlx::SqlitePool,
    provider: &str,
    model: Option<String>,
    counts: TokenCounts,
    reported_usd: Option<f64>,
    at: i64,
) {
    if !counts.valid() {
        return;
    }
    let id = crate::session::generate_random_hex_token()
        .unwrap_or_else(|_| format!("{at}-{}", counts.total_tokens));
    let record = SessionUsage {
        provider: provider.to_owned(),
        session: opaque(&format!("translation:{provider}")),
        sample: TokenSample { model, counts, at },
        reported_usd,
    };
    let Ok(json) = serde_json::to_string(&record) else {
        return;
    };
    let source = format!("translation:{id}");
    let _ = sqlx::query(
        "INSERT INTO provider_usage(source,scope,checked_at,report) VALUES(?,'translation_tokens',?,?)",
    )
    .bind(source)
    .bind(at)
    .bind(json)
    .execute(pool)
    .await;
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
    async fn quota_reads_cache_first_and_coalesces_refreshes() {
        let tmp = tempfile::tempdir().unwrap();
        let db = coranto_db::Database::open(&tmp.path().join("usage.db"))
            .await
            .unwrap();
        let pool = db.pool();
        let slot = Slot::default();
        let calls = std::cell::Cell::new(0);
        let read = |mode, now| {
            slot.read(pool, "codex", mode, move || now, async {
                calls.set(calls.get() + 1);
                Some(UsageReport {
                    account: Some("A".into()),
                    windows: vec![QuotaWindow {
                        label: "weekly".into(),
                        remaining: 40.,
                        resets_at: Some(150),
                    }],
                    ..Default::default()
                })
            })
        };
        assert!(read(Mode::Cached, 100).await.unwrap().windows.is_empty());
        assert_eq!(calls.get(), 0);
        let (a, b) = tokio::join!(read(Mode::Auto, 100), read(Mode::Auto, 100));
        assert_eq!(a.unwrap().checked_at, b.unwrap().checked_at);
        assert_eq!(calls.get(), 1);
        assert_eq!(read(Mode::Auto, 149).await.unwrap().checked_at, Some(100));
        assert_eq!(read(Mode::Auto, 150).await.unwrap().checked_at, Some(150));
        assert_eq!(read(Mode::Auto, 449).await.unwrap().checked_at, Some(150));
        assert_eq!(read(Mode::Auto, 450).await.unwrap().checked_at, Some(450));
        read(Mode::Completed(451), 451).await.unwrap();
        read(Mode::Completed(451), 452).await.unwrap();
        read(Mode::Manual, 453).await.unwrap();
        assert_eq!(calls.get(), 5);
        let restarted = Slot::default();
        assert_eq!(
            restarted.snapshot(pool, "codex").await.unwrap().checked_at,
            Some(453)
        );
        let stale = slot
            .read(pool, "codex", Mode::Manual, || 454, async { None })
            .await
            .unwrap();
        assert!(stale.partial);
        assert_eq!(stale.checked_at, Some(453));
        assert!(read(Mode::Auto, 513).await.unwrap().partial);
        assert!(!read(Mode::Auto, 514).await.unwrap().partial);
        let other = slot
            .read(pool, "codex", Mode::Manual, || 515, async {
                Some(UsageReport {
                    account: Some("B".into()),
                    ..Default::default()
                })
            })
            .await
            .unwrap();
        assert!(other.partial && other.windows.is_empty());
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
