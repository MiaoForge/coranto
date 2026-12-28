use coranto_core::AcpPermissionDecision;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command::check_command;
use crate::error::{GuardrailError, GuardrailViolation};
use crate::WorktreePolicy;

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
    policy: WorktreePolicy,
}

impl PermissionPolicyEngine {
    /// Creates a policy engine confined to `worktree_root`.
    ///
    /// Canonicalizes `worktree_root` and rejects non-existent or non-directory
    /// roots so subsequent path checks always compare against a verified root.
    pub fn new(worktree_root: &Path) -> Result<Self, GuardrailError> {
        Ok(Self {
            policy: WorktreePolicy::new(worktree_root)?,
        })
    }
    pub fn worktree_root(&self) -> &Path {
        self.policy.worktree_root()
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
                let base = cwd.as_deref().unwrap_or(self.worktree_root());
                let resolved = match operation {
                    FileOperation::Read => self.policy.resolve(base, path)?,
                    FileOperation::Write | FileOperation::Delete => {
                        let resolved = self.policy.resolve_write(base, path)?;
                        if resolved == self.worktree_root() {
                            return Err(GuardrailViolation::InvalidRequest {
                                reason: "protected worktree root".into(),
                            });
                        }
                        resolved
                    }
                };
                Ok(Some(resolved))
            }
            PermissionRequest::Command(inv) => {
                let resolved_cwd = self.policy.resolve(self.worktree_root(), &inv.cwd)?;
                let display = inv.display_summary();
                check_command(
                    &display,
                    inv.argv.as_deref(),
                    inv.command_line.as_deref(),
                    self.worktree_root(),
                    &resolved_cwd,
                )?;
                Ok(Some(resolved_cwd))
            }
        }
    }
}

/// Only fields whose semantics the policy understands may supply tool input.
/// A title or human-readable description is never an authorization source.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    command: Option<String>,
    argv: Option<Vec<String>>,
    cwd: Option<PathBuf>,
    path: Option<PathBuf>,
}

/// Adapter for ACP callbacks. Return only single-use grants and never
/// include raw tool arguments in the reason sent back to the provider.
pub struct GuardrailPermissionHandler {
    engine: PermissionPolicyEngine,
    db: coranto_db::Database,
    actor: crate::AuditActor,
    item_id: Option<String>,
}

impl GuardrailPermissionHandler {
    pub fn new(
        engine: PermissionPolicyEngine,
        db: coranto_db::Database,
        provider: String,
        item_id: Option<String>,
    ) -> Self {
        Self {
            engine,
            db,
            actor: crate::AuditActor::Agent { provider },
            item_id,
        }
    }

    /// Construct the live callback from the exact path policy and review
    /// identity already checked by the launch guard.
    pub fn for_launch(
        guard: &crate::AgentLaunchGuard,
        db: coranto_db::Database,
        provider: String,
    ) -> Self {
        Self::new(
            PermissionPolicyEngine {
                policy: guard.policy().clone(),
            },
            db,
            provider,
            Some(guard.confinement().item_id.clone()),
        )
    }

    fn decode(
        &self,
        req: &coranto_acp::PermissionRequest,
    ) -> Result<Vec<PermissionRequest>, GuardrailViolation> {
        let invalid = || GuardrailViolation::InvalidRequest {
            reason: "missing, conflicting or unsupported ACP input".into(),
        };
        let input: Input = match &req.raw_input {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| invalid())?,
            None => Input::default(),
        };
        let mut paths: Vec<PathBuf> = req.paths.iter().map(PathBuf::from).collect();
        paths.extend(input.path);
        let mut requests = Vec::new();
        let operation = match req.kind.as_deref() {
            Some("execute") => {
                if matches!((&req.command, &input.command), (Some(a), Some(b)) if a != b) {
                    return Err(invalid());
                }
                requests.push(PermissionRequest::Command(CommandInvocation {
                    command_line: req.command.clone().or(input.command),
                    argv: input.argv,
                    cwd: input
                        .cwd
                        .clone()
                        .unwrap_or_else(|| self.engine.worktree_root().into()),
                }));
                // Extra locations may include output paths.
                FileOperation::Write
            }
            Some(kind)
                if req.command.is_none() && input.command.is_none() && input.argv.is_none() =>
            {
                match kind {
                    "read" => FileOperation::Read,
                    "edit" | "write" => FileOperation::Write,
                    "delete" => FileOperation::Delete,
                    _ => return Err(invalid()),
                }
            }
            _ => return Err(invalid()),
        };
        for path in paths {
            requests.push(PermissionRequest::File {
                operation,
                path,
                cwd: input.cwd.clone(),
            });
        }
        if requests.is_empty() {
            return Err(invalid());
        }
        Ok(requests)
    }

    async fn decide(
        &self,
        req: &coranto_acp::PermissionRequest,
    ) -> Result<AcpPermissionDecision, GuardrailError> {
        let recorder = crate::AuditRecorder::new();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let deny = || AcpPermissionDecision::Deny {
            option_id: None,
            reason: "guardrail denied this operation".into(),
        };
        // An option ID must identify exactly one single-use grant. Treat
        // malformed offers like other rejected requests for audit purposes.
        let decoded = self.decode(req).and_then(|requests| {
            let option = req
                .options
                .iter()
                .find(|o| o.kind == "allow_once" && !o.option_id.trim().is_empty())
                .filter(|opt| {
                    req.options
                        .iter()
                        .filter(|o| o.option_id == opt.option_id)
                        .count()
                        == 1
                })
                .ok_or_else(|| GuardrailViolation::InvalidRequest {
                    reason: "missing unambiguous allow_once option".into(),
                })?;
            Ok((requests, option))
        });
        let (requests, opt) = match decoded {
            Ok(requests) => requests,
            Err(error) => {
                recorder
                    .record_permission_denial(
                        &self.db,
                        ts,
                        &self.actor,
                        self.item_id.as_deref(),
                        &error,
                        serde_json::json!({"tool_call_id":req.tool_call_id}),
                    )
                    .await?;
                return Ok(deny());
            }
        };
        for request in requests {
            let decision = recorder
                .check_permission_with_audit(
                    &self.db,
                    &self.engine,
                    &request,
                    &self.actor,
                    self.item_id.as_deref(),
                    ts,
                )
                .await?;
            if !decision.is_allowed() {
                return Ok(deny());
            }
        }
        Ok(AcpPermissionDecision::AllowOnce {
            option_id: Some(opt.option_id.clone()),
            reason: None,
        })
    }
}

impl coranto_acp::PermissionHandler for GuardrailPermissionHandler {
    fn handle_permission<'a>(
        &'a self,
        req: &'a coranto_acp::PermissionRequest,
    ) -> coranto_acp::BoxFuture<'a, AcpPermissionDecision> {
        Box::pin(async move {
            self.decide(req)
                .await
                .unwrap_or_else(|_| AcpPermissionDecision::Deny {
                    option_id: None,
                    reason: "audit recording failed".into(),
                })
        })
    }
}
