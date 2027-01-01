use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_core::inbox::{PrPageRequest, PrPageResponse};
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

mod refresh;

pub(crate) const PAGE_TTL: i64 = 300;
pub(crate) const CURSOR_TTL: i64 = 1800;
pub(crate) const PAGE_RETENTION: i64 = 86400;

pub(crate) fn page_key(repo: &RepositoryRecord, request: &PrPageRequest) -> Result<String, String> {
    let mut req = request.clone();
    req.refresh = false;
    if req.sort.as_deref() == Some("updated") {
        req.sort = None;
    }
    req.labels.sort();
    Ok(coranto_db::sha256_hex(
        &serde_json::to_string(&("repository-label-v1", &repo.slug, &req))
            .map_err(|e| e.to_string())?,
    ))
}

pub(crate) struct PageLoad {
    pub page: PrPageResponse,
    changed: u64,
    fetched_at: u64,
}

pub(crate) async fn cached_page(
    db: &Database,
    repo: &RepositoryRecord,
    key: &str,
    max_age: i64,
) -> Result<Option<PageLoad>, String> {
    let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
    let row = sqlx::query_as::<_, (String, i64)>(
        "SELECT result, fetched_at FROM pr_pages
         WHERE repo_id=? AND scope=? AND fetched_at>? AND fetched_at<=?",
    )
    .bind(&repo.id)
    .bind(key)
    .bind(now - max_age)
    .bind(now)
    .fetch_optional(db.pool())
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.and_then(|(raw, fetched)| {
        let mut page = serde_json::from_str::<PrPageResponse>(&raw).ok()?;
        page.cached = true;
        Some(PageLoad {
            page,
            changed: 0,
            fetched_at: u64::try_from(fetched).ok()?,
        })
    }))
}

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

type SyncStates = Arc<Mutex<HashMap<String, (SyncStatus, CancellationToken)>>>;

/// RAII guard guaranteeing a repository never remains stuck in [`SyncStatus::Running`]
/// even if the caller's HTTP request future is dropped/cancelled mid-sync.
struct SyncRunGuard {
    repo_id: String,
    subscription_id: Option<String>,
    state: SyncStates,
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
            map.insert(self.repo_id.clone(), (status, CancellationToken::new()));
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
            map.insert(
                self.repo_id.clone(),
                (SyncStatus::Failed, CancellationToken::new()),
            );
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

type DetailLock = std::sync::Weak<tokio::sync::Mutex<()>>;

/// Tracks per-repository sync state and executes strictly read-only `lei`/`b4`/`gh`
/// sync jobs using the daemon's shared `CliRunner`.
#[derive(Clone)]
pub struct SyncManager {
    paths: Arc<SyncCliPaths>,
    git_bin: PathBuf,
    github_logins: Arc<HashSet<String>>,
    mail_addresses: Arc<Vec<String>>,
    state: SyncStates,
    tasks: Arc<Mutex<JoinSet<()>>>,
    refresh: Arc<refresh::Scheduler>,
    detail_locks: Arc<Mutex<HashMap<String, DetailLock>>>,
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
            git_bin: PathBuf::from("git"),
            github_logins: Arc::new(github_logins),
            mail_addresses: Arc::new(mail_addresses),
            state: Arc::new(Mutex::new(HashMap::new())),
            tasks: Arc::new(Mutex::new(JoinSet::new())),
            refresh: Default::default(),
            detail_locks: Default::default(),
        }
    }

    pub(crate) fn with_git_bin(mut self, git: PathBuf) -> Self {
        self.git_bin = git;
        self
    }

    async fn sync_mainline(
        &self,
        repo: &RepositoryRecord,
        runner: &CliRunner,
        events: &EventBus,
        shutdown: &CancellationToken,
        subscription_id: Option<String>,
    ) -> Result<(), String> {
        if let Some(store) = crate::managed_git::ManagedGit::for_repo(
            repo,
            runner,
            &self.git_bin,
            self.paths.timeout,
            shutdown.child_token(),
        )
        .map_err(|e| e.to_string())?
        {
            events.publish(WsServerEvent::SyncProgress {
                completed: None,
                total: None,
                repo_id: repo.id.clone(),
                subscription_id,
                stage: "mainline".to_owned(),
                message: "正在同步托管仓库默认分支".to_owned(),
            });
            store.sync().await.map_err(|e| e.to_string())?;
        }
        Ok(())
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

    pub(crate) fn has_active_tasks(&self) -> bool {
        let mut tasks = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while tasks.try_join_next().is_some() {}
        !tasks.is_empty()
    }

    pub fn status_for(&self, repo_id: &str) -> SyncStatus {
        self.state
            .lock()
            .ok()
            .and_then(|map| map.get(repo_id).map(|v| v.0))
            .unwrap_or(SyncStatus::Idle)
    }

    pub fn stop(&self, id: &str) -> Result<(), HttpError> {
        let state = self
            .state
            .lock()
            .map_err(|_| HttpError::internal("sync_lock_error", "sync lock poisoned"))?;
        if let Some((SyncStatus::Running, cancel)) = state.get(id) {
            cancel.cancel();
        }
        Ok(())
    }

    fn begin_guard(
        &self,
        repo_id: &str,
        subscription_id: Option<String>,
        events: &EventBus,
        synced_at: i64,
        cancel: &CancellationToken,
    ) -> Result<SyncRunGuard, HttpError> {
        let mut map = self
            .state
            .lock()
            .map_err(|_| HttpError::internal("sync_lock_error", "sync state lock poisoned"))?;
        if map.get(repo_id).is_some_and(|v| v.0 == SyncStatus::Running) {
            return Err(HttpError::conflict(
                "sync_in_progress",
                format!("sync is already running for repository `{repo_id}`"),
            ));
        }
        self.refresh.interrupt(repo_id);
        map.insert(repo_id.to_owned(), (SyncStatus::Running, cancel.clone()));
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
        let shutdown = shutdown.child_token();
        let mut guard = self.begin_guard(
            &repo.id,
            Some(sub.id.clone()),
            &events,
            synced_at,
            &shutdown,
        )?;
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
            completed: None,
            total: None,
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            stage: "starting".to_owned(),
            message: format!("starting read-only sync for `{}`", repo.slug),
        });
        let cancel = shutdown.clone();
        let (tx, rx) = oneshot::channel();
        let this = self.clone();
        self.spawn_tracked(async move {
            let result = this
                .execute_subscription_with_guard(
                    &db, &runner, &events, shutdown, &repo, &sub, synced_at, &mut guard,
                )
                .await;
            let (status, error) = match result {
                _ if cancel.is_cancelled() => (SyncStatus::Cancelled, None),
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
        let shutdown = shutdown.child_token();
        let mut guard =
            self.begin_guard(&repo.id, Some(sub.id.clone()), events, synced_at, &shutdown)?;
        tracing::info!(
            component = "sync",
            repo_id = %repo.id,
            subscription_id = %sub.id,
            "starting subscription sync"
        );
        events.publish(WsServerEvent::SyncProgress {
            completed: None,
            total: None,
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            stage: "starting".to_owned(),
            message: format!("starting read-only sync for `{}`", repo.slug),
        });

        let cancel = shutdown.clone();
        let outcome = self
            .execute_subscription_with_guard(
                db, runner, events, shutdown, repo, sub, synced_at, &mut guard,
            )
            .await;

        let (status, error) = match outcome {
            _ if cancel.is_cancelled() => (SyncStatus::Cancelled, None),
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
        let shutdown = shutdown.child_token();
        let mut guard = self.begin_guard(&repo.id, None, &events, synced_at, &shutdown)?;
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
            completed: None,
            total: None,
            repo_id: repo.id.clone(),
            subscription_id: None,
            stage: "starting".to_owned(),
            message: format!(
                "starting read-only sync for `{}` ({enabled_count} enabled subscriptions)",
                repo.slug
            ),
        });
        let cancel = shutdown.clone();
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
            let first_error = if cancel.is_cancelled() {
                None
            } else {
                first_error
            };
            let status = if cancel.is_cancelled() {
                SyncStatus::Cancelled
            } else if first_error.is_some() {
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
        let shutdown = shutdown.child_token();
        let mut guard = self.begin_guard(&repo.id, None, events, synced_at, &shutdown)?;
        let enabled_count = subscriptions.iter().filter(|s| s.enabled).count();

        events.publish(WsServerEvent::SyncProgress {
            completed: None,
            total: None,
            repo_id: repo.id.clone(),
            subscription_id: None,
            stage: "starting".to_owned(),
            message: format!(
                "starting read-only sync for `{}` ({enabled_count} enabled subscriptions)",
                repo.slug
            ),
        });

        let cancel = shutdown.clone();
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

        let first_error = if cancel.is_cancelled() {
            None
        } else {
            first_error
        };
        let status = if cancel.is_cancelled() {
            SyncStatus::Cancelled
        } else if first_error.is_some() {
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
        let mut processed_prs = HashSet::new();
        // Git object transfer must not hold up the independent GitHub API.
        let discovery = async {
            if repo.protocol != ProtocolKind::GithubPr || shutdown.is_cancelled() {
                return Ok(false);
            }
            events.publish(WsServerEvent::SyncProgress {
                completed: None,
                total: None,
                repo_id: repo.id.clone(),
                subscription_id: None,
                stage: "discovering".into(),
                message: format!("discovering open PRs for {}", repo.slug),
            });
            self.run_github_auto_discovery(
                db,
                &self.github(runner),
                shutdown.clone(),
                repo,
                Some(guard),
                &mut processed_prs,
            )
            .await?;
            Ok(true)
        };
        let (mainline, listing) = tokio::join!(
            self.sync_mainline(repo, runner, events, &shutdown, None),
            discovery
        );
        let loaded_first_page = matches!(listing, Ok(true));
        let mut first_error = mainline.err().or_else(|| listing.err());

        for sub in subscriptions.iter().filter(|s| s.enabled) {
            if shutdown.is_cancelled() {
                if first_error.is_none() {
                    first_error = Some("sync cancelled due to daemon shutdown".to_owned());
                }
                break;
            }
            // A legacy catch-all rule uses the same on-demand repository
            // traversal. Avoid issuing another, limited search for the same PRs.
            if loaded_first_page
                && sub.kind == SubscriptionKind::GithubPrQuery.as_str()
                && matches!(sub.query.trim(), "" | "is:open")
            {
                if let Err(err) = mark_synced(db, repo, sub, synced_at).await {
                    first_error.get_or_insert(err);
                }
                continue;
            }
            // Never broadcast raw subscription queries over WebSocket.
            events.publish(WsServerEvent::SyncProgress {
                completed: None,
                total: None,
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
        client: &GhClient,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        mut guard: Option<&mut SyncRunGuard>,
        processed_prs: &mut HashSet<u64>,
    ) -> Result<u64, String> {
        let req = PrPageRequest {
            // Manual sync always bypasses the cache. An automatic full pass can
            // share a just-completed homepage read with a connected browser.
            refresh: guard.is_some(),
            ..Default::default()
        };
        let PageLoad {
            page,
            changed,
            fetched_at,
        } = self
            .load_page(db, client, repo, req, 60, shutdown.clone(), processed_prs)
            .await?;
        if let Some(guard) = guard.as_deref_mut() {
            guard.add_items(changed);
            guard.add_records(changed);
            guard.events.publish(WsServerEvent::SyncProgress {
                repo_id: repo.id.clone(),
                subscription_id: None,
                stage: "pr_page".into(),
                message: format!("已加载最近更新的 {} 条开放 PR", page.count),
                completed: None,
                total: None,
            });
        }
        let personal_count = self
            .sync_personal(
                db,
                client,
                &shutdown,
                repo,
                guard.as_deref_mut(),
                processed_prs,
                None,
            )
            .await?;
        if let Some(guard) = guard {
            guard.events.publish(WsServerEvent::SyncProgress {
                completed: Some(page.count),
                total: Some(page.count),
                repo_id: repo.id.clone(),
                subscription_id: None,
                stage: "pr_summary".into(),
                message: format!(
                    "个人相关 {personal_count} 条 · 首页 {} 条 · 首页缓存命中 {} · 共 {} 条开放 PR",
                    page.count,
                    u64::from(page.count).saturating_sub(changed),
                    page.total
                ),
            });
        }
        Ok(fetched_at)
    }

    #[allow(clippy::too_many_arguments)]
    async fn sync_personal(
        &self,
        db: &Database,
        client: &GhClient,
        shutdown: &CancellationToken,
        repo: &RepositoryRecord,
        mut guard: Option<&mut SyncRunGuard>,
        processed_prs: &mut HashSet<u64>,
        since: Option<i64>,
    ) -> Result<usize, String> {
        let slug = GithubRepoSlug::parse(&repo.slug).map_err(|e| e.to_string())?;
        // Unlike general browsing, each personal queue must be complete. Keep
        // the last complete membership if cancellation interrupts pagination.
        let mut personal = HashSet::new();
        let mut viewer = None;
        for (scope, label) in [
            ("requested", "待我评审"),
            ("authored", "我提交的"),
            ("involved", "我参与的"),
        ] {
            let mut cursor = None;
            let mut before = None;
            let mut seen = HashSet::new();
            let mut numbers = HashSet::new();
            let mut scanned = 0;
            let mut total = None;
            loop {
                if shutdown.is_cancelled() {
                    return Err("sync cancelled".into());
                }
                if let Some(guard) = guard.as_deref() {
                    guard.events.publish(WsServerEvent::SyncProgress {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        stage: "pr_personal".into(),
                        message: format!("同步{label} · 已加载 {} 条", numbers.len()),
                        completed: Some(numbers.len() as u32),
                        total,
                    });
                }
                let batch = if since.is_some() {
                    client
                        .recent_personal_page(&slug, scope, cursor, shutdown.clone())
                        .await
                } else {
                    client
                        .personal_pr_page(&slug, scope, before.as_deref(), cursor, shutdown.clone())
                        .await
                }
                .map_err(|e| e.to_string())?;
                if viewer.get_or_insert_with(|| batch.viewer.clone()) != &batch.viewer {
                    return Err("GitHub viewer changed during sync".into());
                }
                total.get_or_insert(batch.total as u32);
                let oldest = batch.entries.last().map(|e| e.summary.updated_at);
                let last = batch.entries.last().map(|e| e.created_iso.clone());
                numbers.extend(batch.entries.iter().map(|e| e.summary.number));
                scanned += batch.entries.len();
                let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
                let changed = self
                    .store_listings(
                        &mut tx,
                        repo,
                        &batch.viewer,
                        batch.entries,
                        scope == "requested",
                        shutdown,
                        processed_prs,
                    )
                    .await?;
                tx.commit().await.map_err(|e| e.to_string())?;
                if let Some(guard) = guard.as_deref_mut() {
                    guard.add_items(changed);
                    guard.add_records(changed);
                }
                // Incremental pages are newest first. Always include the boundary
                // second and leave removals to a successful full reconciliation.
                if let Some(cutoff) = since {
                    if scanned >= 980 || oldest.is_none_or(|t| t < cutoff) {
                        break;
                    }
                }
                if since.is_none() && batch.limited && (scanned >= 980 || batch.next.is_none()) {
                    // Restart before the search ceiling. Include the boundary
                    // second and deduplicate by PR number to avoid dropping ties.
                    if last.is_none() || before == last {
                        return Err("个人队列分页时间边界未前进".into());
                    }
                    before = last;
                    cursor = None;
                    scanned = 0;
                    seen.clear();
                } else if let Some(next) = batch.next {
                    if !seen.insert(next.clone()) {
                        return Err("个人队列分页游标重复".into());
                    }
                    cursor = Some(next);
                } else {
                    break;
                }
            }
            personal.extend(numbers.into_iter().map(|n| (scope, n)));
        }
        let viewer = viewer.ok_or("missing GitHub viewer")?;
        let activity_scope = format!("activity:{}", viewer.to_ascii_lowercase());
        let cached: BTreeSet<_> = db
            .list_open_pr_numbers_for_repo(&repo.id)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect();
        let activity = client
            .participation_numbers(&slug, &viewer, since.is_none(), shutdown.clone())
            .await;
        match activity {
            Ok(numbers) => {
                let unknown = numbers.difference(&cached).copied().collect::<Vec<_>>();
                let entries = match client
                    .participation_listings(&slug, &viewer, &unknown, shutdown.clone())
                    .await
                {
                    Ok(entries) => entries,
                    Err(
                        e @ (GithubError::Cancelled(_)
                        | GithubError::RateLimited(_)
                        | GithubError::InvalidInput(_)),
                    ) => return Err(e.to_string()),
                    Err(_) => {
                        tracing::warn!(repo_id=%repo.id,"Could not resolve GitHub activity, retaining known participation");
                        Vec::new()
                    }
                };
                if !entries.is_empty() {
                    let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
                    let changed = self
                        .store_listings(
                            &mut tx,
                            repo,
                            &viewer,
                            entries,
                            false,
                            shutdown,
                            processed_prs,
                        )
                        .await?;
                    tx.commit().await.map_err(|e| e.to_string())?;
                    if let Some(guard) = guard.as_deref_mut() {
                        guard.add_items(changed);
                        guard.add_records(changed);
                    }
                }
                personal.extend(
                    numbers
                        .into_iter()
                        .filter(|n| processed_prs.contains(n) || cached.contains(n))
                        .map(|n| (activity_scope.as_str(), n)),
                );
            }
            Err(GithubError::Cancelled(_)) => return Err("sync cancelled".into()),
            Err(_) => {
                tracing::warn!(repo_id=%repo.id,"GitHub activity unavailable, retaining known participation")
            }
        }
        // A missing row may simply be on a later page. Require positive
        // evidence of closure and never replace a more recent local snapshot.
        let terminal = if since.is_none() {
            let missing = cached
                .into_iter()
                .filter(|n| !processed_prs.contains(n))
                .collect::<Vec<_>>();
            client
                .terminal_pr_states(&slug, &missing, shutdown.clone())
                .await
                .map_err(|e| e.to_string())?
        } else {
            Vec::new()
        };
        if shutdown.is_cancelled() {
            return Err("sync cancelled".into());
        }
        let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
        let mut reconciled = 0;
        for (number, status, updated) in terminal {
            reconciled+=sqlx::query("UPDATE items SET status=?, updated_at=? WHERE repo_id=? AND external_id=? AND status IN ('open','draft') AND updated_at<=?")
                .bind(status).bind(updated).bind(&repo.id).bind(format!("pr:{number}")).bind(updated)
                .execute(&mut *tx).await.map_err(|e|e.to_string())?.rows_affected();
        }
        // Search membership is replaceable. Positive activity evidence can
        // outlive the event window, but must never transfer to another viewer.
        sqlx::query("DELETE FROM pr_personal WHERE repo_id=? AND scope<>? AND (? OR scope LIKE 'activity:%')")
            .bind(&repo.id).bind(&activity_scope).bind(since.is_none())
            .execute(&mut *tx).await.map_err(|e| e.to_string())?;
        for (scope, n) in personal {
            sqlx::query("INSERT OR IGNORE INTO pr_personal(repo_id,scope,pr_number) VALUES(?,?,?)")
                .bind(&repo.id)
                .bind(scope)
                .bind(n as i64)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }
        sqlx::query(
            "DELETE FROM pr_personal WHERE repo_id=? AND scope=? AND NOT EXISTS (
            SELECT 1 FROM items i WHERE i.repo_id=pr_personal.repo_id
            AND i.external_id='pr:' || pr_personal.pr_number AND i.status IN ('open','draft'))",
        )
        .bind(&repo.id)
        .bind(&activity_scope)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        let personal_count: i64 =
            sqlx::query_scalar("SELECT COUNT(DISTINCT pr_number) FROM pr_personal WHERE repo_id=?")
                .bind(&repo.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        if let Some(guard) = guard {
            guard.add_items(reconciled);
            guard.add_records(reconciled);
        }
        Ok(personal_count as usize)
    }

    #[allow(clippy::too_many_arguments)]
    async fn store_listings(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        repo: &RepositoryRecord,
        viewer: &str,
        entries: Vec<coranto_github::cli::PrListing>,
        requested_scope: bool,
        shutdown: &CancellationToken,
        processed_prs: &mut HashSet<u64>,
    ) -> Result<u64, String> {
        let mut changed = 0;
        let mut observed_colors = std::collections::BTreeMap::new();
        for entry in entries {
            if shutdown.is_cancelled() {
                return Err("sync cancelled".into());
            }
            observed_colors.extend(entry.label_colors.clone());
            let pr = &entry.summary;
            if !processed_prs.insert(pr.number) {
                continue;
            }
            let requested = requested_scope
                || entry
                    .reviewers
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(viewer))
                || self.github_review_requested_in_payload(&entry.reviewers) == Some(true);
            let role = if pr.author_login.eq_ignore_ascii_case(viewer)
                || self.github_role_for(&pr.author_login) == ItemRole::Authored
            {
                ItemRole::Authored
            } else if requested {
                ItemRole::ToReview
            } else {
                ItemRole::Watching
            };
            if cache_listing(tx, repo, entry, role, requested)
                .await
                .map_err(|e| e.to_string())?
            {
                changed += 1;
            }
        }
        Self::merge_observed_label_colors_tx(tx, repo, &observed_colors)
            .await
            .map_err(|e| e.to_string())?;

        Ok(changed)
    }

    pub(crate) fn github(&self, runner: &CliRunner) -> GhClient {
        GhClient::new(
            runner.clone(),
            GhConfig {
                bin: self.paths.gh_bin.clone(),
                timeout: self.paths.timeout,
                ..Default::default()
            },
        )
    }

    // Local reads never queue behind the network lock, even for an expired catalog.
    pub(crate) async fn cached_labels(
        db: &Database,
        repo: &RepositoryRecord,
    ) -> Result<Option<(Vec<coranto_core::inbox::PrLabelDto>, i64)>, GithubError> {
        Ok(sqlx::query_as::<_, (String, i64)>(
            "SELECT result, fetched_at FROM pr_pages WHERE repo_id=? AND scope=?",
        )
        .bind(&repo.id)
        .bind(format!("labels:v1:{}", repo.slug))
        .fetch_optional(db.pool())
        .await
        .map_err(coranto_db::DbError::from)?
        .and_then(|(raw, fetched)| {
            serde_json::from_str::<Vec<coranto_core::inbox::PrLabelDto>>(&raw)
                .ok()
                .map(|rows| (rows, fetched))
        }))
    }

    pub(crate) async fn cached_observed_label_colors(
        db: &Database,
        repo: &RepositoryRecord,
    ) -> Result<std::collections::BTreeMap<String, String>, GithubError> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT result FROM pr_pages WHERE repo_id=? AND scope=?",
        )
        .bind(&repo.id)
        .bind(format!("labels:observed:v1:{}", repo.slug))
        .fetch_optional(db.pool())
        .await
        .map_err(coranto_db::DbError::from)?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default())
    }

    pub(crate) async fn merge_observed_label_colors_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        repo: &RepositoryRecord,
        colors: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), GithubError> {
        if colors.is_empty() {
            return Ok(());
        }
        let key = format!("labels:observed:v1:{}", repo.slug);
        let mut merged: std::collections::BTreeMap<String, String> =
            sqlx::query_scalar::<_, String>(
                "SELECT result FROM pr_pages WHERE repo_id=? AND scope=?",
            )
            .bind(&repo.id)
            .bind(&key)
            .fetch_optional(&mut **tx)
            .await
            .map_err(coranto_db::DbError::from)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut changed = false;
        for (name, color) in colors {
            if merged.get(name) != Some(color) {
                merged.insert(name.clone(), color.clone());
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT OR REPLACE INTO pr_pages(repo_id,scope,result,fetched_at) VALUES(?,?,?,?)",
        )
        .bind(&repo.id)
        .bind(key)
        .bind(serde_json::to_string(&merged)?)
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(coranto_db::DbError::from)?;
        Ok(())
    }

    pub(crate) async fn merge_observed_label_colors(
        db: &Database,
        repo: &RepositoryRecord,
        colors: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), GithubError> {
        if colors.is_empty() {
            return Ok(());
        }
        let mut tx = db.begin_immediate().await.map_err(GithubError::from)?;
        Self::merge_observed_label_colors_tx(&mut tx, repo, colors).await?;
        tx.commit().await.map_err(coranto_db::DbError::from)?;
        Ok(())
    }

    /// Cache the entire catalog, independent of search terms and short-lived PR cursors.
    pub(crate) async fn label_catalog(
        &self,
        db: &Database,
        client: &GhClient,
        repo: &RepositoryRecord,
        shutdown: CancellationToken,
    ) -> Result<Vec<coranto_core::inbox::PrLabelDto>, GithubError> {
        let slug = GithubRepoSlug::parse(&repo.slug)?;
        let key = format!("labels:v1:{}", repo.slug);
        let lock = self.detail_lock(&format!("labels:{}", repo.id));
        let _permit = lock.lock().await;
        let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let cached = Self::cached_labels(db, repo).await?;
        if let Some((rows, fetched)) = &cached {
            if *fetched > now - 86400 {
                return Ok(rows.clone());
            }
        }
        let labels = match client.labels(&slug, shutdown).await {
            Ok(labels) => labels,
            Err(e @ GithubError::Cancelled(_)) => return Err(e),
            Err(e) => return cached.map(|(rows, _)| rows).ok_or(e),
        };
        sqlx::query(
            "INSERT OR REPLACE INTO pr_pages(repo_id,scope,result,fetched_at) VALUES(?,?,?,?)",
        )
        .bind(&repo.id)
        .bind(key)
        .bind(serde_json::to_string(&labels)?)
        .bind(now)
        .execute(db.pool())
        .await
        .map_err(coranto_db::DbError::from)?;
        Ok(labels)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn load_page(
        &self,
        db: &Database,
        client: &GhClient,
        repo: &RepositoryRecord,
        req: PrPageRequest,
        max_age: i64,
        shutdown: CancellationToken,
        processed_prs: &mut HashSet<u64>,
    ) -> Result<PageLoad, String> {
        let slug = GithubRepoSlug::parse(&repo.slug).map_err(|e| e.to_string())?;
        let key = page_key(repo, &req)?;
        let lock = self.detail_lock(&format!("page:{}:{key}", repo.id));
        let _permit = lock.lock().await;
        // Recheck under the lock. The browser and the scheduler often race on startup.
        if !req.refresh {
            if let Some(page) = cached_page(db, repo, &key, max_age).await? {
                return Ok(page);
            }
        }
        let now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
        let page = client
            .open_pr_page(&slug, &req, shutdown.clone())
            .await
            .map_err(|e| e.to_string())?;
        if page.next.is_some() && page.next == req.cursor {
            return Err("GitHub 返回重复的 PR 分页游标".into());
        }
        let result = PrPageResponse {
            total: page.total as u32,
            next: page.next,
            cached: false,
            count: page.entries.len() as u32,
            limited: page.limited,
        };
        let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
        let changed = self
            .store_listings(
                &mut tx,
                repo,
                &page.viewer,
                page.entries,
                false,
                &shutdown,
                processed_prs,
            )
            .await?;
        sqlx::query(
            "INSERT OR REPLACE INTO pr_pages(repo_id,scope,result,fetched_at) VALUES(?,?,?,?)",
        )
        .bind(&repo.id)
        .bind(key)
        .bind(serde_json::to_string(&result).map_err(|e| e.to_string())?)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        // Evict only cursor metadata. Never remove PRs, drafts, or the fallback catalog.
        sqlx::query(
            "DELETE FROM pr_pages WHERE repo_id=?1 AND scope NOT LIKE 'labels:%'
             AND (fetched_at<=?2 OR scope IN (SELECT scope FROM pr_pages
               WHERE repo_id=?1 AND scope NOT LIKE 'labels:%'
               ORDER BY fetched_at DESC, rowid DESC LIMIT -1 OFFSET 256))",
        )
        .bind(&repo.id)
        .bind(now - PAGE_RETENTION)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(PageLoad {
            page: result,
            changed,
            fetched_at: now as u64,
        })
    }

    pub(crate) fn detail_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.detail_locks.lock().unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, value| value.strong_count() > 0);
        if let Some(lock) = locks.get(id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(id.into(), Arc::downgrade(&lock));
        lock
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
        self.sync_mainline(repo, runner, events, &shutdown, Some(sub.id.clone()))
            .await?;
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
                Self::merge_observed_label_colors(db, repo, &pr.label_colors)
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
                                completed: None,
                                total: None,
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
                                completed: None,
                                total: None,
                                repo_id: repo.id.clone(),
                                subscription_id: Some(sub.id.clone()),
                                stage: "pr_error".to_owned(),
                                message: format!("failed to ingest {msg}"),
                            });
                            pr_errors.push(msg);
                            continue;
                        }
                    };
                    if let Err(err) =
                        Self::merge_observed_label_colors(db, repo, &pr.label_colors).await
                    {
                        tracing::warn!(repo_id=%repo.id, error=%err, "failed to cache observed label colors");
                    }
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

        mark_synced(db, repo, sub, synced_at).await
    }
}

// A listing never replaces a discussion, Diff or review draft. A changed
// fingerprint invalidates the detailed snapshot without deleting history.
async fn cache_listing(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    repo: &RepositoryRecord,
    entry: coranto_github::cli::PrListing,
    role: ItemRole,
    requested: bool,
) -> Result<bool, coranto_db::DbError> {
    use coranto_db::{
        sha256_hex,
        store::{get_pr_record_tx, upsert_pr_record_tx, upsert_synced_item_tx},
        ItemRecord, PrRecord,
    };
    let pr = entry.summary;
    let status = pr_summary_status(&pr);
    let external_id = format!("pr:{}", pr.number);
    let id = format!(
        "item-{}",
        &sha256_hex(&format!("gh-item:{}:{external_id}", repo.id))[..16]
    );
    let fingerprint = sha256_hex(
        &serde_json::json!([
            pr.updated_at,
            pr.title,
            pr.author_login,
            status,
            entry.head_sha,
            entry.base_sha,
            entry.mergeable,
            entry.review_decision,
            entry.labels,
            entry.checks,
            entry.comments,
            role,
            requested,
            entry.base_ref,
            entry.head_ref,
            entry.author_name,
            entry.paths,
            entry.additions,
            entry.deletions
        ])
        .to_string(),
    );
    let existing = sqlx::query_as::<_, (String, i64, Option<String>, String)>(
        "SELECT i.id, i.updated_at, c.fingerprint, i.status
         FROM items i LEFT JOIN pr_list_cache c ON i.id=c.item_id
         WHERE i.repo_id=? AND i.external_id=?",
    )
    .bind(&repo.id)
    .bind(&external_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((_, updated, key, old_status)) = &existing {
        if *updated > pr.updated_at
            || (*updated == pr.updated_at
                && key.as_ref() == Some(&fingerprint)
                && *old_status == status)
        {
            return Ok(false);
        }
    }
    let item_id = upsert_synced_item_tx(
        tx,
        &ItemRecord {
            id,
            repo_id: repo.id.clone(),
            protocol: ProtocolKind::GithubPr,
            external_id,
            role,
            title: pr.title,
            author_name: entry.author_name.unwrap_or_else(|| pr.author_login.clone()),
            author_email: None,
            latest_revision: entry.head_sha.clone(),
            status,
            triage_state: coranto_core::TriageState::Inbox,
            snooze_until: None,
            created_at: entry.created_at,
            updated_at: pr.updated_at,
        },
    )
    .await?;
    let old = get_pr_record_tx(tx, &item_id).await?;
    // Before the listing index existed, the daemon stored full snapshots.
    // Reuse them when their revision, remote activity and CI still match.
    let mut reuse = false;
    if existing
        .as_ref()
        .is_some_and(|(_, _, key, _)| key.is_none())
    {
        if let Some(old) = old.as_ref() {
            let ci = match old
                .ci_summary
                .as_deref()
                .and_then(|v| v.split_whitespace().next())
            {
                Some("passed") => "passing",
                Some("failed") => "failing",
                Some("pending") => "running",
                _ => "none",
            };
            reuse = old.head_sha==entry.head_sha && old.base_sha==entry.base_sha
                && old.updated_at==pr.updated_at && ci==entry.checks
                && sqlx::query_scalar::<_,bool>(
                    "SELECT EXISTS(SELECT 1 FROM pr_diffs WHERE item_id=? AND head_sha=? AND base_sha=?)"
                ).bind(&item_id).bind(&entry.head_sha).bind(&entry.base_sha)
                 .fetch_one(&mut **tx).await?;
        }
    }
    let approvals = old
        .as_ref()
        .filter(|_| reuse)
        .map_or(0, |v| v.approval_count);
    let ci_summary = old
        .as_ref()
        .filter(|_| reuse)
        .and_then(|v| v.ci_summary.clone())
        .unwrap_or_else(|| entry.checks.to_owned());
    upsert_pr_record_tx(
        tx,
        &PrRecord {
            item_id: item_id.clone(),
            pr_number: i64::try_from(pr.number)
                .map_err(|_| coranto_db::DbError::InvalidData("PR number overflow".into()))?,
            author_login: pr.author_login,
            base_ref: entry.base_ref,
            base_sha: entry.base_sha,
            head_ref: entry.head_ref,
            head_sha: entry.head_sha,
            mergeable_state: entry.mergeable.clone(),
            mergeable: entry.mergeable,
            ci_summary: Some(ci_summary),
            body_markdown: old.map(|v| v.body_markdown).unwrap_or_default(),
            updated_at: pr.updated_at,
            is_draft: pr.is_draft,
            review_decision: entry.review_decision,
            additions: entry.additions,
            deletions: entry.deletions,
            labels_json: serde_json::json!(entry.labels).to_string(),
            approval_count: approvals,
            review_requested_for_me: requested,
        },
    )
    .await?;
    sqlx::query(
        "INSERT INTO pr_list_cache(item_id,fingerprint,paths_json,checks_state,comment_count,detail_pending)
         VALUES(?,?,?,?,?,?) ON CONFLICT(item_id) DO UPDATE SET fingerprint=excluded.fingerprint,
         paths_json=excluded.paths_json,checks_state=excluded.checks_state,
         comment_count=excluded.comment_count,detail_pending=excluded.detail_pending"
    )
    .bind(item_id)
    .bind(fingerprint)
    .bind(serde_json::json!(entry.paths).to_string())
    .bind(entry.checks)
    .bind(entry.comments)
    .bind(!reuse)
    .execute(&mut **tx)
    .await?;
    Ok(!reuse)
}

// A concurrent change to the rule must not be stamped by a stale sync.
async fn mark_synced(
    db: &Database,
    repo: &RepositoryRecord,
    sub: &SubscriptionRecord,
    synced_at: i64,
) -> Result<(), String> {
    let mut tx = db.begin_immediate().await.map_err(|e| e.to_string())?;
    mark_subscription_synced_guarded_tx(
        &mut tx, &repo.id, &sub.id, &sub.kind, &sub.query, synced_at,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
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
