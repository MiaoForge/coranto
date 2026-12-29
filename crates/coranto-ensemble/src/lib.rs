//! Multi-Agent Ensemble engine for Coranto.
//!
//! Coordinates concurrent fan-out across independent coding-agent providers with
//! per-provider timeouts and global cancellation, clusters findings strictly by
//! `(file_path, hunk_index)` within `±3` lines, adjudicates consensus versus
//! opposing-stance disagreement while down-ranking evidence-free style noise,
//! and records immutable audit trail entries in SQLite `audit_log`.

pub mod adjudication;
pub mod audit;
pub mod clustering;
pub mod coordinator;
pub mod diff_budget;
pub mod error;
pub mod normalize;
pub mod provider;

pub use adjudication::{
    adjudicate_cluster_rule_based, adjudicate_clusters, adjudicate_clusters_rule_based,
    sort_clusters, Adjudicator, RuleBasedAdjudicator,
};
pub use audit::{
    record_ensemble_adoption_tx, record_ensemble_audit_tx, record_ensemble_return_tx,
    EnsembleAuditReceipt, EnsembleClusterDecisionPayload, EnsembleClusterVotePayload,
    EnsembleRunSummaryPayload,
};
pub use clustering::{
    cluster_findings, cluster_findings_with_distance, FindingCluster, DEFAULT_PROXIMITY_LINES,
};
pub use coordinator::{EnsembleCoordinator, EnsembleReviewRequest};
pub use diff_budget::{
    prepare_bounded_ensemble_diff, BoundedEnsembleDiff, MAX_DIFF_PROMPT_BYTES,
    MAX_OMITTED_FILE_PATHS,
};
pub use error::{EnsembleError, EnsembleProviderError};
pub use normalize::{
    has_concrete_evidence, is_evidence_free_style, normalize_category, normalize_finding,
    normalize_findings, normalize_severity, validate_raw_finding, RawEnsembleFinding,
};
pub use provider::{BoxFuture, EnsembleProvider};
