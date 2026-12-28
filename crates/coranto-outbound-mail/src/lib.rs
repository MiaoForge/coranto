pub mod error;
pub mod format;
pub mod service;
pub mod transport;

pub use error::OutboundMailError;
pub use format::{
    format_mailing_list_messages, validate_no_flag_or_header_injection, PreparedMessage,
    PrivateMessageDir, DEFAULT_MESSAGE_ID_DOMAIN,
};
pub use service::{
    resume_unsent_payload, OutboundMailConfig, OutboundMailSender, SendOutboundMailInput,
    SendOutboundMailOutcome,
};
pub use transport::{build_b4_send_spec, build_transport_spec, sanitize_transport_output};
