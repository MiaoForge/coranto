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

/// Dangerous execution or environment override keys inside ACP `rawInput`
/// that cannot be safely authorized by path/command inspection alone.
const FORBIDDEN_RAW_INPUT_KEYS: &[&str] = &[
    "env",
    "environment",
    "shell",
    "executable",
    "program",
    "bin",
    "binary",
];

/// Security-relevant fields extracted from an ACP tool call's `rawInput`.
///
/// Benign metadata fields emitted by real ACP providers (such as `content`,
/// `old_string`, `new_string`, `offset`, `limit`, `timeout`, `description`)
/// are ignored, while known command/path/cwd fields are strictly typed and
/// alias conflicts or dangerous execution override keys fail closed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DecodedAcpInput {
    pub command: Option<String>,
    pub argv: Option<Vec<String>>,
    pub args: Option<Vec<String>>,
    pub cwd: Option<PathBuf>,
    pub paths: Vec<PathBuf>,
}

/// Decodes and validates an ACP `toolCall.rawInput` JSON value using the
/// shared Gate 1 rules. A title or human-readable description is never an
/// authorization source.
pub fn decode_acp_raw_input(
    raw_input: Option<&serde_json::Value>,
) -> Result<DecodedAcpInput, GuardrailViolation> {
    let invalid = |reason: &str| GuardrailViolation::InvalidRequest {
        reason: reason.to_owned(),
    };
    let Some(value) = raw_input else {
        return Ok(DecodedAcpInput::default());
    };
    let Some(obj) = value.as_object() else {
        return Err(invalid("ACP rawInput must be a JSON object"));
    };

    for &key in FORBIDDEN_RAW_INPUT_KEYS {
        if let Some(val) = obj.get(key) {
            if !val.is_null() {
                return Err(invalid(&format!(
                    "unsupported execution override field `{key}` in ACP rawInput"
                )));
            }
        }
    }

    let mut resolved_command: Option<String> = None;
    for key in [
        "command",
        "cmd",
        "command_line",
        "commandLine",
        "CommandLine",
    ] {
        if let Some(val) = parse_optional_string(obj, key, invalid)? {
            if let Some(existing) = &resolved_command {
                if existing != &val {
                    return Err(invalid("conflicting command fields in ACP rawInput"));
                }
            } else {
                resolved_command = Some(val);
            }
        }
    }

    let argv = parse_optional_string_vec(obj, "argv", invalid)?;
    let args = parse_optional_string_vec(obj, "args", invalid)?;
    if argv.is_some() && args.is_some() {
        return Err(invalid("conflicting `argv` and `args` in ACP rawInput"));
    }

    let mut cwd: Option<PathBuf> = None;
    for key in [
        "cwd",
        "Cwd",
        "workdir",
        "Workdir",
        "working_dir",
        "workingDirectory",
        "WorkingDirectory",
    ] {
        if let Some(val) = parse_optional_string(obj, key, invalid)? {
            let candidate = PathBuf::from(val);
            if let Some(existing) = &cwd {
                if existing != &candidate {
                    return Err(invalid(
                        "conflicting working directory fields in ACP rawInput",
                    ));
                }
            } else {
                cwd = Some(candidate);
            }
        }
    }

    let mut primary_path: Option<String> = None;
    for key in [
        "path",
        "Path",
        "file_path",
        "filePath",
        "FilePath",
        "TargetFile",
        "AbsolutePath",
    ] {
        if let Some(val) = parse_optional_string(obj, key, invalid)? {
            if let Some(existing) = &primary_path {
                if existing != &val {
                    return Err(invalid("conflicting path fields in ACP rawInput"));
                }
            } else {
                primary_path = Some(val);
            }
        }
    }

    let mut paths = Vec::new();
    if let Some(p) = primary_path {
        paths.push(PathBuf::from(p));
    }
    for key in ["paths", "Paths"] {
        if let Some(arr) = parse_optional_string_vec(obj, key, invalid)? {
            for p in arr {
                paths.push(PathBuf::from(p));
            }
        }
    }
    for key in [
        "old_path",
        "new_path",
        "source_path",
        "dest_path",
        "target_path",
    ] {
        if let Some(p) = parse_optional_string(obj, key, invalid)? {
            paths.push(PathBuf::from(p));
        }
    }

    Ok(DecodedAcpInput {
        command: resolved_command,
        argv,
        args,
        cwd,
        paths,
    })
}

/// Merges top-level `request.command` with decoded `rawInput` command/argv/args,
/// failing closed on conflicts or ambiguous combinations.
pub fn resolve_acp_command_fields(
    req_command: Option<&str>,
    decoded: &DecodedAcpInput,
) -> Result<(Option<String>, Option<Vec<String>>), GuardrailViolation> {
    let invalid = |reason: &str| GuardrailViolation::InvalidRequest {
        reason: reason.to_owned(),
    };
    if let (Some(a), Some(b)) = (req_command, decoded.command.as_deref()) {
        if a != b {
            return Err(invalid(
                "conflicting command between top-level and rawInput",
            ));
        }
    }
    let cmd = req_command.or(decoded.command.as_deref());
    if decoded.argv.is_some() && decoded.args.is_some() {
        return Err(invalid("conflicting `argv` and `args` in ACP rawInput"));
    }
    if let Some(argv) = &decoded.argv {
        return Ok((cmd.map(str::to_owned), Some(argv.clone())));
    }
    if let Some(args) = &decoded.args {
        if let Some(c) = cmd {
            if c.trim().is_empty() || c.chars().any(char::is_whitespace) {
                return Err(invalid(
                    "ambiguous `command` with whitespace combined with `args`",
                ));
            }
            let mut argv = Vec::with_capacity(args.len() + 1);
            argv.push(c.to_owned());
            argv.extend(args.iter().cloned());
            return Ok((None, Some(argv)));
        }
        return Ok((None, Some(args.clone())));
    }
    Ok((cmd.map(str::to_owned), None))
}

fn parse_optional_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    invalid: impl Fn(&str) -> GuardrailViolation,
) -> Result<Option<String>, GuardrailViolation> {
    match obj.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(invalid(&format!(
            "ACP rawInput field `{key}` must be a string"
        ))),
    }
}

fn parse_optional_string_vec(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    invalid: impl Fn(&str) -> GuardrailViolation,
) -> Result<Option<Vec<String>>, GuardrailViolation> {
    match obj.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(invalid(&format!(
                        "ACP rawInput field `{key}` must contain only strings"
                    )));
                };
                out.push(s.to_owned());
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid(&format!(
            "ACP rawInput field `{key}` must be an array of strings"
        ))),
    }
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
        let input = decode_acp_raw_input(req.raw_input.as_ref())?;
        let (command_line, argv) = resolve_acp_command_fields(req.command.as_deref(), &input)?;
        let mut paths: Vec<PathBuf> = req.paths.iter().map(PathBuf::from).collect();
        paths.extend(input.paths);
        let mut requests = Vec::new();
        let operation = match req.kind.as_deref() {
            Some("execute") => {
                if command_line.is_none() && argv.is_none() {
                    return Err(invalid());
                }
                requests.push(PermissionRequest::Command(CommandInvocation {
                    command_line,
                    argv,
                    cwd: input
                        .cwd
                        .clone()
                        .unwrap_or_else(|| self.engine.worktree_root().into()),
                }));
                // Extra locations may include output paths.
                FileOperation::Write
            }
            Some(kind) if command_line.is_none() && argv.is_none() => match kind {
                "read" => FileOperation::Read,
                "edit" | "write" => FileOperation::Write,
                "delete" => FileOperation::Delete,
                _ => return Err(invalid()),
            },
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_pascal_and_camel_case_acp_raw_input_aliases() {
        let raw = json!({
            "CommandLine": "rg is_absolute_gnu llvm/include",
            "Cwd": "/repo/wt",
            "Path": "llvm/include/llvm/Support/Path.h"
        });
        let decoded = decode_acp_raw_input(Some(&raw)).expect("decode agy rawInput");
        assert_eq!(
            decoded.command.as_deref(),
            Some("rg is_absolute_gnu llvm/include")
        );
        assert_eq!(decoded.cwd, Some(PathBuf::from("/repo/wt")));
        assert_eq!(
            decoded.paths,
            vec![PathBuf::from("llvm/include/llvm/Support/Path.h")]
        );
    }

    #[test]
    fn rejects_conflicting_command_and_path_aliases() {
        let conflicting_cmd = json!({
            "command": "rg foo",
            "CommandLine": "rm -rf /"
        });
        assert!(decode_acp_raw_input(Some(&conflicting_cmd)).is_err());

        let conflicting_path = json!({
            "path": "a.rs",
            "TargetFile": "b.rs"
        });
        assert!(decode_acp_raw_input(Some(&conflicting_path)).is_err());
    }
}
