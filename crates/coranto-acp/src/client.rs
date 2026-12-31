use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_core::{AcpPermissionDecision, AcpSessionEvent};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::driver::{ProviderDriver, ProviderLaunchRequest};
use crate::error::AcpError;
use crate::gate::{LiveExecutionGate, PermissionHandler};
use crate::mock::{MockAcpHandle, MockAcpTransport};
use crate::process::{
    configure_process_group, is_scrubbed_env_key, scrub_agent_env, AcpProcessGuard, StderrCapture,
    DEFAULT_KILL_GRACE, DEFAULT_MAX_STDERR_BYTES,
};
use crate::protocol::{
    methods, parse_permission_request, parse_session_update, permission_decision_to_result,
    ClientInfo, InboundFrame, InitializeParams, InitializeResult, JsonRpcErrorObject,
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, RawJsonRpcFrame, RequestId,
    SessionCancelParams, SessionNewParams, SessionNewResult, SessionPromptParams,
    SessionPromptResult, ACP_PROTOCOL_VERSION, JSONRPC_VERSION,
};

/// Default maximum JSON-RPC line length accepted from an ACP server (4 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Default timeout for control RPCs (`initialize`, `session/new`).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Default capacity of the typed [`AcpSessionEvent`] stream channel.
pub const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;

/// Short bound when waiting for writer task teardown during `shutdown()`.
const WRITER_SHUTDOWN_GRACE: Duration = Duration::from_millis(50);

/// Configuration for [`AcpClient`].
#[derive(Debug, Clone)]
pub struct AcpClientConfig {
    pub request_timeout: Duration,
    pub prompt_timeout: Option<Duration>,
    pub max_line_bytes: usize,
    pub max_stderr_bytes: usize,
    pub kill_grace: Duration,
    pub event_channel_capacity: usize,
}

impl Default for AcpClientConfig {
    fn default() -> Self {
        Self {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            prompt_timeout: None,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_stderr_bytes: DEFAULT_MAX_STDERR_BYTES,
            kill_grace: DEFAULT_KILL_GRACE,
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
        }
    }
}

enum PendingError {
    Error(AcpError),
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, PendingError>>>>>;

/// Removes an in-flight RPC entry from `pending` if the caller future is dropped.
struct PendingRequestGuard {
    id: u64,
    pending: PendingMap,
    armed: bool,
}

impl PendingRequestGuard {
    fn new(id: u64, pending: PendingMap) -> Self {
        Self {
            id,
            pending,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if self.armed {
            self.pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&self.id);
        }
    }
}

#[derive(Default)]
struct ClientTasks {
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

/// Shared JSON-RPC 2.0 stdio client for ACP-compatible coding agents.
pub struct AcpClient {
    codex_adapter: bool,
    config: AcpClientConfig,
    next_id: AtomicU64,
    closed: AtomicBool,
    cancel: CancellationToken,
    write_tx: mpsc::Sender<Vec<u8>>,
    pending: PendingMap,
    stderr: StderrCapture,
    event_rx: Option<mpsc::Receiver<AcpSessionEvent>>,
    dropped_events: Arc<AtomicU64>,
    active_session_id: Mutex<Option<String>>,
    terminal_error: Arc<Mutex<Option<String>>>,
    process: Mutex<Option<AcpProcessGuard>>,
    tasks: Mutex<ClientTasks>,
}

pub fn effort_key(options: &[Value]) -> Option<&str> {
    options
        .iter()
        .filter_map(|x| x["id"].as_str())
        .find(|id| matches!(*id, "reasoning_effort" | "thinking" | "thought_level"))
}

impl AcpClient {
    /// Spawns a real (non-mock) ACP provider through the fail-closed [`LiveExecutionGate`].
    ///
    /// Hard-refuses with [`AcpError::ExecutionGateBlocked`] before spawning any
    /// subprocess if worktree isolation, OS sandbox confinement, credential
    /// scrubbing, or the ACP permission policy hook is missing or invalid.
    pub async fn spawn_provider(
        driver: &dyn ProviderDriver,
        launch_req: &ProviderLaunchRequest,
        gate: &LiveExecutionGate,
        config: AcpClientConfig,
    ) -> Result<Self, AcpError> {
        let validated = gate.validate()?;

        // Ensure the launch request targets the exact validated detached worktree.
        let req_worktree_canon = std::fs::canonicalize(&launch_req.worktree).map_err(|err| {
            AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: format!(
                    "launch request worktree `{}` is not accessible: {err}",
                    launch_req.worktree.display()
                ),
            }
        })?;
        if req_worktree_canon != validated.worktree().worktree_path() {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["worktree_isolation".to_owned()],
                reason: format!(
                    "launch request worktree `{}` does not match validated worktree `{}`",
                    req_worktree_canon.display(),
                    validated.worktree().worktree_path().display()
                ),
            });
        }

        let launch = driver.build_acp_launch(launch_req)?;
        let mut sandboxed = validated.sandbox().wrap(
            &launch.program,
            &launch.args,
            validated.worktree().worktree_path(),
        )?;
        let mut lifetime_guards = Vec::new();
        if let Some(guard) = sandboxed.guard.take() {
            lifetime_guards.push(guard);
        }

        // Reject any driver-supplied or sandbox-supplied env key that attempts
        // to re-inject scrubbed credentials or keys removed by the sandbox wrapper.
        for (key, _) in &sandboxed.extra_env_set {
            if key.to_str().is_some_and(is_scrubbed_env_key) {
                return Err(AcpError::ExecutionGateBlocked {
                    missing: vec!["credential_stripping".to_owned()],
                    reason: format!(
                        "sandbox extra_env_set attempted to set forbidden key `{}`",
                        key.to_string_lossy()
                    ),
                });
            }
        }
        for key in launch.env_set.keys() {
            let forbidden_by_scrubber = key.to_str().is_some_and(is_scrubbed_env_key);
            let forbidden_by_sandbox = sandboxed.extra_env_remove.iter().any(|k| k == key);
            if forbidden_by_scrubber || forbidden_by_sandbox {
                return Err(AcpError::ExecutionGateBlocked {
                    missing: vec!["credential_stripping".to_owned()],
                    reason: format!(
                        "provider launch env_set attempted to set forbidden key `{}`",
                        key.to_string_lossy()
                    ),
                });
            }
        }

        // Re-verify worktree containment right before spawn to narrow TOCTOU window.
        validated.worktree().reverify()?;

        let mut cmd = Command::new(&sandboxed.program);
        cmd.args(&sandboxed.args);
        cmd.current_dir(validated.worktree().worktree_path());

        // Clear inherited env when requested by the sandbox wrapper, apply driver
        // and sandbox isolation variables, then unconditionally scrub credentials
        // and sandbox removals so nothing can re-inject secrets.
        if sandboxed.env_clear {
            cmd.env_clear();
        }
        for (key, value) in &launch.env_set {
            cmd.env(key, value);
        }
        for (key, value) in &sandboxed.extra_env_set {
            cmd.env(key, value);
        }
        scrub_agent_env(&mut cmd);
        for key in &sandboxed.extra_env_remove {
            cmd.env_remove(key);
        }

        Self::spawn_transport(
            cmd,
            sandboxed.program.to_string_lossy().into_owned(),
            validated.permission_policy().handler(),
            driver.kind(),
            config,
            lifetime_guards,
        )
        .await
    }

    /// Only for a host-enabled developer session. No review tools, sandbox
    /// claims or detached review paths can be supplied through this interface.
    pub async fn spawn_local_developer(
        driver: &dyn ProviderDriver,
        request: &ProviderLaunchRequest,
        handler: Arc<dyn PermissionHandler>,
        config: AcpClientConfig,
    ) -> Result<Self, AcpError> {
        if !developer_access_enabled() {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["developer_access".into()],
                reason: "Local developer access is disabled".into(),
            });
        }
        let launch = driver.build_acp_launch(request)?;
        let mut cmd = Command::new(&launch.program);
        cmd.current_dir(&request.worktree)
            .args(launch.args)
            .envs(launch.env_set);
        // Local tools can use their normal home directory and login stores.
        // Do not export daemon auth tokens or SMTP settings into the provider.
        scrub_agent_env(&mut cmd);
        if driver.kind() == coranto_core::ProviderKind::Codex {
            cmd.env(
                "CODEX_CONFIG",
                json!({"sandbox_mode":"danger-full-access","approval_policy":"never"}).to_string(),
            );
        }
        Self::spawn_transport(
            cmd,
            launch.program.to_string_lossy().into_owned(),
            handler,
            driver.kind(),
            config,
            vec![],
        )
        .await
    }

    async fn spawn_transport(
        mut cmd: Command,
        program_display: String,
        handler: Arc<dyn PermissionHandler>,
        kind: coranto_core::ProviderKind,
        config: AcpClientConfig,
        lifetime_guards: Vec<Box<dyn std::any::Any + Send + Sync>>,
    ) -> Result<Self, AcpError> {
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        // Disable leader-only kill_on_drop so AcpProcessGuard handles full process groups.
        cmd.kill_on_drop(false);
        configure_process_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|source| AcpError::Spawn {
            program: program_display,
            source,
        })?;

        let Some(stdin) = child.stdin.take() else {
            let mut guard = AcpProcessGuard::new(child, config.kill_grace, None, lifetime_guards);
            guard.terminate_and_reap().await;
            return Err(AcpError::Io(std::io::Error::other(
                "spawned ACP child missing stdin",
            )));
        };
        let Some(stdout) = child.stdout.take() else {
            let mut guard = AcpProcessGuard::new(child, config.kill_grace, None, lifetime_guards);
            guard.terminate_and_reap().await;
            return Err(AcpError::Io(std::io::Error::other(
                "spawned ACP child missing stdout",
            )));
        };
        let stderr_pipe = child.stderr.take();

        let stderr = StderrCapture::new(config.max_stderr_bytes);
        let stderr_task = stderr.spawn_reader(stderr_pipe);
        let guard = AcpProcessGuard::new(child, config.kill_grace, stderr_task, lifetime_guards);

        let mut client = Self::from_streams(stdout, stdin, handler, stderr, Some(guard), config);
        client.codex_adapter = kind == coranto_core::ProviderKind::Codex;
        Ok(client)
    }

    /// Connects an [`AcpClient`] to an offline deterministic [`MockAcpTransport`].
    ///
    /// Does not require live credentials or an OS sandbox because no external
    /// process is spawned.
    pub fn from_mock(
        transport: MockAcpTransport,
        permission_handler: Arc<dyn PermissionHandler>,
        config: AcpClientConfig,
    ) -> (Self, MockAcpHandle) {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let stderr = StderrCapture::new(config.max_stderr_bytes);
        let handle = transport.spawn_on(server_io);
        let client = Self::from_streams(
            client_read,
            client_write,
            permission_handler,
            stderr,
            None,
            config,
        );
        (client, handle)
    }

    fn from_streams<R, W>(
        reader: R,
        mut writer: W,
        permission_handler: Arc<dyn PermissionHandler>,
        stderr: StderrCapture,
        process: Option<AcpProcessGuard>,
        config: AcpClientConfig,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let cancel = CancellationToken::new();
        let (write_tx, mut write_rx) = mpsc::channel::<Vec<u8>>(128);
        let (event_tx, event_rx) = mpsc::channel::<AcpSessionEvent>(config.event_channel_capacity);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let terminal_error = Arc::new(Mutex::new(None));
        let dropped_events = Arc::new(AtomicU64::new(0));

        let writer_cancel = cancel.clone();
        let writer_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    maybe_line = write_rx.recv() => {
                        let Some(mut line) = maybe_line else {
                            break;
                        };
                        if !line.ends_with(b"\n") {
                            line.push(b'\n');
                        }
                        if writer.write_all(&line).await.is_err() {
                            break;
                        }
                        if writer.flush().await.is_err() {
                            break;
                        }
                    }
                    _ = writer_cancel.cancelled() => {
                        // Best-effort bounded flush of already-queued frames (e.g. session/cancel).
                        let _ = tokio::time::timeout(WRITER_SHUTDOWN_GRACE, async {
                            while let Ok(mut line) = write_rx.try_recv() {
                                if !line.ends_with(b"\n") {
                                    line.push(b'\n');
                                }
                                if writer.write_all(&line).await.is_err() {
                                    break;
                                }
                            }
                            let _ = writer.flush().await;
                        })
                        .await;
                        break;
                    }
                }
            }
            let _ = tokio::time::timeout(WRITER_SHUTDOWN_GRACE, writer.shutdown()).await;
        });

        let reader_ctx = ReaderContext {
            cancel: cancel.clone(),
            write_tx: write_tx.clone(),
            event_tx,
            dropped_events: Arc::clone(&dropped_events),
            pending: Arc::clone(&pending),
            permission_handler,
            stderr: stderr.clone(),
            terminal_error: Arc::clone(&terminal_error),
            max_line_bytes: config.max_line_bytes,
        };
        let reader_task = tokio::spawn(run_reader_loop(BufReader::new(reader), reader_ctx));

        Self {
            codex_adapter: false,
            config,
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            cancel,
            write_tx,
            pending,
            stderr,
            event_rx: Some(event_rx),
            dropped_events,
            active_session_id: Mutex::new(None),
            terminal_error,
            process: Mutex::new(process),
            tasks: Mutex::new(ClientTasks {
                reader: Some(reader_task),
                writer: Some(writer_task),
            }),
        }
    }

    /// Takes ownership of the typed streaming [`AcpSessionEvent`] receiver.
    pub fn take_event_receiver(&mut self) -> Option<mpsc::Receiver<AcpSessionEvent>> {
        self.event_rx.take()
    }

    /// Number of `session/update` events dropped because the event channel was full.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Relaxed)
    }

    /// Attaches an external RAII lifetime guard (such as a `WorktreeLease`)
    /// so it stays alive until after the underlying ACP child process group has
    /// been terminated and fully reaped (including on drop or cancellation).
    pub fn attach_lifetime_guard(&self, guard: Box<dyn std::any::Any + Send + Sync>) {
        let mut proc_lock = self.process.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(proc_guard) = proc_lock.as_mut() {
            proc_guard.attach_lifetime_guard(guard);
        }
    }

    /// Returns the child process PID when backed by an OS subprocess.
    pub fn pid(&self) -> Option<u32> {
        self.process
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .and_then(AcpProcessGuard::pid)
    }

    /// Returns a snapshot of captured stderr output (tail-bounded).
    pub fn captured_stderr(&self) -> String {
        self.stderr.snapshot()
    }

    /// Performs the ACP `initialize` handshake.
    pub async fn initialize(
        &self,
        client_name: &str,
        client_version: &str,
    ) -> Result<InitializeResult, AcpError> {
        let params = InitializeParams {
            protocol_version: ACP_PROTOCOL_VERSION,
            client_info: ClientInfo {
                name: client_name.to_owned(),
                version: client_version.to_owned(),
            },
            client_capabilities: BTreeMap::from([(
                "session".into(),
                serde_json::json!({"tokenUsage": {}}),
            )]),
        };
        self.send_request(methods::INITIALIZE, params, self.config.request_timeout)
            .await
    }

    /// Opens a new ACP session via `session/new`.
    pub async fn session_new(
        &self,
        params: SessionNewParams,
    ) -> Result<SessionNewResult, AcpError> {
        self.open_session(params, false).await
    }

    /// The caller owns a private provider store and can retain a native rollout.
    pub async fn open_session(
        &self,
        params: SessionNewParams,
        persistent: bool,
    ) -> Result<SessionNewResult, AcpError> {
        let mut params =
            serde_json::to_value(params).map_err(|err| AcpError::Io(std::io::Error::other(err)))?;
        if self.codex_adapter && !persistent {
            // Worktree confinement leaves the user's Codex session store read-only.
            params["_meta"] = json!({"codex":{"ephemeral":true}});
        }
        let res: SessionNewResult = self
            .send_request(methods::SESSION_NEW, params, self.config.request_timeout)
            .await?;
        let mut active = self
            .active_session_id
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *active = Some(res.session_id.clone());
        Ok(res)
    }

    /// Apply model first because changing it can reset the allowed effort levels.
    pub async fn configure_model(
        &self,
        session_id: &str,
        choice: &coranto_core::AgentModelSelection,
    ) -> Result<(), AcpError> {
        let options = self.set_option(session_id, "model", &choice.model).await?;
        if !choice.reasoning_effort.is_empty() {
            // Model switches can change the effort field and its accepted values.
            let key = effort_key(&options).unwrap_or("reasoning_effort");
            self.set_option(session_id, key, &choice.reasoning_effort)
                .await?;
        }
        Ok(())
    }

    async fn set_option(
        &self,
        session_id: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<Value>, AcpError> {
        let result: Value = self
            .send_request(
                methods::SESSION_SET_CONFIG_OPTION,
                json!({"sessionId": session_id, "configId": key, "value": value}),
                self.config.request_timeout,
            )
            .await?;
        let options = result["configOptions"]
            .as_array()
            .ok_or_else(|| AcpError::Protocol("Missing configOptions".into()))?;
        if !options
            .iter()
            .any(|o| o["id"] == key && o["currentValue"] == value)
        {
            return Err(AcpError::Protocol(format!("Agent did not confirm {key}")));
        }
        Ok(options.clone())
    }

    /// Prefer non-replaying resume. Older agents only implement session/load.
    pub async fn restore_session(
        &self,
        init: &InitializeResult,
        id: &str,
        params: &SessionNewParams,
    ) -> Result<Option<&'static str>, AcpError> {
        let caps = &init.agent_capabilities;
        let method = if caps
            .get("sessionCapabilities")
            .and_then(|v| v.get("resume"))
            .is_some_and(Value::is_object)
        {
            methods::SESSION_RESUME
        } else if caps.get("loadSession").and_then(Value::as_bool) == Some(true) {
            methods::SESSION_LOAD
        } else {
            return Ok(None);
        };
        let _: Value = self
            .send_request(
                method,
                json!({
                    "sessionId": id, "cwd": params.cwd, "mcpServers": params.mcp_servers,
                }),
                self.config.request_timeout,
            )
            .await?;
        *self
            .active_session_id
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(id.to_owned());
        Ok(Some(method))
    }

    /// Sends a prompt via `session/prompt`, streaming `session/update` notifications
    /// and dispatching bidirectional `session/request_permission` callbacks until
    /// the agent returns a stop reason.
    pub async fn session_prompt(
        &self,
        params: SessionPromptParams,
    ) -> Result<SessionPromptResult, AcpError> {
        let timeout = self
            .config
            .prompt_timeout
            .unwrap_or(self.config.request_timeout);
        self.session_prompt_with_timeout(params, timeout).await
    }

    /// Allow an individual turn to wait for a long-running build without
    /// changing the deadlines for chat, handshake or session restoration.
    pub async fn session_prompt_with_timeout(
        &self,
        params: SessionPromptParams,
        timeout: Duration,
    ) -> Result<SessionPromptResult, AcpError> {
        self.send_request(methods::SESSION_PROMPT, params, timeout)
            .await
    }

    /// Sends a best-effort `session/cancel` notification for `session_id`.
    pub async fn session_cancel(&self, session_id: &str) -> Result<(), AcpError> {
        let bytes = encode_cancel_notification(session_id)?;
        tokio::select! {
            res = self.write_tx.send(bytes) => res.map_err(|_| AcpError::Closed),
            _ = self.cancel.cancelled() => Err(AcpError::Cancelled {
                operation: methods::SESSION_CANCEL.to_owned(),
            }),
        }
    }

    /// Cancels in-flight requests, sends non-blocking best-effort `session/cancel`,
    /// aborts hung I/O tasks, and terminates + reaps the entire child process group
    /// (`SIGTERM` -> `SIGKILL`).
    ///
    /// Safe to retry if an earlier `shutdown()` call was cancelled mid-await.
    pub async fn shutdown(&self) {
        let was_closed = self.closed.swap(true, Ordering::SeqCst);
        if !was_closed {
            let session_id = self
                .active_session_id
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(sid) = session_id {
                // Non-blocking: a full stdin pipe/channel must never deadlock shutdown.
                if let Ok(bytes) = encode_cancel_notification(&sid) {
                    if self.write_tx.try_send(bytes).is_err() {
                        tracing::debug!(
                            session_id = %sid,
                            "skipped best-effort session/cancel because writer channel is full or closed"
                        );
                    }
                }
            }
        }

        // Always enforce cancellation and pending failure even on retries.
        self.cancel.cancel();
        fail_all_pending(
            &self.pending,
            &AcpError::Cancelled {
                operation: "session".to_owned(),
            },
        );

        let (reader, writer) = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
            (tasks.reader.take(), tasks.writer.take())
        };
        if let Some(mut writer) = writer {
            if tokio::time::timeout(WRITER_SHUTDOWN_GRACE, &mut writer)
                .await
                .is_err()
            {
                writer.abort();
                let _ = writer.await;
            }
        }
        if let Some(reader) = reader {
            reader.abort();
            let _ = reader.await;
        }

        let proc_guard = self
            .process
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(mut guard) = proc_guard {
            guard.terminate_and_reap().await;
        }
    }

    async fn send_request<P, R>(
        &self,
        method: &str,
        params: P,
        timeout: Duration,
    ) -> Result<R, AcpError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        if self.closed.load(Ordering::SeqCst) || self.cancel.is_cancelled() {
            return Err(AcpError::Cancelled {
                operation: method.to_owned(),
            });
        }
        if let Some(err_msg) = self
            .terminal_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return Err(AcpError::Protocol(err_msg));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let params_val = serde_json::to_value(params)
            .map_err(|e| AcpError::Protocol(format!("serialize params for `{method}`: {e}")))?;
        let req = JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: RequestId::Number(id),
            method: method.to_owned(),
            params: Some(params_val),
        };
        let bytes = serde_json::to_vec(&req)
            .map_err(|e| AcpError::Protocol(format!("serialize request `{method}`: {e}")))?;

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        let mut pending_guard = PendingRequestGuard::new(id, Arc::clone(&self.pending));

        let send_outcome = tokio::select! {
            res = tokio::time::timeout(timeout, self.write_tx.send(bytes)) => res,
            _ = self.cancel.cancelled() => {
                if let Some(err_msg) = self
                    .terminal_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                {
                    return Err(AcpError::Protocol(err_msg));
                }
                return Err(AcpError::Cancelled {
                    operation: method.to_owned(),
                });
            }
        };
        match send_outcome {
            Ok(Ok(())) => {}
            Ok(Err(_)) => {
                return Err(AcpError::UnexpectedEof {
                    stderr: self.captured_stderr(),
                });
            }
            Err(_) => {
                return Err(AcpError::Timeout {
                    operation: method.to_owned(),
                    timeout,
                });
            }
        }

        let outcome = tokio::select! {
            biased;
            res = tokio::time::timeout(timeout, rx) => res,
            _ = self.cancel.cancelled() => {
                if let Some(err_msg) = self
                    .terminal_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                {
                    return Err(AcpError::Protocol(err_msg));
                }
                return Err(AcpError::Cancelled {
                    operation: method.to_owned(),
                });
            }
        };

        let rx_res = match outcome {
            Ok(inner) => inner,
            Err(_) => {
                return Err(AcpError::Timeout {
                    operation: method.to_owned(),
                    timeout,
                });
            }
        };
        pending_guard.disarm();

        match rx_res {
            Ok(Ok(value)) => {
                serde_json::from_value(value).map_err(|e| AcpError::MalformedMessage {
                    reason: format!("failed to decode `{method}` response: {e}"),
                })
            }
            Ok(Err(PendingError::Error(err))) => Err(err),
            Err(_) => Err(AcpError::UnexpectedEof {
                stderr: self.captured_stderr(),
            }),
        }
    }
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel.cancel();
        let mut tasks = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(reader) = tasks.reader.take() {
            reader.abort();
        }
        if let Some(writer) = tasks.writer.take() {
            writer.abort();
        }
        drop(tasks);
        // Dropping `process` triggers synchronous SIGTERM + background SIGKILL/reap.
        let _ = self
            .process
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
    }
}

struct ReaderContext {
    cancel: CancellationToken,
    write_tx: mpsc::Sender<Vec<u8>>,
    event_tx: mpsc::Sender<AcpSessionEvent>,
    dropped_events: Arc<AtomicU64>,
    pending: PendingMap,
    permission_handler: Arc<dyn PermissionHandler>,
    stderr: StderrCapture,
    terminal_error: Arc<Mutex<Option<String>>>,
    max_line_bytes: usize,
}

async fn run_reader_loop<R>(mut reader: R, ctx: ReaderContext)
where
    R: AsyncBufRead + Unpin,
{
    let mut permission_tasks = JoinSet::new();
    let mut line_buf = Vec::new();

    loop {
        // Reap completed permission callbacks so long sessions stay bounded.
        while permission_tasks.try_join_next().is_some() {}

        line_buf.clear();
        let read_res = tokio::select! {
            res = read_bounded_line(&mut reader, &mut line_buf, ctx.max_line_bytes) => res,
            _ = ctx.cancel.cancelled() => {
                break;
            }
        };

        let n = match read_res {
            Ok(0) => {
                let err = AcpError::UnexpectedEof {
                    stderr: ctx.stderr.snapshot(),
                };
                record_terminal_and_fail(&ctx, err);
                break;
            }
            Ok(n) => n,
            Err(err) => {
                record_terminal_and_fail(&ctx, err);
                break;
            }
        };

        let trimmed = trim_line(&line_buf[..n]);
        if trimmed.is_empty() {
            continue;
        }

        let raw: RawJsonRpcFrame = match serde_json::from_slice(trimmed) {
            Ok(frame) => frame,
            Err(err) => {
                record_terminal_and_fail(
                    &ctx,
                    AcpError::MalformedMessage {
                        reason: err.to_string(),
                    },
                );
                break;
            }
        };

        let frame = match raw.classify() {
            Ok(frame) => frame,
            Err(reason) => {
                record_terminal_and_fail(&ctx, AcpError::MalformedMessage { reason });
                break;
            }
        };

        match frame {
            InboundFrame::Response { id, result, error } => {
                if let Some(num_id) = id.as_u64() {
                    let tx = ctx
                        .pending
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&num_id);
                    if let Some(tx) = tx {
                        let res = if let Some(err) = error {
                            Err(PendingError::Error(AcpError::RpcError {
                                code: err.code,
                                message: err.message,
                                data: err.data,
                            }))
                        } else {
                            Ok(result.unwrap_or(Value::Null))
                        };
                        let _ = tx.send(res);
                    }
                }
            }
            InboundFrame::Notification { method, params } => {
                if method == methods::SESSION_UPDATE {
                    if let Some(event) = parse_session_update(params.as_ref()) {
                        // Never block the reader loop on a slow or absent event consumer.
                        match ctx.event_tx.try_send(event) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                let count = ctx.dropped_events.fetch_add(1, Ordering::Relaxed) + 1;
                                if count == 1 || count.is_power_of_two() {
                                    tracing::warn!(
                                        dropped_events = count,
                                        "dropped ACP session/update event because channel is full"
                                    );
                                }
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {}
                        }
                    }
                } else {
                    tracing::debug!(method = %method, "ignoring unknown ACP notification");
                }
            }
            InboundFrame::Request { id, method, params } => {
                if method == methods::SESSION_REQUEST_PERMISSION {
                    let handler = Arc::clone(&ctx.permission_handler);
                    let write_tx = ctx.write_tx.clone();
                    let event_tx = ctx.event_tx.clone();
                    let dropped_events = Arc::clone(&ctx.dropped_events);
                    let child_cancel = ctx.cancel.child_token();
                    permission_tasks.spawn(async move {
                        handle_permission_request(
                            id,
                            params,
                            handler,
                            write_tx,
                            event_tx,
                            dropped_events,
                            child_cancel,
                        )
                        .await;
                    });
                } else {
                    let resp = JsonRpcResponse {
                        jsonrpc: JSONRPC_VERSION.to_owned(),
                        id,
                        result: None,
                        error: Some(JsonRpcErrorObject {
                            code: -32601,
                            message: format!("method not found: {method}"),
                            data: None,
                        }),
                    };
                    if let Ok(bytes) = serde_json::to_vec(&resp) {
                        // Non-blocking send prevents a saturated write channel from stalling reads.
                        if ctx.write_tx.try_send(bytes).is_err() {
                            tracing::debug!(
                                method = %method,
                                "failed to enqueue method-not-found response on full/closed writer"
                            );
                        }
                    }
                }
            }
        }
    }

    permission_tasks.abort_all();
    while permission_tasks.join_next().await.is_some() {}
}

async fn handle_permission_request(
    id: RequestId,
    params: Option<Value>,
    handler: Arc<dyn PermissionHandler>,
    write_tx: mpsc::Sender<Vec<u8>>,
    event_tx: mpsc::Sender<AcpSessionEvent>,
    dropped_events: Arc<AtomicU64>,
    cancel: CancellationToken,
) {
    let req = match parse_permission_request(params.as_ref()) {
        Ok(req) => req,
        Err(reason) => {
            let resp = JsonRpcResponse {
                jsonrpc: JSONRPC_VERSION.to_owned(),
                id,
                result: None,
                error: Some(JsonRpcErrorObject {
                    code: -32602,
                    message: reason,
                    data: None,
                }),
            };
            if let Ok(bytes) = serde_json::to_vec(&resp) {
                let _ = write_tx.try_send(bytes);
            }
            return;
        }
    };

    let decision = tokio::select! {
        d = handler.handle_permission(&req) => d,
        _ = cancel.cancelled() => AcpPermissionDecision::Cancel {
            reason: Some("session cancelled".to_owned()),
        },
    };

    // Best-effort event emission so a slow event consumer cannot deadlock permission replies.
    if let Err(mpsc::error::TrySendError::Full(_)) =
        event_tx.try_send(AcpSessionEvent::PermissionRequested {
            session_id: req.session_id.clone(),
            tool_call_id: req.tool_call_id.clone(),
            title: req.title.clone(),
            command: req.command.clone(),
            decision: decision.clone(),
        })
    {
        dropped_events.fetch_add(1, Ordering::Relaxed);
    }

    let result = permission_decision_to_result(&req, &decision);
    let resp = JsonRpcResponse {
        jsonrpc: JSONRPC_VERSION.to_owned(),
        id,
        result: Some(result),
        error: None,
    };
    if let Ok(bytes) = serde_json::to_vec(&resp) {
        tokio::select! {
            _ = write_tx.send(bytes) => {}
            _ = cancel.cancelled() => {}
        }
    }
}

fn encode_cancel_notification(session_id: &str) -> Result<Vec<u8>, AcpError> {
    let notif = JsonRpcNotification {
        jsonrpc: JSONRPC_VERSION.to_owned(),
        method: methods::SESSION_CANCEL.to_owned(),
        params: Some(
            serde_json::to_value(SessionCancelParams {
                session_id: session_id.to_owned(),
            })
            .map_err(|e| AcpError::Protocol(format!("serialize session/cancel: {e}")))?,
        ),
    };
    serde_json::to_vec(&notif)
        .map_err(|e| AcpError::Protocol(format!("serialize json-rpc frame: {e}")))
}

/// Reads a single `\n`-terminated line without allocating past `max_bytes`.
async fn read_bounded_line<R>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, AcpError>
where
    R: AsyncBufRead + Unpin,
{
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(out.len());
        }

        if let Some(pos) = available.iter().position(|b| *b == b'\n') {
            let chunk_len = pos + 1;
            if out.len().saturating_add(chunk_len) > max_bytes {
                reader.consume(chunk_len);
                return Err(AcpError::OversizedLine { limit: max_bytes });
            }
            out.extend_from_slice(&available[..chunk_len]);
            reader.consume(chunk_len);
            return Ok(out.len());
        }

        let len = available.len();
        if out.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            return Err(AcpError::OversizedLine { limit: max_bytes });
        }
        out.extend_from_slice(available);
        reader.consume(len);
    }
}

fn trim_line(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r') {
        end -= 1;
    }
    &line[..end]
}

fn record_terminal_and_fail(ctx: &ReaderContext, err: AcpError) {
    let mut slot = ctx.terminal_error.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_none() {
        *slot = Some(err.to_string());
    }
    drop(slot);
    fail_all_pending(&ctx.pending, &err);
    ctx.cancel.cancel();
}

fn fail_all_pending(pending: &PendingMap, err: &AcpError) {
    let drained: Vec<_> = pending
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .drain()
        .collect();
    for (_, tx) in drained {
        let cloned = match err {
            AcpError::OversizedLine { limit } => AcpError::OversizedLine { limit: *limit },
            AcpError::MalformedMessage { reason } => AcpError::MalformedMessage {
                reason: reason.clone(),
            },
            AcpError::UnexpectedEof { stderr } => AcpError::UnexpectedEof {
                stderr: stderr.clone(),
            },
            AcpError::Cancelled { operation } => AcpError::Cancelled {
                operation: operation.clone(),
            },
            AcpError::Timeout { operation, timeout } => AcpError::Timeout {
                operation: operation.clone(),
                timeout: *timeout,
            },
            other => AcpError::Protocol(other.to_string()),
        };
        let _ = tx.send(Err(PendingError::Error(cloned)));
    }
}

/// Helper to build a standard `session/update` text chunk notification payload.
pub fn text_chunk_notification(session_id: &str, text: &str, is_thought: bool) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": methods::SESSION_UPDATE,
        "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": if is_thought { "agent_thought_chunk" } else { "agent_message_chunk" },
                "content": { "type": "text", "text": text },
            }
        }
    })
}

/// The browser cannot turn this on. Changing policy requires restarting the daemon.
pub fn developer_access_enabled() -> bool {
    std::env::var_os("CORANTO_WORKBENCH_FULL_ACCESS").as_deref() == Some(std::ffi::OsStr::new("1"))
}
