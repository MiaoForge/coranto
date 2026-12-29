pub mod b4_verify;
pub mod error;
pub mod format;
pub mod service;
pub mod transport;

pub use b4_verify::verify_b4_generated_series;
pub use error::OutboundMailError;
pub use format::{
    format_mailing_list_messages, parse_format_patch_envelope,
    validate_no_flag_or_header_injection, FormatPatchEnvelope, PreparedMessage, PrivateMessageDir,
    DEFAULT_MESSAGE_ID_DOMAIN,
};
pub use service::{
    resume_unsent_payload, OutboundMailConfig, OutboundMailSender, ResumeOutboundMailInput,
    SendOutboundMailInput, SendOutboundMailOutcome,
};
pub use transport::{
    build_b4_output_spec, build_b4_send_spec, build_git_identity_query_spec,
    build_git_send_email_spec, build_transport_spec, parse_git_identity, sanitize_transport_output,
};
