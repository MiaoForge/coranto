use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_core::{
    AuditEventKind, CancelEnsembleRunResponse, EnsembleClusterDecisionKind,
    EnsembleClusterDecisionRequest, EnsembleClusterDecisionResponse, EnsembleProviderStatus,
    EnsembleRunListResponse, EnsembleRunRecordDto, EnsembleRunResultDto, EnsembleRunStatus,
    ProtocolKind, ProviderKind, StartEnsembleRunRequest, WsServerEvent,
};
use coranto_db::ensemble::{complete_ensemble_run_tx, get_ensemble_run_tx, insert_ensemble_run_tx};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{DbError, EnsembleRunRecord, ItemRecord, MailMessageRecord, NewAuditLogEntry};
use coranto_ensemble::audit::{
    record_ensemble_adoption_tx, record_ensemble_audit_tx, record_ensemble_return_tx,
    EnsembleClusterDecisionPayload, EnsembleRunSummaryPayload,
};
use coranto_ensemble::{EnsembleCoordinator, EnsembleProvider, EnsembleReviewRequest};
use serde::Deserialize;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now};

/// Default per-provider timeout (seconds) when `timeout_secs` is omitted.
pub const DEFAULT_ENSEMBLE_TIMEOUT_SECS: u64 = 60;
/// Minimum allowed per-provider timeout (seconds).
pub const MIN_ENSEMBLE_TIMEOUT_SECS: u64 = 1;
/// Maximum allowed per-provider timeout (seconds).
pub const MAX_ENSEMBLE_TIMEOUT_SECS: u64 = 300;
/// Maximum accepted revision string length in bytes.
pub const MAX_REVISION_LEN: usize = 128;
/// How long `POST /cancel` waits for the active task to commit its terminal row.
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Daemon-owned tracker for background Ensemble execution tasks so shutdown
/// cancels and awaits every task before closing SQLite.
#[derive(Clone, Default)]
pub struct EnsembleTaskTracker {
    inner: Arc<Mutex<JoinSet<()>>>,
}

impl EnsembleTaskTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static) {
        let mut set = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while set.try_join_next().is_some() {}
        set.spawn(fut);
    }

    pub fn tracked_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Awaits all currently tracked background Ensemble tasks without holding
    /// the internal lock across `.await`.
    pub async fn shutdown(&self) {
        loop {
            let mut batch = {
                let mut set = self
                    .inner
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
}

struct ActiveRunEntry {
    cancel_token: CancellationToken,
    status_tx: watch::Sender<Option<EnsembleRunStatus>>,
}

/// Registry tracking cancellation tokens and completion notifiers for in-flight
/// Ensemble runs.
#[derive(Clone, Default)]
pub struct ActiveEnsembleRuns {
    inner: Arc<Mutex<HashMap<String, ActiveRunEntry>>>,
}

impl ActiveEnsembleRuns {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an in-flight run before its DB row becomes visible so `POST /cancel`
    /// never observes a committed `'running'` row without its cancellation handle.
    pub fn register(&self, run_id: String, cancel_token: CancellationToken) -> ActiveRunGuard {
        let (status_tx, _status_rx) = watch::channel(None);
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.insert(
            run_id.clone(),
            ActiveRunEntry {
                cancel_token,
                status_tx,
            },
        );
        ActiveRunGuard {
            runs: self.clone(),
            run_id,
            final_status: None,
        }
    }

    /// Triggers cancellation for an active run and returns a watch receiver that
    /// resolves once the background task commits its terminal status.
    pub fn cancel_and_subscribe(
        &self,
        run_id: &str,
    ) -> Option<watch::Receiver<Option<EnsembleRunStatus>>> {
        let (token, rx) = {
            let map = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = map.get(run_id)?;
            (entry.cancel_token.clone(), entry.status_tx.subscribe())
        };
        token.cancel();
        Some(rx)
    }

    fn finish(&self, run_id: &str, status: Option<EnsembleRunStatus>) {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.remove(run_id) {
            let _ = entry.status_tx.send(status);
        }
    }
}

/// Ensures an in-flight Ensemble run handle is always deregistered and any
/// waiting `POST /cancel` caller is woken even on early error or task panic.
pub struct ActiveRunGuard {
    runs: ActiveEnsembleRuns,
    run_id: String,
    final_status: Option<EnsembleRunStatus>,
}

impl ActiveRunGuard {
    fn mark_finished(&mut self, status: EnsembleRunStatus) {
        self.final_status = Some(status);
    }
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        self.runs.finish(&self.run_id, self.final_status);
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListEnsembleRunsQuery {
    pub revision: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MailMetaReplyFlag {
    #[serde(default)]
    is_reply: bool,
}

type ResolvedProviders = (Vec<String>, Vec<Arc<dyn EnsembleProvider>>);

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn map_db_err(err: DbError) -> HttpError {
    if err.is_unique_violation() {
        return HttpError::conflict("conflict", err.to_string());
    }
    if err.is_foreign_key_violation() {
        return HttpError::bad_request("foreign_key_violation", err.to_string());
    }
    HttpError::internal("db_error", err.to_string())
}

fn validate_revision_syntax(raw: &str) -> Result<String, HttpError> {
    if raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "revision must not contain NUL or control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "revision must not be empty",
        ));
    }
    if trimmed.len() > MAX_REVISION_LEN {
        return Err(HttpError::bad_request(
            "invalid_revision",
            format!("revision must be at most {MAX_REVISION_LEN} bytes"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_and_resolve_providers(
    state: &AppState,
    raw_providers: &[String],
) -> Result<ResolvedProviders, HttpError> {
    if raw_providers.is_empty() {
        return Err(HttpError::bad_request(
            "invalid_providers",
            "providers must contain at least one provider name",
        ));
    }

    let capacity = raw_providers.len().min(4);
    let mut seen = HashSet::with_capacity(capacity);
    let mut canonical_names = Vec::with_capacity(capacity);
    let mut resolved = Vec::with_capacity(capacity);
    let mut unavailable = Vec::new();

    for raw in raw_providers {
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(HttpError::bad_request(
                "invalid_providers",
                "provider name must not be empty",
            ));
        }
        if !seen.insert(normalized.clone()) {
            continue;
        }
        if ProviderKind::from_str(&normalized).is_err() {
            return Err(HttpError::bad_request(
                "unknown_provider",
                format!(
                    "unknown provider `{normalized}`; expected one of: codex, omp, agy, generic_acp"
                ),
            ));
        }
        match state.ensemble_providers.get(&normalized) {
            Some(provider) => {
                canonical_names.push(normalized);
                resolved.push(provider);
            }
            None => unavailable.push(normalized),
        }
    }

    if !unavailable.is_empty() {
        return Err(HttpError::service_unavailable(
            "provider_unavailable",
            format!(
                "requested provider(s) not configured in daemon registry: {}",
                unavailable.join(", ")
            ),
        ));
    }

    Ok((canonical_names, resolved))
}

fn validate_timeout_secs(timeout_secs: Option<u64>) -> Result<Duration, HttpError> {
    let secs = timeout_secs.unwrap_or(DEFAULT_ENSEMBLE_TIMEOUT_SECS);
    if !(MIN_ENSEMBLE_TIMEOUT_SECS..=MAX_ENSEMBLE_TIMEOUT_SECS).contains(&secs) {
        return Err(HttpError::bad_request(
            "invalid_timeout",
            format!(
                "timeout_secs must be between {MIN_ENSEMBLE_TIMEOUT_SECS} and {MAX_ENSEMBLE_TIMEOUT_SECS}"
            ),
        ));
    }
    Ok(Duration::from_secs(secs))
}

fn record_to_dto(record: EnsembleRunRecord) -> Result<EnsembleRunRecordDto, HttpError> {
    let providers: Vec<String> = serde_json::from_str(&record.providers_json).map_err(|err| {
        HttpError::internal(
            "corrupt_ensemble_run",
            format!(
                "failed to decode providers_json for run `{}`: {err}",
                record.id
            ),
        )
    })?;
    let result: Option<EnsembleRunResultDto> = match record.result_json {
        Some(json) => Some(serde_json::from_str(&json).map_err(|err| {
            HttpError::internal(
                "corrupt_ensemble_run",
                format!(
                    "failed to decode result_json for run `{}`: {err}",
                    record.id
                ),
            )
        })?),
        None => None,
    };
    Ok(EnsembleRunRecordDto {
        id: record.id,
        item_id: record.item_id,
        revision: record.revision,
        status: record.status,
        providers,
        result,
        error_message: record.error_message,
        created_at: record.created_at,
        completed_at: record.completed_at,
    })
}

/// Strictly validates the requested (or default) revision against the item's
/// stored revisions and returns `(canonical_revision, diff_text)`.
///
/// Mirrors `handlers_diff.rs` so bogus revisions never concatenate all ML
/// versions or silently feed an empty diff for an unknown PR SHA.
async fn resolve_and_validate_revision(
    state: &AppState,
    item: &ItemRecord,
    requested_revision: Option<&str>,
) -> Result<(String, String), HttpError> {
    let validated_req = requested_revision
        .map(validate_revision_syntax)
        .transpose()?;

    match item.protocol {
        ProtocolKind::GithubPr => {
            let diff_metas = state
                .db
                .list_pr_diff_metas(&item.id)
                .await
                .map_err(map_db_err)?;
            let commits = state
                .db
                .list_pr_commits(&item.id)
                .await
                .map_err(map_db_err)?;
            let pr_record = state.db.get_pr_record(&item.id).await.map_err(map_db_err)?;

            let mut known_shas = BTreeSet::new();
            for meta in &diff_metas {
                if !meta.head_sha.trim().is_empty() {
                    known_shas.insert(meta.head_sha.trim().to_owned());
                }
            }
            for commit in &commits {
                if !commit.commit_sha.trim().is_empty() {
                    known_shas.insert(commit.commit_sha.trim().to_owned());
                }
            }
            if let Some(ref pr) = pr_record {
                if !pr.head_sha.trim().is_empty() {
                    known_shas.insert(pr.head_sha.trim().to_owned());
                }
            }

            let revision = match validated_req {
                Some(rev) => {
                    let allowed = if known_shas.is_empty() {
                        rev == item.latest_revision.trim()
                    } else {
                        known_shas.contains(&rev)
                    };
                    if !allowed {
                        return Err(HttpError::not_found(
                            "revision_not_found",
                            format!("revision `{rev}` not found for item `{}`", item.id),
                        ));
                    }
                    rev
                }
                None => {
                    let latest = validate_revision_syntax(&item.latest_revision)?;
                    if known_shas.is_empty() || known_shas.contains(&latest) {
                        latest
                    } else if let Some(pr) =
                        pr_record.as_ref().filter(|p| !p.head_sha.trim().is_empty())
                    {
                        pr.head_sha.trim().to_owned()
                    } else if let Some(last) = diff_metas.last() {
                        last.head_sha.trim().to_owned()
                    } else {
                        latest
                    }
                }
            };

            let diff = state
                .db
                .get_pr_diff(&item.id, &revision)
                .await
                .map_err(map_db_err)?;
            Ok((revision, diff.map(|d| d.raw_diff).unwrap_or_default()))
        }
        ProtocolKind::MailingList => {
            let messages = state
                .db
                .list_mail_messages(&item.id)
                .await
                .map_err(map_db_err)?;
            let mut versions = BTreeSet::new();
            for msg in &messages {
                if let Some(v) = msg.series_version {
                    versions.insert(v);
                }
            }
            let available: Vec<String> = versions.iter().map(|v| format!("v{v}")).collect();

            let revision = match validated_req {
                Some(rev) => {
                    if available.is_empty() {
                        let latest = validate_revision_syntax(&item.latest_revision)?;
                        if rev != latest {
                            return Err(HttpError::not_found(
                                "revision_not_found",
                                format!("revision `{rev}` not found for item `{}`", item.id),
                            ));
                        }
                        rev
                    } else if available.iter().any(|v| v == &rev) {
                        rev
                    } else {
                        return Err(HttpError::not_found(
                            "revision_not_found",
                            format!("revision `{rev}` not found for item `{}`", item.id),
                        ));
                    }
                }
                None => {
                    let latest = validate_revision_syntax(&item.latest_revision)?;
                    if available.is_empty() || available.iter().any(|v| v == &latest) {
                        latest
                    } else if let Some(last) = available.last() {
                        last.clone()
                    } else {
                        latest
                    }
                }
            };

            let target_ver: Option<i64> = if available.is_empty() {
                None
            } else {
                Some(
                    revision
                        .strip_prefix('v')
                        .and_then(|d| d.parse::<i64>().ok())
                        .ok_or_else(|| {
                            HttpError::not_found(
                                "revision_not_found",
                                format!("revision `{revision}` not found for item `{}`", item.id),
                            )
                        })?,
                )
            };

            let mut patches: Vec<&MailMessageRecord> = messages
                .iter()
                .filter(|m| {
                    let meta: MailMetaReplyFlag =
                        serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
                    !meta.is_reply && m.series_version == target_ver
                })
                .collect();
            patches.sort_by(|a, b| {
                a.patch_index
                    .unwrap_or(i64::MAX)
                    .cmp(&b.patch_index.unwrap_or(i64::MAX))
                    .then_with(|| a.sent_at.cmp(&b.sent_at))
                    .then_with(|| a.message_id.cmp(&b.message_id))
            });

            let mut combined = String::new();
            for patch in patches {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(&patch.body_text);
            }
            Ok((revision, combined))
        }
    }
}

fn derive_run_status(
    result: &EnsembleRunResultDto,
    cancelled_globally: bool,
) -> (EnsembleRunStatus, Option<String>) {
    let completed_count = result
        .provider_outcomes
        .iter()
        .filter(|o| o.status == EnsembleProviderStatus::Completed)
        .count();

    let non_completed_reasons: Vec<String> = result
        .provider_outcomes
        .iter()
        .filter(|o| o.status != EnsembleProviderStatus::Completed)
        .map(|o| {
            let detail = o
                .error
                .as_deref()
                .unwrap_or_else(|| status_reason(o.status));
            format!("{}: {detail}", o.provider)
        })
        .collect();
    let error_summary = if non_completed_reasons.is_empty() {
        None
    } else {
        Some(non_completed_reasons.join("; "))
    };

    // Never overwrite a completely finished run with Cancelled if the token
    // raced in after every provider had already returned Completed.
    if !result.provider_outcomes.is_empty() && completed_count == result.provider_outcomes.len() {
        return (EnsembleRunStatus::Completed, None);
    }
    if cancelled_globally {
        return (
            EnsembleRunStatus::Cancelled,
            error_summary.or_else(|| Some("ensemble run cancelled".to_owned())),
        );
    }
    if completed_count > 0 {
        (EnsembleRunStatus::Partial, error_summary)
    } else {
        (
            EnsembleRunStatus::Failed,
            error_summary.or_else(|| Some("all ensemble providers failed".to_owned())),
        )
    }
}

const fn status_reason(status: EnsembleProviderStatus) -> &'static str {
    match status {
        EnsembleProviderStatus::Completed => "completed",
        EnsembleProviderStatus::TimedOut => "timed out",
        EnsembleProviderStatus::Failed => "failed",
        EnsembleProviderStatus::Cancelled => "cancelled",
    }
}

async fn persist_terminal_run_best_effort(
    state: &AppState,
    run_id: &str,
    item_id: &str,
    revision: &str,
    status: EnsembleRunStatus,
    result: Option<&EnsembleRunResultDto>,
    error_message: Option<&str>,
) -> Option<EnsembleRunStatus> {
    let completed_at = now_i64();
    let (final_status, result_json, final_error) = match result {
        Some(res) => match serde_json::to_string(res) {
            Ok(json) => (status, Some(json), error_message.map(str::to_owned)),
            Err(err) => (
                EnsembleRunStatus::Failed,
                None,
                Some(format!("failed to serialize ensemble result: {err}")),
            ),
        },
        None => (status, None, error_message.map(str::to_owned)),
    };

    if let Ok(mut tx) = state.db.begin_immediate().await {
        match complete_ensemble_run_tx(
            &mut tx,
            run_id,
            final_status,
            result_json.as_deref(),
            final_error.as_deref(),
            completed_at,
        )
        .await
        {
            Ok(0) => {
                // Another transition already finalized this row; do not emit
                // duplicate audit entries or contradictory WebSocket events.
                return None;
            }
            Ok(_) => {
                let audit_ok = match result {
                    Some(res) if result_json.is_some() => {
                        record_ensemble_audit_tx(&mut tx, completed_at, "ensemble", res)
                            .await
                            .is_ok()
                    }
                    _ => true,
                };
                if audit_ok && tx.commit().await.is_ok() {
                    state.events.publish(WsServerEvent::EnsembleRunUpdated {
                        run_id: run_id.to_owned(),
                        item_id: item_id.to_owned(),
                        revision: revision.to_owned(),
                        status: final_status,
                        error_message: final_error,
                        updated_at: completed_at,
                    });
                    return Some(final_status);
                }
            }
            Err(_) => {}
        }
    }

    // Fallback: mark row `failed` without audit payload so a transient audit
    // or serialization failure can never leave the run stuck in `running`.
    let fallback_error =
        final_error.unwrap_or_else(|| "ensemble run failed while persisting results".to_owned());
    let fallback_status = if final_status == EnsembleRunStatus::Cancelled {
        EnsembleRunStatus::Cancelled
    } else {
        EnsembleRunStatus::Failed
    };
    if let Ok(mut tx) = state.db.begin_immediate().await {
        if let Ok(updated) = complete_ensemble_run_tx(
            &mut tx,
            run_id,
            fallback_status,
            None,
            Some(&fallback_error),
            completed_at,
        )
        .await
        {
            if updated > 0 && tx.commit().await.is_ok() {
                state.events.publish(WsServerEvent::EnsembleRunUpdated {
                    run_id: run_id.to_owned(),
                    item_id: item_id.to_owned(),
                    revision: revision.to_owned(),
                    status: fallback_status,
                    error_message: Some(fallback_error),
                    updated_at: completed_at,
                });
                return Some(fallback_status);
            }
        }
    }
    None
}

async fn execute_ensemble_background(
    state: AppState,
    mut active_guard: ActiveRunGuard,
    cancel_token: CancellationToken,
    selected_providers: Vec<Arc<dyn EnsembleProvider>>,
    default_timeout: Duration,
    review_request: EnsembleReviewRequest,
) {
    let run_id = review_request.run_id.clone();
    let item_id = review_request.item_id.clone();
    let revision = review_request.revision.clone();

    let exec_cancel = cancel_token.clone();
    let exec_request = review_request.clone();
    let join_res = tokio::spawn(async move {
        let coordinator = EnsembleCoordinator::new(selected_providers, default_timeout);
        coordinator.run(&exec_request, exec_cancel).await
    })
    .await;

    let final_status = match join_res {
        Ok(result) => {
            let cancelled_globally = cancel_token.is_cancelled();
            let (status, error_message) = derive_run_status(&result, cancelled_globally);
            persist_terminal_run_best_effort(
                &state,
                &run_id,
                &item_id,
                &revision,
                status,
                Some(&result),
                error_message.as_deref(),
            )
            .await
        }
        Err(join_err) => {
            let status = if cancel_token.is_cancelled() || join_err.is_cancelled() {
                EnsembleRunStatus::Cancelled
            } else {
                EnsembleRunStatus::Failed
            };
            let msg = format!("ensemble task terminated unexpectedly: {join_err}");
            persist_terminal_run_best_effort(
                &state,
                &run_id,
                &item_id,
                &revision,
                status,
                None,
                Some(&msg),
            )
            .await
        }
    };

    if let Some(status) = final_status {
        active_guard.mark_finished(status);
    }
    drop(active_guard);
}

/// `POST /api/v1/items/:item_id/ensemble/run`
///
/// Validates request inputs, registers cancellation state before committing the
/// `'running'` row, spawns a daemon-tracked background execution task, and
/// returns `202 Accepted` immediately with the newly created run record.
pub async fn start_ensemble_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<StartEnsembleRunRequest>,
) -> Result<(StatusCode, Json<EnsembleRunRecordDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let (provider_names, selected_providers) =
        validate_and_resolve_providers(&state, &req.providers)?;
    let default_timeout = validate_timeout_secs(req.timeout_secs)?;
    let (revision, diff_text) =
        resolve_and_validate_revision(&state, &item, req.revision.as_deref()).await?;

    let suffix = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    let run_id = format!("ens-{}", &suffix[..16]);
    let providers_json = serde_json::to_string(&provider_names)
        .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?;
    let created_at = now_i64();

    // Register BEFORE committing `start_tx` so a concurrent `POST /cancel` can
    // never observe a committed `'running'` row without its cancellation handle.
    let cancel_token = state.shutdown.child_token();
    let active_guard = state
        .active_ensemble_runs
        .register(run_id.clone(), cancel_token.clone());

    let mut start_tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    insert_ensemble_run_tx(
        &mut start_tx,
        &EnsembleRunRecord {
            id: run_id.clone(),
            item_id: item.id.clone(),
            revision: revision.clone(),
            status: EnsembleRunStatus::Running,
            providers_json,
            result_json: None,
            error_message: None,
            created_at,
            completed_at: None,
        },
    )
    .await
    .map_err(map_db_err)?;
    start_tx
        .commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    state.events.publish(WsServerEvent::EnsembleRunUpdated {
        run_id: run_id.clone(),
        item_id: item.id.clone(),
        revision: revision.clone(),
        status: EnsembleRunStatus::Running,
        error_message: None,
        updated_at: created_at,
    });

    let review_request = EnsembleReviewRequest {
        run_id: run_id.clone(),
        item_id: item.id.clone(),
        revision: revision.clone(),
        diff_text,
    };

    let bg_state = state.clone();
    state.ensemble_tasks.spawn(execute_ensemble_background(
        bg_state,
        active_guard,
        cancel_token,
        selected_providers,
        default_timeout,
        review_request,
    ));

    Ok((
        StatusCode::ACCEPTED,
        Json(EnsembleRunRecordDto {
            id: run_id,
            item_id: item.id,
            revision,
            status: EnsembleRunStatus::Running,
            providers: provider_names,
            result: None,
            error_message: None,
            created_at,
            completed_at: None,
        }),
    ))
}

/// `GET /api/v1/items/:item_id/ensemble/runs`
pub async fn list_ensemble_runs_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Query(query): Query<ListEnsembleRunsQuery>,
) -> Result<Json<EnsembleRunListResponse>, HttpError> {
    require_session(&state, &headers)?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let revision_filter = query
        .revision
        .as_deref()
        .map(validate_revision_syntax)
        .transpose()?;

    let rows = state
        .db
        .list_ensemble_runs(&item.id, revision_filter.as_deref())
        .await
        .map_err(map_db_err)?;
    let mut runs = Vec::with_capacity(rows.len());
    for row in rows {
        runs.push(record_to_dto(row)?);
    }

    Ok(Json(EnsembleRunListResponse {
        item_id: item.id,
        revision: revision_filter,
        runs,
    }))
}

/// `POST /api/v1/ensemble/runs/:run_id/cancel`
pub async fn cancel_ensemble_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<CancelEnsembleRunResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let existing = state
        .db
        .get_ensemble_run(&run_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "run_not_found",
                format!("ensemble run `{run_id}` not found"),
            )
        })?;

    if existing.status.is_terminal() {
        return Ok(Json(CancelEnsembleRunResponse {
            run_id: existing.id,
            item_id: existing.item_id,
            status: existing.status,
            cancelled: false,
        }));
    }

    if let Some(mut status_rx) = state.active_ensemble_runs.cancel_and_subscribe(&run_id) {
        let _ = tokio::time::timeout(CANCEL_WAIT_TIMEOUT, async {
            while status_rx.borrow().is_none() {
                if status_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;

        let fresh = state
            .db
            .get_ensemble_run(&run_id)
            .await
            .map_err(map_db_err)?
            .unwrap_or(existing);
        return Ok(Json(CancelEnsembleRunResponse {
            run_id: fresh.id,
            item_id: fresh.item_id,
            status: fresh.status,
            cancelled: fresh.status == EnsembleRunStatus::Cancelled,
        }));
    }

    // Reconcile orphaned `running` rows (e.g., left behind after a prior crash)
    // and record an immutable audit summary for traceability.
    let now = now_i64();
    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let current = get_ensemble_run_tx(&mut tx, &run_id)
        .await
        .map_err(map_db_err)?;
    let Some(row) = current else {
        return Err(HttpError::not_found(
            "run_not_found",
            format!("ensemble run `{run_id}` not found"),
        ));
    };
    if row.status.is_terminal() {
        return Ok(Json(CancelEnsembleRunResponse {
            run_id: row.id,
            item_id: row.item_id,
            status: row.status,
            cancelled: false,
        }));
    }
    let updated = complete_ensemble_run_tx(
        &mut tx,
        &run_id,
        EnsembleRunStatus::Cancelled,
        row.result_json.as_deref(),
        Some("ensemble run cancelled (orphan reconciled)"),
        now,
    )
    .await
    .map_err(map_db_err)?;
    if updated == 0 {
        let fresh = get_ensemble_run_tx(&mut tx, &run_id)
            .await
            .map_err(map_db_err)?
            .unwrap_or(row);
        return Ok(Json(CancelEnsembleRunResponse {
            run_id: fresh.id,
            item_id: fresh.item_id,
            status: fresh.status,
            cancelled: false,
        }));
    }

    let orphan_summary = EnsembleRunSummaryPayload {
        run_id: row.id.clone(),
        item_id: row.item_id.clone(),
        revision: row.revision.clone(),
        partial_degradation: true,
        provider_outcomes: Vec::new(),
        consensus_count: 0,
        disagreement_count: 0,
        single_provider_count: 0,
        low_signal_noise_count: 0,
        raw_finding_count: 0,
        cluster_count: 0,
    };
    let summary_json = serde_json::to_string(&orphan_summary)
        .map_err(|err| HttpError::internal("serialize_error", err.to_string()))?;
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "ensemble".to_owned(),
            event_type: AuditEventKind::EnsembleRunSummary,
            item_id: Some(row.item_id.clone()),
            payload_json: summary_json,
        },
    )
    .await
    .map_err(map_db_err)?;

    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    state.events.publish(WsServerEvent::EnsembleRunUpdated {
        run_id: row.id.clone(),
        item_id: row.item_id.clone(),
        revision: row.revision,
        status: EnsembleRunStatus::Cancelled,
        error_message: Some("ensemble run cancelled (orphan reconciled)".to_owned()),
        updated_at: now,
    });

    Ok(Json(CancelEnsembleRunResponse {
        run_id: row.id,
        item_id: row.item_id,
        status: EnsembleRunStatus::Cancelled,
        cancelled: true,
    }))
}

/// `POST /api/v1/ensemble/runs/:run_id/clusters/:cluster_id/decision`
///
/// Persists human adoption or return of an adjudicated Ensemble cluster into
/// SQLite `audit_log` via `record_ensemble_adoption_tx` / `record_ensemble_return_tx`.
pub async fn record_ensemble_cluster_decision_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((run_id, cluster_id)): AxumPath<(String, String)>,
    Json(req): Json<EnsembleClusterDecisionRequest>,
) -> Result<Json<EnsembleClusterDecisionResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    let run = state
        .db
        .get_ensemble_run(&run_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "run_not_found",
                format!("ensemble run `{run_id}` not found"),
            )
        })?;

    let result_json = run.result_json.as_deref().ok_or_else(|| {
        HttpError::conflict(
            "run_not_completed",
            format!("ensemble run `{run_id}` has no persisted cluster results yet"),
        )
    })?;
    let result: EnsembleRunResultDto = serde_json::from_str(result_json).map_err(|err| {
        HttpError::internal(
            "corrupt_ensemble_run",
            format!("failed to decode result_json for run `{run_id}`: {err}"),
        )
    })?;

    let cluster = result
        .clusters
        .iter()
        .find(|c| c.cluster_id == cluster_id)
        .ok_or_else(|| {
            HttpError::not_found(
                "cluster_not_found",
                format!("cluster `{cluster_id}` not found in ensemble run `{run_id}`"),
            )
        })?;

    if let Some(requested_stance) = req.stance {
        let valid_stance = if !cluster.opposing_stances.is_empty() {
            cluster
                .opposing_stances
                .iter()
                .any(|g| g.stance == requested_stance)
        } else {
            cluster.dominant_stance == Some(requested_stance)
                || cluster
                    .attributions
                    .iter()
                    .any(|a| a.stance == requested_stance)
        };
        if !valid_stance {
            return Err(HttpError::bad_request(
                "invalid_stance",
                format!("stance `{requested_stance:?}` does not belong to cluster `{cluster_id}`"),
            ));
        }
    }

    let note = match (
        req.stance,
        req.note.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(stance), Some(user_note)) => Some(format!("stance:{stance:?} | {user_note}")),
        (Some(stance), None) => Some(format!("stance:{stance:?}")),
        (None, Some(user_note)) => Some(user_note.to_owned()),
        (None, None) => None,
    };

    let payload = EnsembleClusterDecisionPayload {
        run_id: run.id.clone(),
        item_id: run.item_id.clone(),
        revision: run.revision.clone(),
        cluster_id: cluster.cluster_id.clone(),
        file_path: cluster.file_path.clone(),
        start_line: cluster.start_line,
        end_line: cluster.end_line,
        note,
    };

    let recorded_at = now_i64();
    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let audit_id = match req.decision {
        EnsembleClusterDecisionKind::Adopt => {
            record_ensemble_adoption_tx(&mut tx, recorded_at, "human", &payload).await
        }
        EnsembleClusterDecisionKind::Return => {
            record_ensemble_return_tx(&mut tx, recorded_at, "human", &payload).await
        }
    }
    .map_err(|err| HttpError::internal("ensemble_audit_error", err.to_string()))?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    Ok(Json(EnsembleClusterDecisionResponse {
        audit_id,
        run_id: run.id,
        cluster_id: cluster.cluster_id.clone(),
        decision: req.decision,
        stance: req.stance,
        recorded_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::EnsembleTaskTracker;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn ensemble_task_tracker_reaps_completed_tasks_on_subsequent_spawns() {
        let tracker = EnsembleTaskTracker::new();
        let completed = Arc::new(AtomicUsize::new(0));
        let done_notify = Arc::new(Notify::new());

        for _ in 0..20 {
            let c = Arc::clone(&completed);
            let n = Arc::clone(&done_notify);
            tracker.spawn(async move {
                c.fetch_add(1, Ordering::AcqRel);
                n.notify_waiters();
            });
        }

        // Wait until all 20 fast tasks have completed and settled in JoinSet.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while completed.load(Ordering::Acquire) < 20 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "tasks did not finish"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;

        let gate = Arc::new(Notify::new());
        let gate_wait = Arc::clone(&gate);
        tracker.spawn(async move {
            gate_wait.notified().await;
        });
        assert_eq!(
            tracker.tracked_count(),
            1,
            "completed handles must be reaped when spawning a new ensemble task"
        );
        gate.notify_one();
        tracker.shutdown().await;
        assert_eq!(tracker.tracked_count(), 0);
    }
}
