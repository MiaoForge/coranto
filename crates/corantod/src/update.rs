//! Only the daemon discovers releases. No request can supply a URL, executable or path.
use crate::{error::HttpError, handlers::require_mutation_auth, server::AppState};
use axum::{extract::State, http::HeaderMap, Json};
use coranto_core::update::{UpdateCheck, UpdateStatus};
use semver::Version;
use serde::Deserialize;
use std::sync::Arc;
use std::{path::PathBuf, time::Duration};
use tokio::sync::{Mutex, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

fn busy() -> HttpError {
    HttpError::conflict("update_busy", "Update or other work in progress")
}

pub(crate) async fn admit(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, HttpError> {
    let _permit = state.updates.admit()?;
    Ok(next.run(req).await)
}

const SIX_HOURS: u32 = 6 * 3600;
const CURRENT: &str = env!("CARGO_PKG_VERSION");

pub(crate) struct Updates {
    db: PathBuf,
    cache: Mutex<Option<UpdateStatus>>,
    admission: Arc<RwLock<()>>,
    installation: Mutex<Option<(String, OwnedRwLockWriteGuard<()>)>>,
}

impl Updates {
    pub fn new(db: PathBuf) -> Self {
        let cached = if db.as_os_str() == ":memory:" {
            None
        } else {
            std::fs::read(db.with_extension("updates.json"))
                .ok()
                .and_then(|data| serde_json::from_slice::<UpdateStatus>(&data).ok())
                .filter(|v| v.current == CURRENT && stable(&v.latest))
        };
        Self {
            db,
            cache: Mutex::new(cached),
            admission: Arc::default(),
            installation: Mutex::default(),
        }
    }
    pub(crate) fn admit(&self) -> Result<OwnedRwLockReadGuard<()>, HttpError> {
        self.admission.clone().try_read_owned().map_err(|_| busy())
    }

    async fn refresh<F>(&self, now: u32, force: bool, fetch: F) -> Result<UpdateStatus, HttpError>
    where
        F: std::future::Future<Output = Option<UpdateStatus>>,
    {
        let mut cache = self.cache.lock().await;
        if let Some(old) = cache.as_ref() {
            if !force
                && now
                    .checked_sub(old.checked_at)
                    .is_some_and(|age| age < SIX_HOURS)
            {
                return Ok(old.clone());
            }
        }
        match fetch.await {
            Some(next) => {
                if self.db.as_os_str() != ":memory:" {
                    let path = self.db.with_extension("updates.json");
                    if let (Some(dir), Ok(bytes)) = (path.parent(), serde_json::to_vec(&next)) {
                        if let Ok(mut file) = tempfile::NamedTempFile::new_in(dir) {
                            if std::io::Write::write_all(&mut file, &bytes).is_ok() {
                                let _ = file.persist(&path);
                            }
                        }
                    }
                }
                *cache = Some(next.clone());
                Ok(next)
            }
            None => cache
                .clone()
                .map(|v| UpdateStatus { stale: true, ..v })
                .ok_or_else(|| {
                    HttpError::internal("update_unavailable", "Could not check GitHub releases")
                }),
        }
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}
fn stable(version: &str) -> bool {
    Version::parse(version).is_ok_and(|v| v.pre.is_empty() && v.build.is_empty())
}
fn parse(bytes: &[u8], now: u32) -> Option<UpdateStatus> {
    let r: Release = serde_json::from_slice(bytes).ok()?;
    let latest = r.tag_name.strip_prefix('v')?;
    if r.draft || r.prerelease || !stable(latest) {
        return None;
    }
    let signed = ["SHA256SUMS", "SHA256SUMS.sig"]
        .iter()
        .all(|name| r.assets.iter().any(|a| a.name == *name));
    Some(UpdateStatus {
        current: CURRENT.into(),
        latest: latest.into(),
        signed,
        checked_at: now,
        stale: false,
        notes: r.body.unwrap_or_default().chars().take(16000).collect(),
    })
}
async fn discover(now: u32) -> Option<UpdateStatus> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("Coranto/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()?;
    let mut response = client
        .get("https://api.github.com/repos/MiaoForge/coranto/releases/latest")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    parse(&bytes, now)
}
pub(crate) async fn check(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UpdateCheck>,
) -> Result<Json<UpdateStatus>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let now = crate::session::unix_secs_now() as u32;
    state
        .updates
        .refresh(now, req.force, discover(now))
        .await
        .map(Json)
}

pub(crate) async fn prepare(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<String>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    // Exclude new requests before inspecting detached tasks. Any early return
    // drops the guard, but a successful backup transfers it to the daemon.
    let guard = state
        .updates
        .admission
        .clone()
        .try_write_owned()
        .map_err(|_| busy())?;
    if state.pty_manager.active_count() > 0
        || state.sync.has_active_tasks()
        || !state.build_tasks.is_empty()
        || state.agent_coordinator.has_active_runs()
        || state.cli_runner.active_count() > 0
    {
        return Err(busy());
    }
    let error = || HttpError::internal("update_backup", "Cannot prepare database backup");
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM verification_runs WHERE status='running'
             UNION ALL SELECT 1 FROM ensemble_runs WHERE status='running'
             UNION ALL SELECT 1 FROM github_review_submissions WHERE status='in_progress'
             UNION ALL SELECT 1 FROM outbound_mail_deliveries WHERE status='in_progress'
         )",
    )
    .fetch_one(state.db.pool())
    .await
    .map_err(|_| error())?;
    if active {
        return Err(busy());
    }
    // VACUUM INTO gives a self-contained snapshot even when the live database uses WAL.
    let path = state.updates.db.with_extension("before-update.sqlite");
    let temp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or_else(error)?).map_err(|_| error())?;
    sqlx::query("VACUUM INTO ?")
        .bind(temp.path().to_str().ok_or_else(error)?)
        .execute(state.db.pool())
        .await
        .map_err(|_| error())?;
    temp.persist(&path).map_err(|_| error())?;
    let ticket = crate::session::generate_random_hex_token().map_err(|_| error())?;
    *state.updates.installation.lock().await = Some((ticket.clone(), guard));
    Ok(Json(ticket))
}

// A delayed failure from an earlier attempt must never unlock a later install.
pub(crate) async fn cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(ticket): Json<String>,
) -> Result<Json<bool>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let mut pending = state.updates.installation.lock().await;
    if !pending.as_ref().is_some_and(|(id, _)| id == &ticket) {
        return Err(busy());
    }
    *pending = None;
    Ok(Json(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(tag: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false,"assets":[{"name":"SHA256SUMS"},{"name":"SHA256SUMS.sig"}]})).unwrap()
    }
    #[tokio::test]
    async fn caches_across_launches_and_preserves_last_reading_on_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("daemon.db");
        let u = Updates::new(path.clone());
        let v = u
            .refresh(10, false, async { parse(&sample("v1.0.0"), 10) })
            .await
            .unwrap();
        assert!(v.signed);
        let u = Updates::new(path);
        assert!(
            !u.refresh(11, false, async { panic!("fresh cache fetched") })
                .await
                .unwrap()
                .stale
        );
        assert!(u.refresh(12, true, async { None }).await.unwrap().stale);
        assert_eq!(
            u.refresh(10 + SIX_HOURS, false, async {
                parse(&sample("v2.0.0"), 10 + SIX_HOURS)
            })
            .await
            .unwrap()
            .latest,
            "2.0.0"
        );
    }
    #[test]
    fn ignores_unstable_and_invalid_tags() {
        for tag in ["1.0.0", "v1.0.0-rc.1", "v1.0.0+build", "v1.2.3/extra"] {
            assert!(parse(&sample(tag), 0).is_none());
        }
    }
}
