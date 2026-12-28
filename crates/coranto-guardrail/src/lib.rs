pub mod audit;
pub mod command;
pub mod error;
pub mod path;
pub mod permission;
pub mod readiness;
pub mod trailer;

pub use audit::{redact_json_secrets, AuditActor, AuditRecorder};
pub use error::{GuardrailError, GuardrailViolation};
pub use path::{ensure_confined_path, WorktreePolicy};
pub use permission::{
    CommandInvocation, FileOperation, GuardrailPermissionHandler, PermissionDecision,
    PermissionPolicyEngine, PermissionRequest,
};
pub use readiness::{
    AgentLaunchGuard, LaunchReadinessError, SandboxBackend, SandboxProof, WorktreeConfinement,
};
pub use trailer::{
    parse_trailers, ParsedTrailer, ProofSource, TrailerActor, TrailerCheckResult, TrailerGuard,
    VerifiedBuildProof, WorktreeSnapshot,
};
