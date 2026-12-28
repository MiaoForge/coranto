pub mod canonical;
pub mod error;
pub mod sender;
pub mod store;
pub mod validate;

pub use canonical::canonical_payload_sha256;
pub use coranto_core::OutboundPayloadDto as OutboundPayload;
pub use error::ApprovalError;
pub use sender::{
    execute_with_approval, FakeOutboundSender, FakeSentRecord, OutboundSendReceipt, OutboundSender,
};
pub use store::{
    consume_token_and_audit_tx, ApprovalTokenStore, ConsumedApproval, IssueTokenInput,
    IssuedApprovalToken, DEFAULT_APPROVAL_TTL_SECS, MAX_APPROVAL_TTL_SECS,
};
pub use validate::{
    pre_send_dry_run, validate_outbound_payload, DryRunResult, PreSendValidationReport,
    VerifiedBuildEvidence,
};
