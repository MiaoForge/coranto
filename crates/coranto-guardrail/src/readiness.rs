use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::GuardrailViolation;
use crate::permission::{PermissionPolicyEngine, PermissionRequest};

/// M2.1a detached worktree confinement attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeConfinement {
    pub item_id: String,
    pub worktree_root: PathBuf,
    pub is_detached_worktree: bool,
}

/// Supported OS-level sandbox backends for M2.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackend {
    Bwrap,
    Landlock,
}

/// M2.3 sandbox confinement and credential-stripping attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxProof {
    pub backend: SandboxBackend,
    pub worktree_root: PathBuf,
    pub credentials_stripped: bool,
    pub verified_at: i64,
}

/// Error returned when a caller attempts to launch a live agent without all
/// required runtime safety gates active (`M2.1a` + `M2.3` + `M2.5a`).
#[derive(Debug, thiserror::Error)]
pub enum LaunchReadinessError {
    #[error("M2.1a worktree confinement missing: {0}")]
    WorktreeNotReady(String),
    #[error("M2.3 OS sandbox proof missing: {0}")]
    SandboxNotReady(String),
    #[error("M2.5a permission policy mismatch: {0}")]
    PolicyMismatch(String),
}

/// Runtime gate attestation combining verified detached worktree confinement
/// (M2.1a), sandbox proof (M2.3), and an active [`PermissionPolicyEngine`]
/// (M2.5a) bound to the exact same canonical worktree directory.
#[derive(Debug, Clone)]
pub struct AgentLaunchGuard {
    confinement: WorktreeConfinement,
    sandbox: SandboxProof,
    policy: PermissionPolicyEngine,
}

impl AgentLaunchGuard {
    /// Verifies that M2.1a, M2.3, and M2.5a are all active and bound to the
    /// same canonical worktree directory before allowing agent launch.
    pub fn new(
        mut confinement: WorktreeConfinement,
        mut sandbox: SandboxProof,
        policy: PermissionPolicyEngine,
    ) -> Result<Self, LaunchReadinessError> {
        if confinement.item_id.trim().is_empty() {
            return Err(LaunchReadinessError::WorktreeNotReady(
                "item_id must not be empty".to_owned(),
            ));
        }
        if !confinement.is_detached_worktree {
            return Err(LaunchReadinessError::WorktreeNotReady(
                "review worktree must be checked out in detached mode".to_owned(),
            ));
        }
        let canonical_wt = fs::canonicalize(&confinement.worktree_root).map_err(|err| {
            LaunchReadinessError::WorktreeNotReady(format!(
                "cannot canonicalize worktree `{}`: {err}",
                confinement.worktree_root.display()
            ))
        })?;
        if !canonical_wt.is_dir() {
            return Err(LaunchReadinessError::WorktreeNotReady(format!(
                "worktree `{}` is not a directory",
                canonical_wt.display()
            )));
        }

        if !sandbox.credentials_stripped {
            return Err(LaunchReadinessError::SandboxNotReady(
                "GH_TOKEN, SSH_AUTH_SOCK, GPG_AGENT_INFO, and SMTP credentials must be stripped"
                    .to_owned(),
            ));
        }
        let canonical_sandbox_wt = fs::canonicalize(&sandbox.worktree_root).map_err(|err| {
            LaunchReadinessError::SandboxNotReady(format!(
                "cannot canonicalize sandbox worktree `{}`: {err}",
                sandbox.worktree_root.display()
            ))
        })?;
        if canonical_sandbox_wt != canonical_wt {
            return Err(LaunchReadinessError::SandboxNotReady(format!(
                "sandbox worktree `{}` does not match active worktree `{}`",
                canonical_sandbox_wt.display(),
                canonical_wt.display()
            )));
        }

        if policy.worktree_root() != canonical_wt {
            return Err(LaunchReadinessError::PolicyMismatch(format!(
                "permission policy worktree `{}` does not match active worktree `{}`",
                policy.worktree_root().display(),
                canonical_wt.display()
            )));
        }

        confinement.worktree_root = canonical_wt.clone();
        sandbox.worktree_root = canonical_wt;

        Ok(Self {
            confinement,
            sandbox,
            policy,
        })
    }

    pub fn confinement(&self) -> &WorktreeConfinement {
        &self.confinement
    }

    pub fn sandbox(&self) -> &SandboxProof {
        &self.sandbox
    }

    pub fn policy(&self) -> &PermissionPolicyEngine {
        &self.policy
    }

    pub fn worktree_root(&self) -> &Path {
        self.policy.worktree_root()
    }

    /// Evaluates an ACP permission request using the bound Gate 1 policy engine.
    pub fn check_permission(
        &self,
        request: &PermissionRequest,
    ) -> Result<Option<PathBuf>, GuardrailViolation> {
        self.policy.check(request)
    }
}
