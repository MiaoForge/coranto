use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use coranto_acp::{
    AcpClient, BoxFuture, McpEnvVar, McpServerSpec, MockAcpHandle, MockAcpTransport,
    PermissionHandler, SessionNewParams, SessionPromptParams,
};
use coranto_core::{
    AcpPermissionDecision, AcpSessionEvent, AgentContextAttachment, AgentProviderChoice,
    AgentRunDto, AgentRunStatus,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::McpError;
use crate::server::McpSessionBinding;

/// Connected ACP client paired with an optional offline mock server handle.
///
/// Holding `_mock_handle` here keeps the mock server alive for the duration of
/// the session and aborts it cleanly when dropped.
pub struct ConnectedAcpClient {
    pub client: AcpClient,
    _mock_handle: Option<MockAcpHandle>,
}

impl ConnectedAcpClient {
    pub fn new(client: AcpClient, mock_handle: Option<MockAcpHandle>) -> Self {
        Self {
            client,
            _mock_handle: mock_handle,
        }
    }
}

/// Injectable factory supplying ACP clients to [`AgentSessionCoordinator`] and
/// the translation helper.
///
/// Offline tests inject a mock factory (`MockAgentTransportFactory`). Unconfigured
/// live runs fail closed with [`McpError::TransportUnavailable`] rather than
/// spawning unsandboxed processes.
pub trait AgentTransportFactory: Send + Sync {
    fn connect<'a>(
        &'a self,
        provider: AgentProviderChoice,
        worktree_path: Option<&'a Path>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ConnectedAcpClient, McpError>>;

    /// Optional fail-fast preflight check run before accepting a live agent run
    /// so missing binaries, unconfigured providers, or unavailable OS sandboxes
    /// return actionable HTTP 503 diagnostics immediately.
    fn preflight<'a>(
        &'a self,
        _provider: AgentProviderChoice,
        _worktree_path: Option<&'a Path>,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async { Ok(()) })
    }

    /// Connects with explicit item scope and read-only enforcement.
    ///
    /// Defaults to [`Self::connect`] for offline mock factories.
    fn connect_scoped<'a>(
        &'a self,
        provider: AgentProviderChoice,
        worktree_path: Option<&'a Path>,
        _item_id: Option<&'a str>,
        _read_only: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ConnectedAcpClient, McpError>> {
        self.connect(provider, worktree_path, cancel)
    }
}

/// Permission handler used strictly inside offline mock ACP sessions.
struct MockReadOnlyPermissionHandler;

impl PermissionHandler for MockReadOnlyPermissionHandler {
    fn handle_permission<'a>(
        &'a self,
        _request: &'a coranto_acp::PermissionRequest,
    ) -> BoxFuture<'a, AcpPermissionDecision> {
        Box::pin(async {
            AcpPermissionDecision::Deny {
                reason: "offline mock transport denies interactive tool execution".to_owned(),
                option_id: None,
            }
        })
    }
}

/// Offline factory wrapping a [`MockAcpTransport`] builder closure.
pub struct MockAgentTransportFactory {
    builder: Arc<dyn Fn(AgentProviderChoice) -> MockAcpTransport + Send + Sync>,
}

impl MockAgentTransportFactory {
    pub fn new<F>(builder: F) -> Self
    where
        F: Fn(AgentProviderChoice) -> MockAcpTransport + Send + Sync + 'static,
    {
        Self {
            builder: Arc::new(builder),
        }
    }
}

impl AgentTransportFactory for MockAgentTransportFactory {
    fn connect<'a>(
        &'a self,
        provider: AgentProviderChoice,
        _worktree_path: Option<&'a Path>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ConnectedAcpClient, McpError>> {
        let transport = (self.builder)(provider);
        let (client, handle) = AcpClient::from_mock(
            transport,
            Arc::new(MockReadOnlyPermissionHandler),
            coranto_acp::AcpClientConfig::default(),
        );
        Box::pin(async move { Ok(ConnectedAcpClient::new(client, Some(handle))) })
    }
}

/// Lifecycle callback trait notified as managed agent runs progress or finish.
pub trait AgentRunObserver: Send + Sync {
    fn on_progress(&self, run: &AgentRunDto);
    fn on_completed(&self, run: &AgentRunDto);
}

/// Input parameters for starting a managed Coding Agent session.
pub struct StartAgentSessionInput {
    pub run_id: String,
    pub session_id: String,
    pub session_token: String,
    pub item_id: String,
    pub revision: String,
    pub worktree_path: Option<PathBuf>,
    /// When `true`, launches the agent in read-only sandbox mode (used when no
    /// prepared repository worktree is attached and an ephemeral workspace is used).
    pub read_only: bool,
    pub provider: AgentProviderChoice,
    pub contexts: Vec<AgentContextAttachment>,
    /// Resolved bounded payloads corresponding to `contexts`.
    pub context_contents: Vec<MountedContextSection>,
    pub prompt: String,
    pub started_at: i64,
    /// Optional RAII guard (e.g. `WorktreeLease`) kept alive until after the
    /// agent ACP client has completely shut down.
    pub resource_guard: Option<Box<dyn std::any::Any + Send + Sync>>,
}

/// Default per-context byte limit embedded into single-agent prompts.
pub const MAX_MOUNTED_CONTEXT_BYTES: usize = 32_768;

/// Bounded content payload attached to a single [`AgentContextAttachment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedContextSection {
    pub attachment: AgentContextAttachment,
    pub content: Option<String>,
    pub note: Option<String>,
    pub truncated: bool,
    pub total_bytes: usize,
}

/// Truncates `text` to at most `max_bytes` on a UTF-8 char boundary, preferring
/// the last newline within the bounded window when present.
pub fn truncate_utf8_bounded(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &text[..end];
    if let Some(nl) = slice.rfind('\n') {
        if nl >= max_bytes / 2 {
            return (text[..nl].to_owned(), true);
        }
    }
    (slice.to_owned(), true)
}

/// Maximum number of completed/cancelled/failed runs retained in memory.
pub const MAX_RETAINED_TERMINAL_RUNS: usize = 256;

struct ManagedRunEntry {
    dto: AgentRunDto,
    binding: McpSessionBinding,
    token: String,
    token_active: bool,
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
    terminal_seq: Option<u64>,
}

#[derive(Default)]
struct CoordinatorState {
    shutting_down: bool,
    next_terminal_seq: u64,
    runs: HashMap<String, ManagedRunEntry>,
}

/// Constant-time byte comparison avoiding external crypto crates in `coranto-mcp`.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Builds a structured prompt describing the mounted context attachments and
/// the Coranto MCP tool contract.
pub fn compose_agent_prompt(
    item_id: &str,
    revision: &str,
    provider: AgentProviderChoice,
    contexts: &[AgentContextAttachment],
    user_prompt: &str,
) -> String {
    compose_agent_prompt_with_contexts(item_id, revision, provider, contexts, &[], user_prompt)
}

/// Builds a structured prompt embedding bounded resolved content for each
/// mounted [`AgentContextAttachment`], with explicit notes when a source is
/// empty, unavailable, or truncated.
pub fn compose_agent_prompt_with_contexts(
    item_id: &str,
    revision: &str,
    provider: AgentProviderChoice,
    contexts: &[AgentContextAttachment],
    context_contents: &[MountedContextSection],
    user_prompt: &str,
) -> String {
    let effective_contexts: Vec<AgentContextAttachment> = if contexts.is_empty() {
        vec![AgentContextAttachment::CurrentDiff]
    } else {
        contexts.to_vec()
    };
    let ctx_labels: Vec<&str> = effective_contexts.iter().map(|c| c.as_str()).collect();
    let mut sections_text = String::new();
    for attachment in &effective_contexts {
        let label = attachment.as_str();
        let entry = context_contents
            .iter()
            .find(|s| s.attachment == *attachment);
        sections_text.push_str(&format!("\n### Mounted context: {label}\n"));
        match entry {
            Some(section) => {
                if let Some(content) = section.content.as_deref().filter(|c| !c.trim().is_empty()) {
                    let (bounded, extra_trunc) =
                        truncate_utf8_bounded(content, MAX_MOUNTED_CONTEXT_BYTES);
                    let was_truncated = section.truncated || extra_trunc;
                    let total_bytes = section.total_bytes.max(content.len());
                    if was_truncated {
                        sections_text.push_str(&format!(
                            "[truncated: included {} of {} bytes]\n",
                            bounded.len(),
                            total_bytes
                        ));
                    }
                    if let Some(note) = section.note.as_deref().filter(|n| !n.trim().is_empty()) {
                        sections_text.push_str(&format!("[note: {note}]\n"));
                    }
                    sections_text.push_str(&bounded);
                    if !bounded.ends_with('\n') {
                        sections_text.push('\n');
                    }
                } else {
                    let note = section
                        .note
                        .as_deref()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or("context source is empty or unavailable");
                    sections_text.push_str(&format!("(unavailable: {note})\n"));
                }
            }
            None => {
                sections_text.push_str("(unavailable: context content was not attached)\n");
            }
        }
    }

    format!(
        "Coranto Review Session (item_id={item_id}, revision={revision}, provider={provider})\n\
         Mounted contexts: {contexts_joined}\n\
         Instructions:\n\
         - Use emit_review_comment for structured code review suggestions.\n\
         - Use report_build_result for untrusted AI build/test observations (never claim Tested-by).\n\
         - Never output Signed-off-by: or Tested-by: trailers.\n\
         {sections_text}\n\
         User request:\n{user_prompt}",
        provider = provider.as_str(),
        contexts_joined = ctx_labels.join(", "),
    )
}

/// Configuration describing how each ACP agent session mounts the local
/// authenticated Coranto MCP server over stdio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpBridgeConfig {
    pub mcp_url: String,
    pub command: String,
    pub args: Vec<String>,
}

/// Resolves the `coranto-mcp-stdio` bridge binary adjacent to the current
/// executable, falling back to searching `PATH`.
pub fn resolve_default_mcp_bridge_command() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(if cfg!(windows) {
                "coranto-mcp-stdio.exe"
            } else {
                "coranto-mcp-stdio"
            });
            if candidate.is_file() {
                return candidate.display().to_string();
            }
        }
    }
    "coranto-mcp-stdio".to_owned()
}

/// Coordinates per-item Coding Agent runs, context mounting, session-scoped MCP
/// bearer tokens, progress streaming, and clean cancellation.
pub struct AgentSessionCoordinator {
    transport_factory: Option<Arc<dyn AgentTransportFactory>>,
    observer: Option<Arc<dyn AgentRunObserver>>,
    bridge: Mutex<Option<McpBridgeConfig>>,
    state: Arc<Mutex<CoordinatorState>>,
}

impl AgentSessionCoordinator {
    pub fn new(
        transport_factory: Option<Arc<dyn AgentTransportFactory>>,
        observer: Option<Arc<dyn AgentRunObserver>>,
    ) -> Self {
        Self {
            transport_factory,
            observer,
            bridge: Mutex::new(None),
            state: Arc::new(Mutex::new(CoordinatorState::default())),
        }
    }

    /// Configures the full loopback MCP bridge specification mounted into every
    /// ACP `session/new` call.
    pub fn set_mcp_bridge(&self, config: McpBridgeConfig) {
        *self.bridge.lock().unwrap_or_else(|p| p.into_inner()) = Some(config);
    }

    /// Configures the bound loopback MCP RPC URL using the default
    /// `coranto-mcp-stdio` bridge command.
    pub fn set_mcp_url(&self, mcp_url: String) {
        self.set_mcp_bridge(McpBridgeConfig {
            mcp_url,
            command: resolve_default_mcp_bridge_command(),
            args: Vec::new(),
        });
    }

    pub fn mcp_bridge(&self) -> Option<McpBridgeConfig> {
        self.bridge
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn transport_factory(&self) -> Option<Arc<dyn AgentTransportFactory>> {
        self.transport_factory.clone()
    }

    /// Starts a new managed Coding Agent run bound strictly to
    /// `(item_id, revision, worktree_path, provider)`.
    pub fn start_run(&self, input: StartAgentSessionInput) -> Result<AgentRunDto, McpError> {
        if input.prompt.trim().is_empty() {
            return Err(McpError::InvalidArgument {
                field: "prompt",
                reason: "prompt must not be empty".to_owned(),
            });
        }
        if input.session_token.trim().is_empty() {
            return Err(McpError::InvalidArgument {
                field: "session_token",
                reason: "session_token must not be empty".to_owned(),
            });
        }
        let Some(worktree_path) = input.worktree_path.filter(|p| !p.as_os_str().is_empty()) else {
            return Err(McpError::WorktreeRequired);
        };
        let Some(factory) = self.transport_factory.clone() else {
            return Err(McpError::TransportUnavailable(
                input.provider.as_str().to_owned(),
            ));
        };

        let cancel = CancellationToken::new();
        let dto = AgentRunDto {
            run_id: input.run_id.clone(),
            session_id: input.session_id.clone(),
            item_id: input.item_id.clone(),
            revision: input.revision.clone(),
            provider: input.provider,
            contexts: input.contexts.clone(),
            prompt: input.prompt.clone(),
            status: AgentRunStatus::Running,
            stage: "initializing".to_owned(),
            progress_message: format!(
                "{} starting isolated session…",
                provider_label(input.provider)
            ),
            worktree_path: Some(worktree_path.display().to_string()),
            error: None,
            started_at: input.started_at,
            completed_at: None,
        };

        let binding = McpSessionBinding {
            session_id: input.session_id.clone(),
            item_id: input.item_id.clone(),
            revision: input.revision.clone(),
            provider: input.provider,
            worktree_path: Some(worktree_path.clone()),
            ensemble_scope: None,
        };

        let bridge_config = self.mcp_bridge();
        let mut session_token_for_mcp = bridge_config.as_ref().map(|_| input.session_token.clone());

        // Spawn and register atomically under `self.state` lock so fast
        // completion, failure, `stop_run`, or `shutdown` can never race ahead of
        // task-handle registration and miss an active run or leak tokens.
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.shutting_down {
            return Err(McpError::ShuttingDown);
        }
        if state.runs.contains_key(&input.run_id) {
            return Err(McpError::DuplicateRun(input.run_id));
        }
        prune_terminal_runs(&mut state, MAX_RETAINED_TERMINAL_RUNS);

        let state_map = Arc::clone(&self.state);
        let observer = self.observer.clone();
        let run_id = input.run_id.clone();
        let run_id_for_store = input.run_id;
        let run_cancel = cancel.clone();
        let initial_dto = dto.clone();
        let resource_guard = input.resource_guard;

        let task = tokio::spawn(async move {
            // Keep any caller-supplied RAII guard (e.g. WorktreeLease) alive
            // until AFTER the ACP client shuts down.
            let _resource_guard = resource_guard;

            if let Some(obs) = &observer {
                obs.on_progress(&initial_dto);
            }

            let connect_res = tokio::select! {
                biased;
                _ = run_cancel.cancelled() => {
                    finish_run(&state_map, &run_id, observer.as_deref(), AgentRunStatus::Cancelled, None);
                    return;
                }
                res = factory.connect_scoped(
                    input.provider,
                    Some(worktree_path.as_path()),
                    Some(input.item_id.as_str()),
                    input.read_only,
                    &run_cancel,
                ) => res,
            };

            let mut connected = match connect_res {
                Ok(c) => c,
                Err(err) => {
                    let status = if run_cancel.is_cancelled() {
                        AgentRunStatus::Cancelled
                    } else {
                        AgentRunStatus::Failed
                    };
                    let err_msg = if status == AgentRunStatus::Cancelled {
                        None
                    } else {
                        Some(err.to_string())
                    };
                    finish_run(&state_map, &run_id, observer.as_deref(), status, err_msg);
                    return;
                }
            };

            let mut event_rx = connected.client.take_event_receiver();
            let state_for_events = Arc::clone(&state_map);
            let run_id_for_events = run_id.clone();
            let observer_for_events = observer.clone();
            let event_task = tokio::spawn(async move {
                if let Some(mut rx) = event_rx.take() {
                    while let Some(ev) = rx.recv().await {
                        let (stage, msg) = match ev {
                            AcpSessionEvent::Status { state, message, .. } => {
                                (state, message.unwrap_or_default())
                            }
                            AcpSessionEvent::ToolCall { title, status, .. } => (
                                status.unwrap_or_else(|| "tool_call".to_owned()),
                                format!("Running {title}"),
                            ),
                            AcpSessionEvent::TextChunk {
                                text, is_thought, ..
                            } => (
                                if is_thought { "thinking" } else { "streaming" }.to_owned(),
                                text,
                            ),
                            AcpSessionEvent::PermissionRequested { title, .. } => (
                                "permission".to_owned(),
                                title.unwrap_or_else(|| "Permission check".to_owned()),
                            ),
                            AcpSessionEvent::Completed { stop_reason, .. } => {
                                ("completed".to_owned(), stop_reason)
                            }
                        };
                        if !msg.is_empty() {
                            update_progress(
                                &state_for_events,
                                &run_id_for_events,
                                observer_for_events.as_deref(),
                                stage,
                                msg,
                            );
                        }
                    }
                }
            });

            let cwd = worktree_path.display().to_string();
            let mcp_servers = match (bridge_config, session_token_for_mcp.take()) {
                (Some(cfg), Some(token)) => vec![McpServerSpec {
                    name: "coranto".to_owned(),
                    command: cfg.command,
                    args: cfg.args,
                    env: vec![
                        McpEnvVar::new("CORANTO_MCP_URL", cfg.mcp_url),
                        McpEnvVar::new("CORANTO_MCP_TOKEN", token),
                    ],
                }],
                _ => Vec::new(),
            };
            let run_outcome: Result<String, McpError> = tokio::select! {
                biased;
                _ = run_cancel.cancelled() => {
                    Err(McpError::Acp(coranto_acp::AcpError::Cancelled {
                        operation: "agent_run".to_owned(),
                    }))
                }
                res = async {
                    connected.client.initialize("coranto", env!("CARGO_PKG_VERSION")).await?;
                    let session = connected
                        .client
                        .session_new(SessionNewParams {
                            cwd,
                            mcp_servers,
                            model: None,
                        })
                        .await?;
                    let mut prompt_text = compose_agent_prompt_with_contexts(
                        &input.item_id,
                        &input.revision,
                        input.provider,
                        &input.contexts,
                        &input.context_contents,
                        &input.prompt,
                    );
                    if input.read_only {
                        prompt_text.push_str(
                            "\nNote: No isolated repository worktree is prepared for this item. \
                             You are running in read-only discussion mode with the mounted diff \
                             and context above; do not assume repository files are checked out in cwd.\n",
                        );
                    }
                    let prompt_res = connected
                        .client
                        .session_prompt(SessionPromptParams::text(session.session_id, prompt_text))
                        .await?;
                    Ok::<String, McpError>(prompt_res.stop_reason)
                } => res,
            };

            connected.client.shutdown().await;
            let _ = event_task.await;

            if run_cancel.is_cancelled() {
                finish_run(
                    &state_map,
                    &run_id,
                    observer.as_deref(),
                    AgentRunStatus::Cancelled,
                    None,
                );
                return;
            }

            match run_outcome {
                Ok(stop_reason) if stop_reason == "cancelled" => {
                    finish_run(
                        &state_map,
                        &run_id,
                        observer.as_deref(),
                        AgentRunStatus::Cancelled,
                        None,
                    );
                }
                Ok(_) => {
                    finish_run(
                        &state_map,
                        &run_id,
                        observer.as_deref(),
                        AgentRunStatus::Completed,
                        None,
                    );
                }
                Err(err) => {
                    finish_run(
                        &state_map,
                        &run_id,
                        observer.as_deref(),
                        AgentRunStatus::Failed,
                        Some(err.to_string()),
                    );
                }
            }
        });

        state.runs.insert(
            run_id_for_store,
            ManagedRunEntry {
                dto: dto.clone(),
                binding,
                token: input.session_token,
                token_active: true,
                cancel,
                task: Some(task),
                terminal_seq: None,
            },
        );
        drop(state);

        Ok(dto)
    }

    /// Atomically marks the coordinator as shutting down, revokes all active
    /// MCP tokens, and signals cancellation to running tasks.
    pub fn begin_shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.shutting_down = true;
        for entry in state.runs.values_mut() {
            revoke_entry_token(entry);
            entry.cancel.cancel();
        }
    }

    /// Cancels a running session cleanly and revokes/clears its MCP bearer token.
    pub async fn stop_run(&self, run_id: &str) -> Result<AgentRunDto, McpError> {
        let (cancel, task_opt) = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = state.runs.get_mut(run_id) else {
                return Err(McpError::RunNotFound(run_id.to_owned()));
            };
            revoke_entry_token(entry);
            let task_opt = entry.task.take();
            if matches!(
                entry.dto.status,
                AgentRunStatus::Pending | AgentRunStatus::Running
            ) {
                entry.cancel.cancel();
                (entry.cancel.clone(), task_opt)
            } else if task_opt.is_some() {
                (entry.cancel.clone(), task_opt)
            } else {
                return Ok(entry.dto.clone());
            }
        };

        cancel.cancel();
        if let Some(task) = task_opt {
            let _ = task.await;
        }

        let dto = {
            let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.runs.get(run_id).map(|e| e.dto.clone())
        };
        dto.ok_or_else(|| McpError::RunNotFound(run_id.to_owned()))
    }

    /// Validates a session-scoped MCP bearer token against currently active runs.
    pub fn verify_session_token(&self, bearer_token: &str) -> Result<McpSessionBinding, McpError> {
        if bearer_token.trim().is_empty() {
            return Err(McpError::Unauthorized);
        }
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        for entry in state.runs.values() {
            if entry.token_active
                && constant_time_eq(entry.token.as_bytes(), bearer_token.as_bytes())
            {
                return Ok(entry.binding.clone());
            }
        }
        Err(McpError::Unauthorized)
    }

    /// Lists runs for an item (optionally filtered by revision).
    pub fn runs_for_item(&self, item_id: &str, revision: Option<&str>) -> Vec<AgentRunDto> {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<AgentRunDto> = state
            .runs
            .values()
            .filter(|e| {
                e.dto.item_id == item_id && revision.is_none_or(|rev| e.dto.revision == rev)
            })
            .map(|e| e.dto.clone())
            .collect();
        out.sort_by_key(|r| r.started_at);
        out
    }

    /// Returns a snapshot of a single run by ID.
    pub fn get_run(&self, run_id: &str) -> Option<AgentRunDto> {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.runs.get(run_id).map(|e| e.dto.clone())
    }

    /// Returns the total number of runs currently retained in memory.
    pub fn retained_run_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .runs
            .len()
    }

    /// Marks shutdown, cancels all active runs, and awaits every task join handle.
    pub async fn shutdown(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.shutting_down = true;
            let mut out = Vec::new();
            for entry in state.runs.values_mut() {
                revoke_entry_token(entry);
                entry.cancel.cancel();
                if let Some(task) = entry.task.take() {
                    out.push(task);
                }
            }
            out
        };
        for handle in handles {
            let _ = handle.await;
        }
    }
}

fn revoke_entry_token(entry: &mut ManagedRunEntry) {
    entry.token_active = false;
    entry.token.clear();
}

fn provider_label(provider: AgentProviderChoice) -> &'static str {
    match provider {
        AgentProviderChoice::Codex => "Codex",
        AgentProviderChoice::Omp => "OMP",
        AgentProviderChoice::Agy => "AGY",
        AgentProviderChoice::GenericAcp => "Generic ACP",
        AgentProviderChoice::Ensemble => "Ensemble",
    }
}

fn now_unix_secs() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

fn update_progress(
    state: &Arc<Mutex<CoordinatorState>>,
    run_id: &str,
    observer: Option<&dyn AgentRunObserver>,
    stage: String,
    message: String,
) {
    let snapshot = {
        let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.runs.get_mut(run_id) else {
            return;
        };
        if !matches!(
            entry.dto.status,
            AgentRunStatus::Pending | AgentRunStatus::Running
        ) {
            return;
        }
        entry.dto.stage = stage;
        entry.dto.progress_message = message;
        entry.dto.clone()
    };
    if let Some(obs) = observer {
        obs.on_progress(&snapshot);
    }
}

fn is_terminal_status(status: AgentRunStatus) -> bool {
    matches!(
        status,
        AgentRunStatus::Completed | AgentRunStatus::Cancelled | AgentRunStatus::Failed
    )
}

fn prune_terminal_runs(state: &mut CoordinatorState, max_retained: usize) {
    let mut terminal_entries: Vec<(u64, String)> = state
        .runs
        .iter()
        .filter(|(_, entry)| {
            is_terminal_status(entry.dto.status)
                && entry.task.as_ref().is_none_or(JoinHandle::is_finished)
        })
        .map(|(id, entry)| (entry.terminal_seq.unwrap_or(0), id.clone()))
        .collect();
    if terminal_entries.len() <= max_retained {
        return;
    }
    terminal_entries.sort_by_key(|(seq, _)| *seq);
    let to_evict = terminal_entries.len() - max_retained;
    for (_, id) in terminal_entries.into_iter().take(to_evict) {
        state.runs.remove(&id);
    }
}

fn finish_run(
    state: &Arc<Mutex<CoordinatorState>>,
    run_id: &str,
    observer: Option<&dyn AgentRunObserver>,
    status: AgentRunStatus,
    error: Option<String>,
) {
    let snapshot = {
        let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
        guard.next_terminal_seq = guard.next_terminal_seq.wrapping_add(1);
        let seq = guard.next_terminal_seq;
        let Some(entry) = guard.runs.get_mut(run_id) else {
            return;
        };
        revoke_entry_token(entry);
        if is_terminal_status(entry.dto.status) {
            return;
        }
        entry.dto.status = status;
        entry.dto.stage = status.as_str().to_owned();
        entry.dto.progress_message = match status {
            AgentRunStatus::Completed => "Run completed".to_owned(),
            AgentRunStatus::Cancelled => "Run cancelled".to_owned(),
            AgentRunStatus::Failed => error.clone().unwrap_or_else(|| "Run failed".to_owned()),
            _ => String::new(),
        };
        entry.dto.error = error;
        entry.dto.completed_at = Some(now_unix_secs());
        entry.terminal_seq = Some(seq);
        let snapshot = entry.dto.clone();
        prune_terminal_runs(&mut guard, MAX_RETAINED_TERMINAL_RUNS);
        snapshot
    };
    if let Some(obs) = observer {
        obs.on_completed(&snapshot);
    }
}
