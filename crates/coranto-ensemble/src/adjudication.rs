use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::task::{Context, Poll};

use coranto_core::{
    EnsembleClusterDto, EnsembleClusterKind, EnsembleFindingCategory, EnsembleFindingSeverity,
    EnsembleProviderAttributionDto, EnsembleStance, EnsembleStanceGroupDto,
};

use crate::clustering::FindingCluster;
use crate::error::EnsembleError;
use crate::normalize::{has_concrete_evidence, is_evidence_free_style};
use crate::provider::BoxFuture;

/// Pluggable adjudicator for turning a spatial `FindingCluster` into a structured
/// `EnsembleClusterDto`.
pub trait Adjudicator: Send + Sync {
    /// Stable identifier recorded in `EnsembleClusterDto::adjudicator` and `audit_log`.
    fn name(&self) -> &str;

    /// Adjudicates a single spatially clustered finding group.
    fn adjudicate<'a>(
        &'a self,
        cluster: &'a FindingCluster,
    ) -> BoxFuture<'a, Result<EnsembleClusterDto, EnsembleError>>;
}

/// Deterministic built-in rule-based adjudicator requiring no external model calls.
#[derive(Debug, Default, Clone, Copy)]
pub struct RuleBasedAdjudicator;

impl RuleBasedAdjudicator {
    pub const NAME: &'static str = "rule_based_v1";
}

impl Adjudicator for RuleBasedAdjudicator {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn adjudicate<'a>(
        &'a self,
        cluster: &'a FindingCluster,
    ) -> BoxFuture<'a, Result<EnsembleClusterDto, EnsembleError>> {
        Box::pin(async move { Ok(adjudicate_cluster_rule_based(cluster)) })
    }
}

/// Adjudicates all clusters with the provided `Adjudicator`, falling back to
/// `RuleBasedAdjudicator` if the custom adjudicator fails or panics for any
/// cluster so surviving findings are never discarded.
pub async fn adjudicate_clusters(
    clusters: &[FindingCluster],
    adjudicator: &dyn Adjudicator,
) -> Vec<EnsembleClusterDto> {
    let mut out = Vec::with_capacity(clusters.len());
    for cluster in clusters {
        let result = match catch_unwind(AssertUnwindSafe(|| adjudicator.adjudicate(cluster))) {
            Ok(fut) => CatchUnwindFuture(fut).await,
            Err(payload) => Err(payload),
        };
        match result {
            Ok(Ok(adjudicated)) => out.push(adjudicated),
            Ok(Err(err)) => {
                tracing::warn!(
                    adjudicator = adjudicator.name(),
                    cluster_id = %cluster.cluster_id,
                    error = %err,
                    "custom adjudicator failed; falling back to rule_based_v1"
                );
                out.push(adjudicate_cluster_rule_based(cluster));
            }
            Err(panic_payload) => {
                let message = panic_message(panic_payload.as_ref());
                tracing::warn!(
                    adjudicator = adjudicator.name(),
                    cluster_id = %cluster.cluster_id,
                    error = %message,
                    "custom adjudicator panicked; falling back to rule_based_v1"
                );
                out.push(adjudicate_cluster_rule_based(cluster));
            }
        }
    }
    sort_clusters(&mut out);
    out
}

struct CatchUnwindFuture<F>(F);

impl<F: Future + Unpin> Future for CatchUnwindFuture<F> {
    type Output = std::thread::Result<F::Output>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let inner = Pin::new(&mut self.0);
        match catch_unwind(AssertUnwindSafe(|| inner.poll(cx))) {
            Ok(Poll::Ready(val)) => Poll::Ready(Ok(val)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(payload) => Poll::Ready(Err(payload)),
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

/// Synchronously adjudicates all clusters using the built-in `RuleBasedAdjudicator`.
pub fn adjudicate_clusters_rule_based(clusters: &[FindingCluster]) -> Vec<EnsembleClusterDto> {
    let mut out: Vec<EnsembleClusterDto> =
        clusters.iter().map(adjudicate_cluster_rule_based).collect();
    sort_clusters(&mut out);
    out
}

/// Deterministically sorts adjudicated clusters by descending `priority_rank`,
/// pushing low-signal evidence-free style noise (`priority_rank == 0`) to the end.
pub fn sort_clusters(clusters: &mut [EnsembleClusterDto]) {
    clusters.sort_by(|a, b| {
        b.priority_rank.cmp(&a.priority_rank).then_with(|| {
            (
                a.file_path.as_str(),
                a.hunk_index,
                a.start_line,
                a.end_line,
                a.cluster_id.as_str(),
            )
                .cmp(&(
                    b.file_path.as_str(),
                    b.hunk_index,
                    b.start_line,
                    b.end_line,
                    b.cluster_id.as_str(),
                ))
        })
    });
}

/// Deterministically adjudicates a single `FindingCluster`.
///
/// Rules:
/// - Full per-provider attribution is always preserved for every member finding.
/// - Evidence-free `Style` findings are excluded from consensus voting; if a cluster
///   contains only evidence-free `Style` findings, it receives `priority_rank = 0`,
///   `is_low_signal_noise = true`, and is never promoted to `Consensus`.
/// - Opposing substantive stances (`Defect` vs `Intentional`/`Safe`) produce
///   `EnsembleClusterKind::Disagreement` with all opposing stances preserved
///   side-by-side in `opposing_stances`.
/// - Two or more distinct providers agreeing on the same substantive stance (with no
///   opposing stance) produce `EnsembleClusterKind::Consensus`.
/// - All remaining substantive clusters produce `EnsembleClusterKind::SingleProvider`.
pub fn adjudicate_cluster_rule_based(cluster: &FindingCluster) -> EnsembleClusterDto {
    let attributions: Vec<EnsembleProviderAttributionDto> = cluster
        .findings
        .iter()
        .map(|f| EnsembleProviderAttributionDto {
            provider: f.provider.clone(),
            finding_id: f.id.clone(),
            category: f.category,
            severity: f.severity,
            stance: f.stance,
            rationale: f.rationale.clone(),
            evidence_snippet: f.evidence_snippet.clone(),
            evidence_symbol: f.evidence_symbol.clone(),
            has_evidence: has_concrete_evidence(f),
        })
        .collect();

    let substantive_indices: Vec<usize> = cluster
        .findings
        .iter()
        .enumerate()
        .filter(|(_, f)| !is_evidence_free_style(f))
        .map(|(i, _)| i)
        .collect();

    // Case A: Only evidence-free style-only noise in this cluster.
    if substantive_indices.is_empty() {
        let severity = highest_severity(cluster.findings.iter().map(|f| f.severity));
        return EnsembleClusterDto {
            cluster_id: cluster.cluster_id.clone(),
            file_path: cluster.file_path.clone(),
            hunk_index: cluster.hunk_index,
            start_line: cluster.start_line,
            end_line: cluster.end_line,
            kind: EnsembleClusterKind::SingleProvider,
            category: EnsembleFindingCategory::Style,
            severity,
            dominant_stance: Some(EnsembleStance::StyleSuggestion),
            agreeing_providers: Vec::new(),
            opposing_stances: Vec::new(),
            attributions,
            findings: cluster.findings.clone(),
            priority_rank: 0,
            confidence_bps: 1500,
            is_low_signal_noise: true,
            adjudication_summary:
                "Down-ranked evidence-free style suggestion; not promoted to consensus.".to_owned(),
            adjudicator: RuleBasedAdjudicator::NAME.to_owned(),
        };
    }

    let substantive_attributions: Vec<&EnsembleProviderAttributionDto> = substantive_indices
        .iter()
        .map(|&i| &attributions[i])
        .collect();

    let category = dominant_category(substantive_attributions.iter().copied());
    let severity = highest_severity(substantive_attributions.iter().map(|a| a.severity));
    let has_any_evidence = substantive_attributions.iter().any(|a| a.has_evidence);

    // Group distinct provider votes by stance using case-insensitive identity keys
    // while retaining deterministic canonical display names.
    type StanceBucket = (
        EnsembleStance,
        BTreeMap<String, String>,
        Vec<EnsembleProviderAttributionDto>,
    );
    let mut stance_providers: BTreeMap<u8, StanceBucket> = BTreeMap::new();
    for attr in &substantive_attributions {
        let entry = stance_providers
            .entry(stance_sort_key(attr.stance))
            .or_insert_with(|| (attr.stance, BTreeMap::new(), Vec::new()));
        let key = provider_identity_key(&attr.provider);
        entry
            .1
            .entry(key)
            .and_modify(|existing| {
                if attr.provider < *existing {
                    *existing = attr.provider.clone();
                }
            })
            .or_insert_with(|| attr.provider.clone());
        entry.2.push((*attr).clone());
    }

    let has_concern = substantive_attributions
        .iter()
        .any(|a| a.stance.is_concern());
    let has_benign = substantive_attributions
        .iter()
        .any(|a| a.stance.is_benign());

    // Case B: Genuine opposing-stance disagreement (e.g., Defect vs Intentional/Safe).
    if has_concern && has_benign {
        let opposing_stances: Vec<EnsembleStanceGroupDto> = stance_providers
            .into_values()
            .map(|(stance, providers, group_attrs)| EnsembleStanceGroupDto {
                stance,
                providers: providers.into_values().collect(),
                attributions: group_attrs,
            })
            .collect();

        // Divide by total stance-level provider votes (never < 2) so both genuine
        // splits and single-provider self-contradictions cannot report 10_000 bps.
        let total_stance_votes: usize = opposing_stances
            .iter()
            .map(|g| g.providers.len())
            .sum::<usize>()
            .max(2);
        let max_stance_votes = opposing_stances
            .iter()
            .map(|g| g.providers.len())
            .max()
            .unwrap_or(1);
        let confidence_bps =
            u16::try_from((max_stance_votes * 10_000) / total_stance_votes).unwrap_or(5000);
        let evidence_bonus = u32::from(has_any_evidence) * 30;
        let priority_rank = 700 + category.weight() + severity.rank() + evidence_bonus;

        let stance_summary = opposing_stances
            .iter()
            .map(|g| format!("{} ({})", stance_label(g.stance), g.providers.join(", ")))
            .collect::<Vec<_>>()
            .join(" vs ");

        return EnsembleClusterDto {
            cluster_id: cluster.cluster_id.clone(),
            file_path: cluster.file_path.clone(),
            hunk_index: cluster.hunk_index,
            start_line: cluster.start_line,
            end_line: cluster.end_line,
            kind: EnsembleClusterKind::Disagreement,
            category,
            severity,
            dominant_stance: None,
            agreeing_providers: Vec::new(),
            opposing_stances,
            attributions,
            findings: cluster.findings.clone(),
            priority_rank,
            confidence_bps,
            is_low_signal_noise: false,
            adjudication_summary: format!(
                "Providers disagree ({stance_summary}); all opposing stances preserved for human review."
            ),
            adjudicator: RuleBasedAdjudicator::NAME.to_owned(),
        };
    }

    // Pick stance with the most distinct agreeing providers (tie-break: lower stance_sort_key).
    let (winning_stance, winning_providers) = stance_providers
        .iter()
        .max_by(
            |(key_a, (_, providers_a, _)), (key_b, (_, providers_b, _))| {
                providers_a
                    .len()
                    .cmp(&providers_b.len())
                    .then_with(|| key_b.cmp(key_a))
            },
        )
        .map(|(_, (stance, providers, _))| {
            (*stance, providers.values().cloned().collect::<Vec<_>>())
        })
        .unwrap_or((EnsembleStance::NeedsHumanVerification, Vec::new()));

    // Case C: 2+ distinct providers agreeing on the same substantive stance -> Consensus.
    if winning_providers.len() >= 2 {
        let agreeing_count = u32::try_from(winning_providers.len()).unwrap_or(u32::MAX);
        let evidence_bonus = u32::from(has_any_evidence) * 40;
        let priority_rank = 1000
            + agreeing_count.saturating_mul(100)
            + category.weight()
            + severity.rank()
            + evidence_bonus;
        let all_winning_have_evidence = substantive_attributions
            .iter()
            .filter(|a| a.stance == winning_stance)
            .all(|a| a.has_evidence);
        let confidence_bps = (6000u32
            .saturating_add(agreeing_count.saturating_mul(1200))
            .saturating_add(if all_winning_have_evidence { 800 } else { 0 }))
        .min(9800) as u16;

        return EnsembleClusterDto {
            cluster_id: cluster.cluster_id.clone(),
            file_path: cluster.file_path.clone(),
            hunk_index: cluster.hunk_index,
            start_line: cluster.start_line,
            end_line: cluster.end_line,
            kind: EnsembleClusterKind::Consensus,
            category,
            severity,
            dominant_stance: Some(winning_stance),
            agreeing_providers: winning_providers.clone(),
            opposing_stances: Vec::new(),
            attributions,
            findings: cluster.findings.clone(),
            priority_rank,
            confidence_bps,
            is_low_signal_noise: false,
            adjudication_summary: format!(
                "{} providers agree on {} ({}).",
                winning_providers.len(),
                stance_label(winning_stance),
                winning_providers.join(", ")
            ),
            adjudicator: RuleBasedAdjudicator::NAME.to_owned(),
        };
    }

    // Case D: Single distinct substantive provider for this stance.
    let evidence_bonus = u32::from(has_any_evidence) * 40;
    let priority_rank = 300 + category.weight() + severity.rank() + evidence_bonus;
    let confidence_bps = if has_any_evidence { 4500 } else { 3000 };

    EnsembleClusterDto {
        cluster_id: cluster.cluster_id.clone(),
        file_path: cluster.file_path.clone(),
        hunk_index: cluster.hunk_index,
        start_line: cluster.start_line,
        end_line: cluster.end_line,
        kind: EnsembleClusterKind::SingleProvider,
        category,
        severity,
        dominant_stance: Some(winning_stance),
        agreeing_providers: winning_providers.clone(),
        opposing_stances: Vec::new(),
        attributions,
        findings: cluster.findings.clone(),
        priority_rank,
        confidence_bps,
        is_low_signal_noise: false,
        adjudication_summary: format!(
            "Single provider ({}) reported {}.",
            winning_providers.join(", "),
            stance_label(winning_stance)
        ),
        adjudicator: RuleBasedAdjudicator::NAME.to_owned(),
    }
}

fn dominant_category<'a>(
    attrs: impl Iterator<Item = &'a EnsembleProviderAttributionDto>,
) -> EnsembleFindingCategory {
    let mut best: Option<(u32, EnsembleFindingCategory)> = None;
    let mut providers_by_category: BTreeMap<u32, (BTreeSet<String>, EnsembleFindingCategory)> =
        BTreeMap::new();
    for attr in attrs {
        let weight = attr.category.weight();
        let entry = providers_by_category
            .entry(weight)
            .or_insert_with(|| (BTreeSet::new(), attr.category));
        entry.0.insert(provider_identity_key(&attr.provider));
    }
    for (weight, (providers, cat)) in providers_by_category {
        let score = (providers.len() as u32) * 100 + weight;
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, cat));
        }
    }
    best.map(|(_, cat)| cat)
        .unwrap_or(EnsembleFindingCategory::Maintainability)
}

fn highest_severity(
    severities: impl Iterator<Item = EnsembleFindingSeverity>,
) -> EnsembleFindingSeverity {
    severities
        .max_by_key(|s| s.rank())
        .unwrap_or(EnsembleFindingSeverity::Info)
}

fn provider_identity_key(provider: &str) -> String {
    provider.trim().to_ascii_lowercase()
}

const fn stance_sort_key(stance: EnsembleStance) -> u8 {
    match stance {
        EnsembleStance::Defect => 0,
        EnsembleStance::Intentional => 1,
        EnsembleStance::Safe => 2,
        EnsembleStance::NeedsHumanVerification => 3,
        EnsembleStance::StyleSuggestion => 4,
    }
}

const fn stance_label(stance: EnsembleStance) -> &'static str {
    match stance {
        EnsembleStance::Defect => "defect",
        EnsembleStance::Intentional => "intentional",
        EnsembleStance::Safe => "safe",
        EnsembleStance::NeedsHumanVerification => "needs_human_verification",
        EnsembleStance::StyleSuggestion => "style_suggestion",
    }
}
