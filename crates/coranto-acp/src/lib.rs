pub mod client;
pub mod discovery;
pub mod driver;
pub mod error;
pub mod gate;
pub mod mock;
pub mod process;
pub mod protocol;

pub use client::{
    text_chunk_notification, AcpClient, AcpClientConfig, DEFAULT_EVENT_CHANNEL_CAPACITY,
    DEFAULT_MAX_LINE_BYTES, DEFAULT_REQUEST_TIMEOUT,
};
pub use discovery::{
    default_drivers, discover_providers, find_executable_in_path, login_shell_path_script,
    merge_path_envs, resolve_effective_path, resolve_login_shell_path,
    resolve_login_shell_path_cached, resolve_provider_executable, DiscoveryConfig,
    DEFAULT_DISCOVERY_TIMEOUT,
};
pub use driver::{
    sanitize_diagnostic_text, AgyDriver, CodexDriver, GenericAcpDriver, OmpDriver, PermissionMode,
    ProviderDriver, ProviderLaunchRequest, ProviderLaunchSpec, FORBIDDEN_EXTRA_ARGS,
};
pub use error::AcpError;
pub use gate::{
    BoxFuture, LiveExecutionGate, PermissionHandler, PermissionPolicyHook, SandboxBackend,
    SandboxProof, SandboxWrapper, SandboxedCommand, ValidatedLiveGate, WorktreeIsolation,
};
pub use mock::{MockAcpHandle, MockAcpTransport, MockPromptStep, MockRpcFault};
pub use process::{
    is_explicitly_scrubbed, is_scrubbed_env_key, scrub_agent_env, scrub_cli_spec_env,
    DEFAULT_KILL_GRACE, DEFAULT_MAX_STDERR_BYTES, SCRUBBED_ENV_KEYS,
};
pub use protocol::{
    methods, parse_permission_request, parse_session_update, permission_decision_to_result,
    AgentInfo, ClientInfo, InitializeParams, InitializeResult, JsonRpcErrorObject,
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, McpEnvVar, McpServerSpec,
    PermissionOption, PermissionRequest, PromptBlock, RequestId, SessionCancelParams,
    SessionNewParams, SessionNewResult, SessionPromptParams, SessionPromptResult,
    ACP_PROTOCOL_VERSION, JSONRPC_VERSION,
};
