mod mcp;
mod parsing;
mod permissions;
mod sandbox;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{
    default_drivers, resolve_effective_path, resolve_provider_executable, AcpClient,
    AcpClientConfig, GenericAcpDriver, LiveExecutionGate, McpEnvVar, McpServerSpec, PermissionMode,
    PermissionPolicyHook, ProviderDriver, ProviderLaunchRequest, SandboxWrapper, SessionNewParams,
    SessionPromptParams, WorktreeIsolation, DEFAULT_DISCOVERY_TIMEOUT,
};
use coranto_cli::CliRunner;
use coranto_core::{AcpSessionEvent, ProviderKind, WorktreeStatus};
use coranto_db::Database;
use coranto_ensemble::{
    BoxFuture, EnsembleProvider, EnsembleProviderError, EnsembleReviewRequest, RawEnsembleFinding,
};
use coranto_mcp::McpBridgeConfig;
use coranto_sandbox::SandboxConfig;
use coranto_worktree::ActiveWorktreeLeases;

pub use self::mcp::{
    EnsembleMcpRegistry, EnsembleMcpSessionGuard, MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER,
};
pub use self::parsing::{
    build_review_prompt, build_review_prompt_with_mcp, parse_findings_from_response,
};
pub use self::permissions::ReadOnlyReviewPermissionHandler;
pub(crate) use self::sandbox::CorantoSandboxWrapper;

const DEFAULT_ACP_PROMPT_TIMEOUT: Duration = Duration::from_secs(240);

/// Production `EnsembleProvider` backed by the shared `coranto-acp` `AcpClient`
/// and `coranto-sandbox` write confinement over an item's ready detached worktree.
pub struct AcpEnsembleProvider {
    driver: Arc<dyn ProviderDriver>,
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
    client_config: AcpClientConfig,
    mcp_bridge: Option<McpBridgeConfig>,
    ensemble_mcp: Option<Arc<EnsembleMcpRegistry>>,
}

impl AcpEnsembleProvider {
    pub fn new(
        driver: Arc<dyn ProviderDriver>,
        db: Database,
        worktree_root: PathBuf,
        worktree_leases: ActiveWorktreeLeases,
        sandbox_config: SandboxConfig,
    ) -> Self {
        let client_config = AcpClientConfig {
            prompt_timeout: Some(DEFAULT_ACP_PROMPT_TIMEOUT),
            ..AcpClientConfig::default()
        };
        Self {
            driver,
            db,
            worktree_root,
            worktree_leases,
            sandbox_config,
            client_config,
            mcp_bridge: None,
            ensemble_mcp: None,
        }
    }

    pub fn with_mcp_bridge(
        mut self,
        mcp_bridge: Option<McpBridgeConfig>,
        ensemble_mcp: Arc<EnsembleMcpRegistry>,
    ) -> Self {
        self.mcp_bridge = mcp_bridge;
        self.ensemble_mcp = Some(ensemble_mcp);
        self
    }

    pub fn with_client_config(mut self, client_config: AcpClientConfig) -> Self {
        self.client_config = client_config;
        self
    }

    #[cfg(test)]
    pub(crate) fn sandbox_config(&self) -> &SandboxConfig {
        &self.sandbox_config
    }

    async fn run_live(
        &self,
        request: &EnsembleReviewRequest,
    ) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
        if self.driver.kind() == ProviderKind::GenericAcp
            && self.driver.acp_executable().trim().is_empty()
        {
            return Err(EnsembleProviderError::Unavailable(
                "generic_acp executable is not configured; set --generic-acp-bin <path> or CORANTO_GENERIC_ACP_BIN".to_owned(),
            ));
        }

        let wt_record = self
            .db
            .get_worktree_by_item(&request.item_id)
            .await
            .map_err(|err| {
                EnsembleProviderError::ExecutionFailed(format!(
                    "failed to query worktree for item `{}`: {err}",
                    request.item_id
                ))
            })?
            .ok_or_else(|| {
                EnsembleProviderError::Unavailable(format!(
                    "item `{}` has no ready isolated worktree; prepare a worktree before running ensemble review",
                    request.item_id
                ))
            })?;

        if wt_record.status != WorktreeStatus::Ready {
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` is `{}` (expected `ready`)",
                request.item_id, wt_record.status
            )));
        }

        let wt_isolation =
            WorktreeIsolation::new(&self.worktree_root, &wt_record.path).map_err(|err| {
                EnsembleProviderError::Unavailable(format!("worktree isolation failed: {err}"))
            })?;
        // Hold a shared worktree lease for the full live ACP review so concurrent
        // worktree deletion or re-prepare cannot swap or remove the tree underneath.
        let wt_lease = self
            .worktree_leases
            .acquire(&wt_record.id, wt_isolation.worktree_path())
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!("worktree is busy: {err}"))
            })?;

        // Re-fetch and validate worktree status and applied revision under the held
        // lease to eliminate TOCTOU mismatches across both ML revisions and PR SHAs.
        let refreshed_wt = self
            .db
            .get_worktree_by_item(&request.item_id)
            .await
            .map_err(|err| {
                EnsembleProviderError::ExecutionFailed(format!(
                    "failed to re-query worktree for item `{}`: {err}",
                    request.item_id
                ))
            })?
            .ok_or_else(|| {
                EnsembleProviderError::Unavailable(format!(
                    "item `{}` has no ready isolated worktree; prepare a worktree before running ensemble review",
                    request.item_id
                ))
            })?;
        if refreshed_wt.id != wt_record.id || refreshed_wt.path != wt_record.path {
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` changed while acquiring review lease; retry",
                request.item_id
            )));
        }
        if refreshed_wt.status != WorktreeStatus::Ready {
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` is `{}` (expected `ready`)",
                request.item_id, refreshed_wt.status
            )));
        }
        let applied_rev = refreshed_wt.applied_revision.trim();
        let requested_rev = request.revision.trim();
        if applied_rev.is_empty() || applied_rev != requested_rev {
            let applied_display = if applied_rev.is_empty() {
                "<unset>"
            } else {
                applied_rev
            };
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` has applied_revision `{applied_display}` (expected `{requested_rev}`); re-prepare worktree for the target revision",
                request.item_id
            )));
        }

        let cli_runner = CliRunner::new();
        let path_env = resolve_effective_path(&cli_runner, DEFAULT_DISCOVERY_TIMEOUT).await;
        let resolved_bin = resolve_provider_executable(self.driver.acp_executable(), &path_env)
            .ok_or_else(|| {
                if self.driver.kind() == ProviderKind::GenericAcp {
                    EnsembleProviderError::Unavailable(format!(
                        "configured generic_acp executable `{}` was not found or is not executable; check --generic-acp-bin or CORANTO_GENERIC_ACP_BIN",
                        self.driver.acp_executable()
                    ))
                } else {
                    EnsembleProviderError::Unavailable(format!(
                        "provider executable `{}` is not installed on PATH",
                        self.driver.acp_executable()
                    ))
                }
            })?;
        let sandbox_wrapper = Arc::new(
            CorantoSandboxWrapper::try_new_async(
                self.sandbox_config.clone(),
                wt_isolation.worktree_root().to_path_buf(),
            )
            .await?,
        );
        let permission_hook = PermissionPolicyHook::new(
            "ensemble_read_only",
            Arc::new(ReadOnlyReviewPermissionHandler::with_audit(
                wt_isolation.worktree_path(),
                self.db.clone(),
                self.driver.kind().as_str().to_owned(),
                Some(request.item_id.clone()),
            )),
        );
        let gate = LiveExecutionGate::new()
            .with_worktree(wt_isolation.clone())
            .with_sandbox(Arc::clone(&sandbox_wrapper) as Arc<dyn SandboxWrapper>)
            .with_permission_policy(permission_hook);

        let launch_req = ProviderLaunchRequest::new(wt_isolation.worktree_path())
            .with_permission_mode(PermissionMode::ReadOnly)
            .with_executable_override(resolved_bin);

        let mut client = AcpClient::spawn_provider(
            self.driver.as_ref(),
            &launch_req,
            &gate,
            self.client_config.clone(),
        )
        .await
        .map_err(|err| EnsembleProviderError::Unavailable(err.to_string()))?;

        // Bind the worktree lease to the ACP process lifecycle so cancellation
        // or timeout keeps the lease alive until after the child process group
        // is terminated and fully reaped.
        client.attach_lifetime_guard(Box::new(wt_lease));
        // Drop the wrapper's Arc<TempDir> ref so AcpProcessGuard is the sole
        // owner of both the prepared sandbox (RO mask file) and its temp dir.
        drop(sandbox_wrapper);

        let (mcp_servers, mcp_guard) = match (&self.mcp_bridge, &self.ensemble_mcp) {
            (Some(cfg), Some(registry)) => {
                let (token, guard) = registry.register_session(
                    &request.run_id,
                    &request.item_id,
                    &request.revision,
                    self.driver.kind(),
                    wt_isolation.worktree_path().to_path_buf(),
                )?;
                let spec = McpServerSpec {
                    name: "coranto".to_owned(),
                    command: cfg.command.clone(),
                    args: cfg.args.clone(),
                    env: vec![
                        McpEnvVar::new("CORANTO_MCP_URL", cfg.mcp_url.clone()),
                        McpEnvVar::new("CORANTO_MCP_TOKEN", token),
                    ],
                };
                (vec![spec], Some(guard))
            }
            _ => (Vec::new(), None),
        };

        let preferences = crate::providers::load(&self.sandbox_config)
            .await
            .map_err(|_| {
                EnsembleProviderError::Unavailable("Cannot read provider preferences".into())
            })?;
        let session_result = execute_review_session_with_mcp(
            &mut client,
            self.driver.kind(),
            wt_isolation.worktree_path(),
            request,
            mcp_servers,
            mcp_guard,
            preferences.models.get(&self.driver.kind()),
        )
        .await;
        client.shutdown().await;
        session_result
    }
}

impl EnsembleProvider for AcpEnsembleProvider {
    fn name(&self) -> &str {
        self.driver.kind().as_str()
    }

    fn review<'a>(
        &'a self,
        request: &'a EnsembleReviewRequest,
    ) -> BoxFuture<'a, Result<Vec<RawEnsembleFinding>, EnsembleProviderError>> {
        Box::pin(self.run_live(request))
    }
}

/// Builds the default production `AcpEnsembleProvider` set for all canonical
/// provider kinds (`codex`, `omp`, `agy`, `generic_acp`).
pub fn default_acp_ensemble_providers(
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
    generic_acp_bin: Option<PathBuf>,
    mcp_bridge: Option<McpBridgeConfig>,
    ensemble_mcp: Arc<EnsembleMcpRegistry>,
) -> Vec<Arc<dyn EnsembleProvider>> {
    build_default_acp_providers(
        db,
        worktree_root,
        worktree_leases,
        sandbox_config,
        generic_acp_bin,
        mcp_bridge,
        ensemble_mcp,
    )
    .into_iter()
    .map(|provider| provider as Arc<dyn EnsembleProvider>)
    .collect()
}

pub(crate) fn build_default_acp_providers(
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
    generic_acp_bin: Option<PathBuf>,
    mcp_bridge: Option<McpBridgeConfig>,
    ensemble_mcp: Arc<EnsembleMcpRegistry>,
) -> Vec<Arc<AcpEnsembleProvider>> {
    let mut providers: Vec<Arc<AcpEnsembleProvider>> = default_drivers()
        .into_iter()
        .map(|driver| {
            Arc::new(
                AcpEnsembleProvider::new(
                    driver,
                    db.clone(),
                    worktree_root.clone(),
                    worktree_leases.clone(),
                    sandbox_config.clone(),
                )
                .with_mcp_bridge(mcp_bridge.clone(), Arc::clone(&ensemble_mcp)),
            )
        })
        .collect();

    // Register `generic_acp` without hardcoding a phantom binary name; when
    // unconfigured, `run_live` fails closed with actionable configuration guidance.
    let generic_executable = generic_acp_bin
        .map(|p| p.to_string_lossy().trim().to_owned())
        .unwrap_or_default();
    let generic_driver = Arc::new(GenericAcpDriver::new("Generic ACP", generic_executable));
    providers.push(Arc::new(
        AcpEnsembleProvider::new(
            generic_driver,
            db,
            worktree_root,
            worktree_leases,
            sandbox_config,
        )
        .with_mcp_bridge(mcp_bridge, ensemble_mcp),
    ));
    providers
}

/// Runs a single structured code-review prompt over an established [`AcpClient`]
/// (live sandboxed process or `MockAcpTransport`) and parses structured JSON
/// findings into [`RawEnsembleFinding`].
pub async fn execute_review_session(
    client: &mut AcpClient,
    provider_kind: ProviderKind,
    cwd: &Path,
    request: &EnsembleReviewRequest,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    execute_review_session_with_mcp(client, provider_kind, cwd, request, Vec::new(), None, None)
        .await
}

/// Runs a single Ensemble review session with optional Coranto MCP stdio bridge
/// mounting. If the provider emits validated findings through MCP
/// (`emit_ensemble_finding`), those findings are returned directly even when the
/// final response text contains explanatory prose; otherwise falls back to
/// structured JSON extraction from the response text.
pub async fn execute_review_session_with_mcp(
    client: &mut AcpClient,
    provider_kind: ProviderKind,
    cwd: &Path,
    request: &EnsembleReviewRequest,
    mcp_servers: Vec<McpServerSpec>,
    mcp_guard: Option<EnsembleMcpSessionGuard>,
    selection: Option<&coranto_core::AgentModelSelection>,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    let has_mcp = !mcp_servers.is_empty();
    let mut event_rx = client.take_event_receiver();
    let collector = tokio::spawn(async move {
        let mut text = String::new();
        if let Some(ref mut rx) = event_rx {
            while let Some(ev) = rx.recv().await {
                if let AcpSessionEvent::TextChunk {
                    text: chunk,
                    is_thought: false,
                    ..
                } = ev
                {
                    text.push_str(&chunk);
                }
            }
        }
        text
    });

    client
        .initialize("corantod-ensemble", env!("CARGO_PKG_VERSION"))
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("initialize failed: {err}"))
        })?;

    let session = client
        .session_new(SessionNewParams {
            cwd: cwd.display().to_string(),
            mcp_servers,
            model: None,
        })
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("session/new failed: {err}"))
        })?;

    if let Some(choice) = selection {
        client
            .configure_model(&session.session_id, choice)
            .await
            .map_err(|e| EnsembleProviderError::ExecutionFailed(e.to_string()))?;
    }
    let prompt = build_review_prompt_with_mcp(request, has_mcp);
    client
        .session_prompt(SessionPromptParams::text(session.session_id, prompt))
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("session/prompt failed: {err}"))
        })?;

    client.shutdown().await;
    let collected = collector.await.unwrap_or_default();

    let mcp_findings = mcp_guard
        .map(EnsembleMcpSessionGuard::finish)
        .unwrap_or_default();
    if !mcp_findings.is_empty() {
        return Ok(mcp_findings);
    }

    parse_findings_from_response(provider_kind.as_str(), &collected)
}
