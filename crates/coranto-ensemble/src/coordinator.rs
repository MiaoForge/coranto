use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use coranto_core::{
    EnsembleClusterKind, EnsembleProviderOutcomeDto, EnsembleProviderStatus, EnsembleRunResultDto,
};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::adjudication::{adjudicate_clusters, Adjudicator, RuleBasedAdjudicator};
use crate::clustering::cluster_findings;
use crate::normalize::normalize_findings;
use crate::provider::EnsembleProvider;

/// Input context shared across all providers during a single Ensemble fan-out run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnsembleReviewRequest {
    pub run_id: String,
    pub item_id: String,
    pub revision: String,
    pub diff_text: String,
}

/// Concurrent Multi-Agent Ensemble fan-out coordinator with independent per-provider
/// timeouts, global cancellation, spatial clustering, and structured adjudication.
pub struct EnsembleCoordinator {
    providers: Vec<Arc<dyn EnsembleProvider>>,
    default_timeout: Duration,
    adjudicator: Arc<dyn Adjudicator>,
    proximity_lines: u32,
}

impl EnsembleCoordinator {
    /// Creates a coordinator with the built-in deterministic `RuleBasedAdjudicator`.
    pub fn new(providers: Vec<Arc<dyn EnsembleProvider>>, default_timeout: Duration) -> Self {
        Self {
            providers,
            default_timeout,
            adjudicator: Arc::new(RuleBasedAdjudicator),
            proximity_lines: crate::clustering::DEFAULT_PROXIMITY_LINES,
        }
    }

    /// Replaces the adjudicator with a custom structured judge (with automatic rule-based fallback).
    pub fn with_adjudicator(mut self, adjudicator: Arc<dyn Adjudicator>) -> Self {
        self.adjudicator = adjudicator;
        self
    }

    /// Overrides the spatial line proximity threshold used within each `(file_path, hunk_index)`.
    pub fn with_proximity_lines(mut self, proximity_lines: u32) -> Self {
        self.proximity_lines = proximity_lines;
        self
    }

    /// Fans out concurrently to all registered providers, isolating timeouts, errors,
    /// panics, and cancellations per provider so surviving findings are never discarded.
    pub async fn run(
        &self,
        request: &EnsembleReviewRequest,
        cancel: CancellationToken,
    ) -> EnsembleRunResultDto {
        let mut join_set = JoinSet::new();
        let mut task_meta: HashMap<tokio::task::Id, (usize, String, Instant)> =
            HashMap::with_capacity(self.providers.len());

        for (idx, provider) in self.providers.iter().enumerate() {
            let provider = Arc::clone(provider);
            let req = request.clone();
            let token = cancel.clone();
            let timeout = provider.timeout_override().unwrap_or(self.default_timeout);
            let provider_name = provider.name().to_owned();
            let meta_name = provider_name.clone();
            let started_at = Instant::now();

            let handle = join_set.spawn(async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => {
                        ProviderTaskResult {
                            status: EnsembleProviderStatus::Cancelled,
                            findings: Vec::new(),
                            error: Some("ensemble run cancelled".to_owned()),
                        }
                    }
                    () = tokio::time::sleep(timeout) => {
                        ProviderTaskResult {
                            status: EnsembleProviderStatus::TimedOut,
                            findings: Vec::new(),
                            error: Some(format!("provider timed out after {}ms", timeout.as_millis())),
                        }
                    }
                    res = provider.review(&req) => match res {
                        Ok(mut findings) => {
                            // Unconditionally stamp the authenticated provider identity so a
                            // provider cannot spoof attribution or self-promote to consensus.
                            for finding in &mut findings {
                                finding.provider = provider_name.clone();
                            }
                            match normalize_findings(findings) {
                                Ok(normalized) => ProviderTaskResult {
                                    status: EnsembleProviderStatus::Completed,
                                    findings: normalized,
                                    error: None,
                                },
                                Err(err) => ProviderTaskResult {
                                    status: EnsembleProviderStatus::Failed,
                                    findings: Vec::new(),
                                    error: Some(err.to_string()),
                                },
                            }
                        }
                        Err(err) => ProviderTaskResult {
                            status: EnsembleProviderStatus::Failed,
                            findings: Vec::new(),
                            error: Some(err.to_string()),
                        },
                    },
                };
                let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                (idx, provider_name, duration_ms, outcome)
            });
            task_meta.insert(handle.id(), (idx, meta_name, started_at));
        }

        let mut indexed_outcomes: Vec<(usize, EnsembleProviderOutcomeDto)> =
            Vec::with_capacity(self.providers.len());
        let mut normalized = Vec::new();

        while let Some(joined) = join_set.join_next_with_id().await {
            match joined {
                Ok((id, (idx, provider_name, duration_ms, task_result))) => {
                    task_meta.remove(&id);
                    let finding_count =
                        u32::try_from(task_result.findings.len()).unwrap_or(u32::MAX);
                    if task_result.status == EnsembleProviderStatus::Completed {
                        normalized.extend(task_result.findings);
                    }
                    indexed_outcomes.push((
                        idx,
                        EnsembleProviderOutcomeDto {
                            provider: provider_name,
                            status: task_result.status,
                            duration_ms,
                            finding_count,
                            error: task_result.error,
                        },
                    ));
                }
                Err(join_err) => {
                    let id = join_err.id();
                    let (idx, provider_name, started_at) = task_meta
                        .remove(&id)
                        .unwrap_or_else(|| (usize::MAX, "unknown".to_owned(), Instant::now()));
                    let duration_ms =
                        u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let status = if join_err.is_cancelled() {
                        EnsembleProviderStatus::Cancelled
                    } else {
                        EnsembleProviderStatus::Failed
                    };
                    indexed_outcomes.push((
                        idx,
                        EnsembleProviderOutcomeDto {
                            provider: provider_name,
                            status,
                            duration_ms,
                            finding_count: 0,
                            error: Some(format!(
                                "provider task terminated unexpectedly: {join_err}"
                            )),
                        },
                    ));
                }
            }
        }

        indexed_outcomes.sort_by_key(|(idx, _)| *idx);
        let provider_outcomes: Vec<EnsembleProviderOutcomeDto> = indexed_outcomes
            .into_iter()
            .map(|(_, outcome)| outcome)
            .collect();
        let partial_degradation = provider_outcomes
            .iter()
            .any(|o| o.status != EnsembleProviderStatus::Completed);

        let raw_finding_count = u32::try_from(normalized.len()).unwrap_or(u32::MAX);
        let spatial_clusters = if self.proximity_lines == crate::clustering::DEFAULT_PROXIMITY_LINES
        {
            cluster_findings(normalized)
        } else {
            crate::clustering::cluster_findings_with_distance(normalized, self.proximity_lines)
        };
        let clusters = adjudicate_clusters(&spatial_clusters, self.adjudicator.as_ref()).await;

        let consensus_count = u32::try_from(
            clusters
                .iter()
                .filter(|c| c.kind == EnsembleClusterKind::Consensus)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let disagreement_count = u32::try_from(
            clusters
                .iter()
                .filter(|c| c.kind == EnsembleClusterKind::Disagreement)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let single_provider_count = u32::try_from(
            clusters
                .iter()
                .filter(|c| c.kind == EnsembleClusterKind::SingleProvider)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let low_signal_noise_count =
            u32::try_from(clusters.iter().filter(|c| c.is_low_signal_noise).count())
                .unwrap_or(u32::MAX);

        let bounded_diff = crate::diff_budget::prepare_bounded_ensemble_diff(
            &request.diff_text,
            crate::diff_budget::MAX_DIFF_PROMPT_BYTES,
        );

        EnsembleRunResultDto {
            run_id: request.run_id.clone(),
            item_id: request.item_id.clone(),
            revision: request.revision.clone(),
            partial_degradation,
            provider_outcomes,
            clusters,
            consensus_count,
            disagreement_count,
            single_provider_count,
            low_signal_noise_count,
            raw_finding_count,
            diff_truncation: Some(bounded_diff.truncation),
        }
    }
}

struct ProviderTaskResult {
    status: EnsembleProviderStatus,
    findings: Vec<coranto_core::EnsembleFindingDto>,
    error: Option<String>,
}
