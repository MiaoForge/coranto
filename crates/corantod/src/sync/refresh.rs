//! Browsers signal demand while visible. The daemon owns deadlines, shared
//! quota and cancellation, so opening another window does not start a poller.
use super::{
    unix_secs_now, Arc, CancellationToken, GhClient, GithubRepoSlug, HashMap, HashSet, HttpError,
    Mutex, PrPageRequest, RepositoryRecord, SyncManager, SyncStatus, WsServerEvent,
};
use crate::server::AppState;
use coranto_core::inbox::{PrChecksState, PrRefreshRequest, PrRefreshStatus};
use coranto_github::budget::RefreshBudget;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

pub(super) struct Scheduler {
    repos: Mutex<HashMap<String, Arc<RepoSchedule>>>,
    slots: Semaphore,
    budget: Arc<RefreshBudget>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            repos: Default::default(),
            slots: Semaphore::new(2),
            budget: Default::default(),
        }
    }
}

#[derive(Default)]
struct RepoSchedule {
    clock: AsyncMutex<Clock>,
    running: Mutex<Option<CancellationToken>>,
}

impl Scheduler {
    pub(super) fn interrupt(&self, id: &str) {
        if let Some(repo) = self.repos.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
            if let Some(cancel) = repo
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                cancel.cancel();
            }
        }
    }
}

#[derive(Default)]
struct Clock {
    reconciled: u64,
    personal: u64,
    inbox: u64,
    items: HashMap<String, Watch>,
    success: Option<u64>,
    retry: u64,
    failures: u32,
}

#[derive(Debug, PartialEq)]
struct Due {
    item: bool,
    full: bool,
    personal: bool,
    inbox: bool,
}
impl Clock {
    fn due(&self, now: u64, req: &PrRefreshRequest, scale: u64) -> Due {
        Due {
            item: req
                .item_id
                .as_ref()
                .is_some_and(|id| self.items.get(id).is_none_or(|w| w.due(now, req, scale))),
            full: scale < 4 && due(now, self.reconciled, req.reconcile_seconds, scale),
            personal: due(now, self.personal, req.personal_seconds, scale),
            inbox: scale < 4 && due(now, self.inbox, req.inbox_seconds, scale),
        }
    }
}

#[derive(Default)]
struct Watch {
    checked: u64,
    detailed: u64,
    fingerprint: Option<String>,
}

impl Watch {
    fn due(&self, now: u64, req: &PrRefreshRequest, scale: u64) -> bool {
        due(
            now,
            self.checked,
            req.active_seconds.min(req.settled_seconds),
            scale,
        ) || due(now, self.detailed, req.detail_seconds, scale)
    }
}

fn due(now: u64, previous: u64, seconds: u32, scale: u64) -> bool {
    previous == 0 || now.saturating_sub(previous) >= u64::from(seconds) * scale
}

fn scale(status: &PrRefreshStatus) -> u64 {
    match (status.remaining, status.limit) {
        (Some(n), Some(limit)) if n.saturating_mul(5) < limit => 4,
        (Some(n), Some(limit)) if n.saturating_mul(2) <= limit => 2,
        _ => 1,
    }
}

impl SyncManager {
    pub(crate) async fn refresh_active(
        &self,
        state: &AppState,
        repo: &RepositoryRecord,
        req: PrRefreshRequest,
    ) -> Result<PrRefreshStatus, HttpError> {
        for (seconds, min) in [
            (req.active_seconds, 15),
            (req.settled_seconds, 30),
            (req.personal_seconds, 60),
            (req.inbox_seconds, 60),
            (req.reconcile_seconds, 300),
            (req.detail_seconds, 300),
        ] {
            if !(min..=86400).contains(&seconds) {
                return Err(HttpError::bad_request(
                    "invalid_interval",
                    "自动刷新周期超出范围",
                ));
            }
        }
        let schedule = self
            .refresh
            .repos
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(repo.id.clone())
            .or_default()
            .clone();
        let mut status = self.refresh.budget.status();
        let Ok(mut clock) = schedule.clock.try_lock() else {
            return Ok(status);
        };
        let now = unix_secs_now();
        status.last_success = clock.success;
        status.failed = clock.failures > 0;
        if status.paused_until.is_some() || now < clock.retry {
            return Ok(status);
        }
        if clock.reconciled == 0 {
            clock.reconciled = now;
        }
        let scale = scale(&status);
        let due = clock.due(now, &req, scale);
        if !due.full && !due.personal && !due.inbox && !due.item {
            return Ok(status);
        }
        let Ok(_slot) = self.refresh.slots.try_acquire() else {
            return Ok(status);
        };
        let cancel = state.shutdown.child_token();
        let _cancel_on_disconnect = cancel.clone().drop_guard();
        *schedule.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
        if self.status_for(&repo.id) == SyncStatus::Running {
            return Ok(status);
        }
        let job = RefreshJob {
            state,
            repo,
            client: self
                .github(&state.cli_runner)
                .automatic(self.refresh.budget.clone()),
            cancel,
            now,
            scale,
        };
        let result = job.run(&req, &mut clock, due).await;
        if !job.cancel.is_cancelled() {
            match result {
                Ok(true) => {
                    clock.success = Some(now);
                    clock.failures = 0;
                    clock.retry = 0;
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(repo_id=%repo.id, "automatic PR refresh failed: {error}");
                    clock.retry = now + (30 << clock.failures.min(5));
                    clock.failures = clock.failures.saturating_add(1);
                }
            }
        }
        Ok(PrRefreshStatus {
            last_success: clock.success,
            failed: clock.failures > 0,
            ..self.refresh.budget.status()
        })
    }
}

struct RefreshJob<'a> {
    state: &'a AppState,
    repo: &'a RepositoryRecord,
    client: GhClient,
    cancel: CancellationToken,
    now: u64,
    scale: u64,
}

impl RefreshJob<'_> {
    async fn run(
        &self,
        req: &PrRefreshRequest,
        clock: &mut Clock,
        due: Due,
    ) -> Result<bool, String> {
        let now = self.now;
        let sync = &self.state.sync;
        let db = &self.state.db;
        let mut probe = Ok(false);
        clock
            .items
            .retain(|_, w| now.saturating_sub(w.checked) < 86400);
        if let Some(id) = &req.item_id {
            let watch = clock.items.entry(id.clone()).or_default();
            if due.item {
                probe = self.check_item(id, watch, req).await;
            }
        }
        // A stale or unavailable PR must not prevent discovery of other PRs.
        let mut seen = HashSet::new();
        let Due {
            full,
            personal,
            inbox,
            ..
        } = due;
        if full {
            clock.inbox = sync
                .run_github_auto_discovery(
                    db,
                    &self.client,
                    self.cancel.clone(),
                    self.repo,
                    None,
                    &mut seen,
                )
                .await?;
            clock.reconciled = now;
            clock.personal = now;
        } else {
            if personal {
                // Overlap by one minute to tolerate indexing delay. A first
                // visit fetches the latest page, then full sweeps repair gaps.
                let since = if clock.personal == 0 {
                    i64::MAX
                } else {
                    clock.personal.saturating_sub(60) as i64
                };
                sync.sync_personal(
                    db,
                    &self.client,
                    &self.cancel,
                    self.repo,
                    None,
                    &mut seen,
                    Some(since),
                )
                .await?;
                clock.personal = now;
            }
            if inbox {
                // A cache hit must not postpone revalidation by another interval.
                clock.inbox = sync
                    .load_page(
                        db,
                        &self.client,
                        self.repo,
                        PrPageRequest::default(),
                        i64::from(req.inbox_seconds).min(super::PAGE_TTL),
                        self.cancel.clone(),
                        &mut seen,
                    )
                    .await?
                    .fetched_at;
            }
        }
        if full || personal || inbox {
            // A listing can also invalidate the active detail between probes.
            // Finish that read under the same budget before notifying the UI.
            if let Some(id) = &req.item_id {
                if probe.is_ok()
                    && db
                        .get_inbox_item_summary(id)
                        .await
                        .map_err(|e| e.to_string())?
                        .is_some_and(|row| {
                            row.repo_id == self.repo.id && row.detail_pending == Some(true)
                        })
                {
                    crate::handlers::refresh_pr_detail(
                        self.state,
                        id,
                        &self.client,
                        false,
                        self.cancel.clone(),
                    )
                    .await
                    .map_err(|e| e.code.to_owned())?;
                    self.publish(Some(id.clone()));
                    return Ok(true);
                }
            }
            self.publish(None);
        }
        Ok(probe? || full || personal || inbox)
    }

    fn publish(&self, id: Option<String>) {
        self.state.events.publish(WsServerEvent::PrRefreshed {
            repo_id: self.repo.id.clone(),
            item_id: id,
        });
    }

    async fn check_item(
        &self,
        id: &str,
        watch: &mut Watch,
        req: &PrRefreshRequest,
    ) -> Result<bool, String> {
        let db = &self.state.db;
        let Some(item) = db
            .get_inbox_item_summary(id)
            .await
            .map_err(|e| e.to_string())?
            .filter(|i| i.repo_id == self.repo.id)
        else {
            return Ok(false);
        };
        let Some(n) = item.pr_number else {
            return Ok(false);
        };
        let checks = match item.checks_state.unwrap_or_default() {
            PrChecksState::Passing => "passing",
            PrChecksState::Failing => "failing",
            PrChecksState::Running => "running",
            PrChecksState::None => "none",
        };
        let interval = if matches!(checks, "running" | "none") {
            req.active_seconds
        } else {
            req.settled_seconds
        };
        let force =
            watch.detailed != 0 && due(self.now, watch.detailed, req.detail_seconds, self.scale);
        if !force && !due(self.now, watch.checked, interval, self.scale) {
            return Ok(false);
        }
        let slug = GithubRepoSlug::parse(&self.repo.slug).map_err(|e| e.to_string())?;
        let activity = self
            .client
            .activity(&slug, n, self.cancel.clone())
            .await
            .map_err(|e| e.to_string())?;
        let record = db
            .get_pr_record(id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("PR missing")?;
        let old_state = if item.status == "draft" {
            "open"
        } else {
            &item.status
        };
        let listing_changed = record.head_sha != activity.head
            || record.base_sha != activity.base
            || record.updated_at < activity.updated
            || old_state != activity.state
            // The aggregate API and our local interpretation of skipped
            // checks can differ. Do not reread identical snapshots forever.
            || (checks != activity.checks && watch.fingerprint.as_ref()!=Some(&activity.fingerprint));
        if listing_changed {
            let number = u32::try_from(n).map_err(|e| e.to_string())?;
            let page = self
                .client
                .current_listing(&slug, number, self.cancel.clone())
                .await
                .map_err(|e| e.to_string())?;
            let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
            self.state
                .sync
                .store_listings(
                    &mut tx,
                    self.repo,
                    &page.viewer,
                    page.entries,
                    false,
                    &self.cancel,
                    &mut HashSet::new(),
                )
                .await?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }
        if force
            || listing_changed
            || item.detail_pending == Some(true)
            || watch
                .fingerprint
                .as_ref()
                .is_some_and(|v| v != &activity.fingerprint)
        {
            crate::handlers::refresh_pr_detail(
                self.state,
                id,
                &self.client,
                true,
                self.cancel.clone(),
            )
            .await
            .map_err(|e| e.code.to_owned())?;
            self.publish(Some(id.to_owned()));
            watch.detailed = self.now;
        }
        if watch.detailed == 0 {
            watch.detailed = self.now;
        }
        watch.checked = self.now;
        watch.fingerprint = Some(activity.fingerprint);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_intervals_and_low_quota_priority() {
        let req = PrRefreshRequest {
            item_id: Some("pr1".into()),
            active_seconds: 30,
            settled_seconds: 60,
            personal_seconds: 120,
            inbox_seconds: 300,
            reconcile_seconds: 900,
            detail_seconds: 1800,
        };
        let mut clock = Clock {
            reconciled: 100,
            personal: 100,
            inbox: 100,
            ..Default::default()
        };
        clock.items.insert(
            "pr1".to_owned(),
            Watch {
                checked: 100,
                detailed: 100,
                ..Default::default()
            },
        );
        assert_eq!(
            clock.due(129, &req, 1),
            Due {
                item: false,
                personal: false,
                inbox: false,
                full: false
            }
        );
        assert_eq!(
            clock.due(220, &req, 1),
            Due {
                item: true,
                personal: true,
                inbox: false,
                full: false
            }
        );
        assert_eq!(
            clock.due(1000, &req, 1),
            Due {
                item: true,
                personal: true,
                inbox: true,
                full: true
            }
        );
        assert_eq!(
            clock.due(5000, &req, 4),
            Due {
                item: true,
                personal: true,
                inbox: false,
                full: false
            }
        );
    }
    #[test]
    fn deadlines_follow_quota() {
        for (remaining, factor) in [(5000, 1), (2500, 2), (999, 4)] {
            let status = PrRefreshStatus {
                remaining: Some(remaining),
                limit: Some(5000),
                ..Default::default()
            };
            assert_eq!(scale(&status), factor);
            assert!(!due(100 + 30 * factor - 1, 100, 30, scale(&status)));
            assert!(due(100 + 30 * factor, 100, 30, scale(&status)));
        }
    }
}
