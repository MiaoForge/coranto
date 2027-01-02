use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use coranto_core::{AgentProviderChoice, ProviderKind};
use coranto_ensemble::{validate_raw_finding, EnsembleProviderError, RawEnsembleFinding};
use coranto_mcp::{McpEnsembleFinding, McpEnsembleScope, McpError, McpSessionBinding};

use crate::session::{constant_time_eq, generate_random_hex_token};

pub const MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER: usize = 512;

struct EnsembleMcpEntry {
    token: String,
    active: bool,
    binding: McpSessionBinding,
    findings: Vec<RawEnsembleFinding>,
}

/// Thread-safe registry managing short-lived, per-`(run_id, provider)` bearer
/// tokens and collected structured findings for live Ensemble MCP sessions.
///
/// Findings are strictly scoped to one active `(run_id, provider)` session so
/// they never mutate individual-agent `audit_log` suggestion state, and tokens
/// are revoked deterministically on completion, timeout, failure, or cancellation.
#[derive(Default)]
pub struct EnsembleMcpRegistry {
    sessions: Mutex<HashMap<String, EnsembleMcpEntry>>,
}

impl EnsembleMcpRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new scoped MCP session for `(run_id, provider_kind)` and
    /// returns `(bearer_token, raII_guard)`.
    pub fn register_session(
        self: &Arc<Self>,
        run_id: &str,
        item_id: &str,
        revision: &str,
        provider_kind: ProviderKind,
        worktree_path: PathBuf,
    ) -> Result<(String, EnsembleMcpSessionGuard), EnsembleProviderError> {
        let token = generate_random_hex_token().map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!(
                "failed to generate ensemble MCP session token: {err}"
            ))
        })?;
        let key = format!("{run_id}:{}", provider_kind.as_str());
        let session_id = format!("ensmcp-{run_id}-{}", provider_kind.as_str());
        let binding = McpSessionBinding {
            session_id,
            item_id: item_id.to_owned(),
            revision: revision.to_owned(),
            provider: AgentProviderChoice::Ensemble,
            worktree_path: Some(worktree_path),
            ensemble_scope: Some(McpEnsembleScope {
                run_id: run_id.to_owned(),
                provider: provider_kind.as_str().to_owned(),
            }),
        };

        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
            key.clone(),
            EnsembleMcpEntry {
                token: token.clone(),
                active: true,
                binding,
                findings: Vec::new(),
            },
        );
        Ok((
            token,
            EnsembleMcpSessionGuard {
                registry: Arc::clone(self),
                key,
                disarmed: false,
            },
        ))
    }

    /// Constant-time lookup verifying a bearer token against active ensemble sessions.
    pub fn verify_session_token(&self, bearer_token: &str) -> Result<McpSessionBinding, McpError> {
        if bearer_token.trim().is_empty() {
            return Err(McpError::Unauthorized);
        }
        let guard = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in guard.values() {
            if entry.active && constant_time_eq(entry.token.as_bytes(), bearer_token.as_bytes()) {
                return Ok(entry.binding.clone());
            }
        }
        Err(McpError::Unauthorized)
    }

    /// Records a validated MCP ensemble finding for its active `(run_id, provider)`.
    pub fn record_finding(&self, finding: &McpEnsembleFinding) -> Result<(), McpError> {
        let key = format!("{}:{}", finding.run_id, finding.provider);
        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get_mut(&key) else {
            return Err(McpError::Unauthorized);
        };
        if !entry.active {
            return Err(McpError::Unauthorized);
        }
        if entry.binding.item_id != finding.item_id {
            return Err(McpError::ItemMismatch {
                expected: entry.binding.item_id.clone(),
                actual: finding.item_id.clone(),
            });
        }
        if entry.binding.revision != finding.revision {
            return Err(McpError::RevisionMismatch {
                expected: entry.binding.revision.clone(),
                actual: finding.revision.clone(),
            });
        }
        if entry.findings.len() >= MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER {
            return Err(McpError::InvalidArgument {
                field: "findings",
                reason: format!(
                    "ensemble finding limit ({MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER}) exceeded for provider `{}`",
                    finding.provider
                ),
            });
        }

        let raw = RawEnsembleFinding {
            id: finding.id.clone(),
            provider: finding.provider.clone(),
            file_path: finding.file_path.clone(),
            hunk_index: finding.hunk_index,
            start_line: finding.start_line,
            end_line: finding.end_line,
            category: finding.category.clone(),
            severity: finding.severity.clone(),
            stance: finding.stance,
            title: finding.title.clone(),
            rationale: finding.rationale.clone(),
            evidence_snippet: finding.evidence_snippet.clone(),
            evidence_symbol: finding.evidence_symbol.clone(),
            suggested_patch: finding.suggested_patch.clone(),
        };
        validate_raw_finding(&raw).map_err(|err| McpError::InvalidArgument {
            field: "finding",
            reason: err.to_string(),
        })?;
        entry.findings.push(raw);
        Ok(())
    }
}

/// RAII guard revoking an ensemble provider's MCP bearer token and clearing
/// buffered findings whenever the session exits (completion, error, timeout, or cancel).
pub struct EnsembleMcpSessionGuard {
    registry: Arc<EnsembleMcpRegistry>,
    key: String,
    disarmed: bool,
}

impl EnsembleMcpSessionGuard {
    /// Revokes the token and returns all findings collected during this session.
    pub fn finish(mut self) -> Vec<RawEnsembleFinding> {
        self.disarmed = true;
        let mut guard = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .remove(&self.key)
            .map(|entry| entry.findings)
            .unwrap_or_default()
    }
}

impl Drop for EnsembleMcpSessionGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let mut guard = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut entry) = guard.remove(&self.key) {
            entry.active = false;
            entry.token.clear();
        }
    }
}
