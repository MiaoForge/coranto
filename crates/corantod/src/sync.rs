use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_core::{
    ItemRole, ProtocolKind, SubscriptionKind, SyncRunResultDto, SyncStatus, WsServerEvent,
};
use coranto_db::inbox::mark_subscription_synced_guarded_tx;
use coranto_db::{Database, RepositoryRecord, SubscriptionRecord};
use coranto_github::{
    GhClient, GhConfig, GithubError, GithubIngestRequest, GithubIngestor, GithubRepoSlug,
};
use coranto_mail::{
    parse_mbox, B4Client, B4Config, IngestRequest, LeiClient, LeiConfig, MailIngestor,
};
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
        }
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
        events.publish(WsServerEvent::SyncProgress {
            repo_id: repo.id.clone(),
            subscription_id: Some(sub.id.clone()),
            stage: "starting".to_owned(),
            message: format!("starting read-only sync for `{}`", repo.slug),
        });

        let outcome = self
            .run_single_subscription(db, runner, shutdown, repo, sub, synced_at, &mut guard)
            .await;

        let (status, error) = match outcome {
            Ok(()) => (SyncStatus::Succeeded, None),
            Err(err_msg) => (SyncStatus::Failed, Some(err_msg)),
        };

        let (items_touched, records_processed, error) = guard.finish(status, error);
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
        let enabled: Vec<&SubscriptionRecord> =
            subscriptions.iter().filter(|s| s.enabled).collect();

        events.publish(WsServerEvent::SyncProgress {
            repo_id: repo.id.clone(),
            subscription_id: None,
            stage: "starting".to_owned(),
            message: format!(
                "starting read-only sync for `{}` ({} enabled subscriptions)",
                repo.slug,
                enabled.len()
            ),
        });

        let mut first_error: Option<String> = None;

        for sub in enabled {
            if shutdown.is_cancelled() {
                first_error = Some("sync cancelled due to daemon shutdown".to_owned());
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
                    shutdown.clone(),
                    repo,
                    sub,
                    synced_at,
                    &mut guard,
                )
                .await
            {
                first_error = Some(err_msg);
                break;
            }
        }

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
    async fn run_single_subscription(
        &self,
        db: &Database,
        runner: &CliRunner,
        shutdown: CancellationToken,
        repo: &RepositoryRecord,
        sub: &SubscriptionRecord,
        synced_at: i64,
        guard: &mut SyncRunGuard,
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
                let summary = GithubIngestor::ingest_pull_request_with_role(
                    db,
                    &GithubIngestRequest {
                        repo_id: repo.id.clone(),
                        subscription_id: None,
                        synced_at,
                    },
                    &pr,
                    initial_role,
                )
                .await
                .map_err(|e| e.to_string())?;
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

                let discovered: BTreeSet<u64> = list
                    .into_iter()
                    .take(DEFAULT_PR_LIST_LIMIT as usize)
                    .map(|item| item.number)
                    .collect();
                let tracked_open = db
                    .list_open_pr_numbers_for_repo(&repo.id)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut pr_numbers: BTreeSet<u64> = discovered.clone();
                pr_numbers.extend(tracked_open);

                for pr_number in pr_numbers {
                    let pr = match client
                        .fetch_pull_request(&slug, pr_number, shutdown.clone())
                        .await
                    {
                        Ok(pr) => pr,
                        // If a previously tracked PR disappeared remotely (deleted/transferred),
                        // skip it rather than aborting the rest of the repository refresh.
                        Err(GithubError::NotFound(_)) if !discovered.contains(&pr_number) => {
                            continue;
                        }
                        Err(err) => return Err(err.to_string()),
                    };
                    let initial_role = self.github_role_for(&pr.author_login);
                    let summary = GithubIngestor::ingest_pull_request_with_role(
                        db,
                        &GithubIngestRequest {
                            repo_id: repo.id.clone(),
                            subscription_id: None,
                            synced_at,
                        },
                        &pr,
                        initial_role,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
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
