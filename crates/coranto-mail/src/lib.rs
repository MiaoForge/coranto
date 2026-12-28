pub mod cli;
pub mod error;
pub mod file_refs;
pub mod ingest;
pub mod parser;
pub mod thread;

pub use cli::{B4Client, B4Config, LeiClient, LeiConfig};
pub use error::MailError;
pub use file_refs::extract_file_line_refs;
pub use ingest::{IngestRequest, IngestSummary, MailIngestor};
pub use parser::{
    detect_diff_hunk, extract_trailers, normalize_message_id, parse_eml, parse_mbox,
    parse_series_subject, split_mboxrd, split_mboxrd_bytes, ParsedMessage, SeriesInfo,
};
pub use thread::{build_thread_forest, ThreadForest, ThreadNode};
