use coranto_core::{
    AuditEventKind, EnsembleClusterDto, EnsembleClusterKind, EnsembleDiffTruncationDto,
    EnsembleFindingCategory, EnsembleFindingDto, EnsembleFindingSeverity,
    EnsembleProviderAttributionDto, EnsembleProviderOutcomeDto, EnsembleRunResultDto,
    EnsembleStance, EnsembleStanceGroupDto,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::NewAuditLogEntry;
use coranto_guardrail::redact_json_secrets;
use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, Transaction};

use crate::error::EnsembleError;

/// Audit row IDs produced when persisting an Ensemble run inside a SQLite transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnsembleAuditReceipt {
    pub summary_audit_id: i64,
    pub cluster_audit_ids: Vec<i64>,
}

/// Serialized `audit_log` payload for `AuditEventKind::EnsembleRunSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsembleRunSummaryPayload {
    pub run_id: String,
    pub item_id: String,
    pub revision: String,
    pub partial_degradation: bool,
    pub provider_outcomes: Vec<EnsembleProviderOutcomeDto>,
    pub consensus_count: u32,
    pub disagreement_count: u32,
    pub single_provider_count: u32,
    pub low_signal_noise_count: u32,
    pub raw_finding_count: u32,
    pub cluster_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_truncation: Option<EnsembleDiffTruncationDto>,
}

/// Serialized `audit_log` payload for `AuditEventKind::EnsembleVoteAdjudicated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsembleClusterVotePayload {
    pub run_id: String,
    pub revision: String,
    pub cluster_id: String,
    pub file_path: String,
    pub hunk_index: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub kind: EnsembleClusterKind,
    pub category: EnsembleFindingCategory,
    pub severity: EnsembleFindingSeverity,
    pub dominant_stance: Option<EnsembleStance>,
    pub agreeing_providers: Vec<String>,
    pub opposing_stances: Vec<EnsembleStanceGroupDto>,
    pub attributions: Vec<EnsembleProviderAttributionDto>,
    pub findings: Vec<EnsembleFindingDto>,
    pub priority_rank: u32,
    pub confidence_bps: u16,
    pub is_low_signal_noise: bool,
    pub adjudication_summary: String,
    pub adjudicator: String,
}

/// Serialized `audit_log` payload for human adoption or return of an Ensemble cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsembleClusterDecisionPayload {
    pub run_id: String,
    pub item_id: String,
    pub revision: String,
    pub cluster_id: String,
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub note: Option<String>,
}

/// Persists an Ensemble run summary and every cluster's vote/adjudication payload into
/// the immutable `audit_log` table via `coranto_db::store::append_audit_log_tx`.
pub async fn record_ensemble_audit_tx(
    tx: &mut Transaction<'_, Sqlite>,
    created_at: i64,
    actor: &str,
    result: &EnsembleRunResultDto,
) -> Result<EnsembleAuditReceipt, EnsembleError> {
    let summary_payload = EnsembleRunSummaryPayload {
        run_id: result.run_id.clone(),
        item_id: result.item_id.clone(),
        revision: result.revision.clone(),
        partial_degradation: result.partial_degradation,
        provider_outcomes: result.provider_outcomes.clone(),
        consensus_count: result.consensus_count,
        disagreement_count: result.disagreement_count,
        single_provider_count: result.single_provider_count,
        low_signal_noise_count: result.low_signal_noise_count,
        raw_finding_count: result.raw_finding_count,
        cluster_count: u32::try_from(result.clusters.len()).unwrap_or(u32::MAX),
        diff_truncation: result.diff_truncation.clone(),
    };
    let summary_json = serialize_redacted(&summary_payload)?;
    let summary_audit_id = append_audit_log_tx(
        tx,
        &NewAuditLogEntry {
            created_at,
            actor: actor.to_owned(),
            event_type: AuditEventKind::EnsembleRunSummary,
            item_id: Some(result.item_id.clone()),
            payload_json: summary_json,
        },
    )
    .await?;

    let mut cluster_audit_ids = Vec::with_capacity(result.clusters.len());
    for cluster in &result.clusters {
        let vote_payload = cluster_vote_payload(&result.run_id, &result.revision, cluster);
        let vote_json = serialize_redacted(&vote_payload)?;
        let audit_id = append_audit_log_tx(
            tx,
            &NewAuditLogEntry {
                created_at,
                actor: actor.to_owned(),
                event_type: AuditEventKind::EnsembleVoteAdjudicated,
                item_id: Some(result.item_id.clone()),
                payload_json: vote_json,
            },
        )
        .await?;
        cluster_audit_ids.push(audit_id);
    }

    Ok(EnsembleAuditReceipt {
        summary_audit_id,
        cluster_audit_ids,
    })
}

/// Persists a human adoption of an Ensemble cluster into `audit_log`.
pub async fn record_ensemble_adoption_tx(
    tx: &mut Transaction<'_, Sqlite>,
    created_at: i64,
    actor: &str,
    decision: &EnsembleClusterDecisionPayload,
) -> Result<i64, EnsembleError> {
    let payload_json = serialize_redacted(decision)?;
    let audit_id = append_audit_log_tx(
        tx,
        &NewAuditLogEntry {
            created_at,
            actor: actor.to_owned(),
            event_type: AuditEventKind::EnsembleSuggestionAdopted,
            item_id: Some(decision.item_id.clone()),
            payload_json,
        },
    )
    .await?;
    Ok(audit_id)
}

/// Persists a human return/undo of a previously adopted Ensemble cluster into `audit_log`.
pub async fn record_ensemble_return_tx(
    tx: &mut Transaction<'_, Sqlite>,
    created_at: i64,
    actor: &str,
    decision: &EnsembleClusterDecisionPayload,
) -> Result<i64, EnsembleError> {
    let payload_json = serialize_redacted(decision)?;
    let audit_id = append_audit_log_tx(
        tx,
        &NewAuditLogEntry {
            created_at,
            actor: actor.to_owned(),
            event_type: AuditEventKind::EnsembleSuggestionReturned,
            item_id: Some(decision.item_id.clone()),
            payload_json,
        },
    )
    .await?;
    Ok(audit_id)
}

fn serialize_redacted<T: Serialize>(payload: &T) -> Result<String, EnsembleError> {
    let mut value = serde_json::to_value(payload)?;
    redact_json_secrets(&mut value);
    Ok(serde_json::to_string(&value)?)
}

fn cluster_vote_payload(
    run_id: &str,
    revision: &str,
    cluster: &EnsembleClusterDto,
) -> EnsembleClusterVotePayload {
    EnsembleClusterVotePayload {
        run_id: run_id.to_owned(),
        revision: revision.to_owned(),
        cluster_id: cluster.cluster_id.clone(),
        file_path: cluster.file_path.clone(),
        hunk_index: cluster.hunk_index,
        start_line: cluster.start_line,
        end_line: cluster.end_line,
        kind: cluster.kind,
        category: cluster.category,
        severity: cluster.severity,
        dominant_stance: cluster.dominant_stance,
        agreeing_providers: cluster.agreeing_providers.clone(),
        opposing_stances: cluster.opposing_stances.clone(),
        attributions: cluster.attributions.clone(),
        findings: cluster.findings.clone(),
        priority_rank: cluster.priority_rank,
        confidence_bps: cluster.confidence_bps,
        is_low_signal_noise: cluster.is_low_signal_noise,
        adjudication_summary: cluster.adjudication_summary.clone(),
        adjudicator: cluster.adjudicator.clone(),
    }
}
