pub mod bridge;
pub mod coordinator;
pub mod error;
mod native;
pub use native::NativeSession;
pub mod server;
pub mod translate;
pub mod validation;

pub use bridge::{
    forward_json_rpc_http, parse_loopback_mcp_url, run_stdio_http_bridge, LoopbackMcpTarget,
};
pub use coordinator::{
    compose_agent_prompt, compose_agent_prompt_with_contexts, resolve_default_mcp_bridge_command,
    truncate_utf8_bounded, AgentRunObserver, AgentSessionCoordinator, AgentTransportFactory,
    ConnectedAcpClient, McpBridgeConfig, MockAgentTransportFactory, MountedContextSection,
    StartAgentSessionInput, MAX_MOUNTED_CONTEXT_BYTES,
};
pub use error::McpError;
pub use server::{
    EmitEnsembleFindingParams, EmitReviewCommentParams, InMemoryMcpSink, McpEnsembleFinding,
    McpEnsembleScope, McpEventSink, McpServer, McpSessionBinding, ReportBuildResultParams,
    JSONRPC_VERSION, MAX_STDIO_LINE_BYTES, MCP_PROTOCOL_VERSION, TOOL_EMIT_ENSEMBLE_FINDING,
    TOOL_EMIT_REVIEW_COMMENT, TOOL_REPORT_BUILD_RESULT,
};
pub use translate::{
    translate_draft, translate_draft_with_timeout, translate_pr_summary,
    translate_reply_to_english_72col, DEFAULT_TRANSLATION_TIMEOUT,
};
pub use validation::{
    check_no_forbidden_trailers, sanitize_and_wrap_72_columns, strip_forbidden_trailers,
    validate_line_range, validate_non_empty, validate_provider_for_binding, validate_relative_path,
    wrap_72_columns, MAILING_LIST_WRAP_COLS,
};
pub mod verification;
