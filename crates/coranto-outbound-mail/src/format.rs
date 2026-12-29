use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use coranto_core::{
    has_header_control_chars, split_optional_cover_subject, MailTrailer, OutboundActionKind,
    OutboundPayloadDto,
};
use tempfile::TempDir;

use crate::error::OutboundMailError;

/// RFC 2606 / RFC 6761 reserved domain used for generated Message-IDs
/// (avoids `.local` mDNS pseudo-TLD).
pub const DEFAULT_MESSAGE_ID_DOMAIN: &str = "coranto.invalid";

/// RFC 5322 maximum header line length excluding CRLF.
const RFC5322_MAX_HEADER_LINE_BYTES: usize = 998;

/// RFC 5322 recommended folding width excluding CRLF.
const RFC5322_FOLD_TARGET_BYTES: usize = 78;

/// Parsed `git format-patch` envelope extracted from a patch body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatPatchEnvelope {
    /// Original patch author (`From:`) header value, when present in an envelope.
    pub from: Option<String>,
    /// Original patch timestamp (`Date:`) header value, when present in an envelope.
    pub date: Option<String>,
    /// Unwrapped commit-message-and-diff body with original bytes (including `\r`) intact.
    pub body: String,
    /// `true` when an mbox separator or leading format-patch header block was stripped.
    pub stripped: bool,
}

/// Splits `raw` at the first RFC 2822 header/body blank-line separator
/// (`\r\n\r\n` or `\n\n`), returning the raw header slice and the exact
/// untouched body slice.
pub(crate) fn split_header_and_body(raw: &str) -> Option<(&str, &str)> {
    let mut offset = 0usize;
    for segment in raw.split_inclusive('\n') {
        let line = segment.trim_end_matches('\n');
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            let headers = raw[..offset]
                .strip_suffix("\r\n")
                .or_else(|| raw[..offset].strip_suffix('\n'))
                .unwrap_or(&raw[..offset]);
            let body = &raw[offset + segment.len()..];
            return Some((headers, body));
        }
        offset += segment.len();
    }
    None
}

/// Parses and strips a leading `git format-patch` envelope (mbox `From <oid>`
/// separator plus RFC 2822 headers, or a leading header block with at least two
/// of `From`/`Date`/`Subject`) from a patch body.
///
/// Only the header block's CRLF framing is normalized; `envelope.body` (and any
/// plain non-envelope body) preserves every byte verbatim, including `\r` in
/// CRLF diff hunk lines. Extracted `From:` and `Date:` values are validated
/// against header injection and RFC 5322 line length limits.
pub fn parse_format_patch_envelope(raw: &str) -> Result<FormatPatchEnvelope, OutboundMailError> {
    let (has_mbox_sep, after_mbox) = if let Some((first, rest)) = raw.split_once('\n') {
        let first_line = first.strip_suffix('\r').unwrap_or(first);
        if is_mbox_from_separator(first_line) {
            (true, rest)
        } else {
            (false, raw)
        }
    } else if is_mbox_from_separator(raw.strip_suffix('\r').unwrap_or(raw)) {
        return Err(OutboundMailError::MessageFormatting(
            "format-patch envelope is missing headers and body".to_owned(),
        ));
    } else {
        (false, raw)
    };

    let Some((header_block, body_after_blank)) = split_header_and_body(after_mbox) else {
        if has_mbox_sep {
            return Err(OutboundMailError::MessageFormatting(
                "format-patch envelope is missing blank line separating headers and body"
                    .to_owned(),
            ));
        }
        return Ok(FormatPatchEnvelope {
            from: None,
            date: None,
            body: raw.to_owned(),
            stripped: false,
        });
    };

    let normalized_headers = header_block.replace("\r\n", "\n");
    let parsed_headers = match parse_envelope_headers(&normalized_headers) {
        Ok(headers) => headers,
        Err(err) => {
            if has_mbox_sep {
                return Err(err);
            }
            return Ok(FormatPatchEnvelope {
                from: None,
                date: None,
                body: raw.to_owned(),
                stripped: false,
            });
        }
    };

    if !has_mbox_sep {
        let Some((first_name, _)) = parsed_headers.first() else {
            return Ok(FormatPatchEnvelope {
                from: None,
                date: None,
                body: raw.to_owned(),
                stripped: false,
            });
        };
        let starts_with_fp_header = matches!(first_name.as_str(), "from" | "date" | "subject");
        let has_from = parsed_headers.iter().any(|(k, _)| k == "from");
        let has_date = parsed_headers.iter().any(|(k, _)| k == "date");
        let has_subject = parsed_headers.iter().any(|(k, _)| k == "subject");
        let fp_header_count =
            usize::from(has_from) + usize::from(has_date) + usize::from(has_subject);
        if !starts_with_fp_header || fp_header_count < 2 {
            return Ok(FormatPatchEnvelope {
                from: None,
                date: None,
                body: raw.to_owned(),
                stripped: false,
            });
        }
    }

    let mut from: Option<String> = None;
    let mut date: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut content_transfer_encoding: Option<String> = None;
    let mut content_disposition: Option<String> = None;
    for (name, value) in parsed_headers {
        if name == "from" {
            if from.is_some() {
                return Err(OutboundMailError::MessageFormatting(
                    "format-patch envelope contains duplicate From header".to_owned(),
                ));
            }
            reject_header_control_chars_or_empty("patch.from", &value)?;
            let trimmed = value.trim().to_owned();
            ensure_rfc5322_line_len(&format!("From: {trimmed}"), "From")?;
            from = Some(trimmed);
        } else if name == "date" {
            if date.is_some() {
                return Err(OutboundMailError::MessageFormatting(
                    "format-patch envelope contains duplicate Date header".to_owned(),
                ));
            }
            reject_header_control_chars_or_empty("patch.date", &value)?;
            let trimmed = value.trim().to_owned();
            ensure_rfc5322_line_len(&format!("Date: {trimmed}"), "Date")?;
            date = Some(trimmed);
        } else if name == "content-type" {
            if content_type.is_some() {
                return Err(OutboundMailError::InvalidPayload(
                    "format-patch envelope contains duplicate Content-Type header".to_owned(),
                ));
            }
            validate_patch_content_type(&value)?;
            content_type = Some(value);
        } else if name == "content-transfer-encoding" {
            if content_transfer_encoding.is_some() {
                return Err(OutboundMailError::InvalidPayload(
                    "format-patch envelope contains duplicate Content-Transfer-Encoding header"
                        .to_owned(),
                ));
            }
            validate_patch_transfer_encoding(&value)?;
            content_transfer_encoding = Some(value);
        } else if name == "content-disposition" {
            if content_disposition.is_some() {
                return Err(OutboundMailError::InvalidPayload(
                    "format-patch envelope contains duplicate Content-Disposition header"
                        .to_owned(),
                ));
            }
            validate_patch_content_disposition(&value)?;
            content_disposition = Some(value);
        }
    }

    Ok(FormatPatchEnvelope {
        from,
        date,
        body: body_after_blank.to_owned(),
        stripped: true,
    })
}

fn validate_patch_content_type(raw: &str) -> Result<(), OutboundMailError> {
    if has_header_control_chars(raw) {
        return Err(OutboundMailError::InvalidPayload(
            "format-patch Content-Type contains control characters or line separators".to_owned(),
        ));
    }
    let mut parts = raw.split(';');
    let media_type = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    if media_type != "text/plain" {
        return Err(OutboundMailError::InvalidPayload(format!(
            "unsupported format-patch Content-Type `{media_type}` (expected `text/plain`)"
        )));
    }
    for param in parts {
        let trimmed = param.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            return Err(OutboundMailError::InvalidPayload(format!(
                "malformed format-patch Content-Type parameter `{trimmed}`"
            )));
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or_else(|| raw_val.trim())
            .trim()
            .to_ascii_lowercase();
        if key == "boundary" {
            return Err(OutboundMailError::InvalidPayload(
                "multipart format-patch `boundary` parameter is not supported".to_owned(),
            ));
        }
        if key == "charset" && !matches!(val.as_str(), "utf-8" | "us-ascii") {
            return Err(OutboundMailError::InvalidPayload(format!(
                "unsupported format-patch charset `{val}` (expected `utf-8` or `us-ascii`)"
            )));
        }
    }
    Ok(())
}

fn validate_patch_transfer_encoding(raw: &str) -> Result<(), OutboundMailError> {
    if has_header_control_chars(raw) {
        return Err(OutboundMailError::InvalidPayload(
            "format-patch Content-Transfer-Encoding contains control characters or line separators"
                .to_owned(),
        ));
    }
    let encoding = raw.trim().to_ascii_lowercase();
    if !matches!(encoding.as_str(), "7bit" | "8bit") {
        return Err(OutboundMailError::InvalidPayload(format!(
            "unsupported format-patch Content-Transfer-Encoding `{encoding}` (expected `7bit` or `8bit`)"
        )));
    }
    Ok(())
}

fn validate_patch_content_disposition(raw: &str) -> Result<(), OutboundMailError> {
    if has_header_control_chars(raw) {
        return Err(OutboundMailError::InvalidPayload(
            "format-patch Content-Disposition contains control characters or line separators"
                .to_owned(),
        ));
    }
    let disposition = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if disposition != "inline" {
        return Err(OutboundMailError::InvalidPayload(format!(
            "unsupported format-patch Content-Disposition `{disposition}` (expected `inline`)"
        )));
    }
    Ok(())
}

fn is_mbox_from_separator(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("From ") else {
        return false;
    };
    let oid = rest.split(' ').next().unwrap_or("");
    oid.len() >= 40 && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_envelope_headers(header_block: &str) -> Result<Vec<(String, String)>, OutboundMailError> {
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in header_block.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            let Some((_, value)) = headers.last_mut() else {
                return Err(OutboundMailError::MessageFormatting(
                    "format-patch envelope starts with unexpected continuation line".to_owned(),
                ));
            };
            let cont = line.trim_start_matches([' ', '\t']);
            if !cont.is_empty() {
                if !value.is_empty() {
                    value.push(' ');
                }
                value.push_str(cont);
            }
            continue;
        }
        let Some((raw_name, raw_value)) = line.split_once(':') else {
            return Err(OutboundMailError::MessageFormatting(
                "format-patch envelope contains malformed header line".to_owned(),
            ));
        };
        if !is_valid_rfc2822_header_name(raw_name) {
            return Err(OutboundMailError::MessageFormatting(format!(
                "format-patch envelope contains invalid header name `{raw_name}`"
            )));
        }
        headers.push((
            raw_name.to_ascii_lowercase(),
            raw_value.trim_start_matches([' ', '\t']).to_owned(),
        ));
    }
    Ok(headers)
}

fn is_valid_rfc2822_header_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic() && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Splits leading in-body `From:`/`Date:`/`Subject:` headers (case-insensitive,
/// allowing RFC 5322 folded continuations) and returns extracted `(from, date)`
/// alongside the exact untouched remaining body slice (preserving `\r` bytes in
/// diff lines).
pub(crate) fn split_in_body_author_date(
    body: &str,
) -> Option<(Option<String>, Option<String>, &str)> {
    let existing = parse_leading_in_body_headers(body)?;
    let mut from: Option<String> = None;
    let mut date: Option<String> = None;
    let mut current: Option<&str> = None;
    for segment in existing.existing_block.split_inclusive('\n') {
        let line = segment.trim_end_matches('\n');
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with(' ') || line.starts_with('\t') {
            let cont = line.trim_start_matches([' ', '\t']);
            if !cont.is_empty() {
                let target = match current {
                    Some("from") => from.as_mut(),
                    Some("date") => date.as_mut(),
                    _ => None,
                };
                if let Some(val) = target {
                    if !val.is_empty() {
                        val.push(' ');
                    }
                    val.push_str(cont);
                }
            }
            continue;
        }
        let (raw_name, raw_val) = line.split_once(':')?;
        match raw_name.to_ascii_lowercase().as_str() {
            "from" => {
                if from.is_some() {
                    return None;
                }
                from = Some(raw_val.trim().to_owned());
                current = Some("from");
            }
            "date" => {
                if date.is_some() {
                    return None;
                }
                date = Some(raw_val.trim().to_owned());
                current = Some("date");
            }
            "subject" => {
                current = Some("subject");
            }
            _ => return None,
        }
    }
    if from.is_none() && date.is_none() {
        return None;
    }
    Some((from, date, existing.remainder))
}

struct LeadingInBodyHeaders<'a> {
    existing_block: &'a str,
    remainder: &'a str,
    has_from: bool,
    has_date: bool,
}

/// Parses a contiguous leading in-body `From:`/`Date:`/`Subject:` header block
/// matching `git mailinfo` rules (skipping leading blank lines and keeping
/// folded continuation lines intact).
fn parse_leading_in_body_headers(body: &str) -> Option<LeadingInBodyHeaders<'_>> {
    let mut offset = 0usize;
    for segment in body.split_inclusive('\n') {
        let line = segment.trim_end_matches('\n');
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() {
            offset += segment.len();
        } else {
            break;
        }
    }

    let start = offset;
    let mut header_end = start;
    let mut rest_start = start;
    let mut in_header = false;
    let mut has_from = false;
    let mut has_date = false;

    for segment in body[start..].split_inclusive('\n') {
        let line = segment.trim_end_matches('\n');
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            if in_header {
                rest_start = offset + segment.len();
            }
            break;
        }
        if in_header && (line.starts_with(' ') || line.starts_with('\t')) {
            offset += segment.len();
            header_end = offset;
            rest_start = offset;
            continue;
        }
        let Some((raw_name, _)) = line.split_once(':') else {
            break;
        };
        match raw_name.to_ascii_lowercase().as_str() {
            "from" => {
                in_header = true;
                has_from = true;
            }
            "date" => {
                in_header = true;
                has_date = true;
            }
            "subject" => {
                in_header = true;
            }
            _ => break,
        }
        offset += segment.len();
        header_end = offset;
        rest_start = offset;
    }

    if !in_header {
        return None;
    }

    Some(LeadingInBodyHeaders {
        existing_block: &body[start..header_end],
        remainder: &body[rest_start..],
        has_from,
        has_date,
    })
}

fn prepend_in_body_headers(envelope: &FormatPatchEnvelope, body: String) -> String {
    if envelope.from.is_none() && envelope.date.is_none() {
        return body;
    }

    if let Some(existing) = parse_leading_in_body_headers(&body) {
        let add_from = (!existing.has_from)
            .then_some(envelope.from.as_deref())
            .flatten();
        let add_date = (!existing.has_date)
            .then_some(envelope.date.as_deref())
            .flatten();
        if add_from.is_none() && add_date.is_none() {
            return body;
        }
        let mut out = String::with_capacity(body.len() + 128);
        out.push_str(existing.existing_block);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if let Some(from) = add_from {
            out.push_str("From: ");
            out.push_str(from);
            out.push('\n');
        }
        if let Some(date) = add_date {
            out.push_str("Date: ");
            out.push_str(date);
            out.push('\n');
        }
        if !existing.remainder.is_empty() {
            out.push('\n');
            out.push_str(existing.remainder);
        }
        return out;
    }

    let mut out = String::with_capacity(body.len() + 128);
    if let Some(ref from) = envelope.from {
        out.push_str("From: ");
        out.push_str(from);
        out.push('\n');
    }
    if let Some(ref date) = envelope.date {
        out.push_str("Date: ");
        out.push_str(date);
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&body);
    out
}

/// Formatted RFC 2822 plain-text message ready for delivery via `git send-email`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedMessage {
    pub sequence_index: u32,
    pub label: String,
    pub message_id: String,
    pub subject: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub raw_eml: String,
}

impl PreparedMessage {
    /// Combined ordered recipient list (`To` followed by `Cc`) for ledger display.
    pub fn all_recipients(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.to.len() + self.cc.len());
        out.extend(self.to.iter().cloned());
        out.extend(self.cc.iter().cloned());
        out
    }
}

/// Private `0700` temporary directory holding `0600` `.eml` files cleaned up on drop.
pub struct PrivateMessageDir {
    dir: TempDir,
    paths: Vec<PathBuf>,
}

impl PrivateMessageDir {
    /// Creates a private temp dir (`0700` on Unix) and writes every prepared
    /// message into a newly created `0600` file.
    pub fn write_messages(messages: &[PreparedMessage]) -> Result<Self, OutboundMailError> {
        let dir = tempfile::Builder::new().prefix("coranto-mail-").tempdir()?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
        }

        let mut paths = Vec::with_capacity(messages.len());
        for msg in messages {
            let file_path = dir.path().join(format!("{:04}.eml", msg.sequence_index));
            write_private_file(&file_path, msg.raw_eml.as_bytes())?;
            paths.push(file_path);
        }

        Ok(Self { dir, paths })
    }

    pub fn dir_path(&self) -> &Path {
        self.dir.path()
    }

    pub fn file_paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), OutboundMailError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

/// Computes the canonical cover-letter `(subject, body)` pair shared between
/// formatting and `resume_unsent_payload` positional integrity checks.
pub(crate) fn derive_cover_letter_subject_and_body<'a>(
    cover: &'a str,
    target_revision: Option<&str>,
    total_patches: u32,
) -> (String, &'a str) {
    match split_optional_cover_subject(cover) {
        Some((subj, rest)) => (subj.trim().to_owned(), rest),
        None => {
            let rev_prefix = target_revision
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|rev| format!("{rev} "))
                .unwrap_or_default();
            (
                format!("[PATCH {rev_prefix}0/{total_patches}] Cover letter"),
                cover,
            )
        }
    }
}

/// Rejects CRLF/control characters, Unicode line separators, and leading-dash
/// CLI flag injection across every header, subject, Message-ID, and recipient.
pub fn validate_no_flag_or_header_injection(
    payload: &OutboundPayloadDto,
) -> Result<(), OutboundMailError> {
    match payload {
        OutboundPayloadDto::MailingListReply {
            subject,
            in_reply_to,
            references,
            to,
            cc,
            trailers,
            ..
        } => {
            reject_header_control_chars_or_empty("subject", subject)?;
            if let Some(mid) = in_reply_to {
                reject_message_id_value("in_reply_to", mid)?;
            }
            for (idx, mid) in references.iter().enumerate() {
                reject_message_id_value(&format!("references[{idx}]"), mid)?;
            }
            validate_recipient_list("to", to)?;
            validate_recipient_list("cc", cc)?;
            validate_trailer_values(trailers)?;
            Ok(())
        }
        OutboundPayloadDto::MailingListSeries {
            cover_letter,
            patches,
            to,
            cc,
            trailers,
            in_reply_to,
            references,
            ..
        } => {
            if let Some(mid) = in_reply_to {
                reject_message_id_value("in_reply_to", mid)?;
            }
            for (idx, mid) in references.iter().enumerate() {
                reject_message_id_value(&format!("references[{idx}]"), mid)?;
            }
            if let Some(cover) = cover_letter {
                if let Some((subj, _)) = split_optional_cover_subject(cover) {
                    reject_header_control_chars_or_empty("cover_letter.subject", subj)?;
                }
            }
            for (idx, patch) in patches.iter().enumerate() {
                reject_header_control_chars_or_empty(
                    &format!("patches[{idx}].subject"),
                    &patch.subject,
                )?;
                let _ = parse_format_patch_envelope(&patch.body)?;
            }
            validate_recipient_list("to", to)?;
            validate_recipient_list("cc", cc)?;
            validate_trailer_values(trailers)?;
            Ok(())
        }
        other => Err(OutboundMailError::UnsupportedActionKind(
            other.action_kind(),
        )),
    }
}

/// Formats a validated mailing list reply or series payload into ordered
/// RFC 2822 plain-text messages ready for sequential delivery.
pub fn format_mailing_list_messages(
    payload: &OutboundPayloadDto,
    delivery_id: &str,
) -> Result<Vec<PreparedMessage>, OutboundMailError> {
    validate_no_flag_or_header_injection(payload)?;

    match payload {
        OutboundPayloadDto::MailingListReply {
            subject,
            in_reply_to,
            references,
            to,
            cc,
            body_72col,
            trailers,
            ..
        } => {
            let clean_subject = subject.trim().to_owned();
            let clean_to = normalize_recipients(to);
            let clean_cc = normalize_recipients(cc);
            let clean_in_reply_to = in_reply_to.as_deref().map(normalize_message_id);
            let mut clean_refs: Vec<String> =
                references.iter().map(|r| normalize_message_id(r)).collect();
            if clean_refs.is_empty() {
                if let Some(irt) = &clean_in_reply_to {
                    clean_refs.push(irt.clone());
                }
            }
            let message_id = make_message_id(delivery_id, 0);
            let body = append_trailers_plain(body_72col, trailers);

            let raw_eml = render_rfc2822_message(
                &message_id,
                &clean_to,
                &clean_cc,
                &clean_subject,
                clean_in_reply_to.as_deref(),
                &clean_refs,
                &body,
            )?;

            Ok(vec![PreparedMessage {
                sequence_index: 0,
                label: "reply".to_owned(),
                message_id,
                subject: clean_subject,
                to: clean_to,
                cc: clean_cc,
                in_reply_to: clean_in_reply_to,
                references: clean_refs,
                raw_eml,
            }])
        }
        OutboundPayloadDto::MailingListSeries {
            cover_letter,
            patches,
            to,
            cc,
            trailers,
            target_revision,
            total_patches,
            in_reply_to,
            references,
            ..
        } => {
            let inferred_total = u32::try_from(patches.len()).map_err(|_| {
                OutboundMailError::MessageFormatting("too many patches in series".to_owned())
            })?;
            let series_total = total_patches.unwrap_or(inferred_total);
            if series_total == 0 {
                return Err(OutboundMailError::MessageFormatting(
                    "mailing list series must contain at least one patch".to_owned(),
                ));
            }
            let allow_cover_only = cover_letter.is_some() && total_patches.is_some();
            if patches.is_empty() && !allow_cover_only {
                return Err(OutboundMailError::MessageFormatting(
                    "mailing list series must contain at least one patch".to_owned(),
                ));
            }
            if usize::try_from(series_total)
                .ok()
                .is_some_and(|t| t < patches.len())
            {
                return Err(OutboundMailError::MessageFormatting(
                    "total_patches must be >= patches.len()".to_owned(),
                ));
            }

            let clean_to = normalize_recipients(to);
            let clean_cc = normalize_recipients(cc);
            let carried_in_reply_to = in_reply_to.as_deref().map(normalize_message_id);
            let mut carried_refs: Vec<String> =
                references.iter().map(|r| normalize_message_id(r)).collect();
            if carried_refs.is_empty() {
                if let Some(irt) = &carried_in_reply_to {
                    carried_refs.push(irt.clone());
                }
            }

            let mut out = Vec::with_capacity(patches.len() + usize::from(cover_letter.is_some()));
            let mut seq: u32 = 0;
            let mut cover_message_id: Option<String> = None;

            if let Some(cover) = cover_letter {
                let (subject, body_raw) = derive_cover_letter_subject_and_body(
                    cover,
                    target_revision.as_deref(),
                    series_total,
                );
                reject_header_control_chars_or_empty("cover_letter.subject", &subject)?;
                let message_id = make_message_id(delivery_id, seq);
                let body = append_trailers_plain(body_raw, trailers);
                let raw_eml = render_rfc2822_message(
                    &message_id,
                    &clean_to,
                    &clean_cc,
                    &subject,
                    carried_in_reply_to.as_deref(),
                    &carried_refs,
                    &body,
                )?;
                cover_message_id = Some(message_id.clone());
                out.push(PreparedMessage {
                    sequence_index: seq,
                    label: format!("[0/{series_total}]"),
                    message_id,
                    subject,
                    to: clean_to.clone(),
                    cc: clean_cc.clone(),
                    in_reply_to: carried_in_reply_to.clone(),
                    references: carried_refs.clone(),
                    raw_eml,
                });
                seq = seq.checked_add(1).ok_or_else(|| {
                    OutboundMailError::MessageFormatting("series sequence overflow".to_owned())
                })?;
            }

            let patch_in_reply_to = cover_message_id
                .as_deref()
                .or(carried_in_reply_to.as_deref());
            let patch_refs: Vec<String> = if let Some(cover_mid) = &cover_message_id {
                let mut r = carried_refs.clone();
                if !r.contains(cover_mid) {
                    r.push(cover_mid.clone());
                }
                r
            } else {
                carried_refs.clone()
            };

            for patch in patches {
                let subject = patch.subject.trim().to_owned();
                let message_id = make_message_id(delivery_id, seq);
                let envelope = parse_format_patch_envelope(&patch.body)?;
                let body_with_trailers = insert_trailers_patch(&envelope.body, trailers);
                let body = prepend_in_body_headers(&envelope, body_with_trailers);
                let raw_eml = render_rfc2822_message(
                    &message_id,
                    &clean_to,
                    &clean_cc,
                    &subject,
                    patch_in_reply_to,
                    &patch_refs,
                    &body,
                )?;
                out.push(PreparedMessage {
                    sequence_index: seq,
                    label: format!("[{}/{}]", patch.index, series_total),
                    message_id,
                    subject,
                    to: clean_to.clone(),
                    cc: clean_cc.clone(),
                    in_reply_to: patch_in_reply_to.map(str::to_owned),
                    references: patch_refs.clone(),
                    raw_eml,
                });
                seq = seq.checked_add(1).ok_or_else(|| {
                    OutboundMailError::MessageFormatting("series sequence overflow".to_owned())
                })?;
            }

            Ok(out)
        }
        other => Err(OutboundMailError::UnsupportedActionKind(
            other.action_kind(),
        )),
    }
}

pub fn ensure_mailing_list_action(
    payload: &OutboundPayloadDto,
) -> Result<OutboundActionKind, OutboundMailError> {
    let kind = payload.action_kind();
    match kind {
        OutboundActionKind::MailingListReply | OutboundActionKind::MailingListSeries => Ok(kind),
        other => Err(OutboundMailError::UnsupportedActionKind(other)),
    }
}

/// Validates that an `.eml`-only header value is non-empty and free of CR, LF,
/// NUL, control characters, and Unicode line separators. Leading `-` is allowed
/// because these values are written into `.eml` files, never passed as CLI flags.
fn reject_header_control_chars_or_empty(field: &str, value: &str) -> Result<(), OutboundMailError> {
    if has_header_control_chars(value) {
        return Err(OutboundMailError::FlagInjection {
            field: field.to_owned(),
            reason: "value contains CR, LF, NUL, control chars, or Unicode line separators"
                .to_owned(),
        });
    }
    if value.trim().is_empty() {
        return Err(OutboundMailError::FlagInjection {
            field: field.to_owned(),
            reason: "header value must not be empty".to_owned(),
        });
    }
    Ok(())
}

/// Validates a value that may be passed as a CLI argument or envelope address:
/// rejects control characters, empty values, and leading `-` option injection.
fn reject_cli_safe_value(field: &str, value: &str) -> Result<(), OutboundMailError> {
    reject_header_control_chars_or_empty(field, value)?;
    if value.trim().starts_with('-') {
        return Err(OutboundMailError::FlagInjection {
            field: field.to_owned(),
            reason: "value must not start with `-`".to_owned(),
        });
    }
    Ok(())
}

fn reject_message_id_value(field: &str, value: &str) -> Result<(), OutboundMailError> {
    reject_cli_safe_value(field, value)?;
    let trimmed = value.trim();
    if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(OutboundMailError::FlagInjection {
            field: field.to_owned(),
            reason: "Message-ID must not contain whitespace".to_owned(),
        });
    }
    let inner = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed);
    if inner.starts_with('-') || inner.is_empty() {
        return Err(OutboundMailError::FlagInjection {
            field: field.to_owned(),
            reason: "Message-ID must not start with `-` or be empty".to_owned(),
        });
    }
    Ok(())
}

fn validate_recipient_list(field: &str, recipients: &[String]) -> Result<(), OutboundMailError> {
    for (idx, addr) in recipients.iter().enumerate() {
        let entry_field = format!("{field}[{idx}]");
        reject_cli_safe_value(&entry_field, addr)?;
        let trimmed = addr.trim();
        let addr_spec = extract_addr_spec(trimmed);
        if addr_spec.is_empty()
            || addr_spec.starts_with('-')
            || addr_spec.bytes().any(|b| b.is_ascii_whitespace())
        {
            return Err(OutboundMailError::FlagInjection {
                field: entry_field,
                reason: "recipient email address must not start with `-` or contain whitespace"
                    .to_owned(),
            });
        }
    }
    Ok(())
}

fn validate_trailer_values(trailers: &[MailTrailer]) -> Result<(), OutboundMailError> {
    for (idx, trailer) in trailers.iter().enumerate() {
        reject_header_control_chars_or_empty(&format!("trailers[{idx}].key"), &trailer.key)?;
        reject_header_control_chars_or_empty(&format!("trailers[{idx}].value"), &trailer.value)?;
    }
    Ok(())
}

fn extract_addr_spec(trimmed: &str) -> &str {
    if let (Some(start), Some(end)) = (trimmed.find('<'), trimmed.rfind('>')) {
        if start < end {
            return trimmed[start + 1..end].trim();
        }
    }
    trimmed
}

fn normalize_recipients(recipients: &[String]) -> Vec<String> {
    recipients.iter().map(|s| s.trim().to_owned()).collect()
}

pub(crate) fn normalize_message_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('<') && trimmed.ends_with('>') {
        trimmed.to_owned()
    } else {
        format!("<{trimmed}>")
    }
}

fn make_message_id(delivery_id: &str, sequence_index: u32) -> String {
    let safe_id: String = delivery_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("<{safe_id}.{sequence_index}@{DEFAULT_MESSAGE_ID_DOMAIN}>")
}

fn ensure_rfc5322_line_len(line: &str, header_name: &str) -> Result<(), OutboundMailError> {
    if line.len() > RFC5322_MAX_HEADER_LINE_BYTES {
        return Err(OutboundMailError::MessageFormatting(format!(
            "`{header_name}` header line is {} bytes (exceeds RFC 5322 {RFC5322_MAX_HEADER_LINE_BYTES}-byte limit)",
            line.len()
        )));
    }
    Ok(())
}

/// Folds a structured multi-item header (such as `To`, `Cc`, or `References`)
/// according to RFC 5322 §2.2.3 using `\n ` continuation lines so lines stay
/// near [`RFC5322_FOLD_TARGET_BYTES`] and never exceed [`RFC5322_MAX_HEADER_LINE_BYTES`].
fn fold_header_items(
    header_name: &str,
    items: &[String],
    item_separator: &str,
) -> Result<String, OutboundMailError> {
    let mut out = String::new();
    let mut current_line = format!("{header_name}: ");

    for (idx, item) in items.iter().enumerate() {
        let is_first = idx == 0;
        let inline_sep = if is_first {
            ""
        } else if item_separator.is_empty() {
            " "
        } else {
            ", "
        };

        if is_first {
            current_line.push_str(item);
            ensure_rfc5322_line_len(&current_line, header_name)?;
        } else if current_line.len() + inline_sep.len() + item.len() <= RFC5322_FOLD_TARGET_BYTES {
            current_line.push_str(inline_sep);
            current_line.push_str(item);
        } else {
            if !item_separator.is_empty() {
                current_line.push_str(item_separator);
            }
            ensure_rfc5322_line_len(&current_line, header_name)?;
            out.push_str(&current_line);
            out.push('\n');
            current_line = format!(" {item}");
            ensure_rfc5322_line_len(&current_line, header_name)?;
        }
    }

    ensure_rfc5322_line_len(&current_line, header_name)?;
    out.push_str(&current_line);
    Ok(out)
}

fn render_rfc2822_message(
    message_id: &str,
    to: &[String],
    cc: &[String],
    subject: &str,
    in_reply_to: Option<&str>,
    references: &[String],
    body: &str,
) -> Result<String, OutboundMailError> {
    let mid_line = format!("Message-ID: {message_id}");
    ensure_rfc5322_line_len(&mid_line, "Message-ID")?;
    let to_line = fold_header_items("To", to, ",")?;
    let cc_line = if cc.is_empty() {
        None
    } else {
        Some(fold_header_items("Cc", cc, ",")?)
    };
    let subj_line = format!("Subject: {subject}");
    ensure_rfc5322_line_len(&subj_line, "Subject")?;
    let irt_line = in_reply_to.map(|irt| format!("In-Reply-To: {irt}"));
    if let Some(ref line) = irt_line {
        ensure_rfc5322_line_len(line, "In-Reply-To")?;
    }
    let refs_line = if references.is_empty() {
        None
    } else {
        Some(fold_header_items("References", references, "")?)
    };

    let mut eml = String::new();
    eml.push_str(&mid_line);
    eml.push('\n');
    eml.push_str(&to_line);
    eml.push('\n');
    if let Some(line) = cc_line {
        eml.push_str(&line);
        eml.push('\n');
    }
    eml.push_str(&subj_line);
    eml.push('\n');
    if let Some(line) = irt_line {
        eml.push_str(&line);
        eml.push('\n');
    }
    if let Some(line) = refs_line {
        eml.push_str(&line);
        eml.push('\n');
    }
    eml.push_str("MIME-Version: 1.0\n");
    eml.push_str("Content-Type: text/plain; charset=UTF-8\n");
    eml.push_str("Content-Transfer-Encoding: 8bit\n");
    eml.push('\n');
    eml.push_str(body);
    if !eml.ends_with('\n') {
        eml.push('\n');
    }
    Ok(eml)
}

fn trailer_line(t: &MailTrailer) -> String {
    format!("{}: {}", t.key.trim(), t.value.trim())
}

fn missing_trailers(body_before_diff: &str, trailers: &[MailTrailer]) -> Vec<String> {
    trailers
        .iter()
        .map(trailer_line)
        .filter(|line| {
            !body_before_diff
                .lines()
                .any(|existing| existing.trim_end() == line.as_str())
        })
        .collect()
}

fn append_trailers_plain(raw_body: &str, trailers: &[MailTrailer]) -> String {
    let normalized = raw_body.replace("\r\n", "\n");
    let mut body = normalized.trim_end_matches('\n').to_owned();
    let to_add = missing_trailers(&body, trailers);
    if !to_add.is_empty() {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&to_add.join("\n"));
    }
    if !body.is_empty() {
        body.push('\n');
    }
    body
}

fn insert_trailers_patch(raw_body: &str, trailers: &[MailTrailer]) -> String {
    if trailers.is_empty() {
        let mut out = raw_body.to_owned();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }

    // Locate patch diff boundary (`---` or `diff --git `) by byte offset on
    // raw bytes so trailers stay in the commit message block and the entire
    // diff section (including CRLF bytes in patch contents) stays untouched.
    let mut split_at: Option<usize> = None;
    let mut offset = 0usize;
    for segment in raw_body.split_inclusive('\n') {
        let line = segment.trim_end_matches('\n');
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line == "---" || line.starts_with("diff --git ") {
            split_at = Some(offset);
            break;
        }
        offset += segment.len();
    }
    if split_at.is_none() {
        let tail = raw_body[offset..]
            .strip_suffix('\r')
            .unwrap_or(&raw_body[offset..]);
        if tail == "---" || tail.starts_with("diff --git ") {
            split_at = Some(offset);
        }
    }

    let Some(idx) = split_at else {
        return append_trailers_preserve_cr(raw_body, trailers);
    };

    let (head, tail) = raw_body.split_at(idx);
    let mut out = append_trailers_preserve_cr(head, trailers);
    out.push_str(tail);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn append_trailers_preserve_cr(raw_head: &str, trailers: &[MailTrailer]) -> String {
    let mut body = raw_head.trim_end_matches('\n').to_owned();
    let to_add = missing_trailers(&body, trailers);
    if !to_add.is_empty() {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&to_add.join("\n"));
    }
    if !body.is_empty() {
        body.push('\n');
    }
    body
}
