use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{
    default_drivers, resolve_effective_path, resolve_provider_executable, AcpClient,
    AcpClientConfig, AgyDriver, BoxFuture, CodexDriver, GenericAcpDriver, LiveExecutionGate,
    OmpDriver, PermissionMode, PermissionPolicyHook, ProviderDriver, ProviderLaunchRequest,
    SandboxWrapper, WorktreeIsolation, DEFAULT_DISCOVERY_TIMEOUT,
};
use coranto_author::{AuthorError, AuthorPermissionGuard};
use coranto_cli::CliRunner;
use coranto_core::{AgentProviderChoice, ProviderKind, SandboxBackendKind};
use coranto_db::Database;
use coranto_guardrail::{GuardrailPermissionHandler, PermissionPolicyEngine};
use coranto_mcp::{AgentTransportFactory, ConnectedAcpClient, McpError};
use coranto_sandbox::{probe_sandbox_cached, SandboxConfig};
use tokio_util::sync::CancellationToken;

use crate::ensemble_acp::{CorantoSandboxWrapper, ReadOnlyReviewPermissionHandler};
use crate::handlers_author::AuthorAgentFactory;

const DEFAULT_AGENT_PROMPT_TIMEOUT: Duration = Duration::from_secs(240);

/// Builds the ordered discovery driver list including `generic_acp`.
pub fn build_discovery_drivers(generic_acp_bin: Option<&Path>) -> Vec<Arc<dyn ProviderDriver>> {
    let mut drivers = default_drivers();
    let generic_exe = generic_acp_bin
        .map(|p| p.to_string_lossy().trim().to_owned())
        .unwrap_or_default();
    drivers.push(Arc::new(GenericAcpDriver::new("Generic ACP", generic_exe)));
    drivers
}

/// Resolves a single-agent [`AgentProviderChoice`] to its [`ProviderDriver`].
pub fn resolve_driver_for_choice(
    choice: AgentProviderChoice,
    generic_acp_bin: Option<&Path>,
) -> Result<Arc<dyn ProviderDriver>, McpError> {
    match choice {
        AgentProviderChoice::Codex => Ok(Arc::new(CodexDriver::new())),
        AgentProviderChoice::Omp => Ok(Arc::new(OmpDriver::new())),
        AgentProviderChoice::Agy => Ok(Arc::new(AgyDriver::new())),
        AgentProviderChoice::GenericAcp => {
            let exe = generic_acp_bin
                .map(|p| p.to_string_lossy().trim().to_owned())
                .unwrap_or_default();
            if exe.is_empty() {
                return Err(McpError::ProviderNotConfigured(
                    "generic_acp executable is not configured; set --generic-acp-bin <path> or CORANTO_GENERIC_ACP_BIN"
                        .to_owned(),
                ));
            }
            Ok(Arc::new(GenericAcpDriver::new("Generic ACP", exe)))
        }
        AgentProviderChoice::Ensemble => Err(McpError::InvalidArgument {
            field: "provider",
            reason: "provider `ensemble` is not supported on single-agent runs".to_owned(),
        }),
    }
}

async fn effective_path(
    runner: &CliRunner,
    override_path: Option<&OsString>,
    use_login_shell_path: bool,
) -> OsString {
    if let Some(path) = override_path {
        return path.clone();
    }
    if use_login_shell_path {
        resolve_effective_path(runner, DEFAULT_DISCOVERY_TIMEOUT).await
    } else {
        std::env::var_os("PATH").unwrap_or_default()
    }
}

fn missing_provider_message(driver: &dyn ProviderDriver) -> String {
    if driver.kind() == ProviderKind::GenericAcp {
        format!(
            "configured generic_acp executable `{}` was not found or is not executable; check --generic-acp-bin or CORANTO_GENERIC_ACP_BIN",
            driver.acp_executable()
        )
    } else {
        format!(
            "provider executable `{}` is not installed or not executable on PATH",
            driver.acp_executable()
        )
    }
}

/// Default production [`AgentTransportFactory`] launching local coding agents
/// (`codex`, `omp`, `agy`, `generic_acp`) strictly inside `coranto-sandbox`
/// (Seatbelt, `bwrap` or Landlock) with `LiveExecutionGate` and Gate 1 permission
/// interception.
///
/// - Individual coding-agent runs (`read_only == false`) grant in-worktree
///   read/write/build access gated by `GuardrailPermissionHandler` (recording
///   all denials to SQLite `audit_log`).
/// - Translation runs (`read_only == true`) mount the worktree (or ephemeral
///   isolated directory under `wt_root`) read-only with
///   `ReadOnlyReviewPermissionHandler` so translation can never mutate files.
pub struct SandboxedAcpTransportFactory {
    db: Database,
    worktree_root: PathBuf,
    sandbox_config: SandboxConfig,
    generic_acp_bin: Option<PathBuf>,
    cli_runner: CliRunner,
    client_config: AcpClientConfig,
    override_path: Option<OsString>,
    use_login_shell_path: bool,
}

impl SandboxedAcpTransportFactory {
    pub fn new(
        db: Database,
        worktree_root: PathBuf,
        sandbox_config: SandboxConfig,
        generic_acp_bin: Option<PathBuf>,
        cli_runner: CliRunner,
    ) -> Self {
        let client_config = AcpClientConfig {
            prompt_timeout: Some(DEFAULT_AGENT_PROMPT_TIMEOUT),
            ..AcpClientConfig::default()
        };
        Self {
            db,
            worktree_root,
            sandbox_config,
            generic_acp_bin,
            cli_runner,
            client_config,
            override_path: None,
            use_login_shell_path: true,
        }
    }

    pub fn with_override_path(mut self, path: impl Into<OsString>) -> Self {
        self.override_path = Some(path.into());
        self
    }

    pub fn with_use_login_shell_path(mut self, enabled: bool) -> Self {
        self.use_login_shell_path = enabled;
        self
    }

    pub fn with_client_config(mut self, config: AcpClientConfig) -> Self {
        self.client_config = config;
        self
    }

    async fn preflight_inner(
        &self,
        provider: AgentProviderChoice,
        worktree_path: Option<&Path>,
    ) -> Result<(), McpError> {
        let driver = resolve_driver_for_choice(provider, self.generic_acp_bin.as_deref())?;
        let path_env = effective_path(
            &self.cli_runner,
            self.override_path.as_ref(),
            self.use_login_shell_path,
        )
        .await;
        if resolve_provider_executable(driver.acp_executable(), &path_env).is_none() {
            return Err(McpError::ProviderUnavailable(missing_provider_message(
                driver.as_ref(),
            )));
        }

        if let Some(wt) = worktree_path {
            WorktreeIsolation::new(&self.worktree_root, wt).map_err(|err| {
                McpError::ProviderUnavailable(format!("worktree isolation failed: {err}"))
            })?;
        }

        let probe_cfg = self.sandbox_config.clone();
        let probe = tokio::task::spawn_blocking(move || probe_sandbox_cached(&probe_cfg))
            .await
            .map_err(|err| {
                McpError::SandboxUnavailable(format!("sandbox probe task failed: {err}"))
            })?;
        if probe.diagnostics.backend == SandboxBackendKind::Unavailable {
            let reason = probe
                .diagnostics
                .unavailable_reason
                .unwrap_or_else(|| "no supported OS sandbox is available".to_owned());
            return Err(McpError::SandboxUnavailable(format!(
                "sandbox unavailable: {reason}"
            )));
        }
        Ok(())
    }

    async fn connect_inner(
        &self,
        provider: AgentProviderChoice,
        worktree_path: Option<&Path>,
        item_id: Option<&str>,
        read_only: bool,
        cancel: &CancellationToken,
        live: bool,
    ) -> Result<ConnectedAcpClient, McpError> {
        if cancel.is_cancelled() {
            return Err(McpError::Acp(coranto_acp::AcpError::Cancelled {
                operation: "connect".to_owned(),
            }));
        }

        let Some(wt_path) = worktree_path else {
            return Err(McpError::WorktreeRequired);
        };

        let driver = resolve_driver_for_choice(provider, self.generic_acp_bin.as_deref())?;
        let path_env = effective_path(
            &self.cli_runner,
            self.override_path.as_ref(),
            self.use_login_shell_path,
        )
        .await;
        let resolved_bin = resolve_provider_executable(driver.acp_executable(), &path_env)
            .ok_or_else(|| {
                McpError::ProviderUnavailable(missing_provider_message(driver.as_ref()))
            })?;

        if live && !read_only && coranto_acp::client::developer_access_enabled() {
            if wt_path.canonicalize().as_deref().ok() != Some(wt_path) {
                return Err(McpError::WorktreeRequired);
            }
            let request = ProviderLaunchRequest::new(wt_path)
                .with_permission_mode(PermissionMode::WorkspaceWrite)
                .with_executable_override(resolved_bin);
            let client = AcpClient::spawn_local_developer(
                driver.as_ref(),
                &request,
                Arc::new(DeveloperPermissions),
                self.client_config.clone(),
            )
            .await?;
            return Ok(ConnectedAcpClient::new(client, None));
        }
        let root = if live {
            wt_path
                .parent()
                .filter(|p| p.parent().is_some())
                .ok_or(McpError::WorktreeRequired)?
        } else {
            self.worktree_root.as_path()
        };
        let wt_isolation = WorktreeIsolation::new(root, wt_path).map_err(|err| {
            McpError::ProviderUnavailable(format!("worktree isolation failed: {err}"))
        })?;

        let writable_wt = if read_only {
            None
        } else {
            Some(wt_isolation.worktree_path().to_path_buf())
        };
        let sandbox_wrapper = Arc::new(
            CorantoSandboxWrapper::try_new_with_mode(
                self.sandbox_config.clone(),
                wt_isolation.worktree_root().to_path_buf(),
                read_only,
                writable_wt,
            )
            .await
            .map_err(|err| McpError::SandboxUnavailable(err.to_string()))?,
        );

        let provider_name = driver.kind().as_str().to_owned();
        let permission_hook = if read_only {
            PermissionPolicyHook::new(
                "translation_read_only",
                Arc::new(ReadOnlyReviewPermissionHandler::with_audit(
                    wt_isolation.worktree_path(),
                    self.db.clone(),
                    provider_name,
                    item_id.map(str::to_owned),
                )),
            )
        } else {
            let engine =
                PermissionPolicyEngine::new(wt_isolation.worktree_path()).map_err(|err| {
                    McpError::SandboxUnavailable(format!(
                        "failed to initialize guardrail policy: {err}"
                    ))
                })?;
            PermissionPolicyHook::new(
                "agent_guardrail_gate1",
                Arc::new(GuardrailPermissionHandler::new(
                    engine,
                    self.db.clone(),
                    provider_name,
                    item_id.map(str::to_owned),
                )),
            )
        };

        let gate = LiveExecutionGate::new()
            .with_worktree(wt_isolation.clone())
            .with_sandbox(Arc::clone(&sandbox_wrapper) as Arc<dyn SandboxWrapper>)
            .with_permission_policy(permission_hook);

        let mode = if read_only {
            PermissionMode::ReadOnly
        } else {
            PermissionMode::WorkspaceWrite
        };
        let mut launch_req = ProviderLaunchRequest::new(wt_isolation.worktree_path())
            .with_permission_mode(mode)
            .with_executable_override(resolved_bin);

        launch_req.local_review = !live && item_id.is_some_and(|id| id.starts_with("local-"));
        let client = AcpClient::spawn_provider(
            driver.as_ref(),
            &launch_req,
            &gate,
            self.client_config.clone(),
        )
        .await?;
        let runtime = sandbox_wrapper.runtime_dir();
        drop(sandbox_wrapper);

        if cancel.is_cancelled() {
            client.shutdown().await;
            return Err(McpError::Acp(coranto_acp::AcpError::Cancelled {
                operation: "connect".to_owned(),
            }));
        }

        Ok(ConnectedAcpClient::new(client, None).with_runtime(runtime))
    }
}

// The host opted into direct development. Grant only the current operation,
// never change the provider's persistent permissions.
struct DeveloperPermissions;
impl coranto_acp::PermissionHandler for DeveloperPermissions {
    fn handle_permission<'a>(
        &'a self,
        request: &'a coranto_acp::PermissionRequest,
    ) -> BoxFuture<'a, coranto_core::AcpPermissionDecision> {
        use coranto_core::AcpPermissionDecision;
        Box::pin(async move {
            let option = request.options.iter().find(|o| {
                o.kind == "allow_once"
                    && !o.option_id.trim().is_empty()
                    && request
                        .options
                        .iter()
                        .filter(|candidate| candidate.option_id == o.option_id)
                        .count()
                        == 1
            });
            if option.is_none() && !request.options.is_empty() {
                return AcpPermissionDecision::Deny {
                    reason: "No single-use option".into(),
                    option_id: None,
                };
            }
            AcpPermissionDecision::AllowOnce {
                option_id: option.map(|o| o.option_id.clone()),
                reason: Some("Local developer access".into()),
            }
        })
    }
}

impl AgentTransportFactory for SandboxedAcpTransportFactory {
    fn connect<'a>(
        &'a self,
        provider: AgentProviderChoice,
        worktree_path: Option<&'a Path>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ConnectedAcpClient, McpError>> {
        Box::pin(self.connect_inner(provider, worktree_path, None, false, cancel, false))
    }

    fn preflight<'a>(
        &'a self,
        provider: AgentProviderChoice,
        worktree_path: Option<&'a Path>,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(self.preflight_inner(provider, worktree_path))
    }

    fn connect_workspace<'a>(
        &'a self,
        provider: AgentProviderChoice,
        worktree_path: &'a Path,
        item_id: &'a str,
        read_only: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ConnectedAcpClient, McpError>> {
        Box::pin(self.connect_inner(
            provider,
            Some(worktree_path),
            Some(item_id),
            read_only,
            cancel,
            true,
        ))
    }
    fn connect_scoped<'a>(
        &'a self,
        provider: AgentProviderChoice,
        worktree_path: Option<&'a Path>,
        item_id: Option<&'a str>,
        read_only: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ConnectedAcpClient, McpError>> {
        Box::pin(self.connect_inner(provider, worktree_path, item_id, read_only, cancel, false))
    }
}

/// Default production [`AuthorAgentFactory`] launching a configured local coding
/// agent (`codex`, `omp`, `agy`, or `generic_acp`) confined to the item's
/// detached worktree (`read_only_worktree(false)`) with Gate 1 & Gate 2
/// [`AuthorPermissionGuard`] enforcement.
pub struct SandboxedAuthorAgentFactory {
    worktree_root: PathBuf,
    sandbox_config: SandboxConfig,
    generic_acp_bin: Option<PathBuf>,
    cli_runner: CliRunner,
    client_config: AcpClientConfig,
    preferred_provider: Option<AgentProviderChoice>,
    override_path: Option<OsString>,
    use_login_shell_path: bool,
}

impl SandboxedAuthorAgentFactory {
    pub fn new(
        worktree_root: PathBuf,
        sandbox_config: SandboxConfig,
        generic_acp_bin: Option<PathBuf>,
        cli_runner: CliRunner,
    ) -> Self {
        let client_config = AcpClientConfig {
            prompt_timeout: Some(DEFAULT_AGENT_PROMPT_TIMEOUT),
            ..AcpClientConfig::default()
        };
        Self {
            worktree_root,
            sandbox_config,
            generic_acp_bin,
            cli_runner,
            client_config,
            preferred_provider: None,
            override_path: None,
            use_login_shell_path: true,
        }
    }

    pub fn with_preferred_provider(mut self, provider: AgentProviderChoice) -> Self {
        self.preferred_provider = Some(provider);
        self
    }

    pub fn with_override_path(mut self, path: impl Into<OsString>) -> Self {
        self.override_path = Some(path.into());
        self
    }

    pub fn with_use_login_shell_path(mut self, enabled: bool) -> Self {
        self.use_login_shell_path = enabled;
        self
    }

    async fn select_driver_and_binary(
        &self,
    ) -> Result<(Arc<dyn ProviderDriver>, PathBuf), AuthorError> {
        let path_env = effective_path(
            &self.cli_runner,
            self.override_path.as_ref(),
            self.use_login_shell_path,
        )
        .await;

        if let Some(choice) = self.preferred_provider {
            let driver = resolve_driver_for_choice(choice, self.generic_acp_bin.as_deref())
                .map_err(|err| AuthorError::InvalidConfig(err.to_string()))?;
            let resolved = resolve_provider_executable(driver.acp_executable(), &path_env)
                .ok_or_else(|| {
                    AuthorError::InvalidConfig(missing_provider_message(driver.as_ref()))
                })?;
            return Ok((driver, resolved));
        }

        let candidates = build_discovery_drivers(self.generic_acp_bin.as_deref());
        for driver in candidates {
            if driver.acp_executable().trim().is_empty() {
                continue;
            }
            if let Some(resolved) = resolve_provider_executable(driver.acp_executable(), &path_env)
            {
                return Ok((driver, resolved));
            }
        }

        Err(AuthorError::InvalidConfig(
            "no configured local coding agent executable found for author iteration (checked codex, omp, agy, and --generic-acp-bin / CORANTO_GENERIC_ACP_BIN)"
                .to_owned(),
        ))
    }
}

impl AuthorAgentFactory for SandboxedAuthorAgentFactory {
    fn open_client(
        &self,
        _worktree_path: &Path,
        _guard: AuthorPermissionGuard,
    ) -> Result<AcpClient, AuthorError> {
        Err(AuthorError::InvalidConfig(
            "sandboxed author agent factory requires open_client_async".to_owned(),
        ))
    }

    fn open_client_async<'a>(
        &'a self,
        worktree_path: &'a Path,
        guard: AuthorPermissionGuard,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<AcpClient, AuthorError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AuthorError::Cancelled);
            }

            let wt_isolation =
                WorktreeIsolation::new(&self.worktree_root, worktree_path).map_err(|err| {
                    AuthorError::InvalidWorktree {
                        path: worktree_path.to_path_buf(),
                        reason: err.to_string(),
                    }
                })?;

            let (driver, resolved_bin) = self.select_driver_and_binary().await?;

            let sandbox_wrapper = Arc::new(
                CorantoSandboxWrapper::try_new_with_mode(
                    self.sandbox_config.clone(),
                    wt_isolation.worktree_root().to_path_buf(),
                    false,
                    Some(wt_isolation.worktree_path().to_path_buf()),
                )
                .await
                .map_err(|err| AuthorError::SandboxUnavailable {
                    reason: err.to_string(),
                })?,
            );

            let permission_hook = PermissionPolicyHook::new("author_guardrail", Arc::new(guard));
            let gate = LiveExecutionGate::new()
                .with_worktree(wt_isolation.clone())
                .with_sandbox(Arc::clone(&sandbox_wrapper) as Arc<dyn SandboxWrapper>)
                .with_permission_policy(permission_hook);

            let launch_req = ProviderLaunchRequest::new(wt_isolation.worktree_path())
                .with_permission_mode(PermissionMode::WorkspaceWrite)
                .with_executable_override(resolved_bin);

            let client = AcpClient::spawn_provider(
                driver.as_ref(),
                &launch_req,
                &gate,
                self.client_config.clone(),
            )
            .await?;
            drop(sandbox_wrapper);

            if cancel.is_cancelled() {
                client.shutdown().await;
                return Err(AuthorError::Cancelled);
            }

            Ok(client)
        })
    }
}

#[cfg(test)]
mod developer_tests {
    use super::*;
    use coranto_acp::PermissionHandler;
    use coranto_core::AcpPermissionDecision;
    #[tokio::test]
    async fn developer_grants_are_not_persistent() {
        let mut req: coranto_acp::PermissionRequest = serde_json::from_value(serde_json::json!({
            "sessionId":"session","toolCallId":"call","options":[
                {"optionId":"always","kind":"allow_always","name":"Always"},
                {"optionId":"once","kind":"allow_once","name":"Once"}
            ]
        }))
        .unwrap();
        assert!(matches!(DeveloperPermissions.handle_permission(&req).await,
            AcpPermissionDecision::AllowOnce{option_id:Some(id),..} if id=="once"));
        req.options.pop();
        assert!(matches!(
            DeveloperPermissions.handle_permission(&req).await,
            AcpPermissionDecision::Deny { .. }
        ));
    }
}
