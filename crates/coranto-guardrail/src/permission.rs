use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command::check_command;
use crate::error::{GuardrailError, GuardrailViolation};
use crate::path::{ensure_confined_path, is_worktree_git_entry};

/// File operations inspected by Gate 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOperation {
    Read,
    Write,
    Delete,
}

/// Shell or direct-exec command invocation inspected by Gate 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandInvocation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_line: Option<String>,
    pub cwd: PathBuf,
}

impl CommandInvocation {
    pub fn from_argv(argv: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            argv: Some(argv),
            command_line: None,
            cwd,
        }
    }

    pub fn from_shell(command_line: impl Into<String>, cwd: PathBuf) -> Self {
        Self {
            argv: None,
            command_line: Some(command_line.into()),
            cwd,
        }
    }

    pub fn display_summary(&self) -> String {
        if let Some(cmd) = &self.command_line {
            return cmd.clone();
        }
        if let Some(argv) = &self.argv {
            return argv.join(" ");
        }
        String::new()
    }
}

/// Structured ACP permission request intercepted by Gate 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PermissionRequest {
    File {
        operation: FileOperation,
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
    Command(CommandInvocation),
}

impl PermissionRequest {
    pub fn summary(&self) -> serde_json::Value {
        match self {
            Self::File {
                operation,
                path,
                cwd,
            } => serde_json::json!({
                "kind": "file",
                "operation": operation,
                "path": path.display().to_string(),
                "cwd": cwd.as_ref().map(|p| p.display().to_string()),
            }),
            Self::Command(inv) => serde_json::json!({
                "kind": "command",
                "command": inv.display_summary(),
                "argv": inv.argv,
                "cwd": inv.cwd.display().to_string(),
            }),
        }
    }
}

/// Decision returned by [`PermissionPolicyEngine::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_path: Option<PathBuf>,
    },
    Deny {
        violation: GuardrailViolation,
    },
}

impl PermissionDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }
}

/// Gate 1 — ACP Permission Interceptor strictly confined to a single active
/// review worktree directory.
#[derive(Debug, Clone)]
pub struct PermissionPolicyEngine {
    canonical_worktree: PathBuf,
}

impl PermissionPolicyEngine {
    /// Creates a policy engine confined to `worktree_root`.
    ///
    /// Canonicalizes `worktree_root` and rejects non-existent or non-directory
    /// roots so subsequent path checks always compare against a verified root.
    pub fn new(worktree_root: &Path) -> Result<Self, GuardrailError> {
        let canonical = fs::canonicalize(worktree_root).map_err(|err| {
            GuardrailError::InvalidConfig(format!(
                "cannot canonicalize worktree root `{}`: {err}",
                worktree_root.display()
            ))
        })?;
        let meta = fs::metadata(&canonical)?;
        if !meta.is_dir() {
            return Err(GuardrailError::InvalidConfig(format!(
                "worktree root `{}` is not a directory",
                canonical.display()
            )));
        }
        Ok(Self {
            canonical_worktree: canonical,
        })
    }

    pub fn worktree_root(&self) -> &Path {
        &self.canonical_worktree
    }

    /// Evaluates a structured permission request and returns `Allow` or `Deny`.
    pub fn evaluate(&self, request: &PermissionRequest) -> PermissionDecision {
        match self.check(request) {
            Ok(resolved_path) => PermissionDecision::Allow { resolved_path },
            Err(violation) => PermissionDecision::Deny { violation },
        }
    }

    /// Enforces a structured permission request, returning a typed
    /// [`GuardrailViolation`] on denial.
    pub fn check(
        &self,
        request: &PermissionRequest,
    ) -> Result<Option<PathBuf>, GuardrailViolation> {
        match request {
            PermissionRequest::File {
                operation,
                path,
                cwd,
            } => {
                let base_dir = cwd.as_deref().unwrap_or(&self.canonical_worktree);
                let resolved = ensure_confined_path(&self.canonical_worktree, base_dir, path)?;
                if matches!(operation, FileOperation::Write | FileOperation::Delete)
                    && is_worktree_git_entry(&self.canonical_worktree, &resolved)
                {
                    return Err(GuardrailViolation::PathEscape {
                        requested: path.display().to_string(),
                        resolved: resolved.display().to_string(),
                        worktree: self.canonical_worktree.display().to_string(),
                        reason: "modifying or deleting worktree `.git` entry is forbidden"
                            .to_owned(),
                    });
                }
                Ok(Some(resolved))
            }
            PermissionRequest::Command(inv) => {
                let has_argv = inv.argv.as_ref().is_some_and(|a| !a.is_empty());
                let has_cmd = inv
                    .command_line
                    .as_ref()
                    .is_some_and(|c| !c.trim().is_empty());
                if !has_argv && !has_cmd {
                    return Err(GuardrailViolation::InvalidRequest {
                        reason: "command invocation must include argv or command_line".to_owned(),
                    });
                }

                let resolved_cwd = ensure_confined_path(
                    &self.canonical_worktree,
                    &self.canonical_worktree,
                    &inv.cwd,
                )?;

                let display = inv.display_summary();
                check_command(
                    &display,
                    inv.argv.as_deref(),
                    inv.command_line.as_deref(),
                    &self.canonical_worktree,
                    &resolved_cwd,
                )?;
                Ok(Some(resolved_cwd))
            }
        }
    }
}
