pub mod audit;
pub mod command;
pub mod error;
pub mod path;
pub mod permission;
pub mod readiness;
pub mod trailer;

pub use audit::{redact_json_secrets, redact_string_secrets, AuditActor, AuditRecorder};
pub use command::{git_helper_subcommand, is_dangerous_git_config_key};
pub use error::{GuardrailError, GuardrailViolation};
pub use path::{
    ensure_confined_path, ensure_confined_path_no_dangling, validate_relative_repo_path,
    WorktreePolicy,
};
pub use permission::{
    decode_acp_raw_input, resolve_acp_command_fields, CommandInvocation, DecodedAcpInput,
    FileOperation, GuardrailPermissionHandler, PermissionDecision, PermissionPolicyEngine,
    PermissionRequest,
};
pub use readiness::{
    AgentLaunchGuard, LaunchReadinessError, SandboxBackend, SandboxProof, WorktreeConfinement,
};
pub use trailer::{
    check_agent_forbidden_trailers, check_agent_trailer_spec, forbidden_agent_trailer_in_line,
    parse_trailers, split_unicode_lines, strip_agent_forbidden_trailers, ParsedTrailer,
    ProofSource, TrailerActor, TrailerCheckResult, TrailerGuard, VerifiedBuildProof,
    WorktreeSnapshot,
};
