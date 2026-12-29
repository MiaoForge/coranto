use coranto_core::{
    EnsembleFindingCategory, EnsembleFindingDto, EnsembleFindingSeverity, EnsembleStance,
};
use coranto_guardrail::{check_agent_forbidden_trailers, validate_relative_repo_path};

use crate::error::EnsembleProviderError;

/// Unnormalized finding returned by an Ensemble provider (e.g., Codex, OMP, AGY).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEnsembleFinding {
    pub id: String,
    pub provider: String,
    pub file_path: String,
    pub hunk_index: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub category: String,
    pub severity: String,
    pub stance: EnsembleStance,
    pub title: String,
    pub rationale: String,
    pub evidence_snippet: Option<String>,
    pub evidence_symbol: Option<String>,
    pub suggested_patch: Option<String>,
}

/// Normalizes a free-form provider category label into `EnsembleFindingCategory`.
pub fn normalize_category(raw: &str) -> EnsembleFindingCategory {
    let key = normalize_label(raw);
    match key.as_str() {
        "security" | "sec" | "vuln" | "vulnerability" | "safety" | "injection" | "xss" | "auth"
        | "crypto" => EnsembleFindingCategory::Security,
        "concurrency" | "race" | "data_race" | "deadlock" | "lock" | "locking" | "thread"
        | "sync" | "synchronization" | "atomicity" => EnsembleFindingCategory::Concurrency,
        "correctness" | "bug" | "logic" | "defect" | "ub" | "undefined_behavior" | "crash"
        | "null" | "memory" | "leak" | "bounds" | "overflow" => {
            EnsembleFindingCategory::Correctness
        }
        "error_handling" | "error" | "err" | "exception" | "panic" | "unchecked_error" => {
            EnsembleFindingCategory::ErrorHandling
        }
        "api_contract" | "api" | "contract" | "compat" | "compatibility" | "abi"
        | "breaking_change" => EnsembleFindingCategory::ApiContract,
        "performance" | "perf" | "latency" | "alloc" | "allocation" | "complexity"
        | "efficiency" => EnsembleFindingCategory::Performance,
        "style" | "format" | "formatting" | "nit" | "nitpick" | "naming" | "lint" | "comment"
        | "whitespace" | "docs" | "doc" => EnsembleFindingCategory::Style,
        _ => EnsembleFindingCategory::Maintainability,
    }
}

/// Normalizes a free-form provider severity label into `EnsembleFindingSeverity`.
pub fn normalize_severity(raw: &str) -> EnsembleFindingSeverity {
    let key = normalize_label(raw);
    match key.as_str() {
        "critical" | "blocker" | "fatal" | "p0" | "sev0" | "s0" => {
            EnsembleFindingSeverity::Critical
        }
        "high" | "major" | "severe" | "error" | "p1" | "sev1" | "s1" => {
            EnsembleFindingSeverity::High
        }
        "medium" | "moderate" | "warn" | "warning" | "normal" | "p2" | "sev2" | "s2" => {
            EnsembleFindingSeverity::Medium
        }
        "low" | "minor" | "p3" | "sev3" | "s3" => EnsembleFindingSeverity::Low,
        "info" | "informational" | "nit" | "nitpick" | "suggestion" | "p4" | "sev4" | "s4" => {
            EnsembleFindingSeverity::Info
        }
        _ => EnsembleFindingSeverity::Medium,
    }
}

/// Validates a raw provider finding against shared Gate 2 trailer rules and
/// repository-relative `file_path` rules, returning the cleaned relative path.
pub fn validate_raw_finding(raw: &RawEnsembleFinding) -> Result<String, EnsembleProviderError> {
    let file_path = validate_relative_repo_path(&raw.file_path).map_err(|reason| {
        EnsembleProviderError::InvalidOutput(format!(
            "provider `{}` emitted invalid finding file_path `{}`: {reason}",
            raw.provider, raw.file_path
        ))
    })?;

    for (field, value) in [
        ("title", Some(raw.title.as_str())),
        ("rationale", Some(raw.rationale.as_str())),
        ("evidence_snippet", raw.evidence_snippet.as_deref()),
        ("evidence_symbol", raw.evidence_symbol.as_deref()),
        ("suggested_patch", raw.suggested_patch.as_deref()),
    ] {
        if let Some(text) = value {
            if let Err(violation) = check_agent_forbidden_trailers(text) {
                return Err(EnsembleProviderError::InvalidOutput(format!(
                    "provider `{}` finding `{}` violated Gate 2 in `{field}`: {violation}",
                    raw.provider, raw.id
                )));
            }
        }
    }

    Ok(file_path)
}

/// Validates and normalizes a single provider finding into the shared
/// `EnsembleFindingDto` contract.
pub fn normalize_finding(
    raw: RawEnsembleFinding,
) -> Result<EnsembleFindingDto, EnsembleProviderError> {
    let file_path = validate_raw_finding(&raw)?;
    let category = normalize_category(&raw.category);
    let severity = normalize_severity(&raw.severity);

    let (start_line, end_line) = normalize_line_range(raw.start_line, raw.end_line);
    let evidence_snippet = normalize_optional_text(raw.evidence_snippet);
    let evidence_symbol = normalize_optional_text(raw.evidence_symbol);
    let suggested_patch = normalize_optional_text(raw.suggested_patch);
    let raw_category = normalize_optional_text(Some(raw.category));
    let raw_severity = normalize_optional_text(Some(raw.severity));

    Ok(EnsembleFindingDto {
        id: raw.id.trim().to_owned(),
        provider: raw.provider.trim().to_owned(),
        file_path,
        hunk_index: raw.hunk_index,
        start_line,
        end_line,
        category,
        severity,
        stance: raw.stance,
        title: raw.title.trim().to_owned(),
        rationale: raw.rationale.trim().to_owned(),
        evidence_snippet,
        evidence_symbol,
        suggested_patch,
        raw_category,
        raw_severity,
    })
}

/// Validates and normalizes a slice of raw provider findings preserving input order.
pub fn normalize_findings(
    raw_findings: Vec<RawEnsembleFinding>,
) -> Result<Vec<EnsembleFindingDto>, EnsembleProviderError> {
    raw_findings.into_iter().map(normalize_finding).collect()
}

/// Returns `true` when the finding attaches concrete code snippet or symbol evidence.
pub fn has_concrete_evidence(finding: &EnsembleFindingDto) -> bool {
    finding
        .evidence_snippet
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || finding
            .evidence_symbol
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

/// Returns `true` for style-only findings lacking concrete code or symbol evidence.
///
/// Covers both `EnsembleFindingCategory::Style` and `EnsembleStance::StyleSuggestion`
/// regardless of category label. Such findings are always down-ranked to the lowest
/// priority and never promoted to high-confidence consensus.
pub fn is_evidence_free_style(finding: &EnsembleFindingDto) -> bool {
    (finding.category == EnsembleFindingCategory::Style
        || finding.stance == EnsembleStance::StyleSuggestion)
        && !has_concrete_evidence(finding)
}

fn normalize_label(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace(['-', ' '], "_")
}

pub(crate) fn normalize_line_range(start_line: u32, end_line: u32) -> (u32, u32) {
    if end_line == 0 {
        return (start_line, start_line);
    }
    if start_line <= end_line {
        (start_line, end_line)
    } else {
        (end_line, start_line)
    }
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}
