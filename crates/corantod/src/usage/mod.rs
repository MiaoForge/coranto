//! Authenticated, explicit reads. Never accept a filesystem path or command from a browser.
mod antigravity;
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
    if !matches!(provider, "codex" | "agy" | "omp" | "pi")
        || !matches!(req.scope.as_str(), "limits" | "tokens")
    {
        return Err(HttpError::bad_request(
            "usage_source",
            "Unsupported source or scope",
        ));
    }
    if req.scope == "limits" && matches!(provider, "omp" | "pi") {
        return Ok(Json(UsageReport::default()));
    }
    let roots = history::directories(provider);
    let source = format!("{provider}:{}", opaque(&format!("{roots:?}")));
    let result = if req.scope == "limits" {
        limits::read(&state.cli_runner, provider).await
    } else {
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            history::scan(provider, roots, now),
        )
        .await
        .ok()
        .flatten()
    };
    let source = match result.as_ref().and_then(|r| r.account.as_deref()) {
        Some(account) => format!("{source}:{account}"),
        None => source,
    };
    let result = result.filter(|r| req.scope != "limits" || !r.windows.is_empty());
    let response = cache(pool, &source, &req.scope, now, result).await?;
    Ok(Json(response))
}

// Replace a whole bounded snapshot in one statement. Never add a rescan or an
// ACP preview to native history. A failed probe can only show a marked old sample.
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
    let stored: Option<String> =
        sqlx::query_scalar("SELECT report FROM provider_usage WHERE source=? AND scope=?")
            .bind(source)
            .bind(scope)
            .fetch_optional(pool)
            .await
            .map_err(failure)?;
    let mut report: UsageReport = stored
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(failure)?
        .unwrap_or_default();
    report.partial = true;
    Ok(report)
}

async fn local(pool: &sqlx::SqlitePool, now: i64) -> Result<UsageReport, HttpError> {
    let mut report = UsageReport {
        checked_at: Some(now),
        ..Default::default()
    };
    // Read only the typed counters, never return prompts, native session handles or history.
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT json_extract(snapshot_json,'$.session_id'),
                json_extract(snapshot_json,'$.provider'), j.value
         FROM agent_runs JOIN json_each(snapshot_json,'$.token_usage') j
         WHERE started_at>=? ORDER BY started_at DESC LIMIT 10001",
    )
    .bind(now - HISTORY)
    .fetch_all(pool)
    .await
    .map_err(failure)?;
    report.partial = rows.len() > MAX_ROWS;
    for (session, provider, json) in rows.into_iter().take(MAX_ROWS) {
        let sample: TokenSample = serde_json::from_str(&json).map_err(failure)?;
        report.records.push(SessionUsage {
            provider,
            session,
            sample,
            reported_usd: None,
        });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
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
