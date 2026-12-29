use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_core::{
    ItemRole, ProtocolKind, SubscriptionKind, SyncRunResultDto, SyncStatus, WsServerEvent,
};
use coranto_db::inbox::mark_subscription_synced_guarded_tx;
use coranto_db::{CachedPrSyncState, Database, RepositoryRecord, SubscriptionRecord};
use coranto_github::{
    GhClient, GhConfig, GithubError, GithubIngestRequest, GithubIngestor, GithubRepoSlug,
    PullRequestSummary,
};
use coranto_mail::{
    parse_mbox, B4Client, B4Config, IngestRequest, LeiClient, LeiConfig, MailIngestor,
};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::broadcast::EventBus;
use crate::error::HttpError;
use crate::session::unix_secs_now;

const DEFAULT_PR_LIST_LIMIT: u32 = 100;

/// Injectable binary paths, timeout, and user identities used by manual read-only sync.
#[derive(Debug, Clone)]
pub struct SyncCliPaths {
    pub lei_bin: PathBuf,
    pub b4_bin: PathBuf,
    pub gh_bin: PathBuf,
    pub timeout: Duration,
    pub github_logins: Vec<String>,
    pub mail_addresses: Vec<String>,
}

/// RAII guard guaranteeing a repository never remains stuck in [`SyncStatus::Running`]
/// even if the caller's HTTP request future is dropped/cancelled mid-sync.
struct SyncRunGuard {
    repo_id: String,
    subscription_id: Option<String>,
    state: Arc<Mutex<HashMap<String, SyncStatus>>>,
    events: EventBus,
    synced_at: i64,
    items_touched: u64,
    records_processed: u64,
    finished: bool,
}

impl SyncRunGuard {
    fn add_items(&mut self, count: u64) {
        self.items_touched = self.items_touched.saturating_add(count);
    }

    fn add_records(&mut self, count: u64) {
        self.records_processed = self.records_processed.saturating_add(count);
    }

    fn finish(mut self, status: SyncStatus, error: Option<String>) -> (u64, u64, Option<String>) {
        self.finished = true;
        if let Ok(mut map) = self.state.lock() {
            map.insert(self.repo_id.clone(), status);
        }
        self.events.publish(WsServerEvent::SyncCompleted {
            repo_id: self.repo_id.clone(),
            subscription_id: self.subscription_id.clone(),
            status,
            items_touched: self.items_touched,
            error: error.clone(),
            synced_at: self.synced_at,
        });
        (self.items_touched, self.records_processed, error)
    }
}

impl Drop for SyncRunGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if let Ok(mut map) = self.state.lock() {
            map.insert(self.repo_id.clone(), SyncStatus::Failed);
        }
        self.events.publish(WsServerEvent::SyncCompleted {
            repo_id: self.repo_id.clone(),
            subscription_id: self.subscription_id.clone(),
            status: SyncStatus::Failed,
            items_touched: self.items_touched,
            error: Some("sync cancelled".to_owned()),
            synced_at: self.synced_at,
        });
    }
}

/// Tracks per-repository sync state and executes strictly read-only `lei`/`b4`/`gh`
/// sync jobs using the daemon's shared `CliRunner`.
#[derive(Clone)]
pub struct SyncManager {
    paths: Arc<SyncCliPaths>,
    github_logins: Arc<HashSet<String>>,
    mail_addresses: Arc<Vec<String>>,
    state: Arc<Mutex<HashMap<String, SyncStatus>>>,
    tasks: Arc<Mutex<JoinSet<()>>>,
}

impl SyncManager {
    pub fn new(paths: SyncCliPaths) -> Self {
        let github_logins = paths
            .github_logins
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let mail_addresses = paths
            .mail_addresses
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            paths: Arc::new(paths),
            github_logins: Arc::new(github_logins),
            mail_addresses: Arc::new(mail_addresses),
            state: Arc::new(Mutex::new(HashMap::new())),
            tasks: Arc::new(Mutex::new(JoinSet::new())),
        }
    }

    /// Awaits all currently tracked background sync tasks without holding the
    /// internal lock across `.await`. Must be called after `shutdown` is
    /// cancelled and the HTTP server has drained so no new syncs can spawn.
    pub async fn shutdown(&self) {
        loop {
            let mut batch = {
                let mut set = self
                    .tasks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if set.is_empty() {
                    break;
                }
                std::mem::take(&mut *set)
            };
            while batch.join_next().await.is_some() {}
        }
    }

    fn spawn_tracked(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut set = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Reap already-finished tasks so long-lived daemons do not retain JoinHandles.
        while set.try_join_next().is_some() {}
        set.spawn(fut);
    }

    pub fn status_for(&self, repo_id: &str) -> SyncStatus {
        self.state
            .lock()
            .ok()
            .and_then(|map| map.get(repo_id).copied())
            .unwrap_or(SyncStatus::Idle)
    }

    fn begin_guard(
        &self,
        repo_id: &str,
        subscription_id: Option<String>,
        events: &EventBus,
        synced_at: i64,
    ) -> Result<SyncRunGuard, HttpError> {
        let mut map = self
            .state
            .lock()
            .map_err(|_| HttpError::internal("sync_lock_error", "sync state lock poisoned"))?;
        if map.get(repo_id) == Some(&SyncStatus::Running) {
            return Err(HttpError::conflict(
                "sync_in_progress",
                format!("sync is already running for repository `{repo_id}`"),
            ));
        }
        map.insert(repo_id.to_owned(), SyncStatus::Running);
        Ok(SyncRunGuard {
            repo_id: repo_id.to_owned(),
            subscription_id,
            state: self.state.clone(),
            events: events.clone(),
            synced_at,
            items_touched: 0,
            records_processed: 0,
            finished: false,
        })
    }

    fn github_role_for(&self, author_login: &str) -> ItemRole {
        if self
            .github_logins
            .contains(&author_login.trim().to_ascii_lowercase())
        {
            ItemRole::Authored
        } else {
            ItemRole::ToReview
        }
    }

    fn github_review_requested_in_payload(&self, review_requests: &[String]) -> Option<bool> {
        if self.github_logins.is_empty() {
            return None;
        }
        Some(review_requests.iter().any(|login| {
            self.github_logins
                .contains(&login.trim().to_ascii_lowercase())
        }))
    }

    /// Spawns a daemon-owned background sync for a single subscription so an
    /// HTTP client disconnect or timeout never cancels an in-flight sync.
    ///
    /// Acquires the repository sync lock synchronously before spawning so
    /// concurrent requests fail fast with `409 sync_in_progress`.
    pub fn spawn_subscription_sync(
        &self,
        db: Database,
        runner: CliRunner,
        events: EventBus,
        shutdown: CancellationToken,
        repo: RepositoryRecord,
        sub: SubscriptionRecord,
    ) -> Result<(SyncRunResultDto, oneshot::Receiver<SyncRunResultDto>), HttpError> {
        let synced_at = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let mut guard = self.begin_guard(&repo.id, Some(sub.id.clone()), &events, synced_at)?;
        let initial = SyncRunResultDto {
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            status: SyncStatus::Running,
            items_touched: 0,
            records_processed: 0,
            error: None,
            synced_at,
        };
        events.publish(WsServerEvent::SyncProgress {
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            stage: "starting".to_owned(),
            message: format!("starting read-only sync for `{}`", repo.slug),
        });
        let (tx, rx) = oneshot::channel();
        let this = self.clone();
        self.spawn_tracked(async move {
            let result = this
                .execute_subscription_with_guard(
                    &db, &runner, &events, shutdown, &repo, &sub, synced_at, &mut guard,
                )
                .await;
            let (status, error) = match result {
                Ok(()) => (SyncStatus::Succeeded, None),
                Err(err_msg) => (SyncStatus::Failed, Some(err_msg)),
            };
            let (items_touched, records_processed, error) = guard.finish(status, error);
            let _ = tx.send(SyncRunResultDto {
                repo_id: repo.id,
                subscription_id: Some(sub.id),
                status,
                items_touched,
                records_processed,
                error,
                synced_at,
            });
        });
        Ok((initial, rx))
    }

    /// Runs read-only sync for a single subscription, emitting typed WS progress
    /// and completion events. Always cancels cleanly on drop or `shutdown`.
    pub async fn sync_subscription(
        &self,
        db: &Database,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        sub: &SubscriptionRecord,
    ) -> Result<SyncRunResultDto, HttpError> {
        let synced_at = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let mut guard = self.begin_guard(&repo.id, Some(sub.id.clone()), events, synced_at)?;
        tracing::info!(
            component = "sync",
            repo_id = %repo.id,
            subscription_id = %sub.id,
            "starting subscription sync"
        );
        events.publish(WsServerEvent::SyncProgress {
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            stage: "starting".to_owned(),
            message: format!("starting read-only sync for `{}`", repo.slug),
        });

        let outcome = self
            .execute_subscription_with_guard(
                db, runner, events, shutdown, repo, sub, synced_at, &mut guard,
            )
            .await;

        let (status, error) = match outcome {
            Ok(()) => (SyncStatus::Succeeded, None),
            Err(err_msg) => (SyncStatus::Failed, Some(err_msg)),
        };

        let (items_touched, records_processed, error) = guard.finish(status, error);
        if let Some(ref err_msg) = error {
            tracing::warn!(
                component = "sync",
                repo_id = %repo.id,
                subscription_id = %sub.id,
                items_touched,
                records_processed,
                error = %err_msg,
                "subscription sync failed"
            );
        } else {
            tracing::info!(
                component = "sync",
                repo_id = %repo.id,
                subscription_id = %sub.id,
                items_touched,
                records_processed,
                "subscription sync completed"
            );
        }
        Ok(SyncRunResultDto {
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            status,
            items_touched,
            records_processed,
            error,
            synced_at,
        })
    }

    /// Spawns a daemon-owned background sync for all enabled subscriptions of a
    /// repository so an HTTP client disconnect or timeout never aborts it.
    pub fn spawn_repository_sync(
        &self,
        db: Database,
        runner: CliRunner,
        events: EventBus,
        shutdown: CancellationToken,
        repo: RepositoryRecord,
        subscriptions: Vec<SubscriptionRecord>,
    ) -> Result<(SyncRunResultDto, oneshot::Receiver<SyncRunResultDto>), HttpError> {
        let synced_at = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let mut guard = self.begin_guard(&repo.id, None, &events, synced_at)?;
        let enabled_count = subscriptions.iter().filter(|s| s.enabled).count();
        tracing::info!(
            component = "sync",
            repo_id = %repo.id,
            enabled_subscriptions = enabled_count,
            "spawning background repository sync"
        );
        let initial = SyncRunResultDto {
            repo_id: repo.id.clone(),
            subscription_id: None,
            status: SyncStatus::Running,
            items_touched: 0,
            records_processed: 0,
            error: None,
            synced_at,
        };
        events.publish(WsServerEvent::SyncProgress {
            repo_id: repo.id.clone(),
            subscription_id: None,
            stage: "starting".to_owned(),
            message: format!(
                "starting read-only sync for `{}` ({enabled_count} enabled subscriptions)",
                repo.slug
            ),
        });
        let (tx, rx) = oneshot::channel();
        let this = self.clone();
        self.spawn_tracked(async move {
            let first_error = this
                .execute_repository_with_guard(
                    &db,
                    &runner,
                    &events,
                    shutdown,
                    &repo,
                    &subscriptions,
                    synced_at,
                    &mut guard,
                )
                .await;
            let status = if first_error.is_some() {
                SyncStatus::Failed
            } else {
                SyncStatus::Succeeded
            };
            let (items_touched, records_processed, error) = guard.finish(status, first_error);
            if let Some(ref err_msg) = error {
                tracing::warn!(
                    component = "sync",
                    repo_id = %repo.id,
                    items_touched,
                    records_processed,
                    error = %err_msg,
                    "background repository sync failed"
                );
            } else {
                tracing::info!(
                    component = "sync",
                    repo_id = %repo.id,
                    items_touched,
                    records_processed,
                    "background repository sync completed"
                );
            }
            let _ = tx.send(SyncRunResultDto {
                repo_id: repo.id,
                subscription_id: None,
                status,
                items_touched,
                records_processed,
                error,
                synced_at,
            });
        });
        Ok((initial, rx))
    }

    /// Runs read-only sync for all enabled subscriptions of a repository.
    pub async fn sync_repository(
        &self,
        db: &Database,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        subscriptions: &[SubscriptionRecord],
    ) -> Result<SyncRunResultDto, HttpError> {
        let synced_at = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let mut guard = self.begin_guard(&repo.id, None, events, synced_at)?;
        let enabled_count = subscriptions.iter().filter(|s| s.enabled).count();

        events.publish(WsServerEvent::SyncProgress {
            repo_id: repo.id.clone(),
            subscription_id: None,
            stage: "starting".to_owned(),
            message: format!(
                "starting read-only sync for `{}` ({enabled_count} enabled subscriptions)",
                repo.slug
            ),
        });

        let first_error = self
            .execute_repository_with_guard(
                db,
                runner,
                events,
                shutdown,
                repo,
                subscriptions,
                synced_at,
                &mut guard,
            )
            .await;

        let status = if first_error.is_some() {
            SyncStatus::Failed
        } else {
            SyncStatus::Succeeded
        };
        let (items_touched, records_processed, error) = guard.finish(status, first_error);

        Ok(SyncRunResultDto {
            repo_id: repo.id.clone(),
            subscription_id: None,
            status,
            items_touched,
            records_processed,
            error,
            synced_at,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_repository_with_guard(
        &self,
        db: &Database,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        subscriptions: &[SubscriptionRecord],
        synced_at: i64,
        guard: &mut SyncRunGuard,
    ) -> Option<String> {
        let mut first_error: Option<String> = None;
        let mut processed_prs: HashSet<u64> = HashSet::new();

        // Automatically discover authored and review-requested open PRs for
        // every GitHub PR repository even when it has zero manual subscriptions.
        if repo.protocol == ProtocolKind::GithubPr && !shutdown.is_cancelled() {
            events.publish(WsServerEvent::SyncProgress {
                repo_id: repo.id.clone(),
                subscription_id: None,
                stage: "discovering".to_owned(),
                message: format!(
                    "discovering authored and review-requested PRs for `{}`",
                    repo.slug
                ),
            });
            if let Err(err_msg) = self
                .run_github_auto_discovery(
                    db,
                    runner,
                    events,
                    shutdown.clone(),
                    repo,
                    synced_at,
                    guard,
                    &mut processed_prs,
                )
                .await
            {
                if first_error.is_none() {
                    first_error = Some(err_msg);
                }
            }
        }

        for sub in subscriptions.iter().filter(|s| s.enabled) {
            if shutdown.is_cancelled() {
                if first_error.is_none() {
                    first_error = Some("sync cancelled due to daemon shutdown".to_owned());
                }
                break;
            }
            // Never broadcast raw subscription queries over WebSocket.
            events.publish(WsServerEvent::SyncProgress {
                repo_id: repo.id.clone(),
                subscription_id: Some(sub.id.clone()),
                stage: "fetching".to_owned(),
                message: format!("fetching subscription `{}`", sub.id),
            });
            if let Err(err_msg) = self
                .run_single_subscription(
                    db,
                    runner,
                    events,
                    shutdown.clone(),
                    repo,
                    sub,
                    synced_at,
                    guard,
                    Some(&mut processed_prs),
                )
                .await
            {
                if first_error.is_none() {
                    first_error = Some(err_msg);
                }
                if shutdown.is_cancelled() {
                    break;
                }
            }
        }
        first_error
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_github_auto_discovery(
        &self,
        db: &Database,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        synced_at: i64,
        guard: &mut SyncRunGuard,
        processed_prs: &mut HashSet<u64>,
    ) -> Result<(), String> {
        let slug = GithubRepoSlug::parse(&repo.slug).map_err(|e| e.to_string())?;
        let client = GhClient::new(
            runner.clone(),
            GhConfig {
                bin: self.paths.gh_bin.clone(),
                timeout: self.paths.timeout,
                ..GhConfig::default()
            },
        );

        let mut list_errors: Vec<String> = Vec::new();
        let mut authored_prs: BTreeSet<u64> = BTreeSet::new();
        let mut review_requested_prs: BTreeSet<u64> = BTreeSet::new();
        let mut discovered_map: BTreeMap<u64, PullRequestSummary> = BTreeMap::new();
        let mut truncated = false;
        let mut review_requested_discovery_ok = false;

        match client
            .list_authored_open_pull_requests(&slug, DEFAULT_PR_LIST_LIMIT + 1, shutdown.clone())
            .await
        {
            Ok(list) => {
                if list.len() > DEFAULT_PR_LIST_LIMIT as usize {
                    truncated = true;
                }
                for item in list.into_iter().take(DEFAULT_PR_LIST_LIMIT as usize) {
                    authored_prs.insert(item.number);
                    discovered_map.entry(item.number).or_insert(item);
                }
            }
            Err(err) => {
                if shutdown.is_cancelled() {
                    return Err("sync cancelled due to daemon shutdown".to_owned());
                }
                list_errors.push(format!("authored PR discovery: {err}"));
            }
        }

        if !shutdown.is_cancelled() {
            match client
                .list_review_requested_open_pull_requests(
                    &slug,
                    DEFAULT_PR_LIST_LIMIT + 1,
                    shutdown.clone(),
                )
                .await
            {
                Ok(list) => {
                    review_requested_discovery_ok = true;
                    if list.len() > DEFAULT_PR_LIST_LIMIT as usize {
                        truncated = true;
                    }
                    for item in list.into_iter().take(DEFAULT_PR_LIST_LIMIT as usize) {
                        review_requested_prs.insert(item.number);
                        discovered_map.entry(item.number).or_insert(item);
                    }
                }
                Err(err) => {
                    if shutdown.is_cancelled() {
                        return Err("sync cancelled due to daemon shutdown".to_owned());
                    }
                    list_errors.push(format!("review-requested PR discovery: {err}"));
                }
            }
        }

        // If both discovery calls failed, surface the error directly without
        // attempting to reconcile cached PRs against an empty discovery set.
        if !list_errors.is_empty() && discovered_map.is_empty() {
            return Err(list_errors.join("; "));
        }

        let cached_states = db
            .list_cached_pr_sync_states_for_repo(&repo.id)
            .await
            .map_err(|e| e.to_string())?;
        let mut cached_by_pr: HashMap<u64, CachedPrSyncState> =
            HashMap::with_capacity(cached_states.len());
        let mut pr_numbers: BTreeSet<u64> = discovered_map.keys().copied().collect();
        for cached in cached_states {
            if matches!(
                cached.status.to_ascii_lowercase().as_str(),
                "open" | "draft"
            ) {
                pr_numbers.insert(cached.pr_number);
            }
            cached_by_pr.insert(cached.pr_number, cached);
        }

        let mut pr_errors: Vec<String> = Vec::new();
        for pr_number in pr_numbers {
            if shutdown.is_cancelled() {
                return Err("sync cancelled due to daemon shutdown".to_owned());
            }
            let in_review_requested = review_requested_prs.contains(&pr_number);
            let expected_review_requested = if review_requested_discovery_ok {
                Some(in_review_requested)
            } else if in_review_requested {
                Some(true)
            } else {
                None
            };

            if let (Some(remote), Some(cached)) =
                (discovered_map.get(&pr_number), cached_by_pr.get(&pr_number))
            {
                let review_flag_matches = expected_review_requested
                    .is_none_or(|flag| cached.review_requested_for_me == flag);
                if review_flag_matches && can_skip_unchanged_pr(remote, cached, synced_at) {
                    processed_prs.insert(pr_number);
                    continue;
                }
            }

            let pr = match client
                .fetch_pull_request(&slug, pr_number, shutdown.clone())
                .await
            {
                Ok(pr) => pr,
                Err(GithubError::NotFound(_)) if !discovered_map.contains_key(&pr_number) => {
                    continue;
                }
                Err(err) => {
                    if shutdown.is_cancelled() {
                        return Err("sync cancelled due to daemon shutdown".to_owned());
                    }
                    let msg = format!("PR #{pr_number}: {err}");
                    events.publish(WsServerEvent::SyncProgress {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        stage: "pr_error".to_owned(),
                        message: format!("failed to sync {msg}"),
                    });
                    pr_errors.push(msg);
                    continue;
                }
            };

            let initial_role = if authored_prs.contains(&pr_number) {
                ItemRole::Authored
            } else {
                self.github_role_for(&pr.author_login)
            };
            let review_requested_flag = if in_review_requested {
                Some(true)
            } else if review_requested_discovery_ok {
                Some(
                    self.github_review_requested_in_payload(&pr.review_requests)
                        .unwrap_or(false),
                )
            } else {
                self.github_review_requested_in_payload(&pr.review_requests)
            };

            let summary = match GithubIngestor::ingest_pull_request_with_options(
                db,
                &GithubIngestRequest {
                    repo_id: repo.id.clone(),
                    subscription_id: None,
                    synced_at,
                },
                &pr,
                initial_role,
                review_requested_flag,
            )
            .await
            {
                Ok(summary) => summary,
                Err(err) => {
                    let msg = format!("PR #{pr_number}: {err}");
                    events.publish(WsServerEvent::SyncProgress {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        stage: "pr_error".to_owned(),
                        message: format!("failed to ingest {msg}"),
                    });
                    pr_errors.push(msg);
                    continue;
                }
            };
            processed_prs.insert(pr_number);
            guard.add_items(1);
            guard.add_records(
                u64::try_from(
                    summary.commits_count + summary.comments_upserted + summary.checks_upserted,
                )
                .unwrap_or(u64::MAX),
            );
        }

        if truncated {
            list_errors.push(format!(
                "automatic PR discovery matched more than {DEFAULT_PR_LIST_LIMIT} pull requests"
            ));
        }
        if !pr_errors.is_empty() {
            list_errors.push(format!(
                "failed to sync {} PR(s): {}",
                pr_errors.len(),
                pr_errors.join("; ")
            ));
        }
        if !list_errors.is_empty() {
            return Err(list_errors.join("; "));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_subscription_with_guard(
        &self,
        db: &Database,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        sub: &SubscriptionRecord,
        synced_at: i64,
        guard: &mut SyncRunGuard,
    ) -> Result<(), String> {
        self.run_single_subscription(
            db, runner, events, shutdown, repo, sub, synced_at, guard, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_single_subscription(
        &self,
        db: &Database,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        sub: &SubscriptionRecord,
        synced_at: i64,
        guard: &mut SyncRunGuard,
        mut processed_prs: Option<&mut HashSet<u64>>,
    ) -> Result<(), String> {
        let kind = SubscriptionKind::from_str(&sub.kind).map_err(|e| e.to_string())?;
        if kind.protocol() != repo.protocol {
            return Err(format!(
                "subscription kind `{kind}` does not match repository protocol `{}`",
                repo.protocol
            ));
        }

        match kind {
            SubscriptionKind::LeiQuery => {
                let client = LeiClient::new(
                    runner.clone(),
                    LeiConfig {
                        bin: self.paths.lei_bin.clone(),
                        timeout: self.paths.timeout,
                        ..LeiConfig::default()
                    },
                );
                let bytes = client
                    .query_mbox(&sub.query, shutdown)
                    .await
                    .map_err(|e| e.to_string())?;
                let parsed = parse_mbox(&bytes).map_err(|e| e.to_string())?;
                let summary = MailIngestor::ingest_messages_with_authors(
                    db,
                    &IngestRequest {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        synced_at,
                    },
                    &parsed,
                    &self.mail_addresses,
                )
                .await
                .map_err(|e| e.to_string())?;
                guard.add_items(u64::try_from(summary.items_touched).unwrap_or(u64::MAX));
                guard.add_records(
                    u64::try_from(summary.messages_inserted + summary.messages_skipped)
                        .unwrap_or(u64::MAX),
                );
            }
            SubscriptionKind::B4Mbox => {
                let client = B4Client::new(
                    runner.clone(),
                    B4Config {
                        bin: self.paths.b4_bin.clone(),
                        timeout: self.paths.timeout,
                        ..B4Config::default()
                    },
                );
                let bytes = client
                    .fetch_mbox(&sub.query, shutdown)
                    .await
                    .map_err(|e| e.to_string())?;
                let parsed = parse_mbox(&bytes).map_err(|e| e.to_string())?;
                let summary = MailIngestor::ingest_messages_with_authors(
                    db,
                    &IngestRequest {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        synced_at,
                    },
                    &parsed,
                    &self.mail_addresses,
                )
                .await
                .map_err(|e| e.to_string())?;
                guard.add_items(u64::try_from(summary.items_touched).unwrap_or(u64::MAX));
                guard.add_records(
                    u64::try_from(summary.messages_inserted + summary.messages_skipped)
                        .unwrap_or(u64::MAX),
                );
            }
            SubscriptionKind::GithubPrNumber => {
                let pr_number: u64 = sub.query.trim().parse().map_err(|_| {
                    format!("invalid GitHub PR number in subscription `{}`", sub.id)
                })?;
                if pr_number == 0 {
                    return Err("GitHub PR number must be > 0".to_owned());
                }
                if processed_prs
                    .as_deref()
                    .is_some_and(|seen| seen.contains(&pr_number))
                {
                    let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
                    let _ = mark_subscription_synced_guarded_tx(
                        &mut tx, &repo.id, &sub.id, &sub.kind, &sub.query, synced_at,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    tx.commit().await.map_err(|e| e.to_string())?;
                    return Ok(());
                }
                let slug = GithubRepoSlug::parse(&repo.slug).map_err(|e| e.to_string())?;
                let client = GhClient::new(
                    runner.clone(),
                    GhConfig {
                        bin: self.paths.gh_bin.clone(),
                        timeout: self.paths.timeout,
                        ..GhConfig::default()
                    },
                );
                let pr = client
                    .fetch_pull_request(&slug, pr_number, shutdown)
                    .await
                    .map_err(|e| e.to_string())?;
                let initial_role = self.github_role_for(&pr.author_login);
                let review_requested = self.github_review_requested_in_payload(&pr.review_requests);
                let summary = GithubIngestor::ingest_pull_request_with_options(
                    db,
                    &GithubIngestRequest {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        synced_at,
                    },
                    &pr,
                    initial_role,
                    review_requested,
                )
                .await
                .map_err(|e| e.to_string())?;
                if let Some(seen) = processed_prs.as_deref_mut() {
                    seen.insert(pr_number);
                }
                guard.add_items(1);
                guard.add_records(
                    u64::try_from(
                        summary.commits_count + summary.comments_upserted + summary.checks_upserted,
                    )
                    .unwrap_or(u64::MAX),
                );
            }
            SubscriptionKind::GithubPrQuery => {
                let slug = GithubRepoSlug::parse(&repo.slug).map_err(|e| e.to_string())?;
                let client = GhClient::new(
                    runner.clone(),
                    GhConfig {
                        bin: self.paths.gh_bin.clone(),
                        timeout: self.paths.timeout,
                        ..GhConfig::default()
                    },
                );
                let search = {
                    let q = sub.query.trim();
                    if q.is_empty() || q == "is:open" {
                        None
                    } else {
                        Some(q)
                    }
                };
                // Request one extra item beyond the sync cap so we detect truncation
                // rather than silently reporting a complete sync when more PRs match.
                let list = client
                    .list_pull_requests_with_search(
                        &slug,
                        search,
                        DEFAULT_PR_LIST_LIMIT + 1,
                        shutdown.clone(),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let truncated = list.len() > DEFAULT_PR_LIST_LIMIT as usize;

                let discovered_map: BTreeMap<u64, PullRequestSummary> = list
                    .into_iter()
                    .take(DEFAULT_PR_LIST_LIMIT as usize)
                    .map(|item| (item.number, item))
                    .collect();
                let cached_states = db
                    .list_cached_pr_sync_states_for_repo(&repo.id)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut cached_by_pr: HashMap<u64, CachedPrSyncState> =
                    HashMap::with_capacity(cached_states.len());
                let mut pr_numbers: BTreeSet<u64> = discovered_map.keys().copied().collect();
                for cached in cached_states {
                    if matches!(
                        cached.status.to_ascii_lowercase().as_str(),
                        "open" | "draft"
                    ) {
                        pr_numbers.insert(cached.pr_number);
                    }
                    cached_by_pr.insert(cached.pr_number, cached);
                }

                let mut healthy_prs = 0usize;
                let mut pr_errors: Vec<String> = Vec::new();
                for pr_number in pr_numbers {
                    if shutdown.is_cancelled() {
                        return Err("sync cancelled due to daemon shutdown".to_owned());
                    }
                    if processed_prs
                        .as_deref()
                        .is_some_and(|seen| seen.contains(&pr_number))
                    {
                        continue;
                    }
                    // Skip unchanged PRs whose complete snapshot (including diff
                    // for the current `head_sha`) was synced recently and has no
                    // pending CI checks. Non-terminal CI runs and expired cache
                    // entries always re-fetch so commit check updates (which do
                    // not bump PR `updatedAt`) are never frozen indefinitely.
                    // Tracked open PRs absent from search results are still
                    // fetched so closed/merged/unlabeled PRs reconcile cleanly.
                    if let (Some(remote), Some(cached)) =
                        (discovered_map.get(&pr_number), cached_by_pr.get(&pr_number))
                    {
                        if can_skip_unchanged_pr(remote, cached, synced_at) {
                            if let Some(seen) = processed_prs.as_deref_mut() {
                                seen.insert(pr_number);
                            }
                            continue;
                        }
                    }

                    let pr = match client
                        .fetch_pull_request(&slug, pr_number, shutdown.clone())
                        .await
                    {
                        Ok(pr) => pr,
                        // If a previously tracked PR disappeared remotely (deleted/transferred),
                        // skip it rather than aborting the rest of the repository refresh.
                        Err(GithubError::NotFound(_))
                            if !discovered_map.contains_key(&pr_number) =>
                        {
                            continue;
                        }
                        Err(err) => {
                            if shutdown.is_cancelled() {
                                return Err("sync cancelled due to daemon shutdown".to_owned());
                            }
                            let msg = format!("PR #{pr_number}: {err}");
                            events.publish(WsServerEvent::SyncProgress {
                                repo_id: repo.id.clone(),
                                subscription_id: Some(sub.id.clone()),
                                stage: "pr_error".to_owned(),
                                message: format!("failed to sync {msg}"),
                            });
                            pr_errors.push(msg);
                            continue;
                        }
                    };
                    let initial_role = self.github_role_for(&pr.author_login);
                    let review_requested =
                        self.github_review_requested_in_payload(&pr.review_requests);
                    let summary = match GithubIngestor::ingest_pull_request_with_options(
                        db,
                        &GithubIngestRequest {
                            repo_id: repo.id.clone(),
                            subscription_id: None,
                            synced_at,
                        },
                        &pr,
                        initial_role,
                        review_requested,
                    )
                    .await
                    {
                        Ok(summary) => summary,
                        Err(err) => {
                            let msg = format!("PR #{pr_number}: {err}");
                            events.publish(WsServerEvent::SyncProgress {
                                repo_id: repo.id.clone(),
                                subscription_id: Some(sub.id.clone()),
                                stage: "pr_error".to_owned(),
                                message: format!("failed to ingest {msg}"),
                            });
                            pr_errors.push(msg);
                            continue;
                        }
                    };
                    if let Some(seen) = processed_prs.as_deref_mut() {
                        seen.insert(pr_number);
                    }
                    healthy_prs += 1;
                    guard.add_items(1);
                    guard.add_records(
                        u64::try_from(
                            summary.commits_count
                                + summary.comments_upserted
                                + summary.checks_upserted,
                        )
                        .unwrap_or(u64::MAX),
                    );
                }

                if truncated {
                    return Err(format!(
                        "GitHub PR query matched more than {DEFAULT_PR_LIST_LIMIT} pull requests; \
                         narrow the subscription query to avoid incomplete sync"
                    ));
                }
                if !pr_errors.is_empty() {
                    if healthy_prs > 0 {
                        let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
                        let _ = mark_subscription_synced_guarded_tx(
                            &mut tx, &repo.id, &sub.id, &sub.kind, &sub.query, synced_at,
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                        tx.commit().await.map_err(|e| e.to_string())?;
                    }
                    return Err(format!(
                        "failed to sync {} PR(s): {}",
                        pr_errors.len(),
                        pr_errors.join("; ")
                    ));
                }
            }
        }

        // Guard last_synced_at update with the exact kind + query captured at sync
        // start so a concurrent PATCH editing this subscription is never stamped by
        // the stale sync.
        let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
        let _ = mark_subscription_synced_guarded_tx(
            &mut tx, &repo.id, &sub.id, &sub.kind, &sub.query, synced_at,
        )
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;

        Ok(())
    }
}

/// Maximum age (seconds) for skipping an unchanged GitHub PR snapshot on
/// incremental sync. Bounds check-run staleness because commit check runs can
/// change without bumping the PR's `updatedAt` timestamp.
const PR_SKIP_CACHE_TTL_SECS: i64 = 300;

fn can_skip_unchanged_pr(
    remote: &PullRequestSummary,
    cached: &CachedPrSyncState,
    synced_at: i64,
) -> bool {
    let remote_status = pr_summary_status(remote);
    let Some(last_synced_at) = cached.last_synced_at else {
        return false;
    };
    let within_ttl = synced_at >= last_synced_at
        && synced_at.saturating_sub(last_synced_at) < PR_SKIP_CACHE_TTL_SECS;
    cached.has_current_diff
        && !cached.has_pending_checks
        && within_ttl
        && remote.updated_at > 0
        && cached.updated_at >= remote.updated_at
        && cached.status.eq_ignore_ascii_case(&remote_status)
}

fn pr_summary_status(summary: &PullRequestSummary) -> String {
    if summary.is_draft && summary.state.eq_ignore_ascii_case("OPEN") {
        "draft".to_owned()
    } else {
        summary.state.to_ascii_lowercase()
    }
}

/// Validates repository protocol against a slug when creating or updating repos.
pub fn validate_repo_slug(protocol: ProtocolKind, raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    match protocol {
        ProtocolKind::GithubPr => {
            let parsed = GithubRepoSlug::parse(trimmed)
                .map_err(|err| HttpError::bad_request("invalid_repo_slug", err.to_string()))?;
            Ok(parsed.full_name())
        }
        ProtocolKind::MailingList => {
            if trimmed.is_empty()
                || trimmed.starts_with('-')
                || trimmed.contains("..")
                || !trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
            {
                return Err(HttpError::bad_request(
                    "invalid_repo_slug",
                    format!("invalid mailing list repository slug `{raw}`"),
                ));
            }
            Ok(trimmed.to_owned())
        }
    }
}
