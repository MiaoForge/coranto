use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use coranto_core::AcpPermissionDecision;

use crate::error::AcpError;
use crate::protocol::PermissionRequest;

/// Heap-allocated boxed future used by object-safe async traits without extra crates.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Async callback handling inbound ACP `session/request_permission` requests.
///
/// Downstream `M2.5a` plugs its full guardrail policy (path-escape blocking,
/// `git send-email` / `git push` / `git commit -S` hard refusal, trailer checks)
/// into this trait.
pub trait PermissionHandler: Send + Sync {
    fn handle_permission<'a>(
        &'a self,
        request: &'a PermissionRequest,
    ) -> BoxFuture<'a, AcpPermissionDecision>;
}

/// Named permission policy hook attached to a [`LiveExecutionGate`].
#[derive(Clone)]
pub struct PermissionPolicyHook {
    policy_name: String,
    handler: Arc<dyn PermissionHandler>,
}

impl std::fmt::Debug for PermissionPolicyHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermissionPolicyHook")
            .field("policy_name", &self.policy_name)
            .finish_non_exhaustive()
    }
}

impl PermissionPolicyHook {
    pub fn new(policy_name: impl Into<String>, handler: Arc<dyn PermissionHandler>) -> Self {
        Self {
            policy_name: policy_name.into(),
            handler,
        }
    }

    pub fn policy_name(&self) -> &str {
        &self.policy_name
    }

    pub fn handler(&self) -> Arc<dyn PermissionHandler> {
        Arc::clone(&self.handler)
    }
}

/// Validated detached review worktree isolation descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeIsolation {
    worktree_root: PathBuf,
    worktree_path: PathBuf,
}

impl WorktreeIsolation {
    /// Creates a validated, canonicalized worktree isolation proof.
    ///
    /// Rejects relative paths, `..` traversal segments, non-existent paths,
    /// non-directories, symlinked roots, symlink escapes below `worktree_root`,
    /// and paths that do not reside strictly underneath `worktree_root`.
    pub fn new(
        worktree_root: impl Into<PathBuf>,
        worktree_path: impl Into<PathBuf>,
    ) -> Result<Self, AcpError> {
        let root = worktree_root.into();
        let path = worktree_path.into();

        let (canon_root, canon_path) = verify_worktree_dirs(&root, &path)?;
        Ok(Self {
            worktree_root: canon_root,
            worktree_path: canon_path,
        })
    }

    /// Re-verifies right before spawn that both root and worktree remain real
    /// directories without symlink escape or containment drift.
    pub fn reverify(&self) -> Result<(), AcpError> {
        let (canon_root, canon_path) =
            verify_worktree_dirs(&self.worktree_root, &self.worktree_path)?;
        if canon_root != self.worktree_root || canon_path != self.worktree_path {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: "worktree path changed on disk since gate validation".to_owned(),
            });
        }
        Ok(())
    }

    pub fn worktree_root(&self) -> &Path {
        &self.worktree_root
    }

    pub fn worktree_path(&self) -> &Path {
        &self.worktree_path
    }
}

fn verify_worktree_dirs(root: &Path, path: &Path) -> Result<(PathBuf, PathBuf), AcpError> {
    if !root.is_absolute() || has_parent_dir(root) {
        return Err(AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "worktree root `{}` must be a clean absolute path",
                root.display()
            ),
        });
    }
    if !path.is_absolute() || has_parent_dir(path) {
        return Err(AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "worktree path `{}` must be a clean absolute path",
                path.display()
            ),
        });
    }

    // Require lexical containment before inspecting metadata so arbitrary
    // external paths are rejected immediately.
    if !path.starts_with(root) || path == root {
        return Err(AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "worktree path `{}` must be nested strictly inside root `{}`",
                path.display(),
                root.display()
            ),
        });
    }

    // Reject symlinked root or symlinked path directly (use symlink_metadata).
    let root_meta =
        std::fs::symlink_metadata(root).map_err(|err| AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "worktree root `{}` is not accessible: {err}",
                root.display()
            ),
        })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "worktree root `{}` must be a real directory (not a symlink or file)",
                root.display()
            ),
        });
    }

    // Check every path component strictly beneath `root` for symlinks.
    let rel = path
        .strip_prefix(root)
        .map_err(|_| AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "worktree path `{}` is not nested strictly inside root `{}`",
                path.display(),
                root.display()
            ),
        })?;
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(seg) = component else {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: format!(
                    "worktree path `{}` contains disallowed component",
                    path.display()
                ),
            });
        };
        cursor.push(seg);
        let meta =
            std::fs::symlink_metadata(&cursor).map_err(|err| AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: format!(
                    "worktree path component `{}` is not accessible: {err}",
                    cursor.display()
                ),
            })?;
        if meta.file_type().is_symlink() {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: format!(
                    "worktree path component `{}` must not be a symlink",
                    cursor.display()
                ),
            });
        }
        if !meta.is_dir() {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: format!(
                    "worktree path component `{}` must be a directory",
                    cursor.display()
                ),
            });
        }
    }

    let canon_root = std::fs::canonicalize(root).map_err(|err| AcpError::ExecutionGateBlocked {
        missing: vec!["worktree_isolation".to_owned()],
        reason: format!(
            "failed to canonicalize worktree root `{}`: {err}",
            root.display()
        ),
    })?;
    let canon_path = std::fs::canonicalize(path).map_err(|err| AcpError::ExecutionGateBlocked {
        missing: vec!["worktree_isolation".to_owned()],
        reason: format!(
            "failed to canonicalize worktree path `{}`: {err}",
            path.display()
        ),
    })?;

    if !canon_path.starts_with(&canon_root) || canon_path == canon_root {
        return Err(AcpError::ExecutionGateBlocked {
            missing: vec!["worktree_isolation".to_owned()],
            reason: format!(
                "canonical worktree path `{}` escapes canonical root `{}`",
                canon_path.display(),
                canon_root.display()
            ),
        });
    }

    Ok((canon_root, canon_path))
}

fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

/// Validates that every declared writable root is absolute, has no `..`
/// traversal, is not a filesystem root or bare temp root, and is confined
/// inside `worktree_path` or a subdirectory of the system temp directory.
fn validate_writable_roots(roots: &[PathBuf], worktree_path: &Path) -> Result<(), String> {
    if roots.is_empty() {
        return Err("sandbox proof must declare confined writable roots".to_owned());
    }
    let canon_temp =
        std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());

    for root in roots {
        if !root.is_absolute() || has_parent_dir(root) {
            return Err(format!(
                "sandbox writable root `{}` must be a clean absolute path",
                root.display()
            ));
        }
        // Reject filesystem root `/` (or bare prefix on any platform).
        if root.parent().is_none() {
            return Err(format!(
                "sandbox writable root `{}` must not be the filesystem root",
                root.display()
            ));
        }
        let resolved = resolve_writable_root(root, worktree_path, &canon_temp)?;

        let in_worktree = resolved.starts_with(worktree_path);
        let in_isolated_temp = resolved.starts_with(&canon_temp) && resolved != canon_temp;
        if !in_worktree && !in_isolated_temp {
            return Err(format!(
                "sandbox writable root `{}` escapes worktree `{}` and isolated temp dirs",
                root.display(),
                worktree_path.display()
            ));
        }
    }
    Ok(())
}

/// Resolves a declared writable root without allowing symlink escapes or
/// dangling symlinks.
///
/// Walks components from the filesystem root:
/// - Rejects any symlink located at or strictly beneath `worktree_path` or `canon_temp`.
/// - For existing symlinks outside those roots (e.g. OS prefixes such as `/var -> /private/var`),
///   canonicalizes them cleanly and fails closed if dangling or inaccessible.
/// - Re-appends only non-existent `Component::Normal` tail segments onto the
///   canonicalized deepest existing ancestor.
fn resolve_writable_root(
    root: &Path,
    worktree_path: &Path,
    canon_temp: &Path,
) -> Result<PathBuf, String> {
    let mut cursor = PathBuf::new();
    let mut missing_tail = Vec::new();
    let mut seen_missing = false;

    for component in root.components() {
        match component {
            Component::Prefix(prefix) => cursor.push(prefix.as_os_str()),
            Component::RootDir => cursor.push(component.as_os_str()),
            Component::CurDir => continue,
            Component::ParentDir => {
                return Err(format!(
                    "sandbox writable root `{}` must not contain `..`",
                    root.display()
                ));
            }
            Component::Normal(seg) => {
                if seen_missing {
                    missing_tail.push(seg.to_os_string());
                    continue;
                }
                let next = cursor.join(seg);
                match std::fs::symlink_metadata(&next) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            let parent_canon =
                                std::fs::canonicalize(&cursor).unwrap_or_else(|_| cursor.clone());
                            let inside_confined = parent_canon.starts_with(worktree_path)
                                || parent_canon.starts_with(canon_temp);
                            if inside_confined {
                                return Err(format!(
                                    "sandbox writable root `{}` traverses symlink `{}`",
                                    root.display(),
                                    next.display()
                                ));
                            }
                            let target = std::fs::canonicalize(&next).map_err(|err| {
                                format!(
                                    "sandbox writable root `{}` contains dangling or inaccessible symlink `{}`: {err}",
                                    root.display(),
                                    next.display()
                                )
                            })?;
                            cursor = target;
                        } else {
                            cursor = next;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        seen_missing = true;
                        missing_tail.push(seg.to_os_string());
                    }
                    Err(err) => {
                        return Err(format!(
                            "failed to inspect sandbox writable root component `{}`: {err}",
                            next.display()
                        ));
                    }
                }
            }
        }
    }

    let mut resolved = std::fs::canonicalize(&cursor).map_err(|err| {
        format!(
            "failed to canonicalize sandbox writable root ancestor `{}`: {err}",
            cursor.display()
        )
    })?;
    for seg in missing_tail {
        resolved.push(seg);
    }
    Ok(resolved)
}

/// OS sandbox mechanism attested by a [`SandboxWrapper`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackend {
    Bubblewrap,
    Landlock,
}

/// Proof metadata describing the OS sandbox confinement enforced before spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxProof {
    pub backend: SandboxBackend,
    pub writable_roots: Vec<PathBuf>,
    pub credentials_stripped: bool,
}

/// Command rewritten by a [`SandboxWrapper`] to execute inside an OS sandbox.
pub struct SandboxedCommand {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub extra_env_remove: Vec<OsString>,
    /// When `true`, clears the inherited process environment before applying
    /// `extra_env_set` (required for `coranto-sandbox` isolation invariants).
    pub env_clear: bool,
    /// Non-secret environment variables enforced by the sandbox wrapper
    /// (e.g., `HOME`, `TMPDIR`, `GIT_CONFIG_GLOBAL=/dev/null`, Landlock vars).
    pub extra_env_set: Vec<(OsString, OsString)>,
    /// Optional RAII lifetime guard (e.g. `PreparedSandbox`, temp dir, RO mask
    /// file) kept alive until after the sandboxed child process group has been
    /// fully terminated and reaped.
    pub guard: Option<Box<dyn std::any::Any + Send + Sync>>,
}

impl std::fmt::Debug for SandboxedCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxedCommand")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("extra_env_remove", &self.extra_env_remove)
            .field("env_clear", &self.env_clear)
            .field("extra_env_set", &self.extra_env_set)
            .field("has_guard", &self.guard.is_some())
            .finish()
    }
}

/// Hook implemented by `M2.3` (`bwrap` / Landlock sandbox crate) to confine
/// every live provider process to the detached worktree and temp directories.
pub trait SandboxWrapper: Send + Sync {
    /// Returns proof metadata attested by this sandbox implementation.
    fn proof(&self) -> SandboxProof;

    /// Wraps the intended provider binary and argv into a sandboxed command.
    fn wrap(
        &self,
        program: &OsStr,
        args: &[OsString],
        worktree: &Path,
    ) -> Result<SandboxedCommand, AcpError>;
}

/// Fail-closed runtime precondition gate for spawning ANY real (non-mock) ACP provider.
///
/// Spawning a real provider (including agent-invoked builds) is unconditionally
/// refused with [`AcpError::ExecutionGateBlocked`] unless ALL three preconditions
/// are explicitly attached and valid:
/// 1. Detached [`WorktreeIsolation`]
/// 2. OS [`SandboxWrapper`] attesting credential scrubbing and non-empty writable roots
/// 3. ACP [`PermissionPolicyHook`] intercepting `session/request_permission`
#[derive(Default)]
pub struct LiveExecutionGate {
    worktree: Option<WorktreeIsolation>,
    sandbox: Option<Arc<dyn SandboxWrapper>>,
    permission_policy: Option<PermissionPolicyHook>,
}

impl std::fmt::Debug for LiveExecutionGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveExecutionGate")
            .field("worktree", &self.worktree)
            .field("has_sandbox", &self.sandbox.is_some())
            .field("permission_policy", &self.permission_policy)
            .finish()
    }
}

impl LiveExecutionGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_worktree(mut self, worktree: WorktreeIsolation) -> Self {
        self.worktree = Some(worktree);
        self
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn SandboxWrapper>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    pub fn with_permission_policy(mut self, policy: PermissionPolicyHook) -> Self {
        self.permission_policy = Some(policy);
        self
    }

    /// Validates all mandatory live execution preconditions.
    ///
    /// Fails closed if any precondition is missing or invalid.
    pub fn validate(&self) -> Result<ValidatedLiveGate, AcpError> {
        let mut missing = Vec::new();
        let mut reasons = Vec::new();

        match &self.worktree {
            Some(wt) => {
                if let Err(err) = wt.reverify() {
                    missing.push("worktree_isolation".to_owned());
                    reasons.push(err.to_string());
                }
            }
            None => {
                missing.push("worktree_isolation".to_owned());
                reasons.push("detached review worktree isolation is required".to_owned());
            }
        }

        match &self.sandbox {
            Some(sandbox) => {
                let proof = sandbox.proof();
                if !proof.credentials_stripped {
                    missing.push("credential_stripping".to_owned());
                    reasons
                        .push("sandbox proof must attest credentials_stripped = true".to_owned());
                }
                if proof.writable_roots.is_empty() {
                    missing.push("sandbox_writable_roots".to_owned());
                    reasons.push("sandbox proof must declare confined writable roots".to_owned());
                } else if let Some(wt) = &self.worktree {
                    if let Err(err) =
                        validate_writable_roots(&proof.writable_roots, wt.worktree_path())
                    {
                        missing.push("sandbox_writable_roots".to_owned());
                        reasons.push(err);
                    }
                }
            }
            None => {
                missing.push("sandbox_wrapper".to_owned());
                reasons.push("OS sandbox wrapper (bwrap or Landlock) is required".to_owned());
            }
        }

        match &self.permission_policy {
            Some(policy) if !policy.policy_name().trim().is_empty() => {}
            Some(_) => {
                missing.push("permission_policy_name".to_owned());
                reasons
                    .push("permission policy hook must declare a non-empty policy name".to_owned());
            }
            None => {
                missing.push("permission_policy".to_owned());
                reasons.push("ACP permission policy hook is required".to_owned());
            }
        }

        if !missing.is_empty() {
            return Err(AcpError::ExecutionGateBlocked {
                missing,
                reason: reasons.join("; "),
            });
        }

        let worktree = self
            .worktree
            .clone()
            .ok_or_else(|| AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: "detached review worktree isolation is required".to_owned(),
            })?;
        let sandbox = self
            .sandbox
            .clone()
            .ok_or_else(|| AcpError::ExecutionGateBlocked {
                missing: vec!["sandbox_wrapper".to_owned()],
                reason: "OS sandbox wrapper is required".to_owned(),
            })?;
        let permission_policy =
            self.permission_policy
                .clone()
                .ok_or_else(|| AcpError::ExecutionGateBlocked {
                    missing: vec!["permission_policy".to_owned()],
                    reason: "ACP permission policy hook is required".to_owned(),
                })?;

        Ok(ValidatedLiveGate {
            worktree,
            sandbox,
            permission_policy,
        })
    }
}

/// Witness returned only after [`LiveExecutionGate::validate`] succeeds.
#[derive(Clone)]
pub struct ValidatedLiveGate {
    worktree: WorktreeIsolation,
    sandbox: Arc<dyn SandboxWrapper>,
    permission_policy: PermissionPolicyHook,
}

impl ValidatedLiveGate {
    pub fn worktree(&self) -> &WorktreeIsolation {
        &self.worktree
    }

    pub fn sandbox(&self) -> &dyn SandboxWrapper {
        self.sandbox.as_ref()
    }

    pub fn permission_policy(&self) -> &PermissionPolicyHook {
        &self.permission_policy
    }
}
