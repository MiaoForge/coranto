use std::collections::HashSet;

use coranto_core::{FileLineRef, MailTrailer};
use coranto_db::sha256_bytes_hex;
use mail_parser::{Address, HeaderName, HeaderValue, Message, MessageParser};
use serde::{Deserialize, Serialize};

use crate::error::MailError;
use crate::file_refs::extract_file_line_refs;

const KNOWN_TRAILER_KEYS: &[&str] = &[
    "Signed-off-by",
    "Reviewed-by",
    "Acked-by",
    "Tested-by",
    "Reported-by",
    "Suggested-by",
    "Co-developed-by",
    "Fixes",
    "Link",
    "Closes",
    "Cc",
];

const WEEKDAYS: &[&[u8]] = &[b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat", b"Sun"];

/// Parsed patch-series and version metadata derived from a message's `Subject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesInfo {
    pub is_reply: bool,
    pub has_patch_tag: bool,
    pub version: u32,
    pub patch_index: Option<u32>,
    pub patch_total: Option<u32>,
    pub is_cover_letter: bool,
    pub base_subject: String,
    pub series_key: String,
}

/// Structured representation of a parsed mailing list message ready for
/// thread reconstruction and transactional persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMessage {
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from_name: String,
    pub from_addr: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub sent_at: i64,
    pub body_text: String,
    pub quoted_lines: Vec<String>,
    pub trailers: Vec<MailTrailer>,
    pub has_diff_hunk: bool,
    pub series: SeriesInfo,
    pub file_line_refs: Vec<FileLineRef>,
    pub raw_headers_json: String,
}

#[derive(Debug, Serialize)]
struct StoredMailMetadata<'a> {
    message_id: &'a str,
    in_reply_to: Option<&'a str>,
    references: &'a [String],
    subject: &'a str,
    sent_at: i64,
    is_reply: bool,
    has_patch_tag: bool,
    is_cover_letter: bool,
    has_diff_hunk: bool,
    series_key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    series_external_id: Option<&'a str>,
    trailers: &'a [MailTrailer],
    file_line_refs: &'a [FileLineRef],
}

/// Splits an mbox/mboxrd byte stream at the **raw byte level** (preserving 8bit
/// MIME charsets such as `iso-8859-1` prior to `mail-parser` decoding), unescapes
/// mboxrd `>+From ` lines, and parses every message.
pub fn parse_mbox(bytes: &[u8]) -> Result<Vec<ParsedMessage>, MailError> {
    let raw_messages = split_mboxrd_bytes(bytes);
    let mut parsed = Vec::with_capacity(raw_messages.len());
    for raw in raw_messages {
        if raw.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        parsed.push(parse_eml(&raw)?);
    }
    Ok(parsed)
}

/// Parses a single `.eml` RFC 5322 message from raw bytes.
pub fn parse_eml(bytes: &[u8]) -> Result<ParsedMessage, MailError> {
    let parser = MessageParser::default();
    let msg = parser
        .parse(bytes)
        .ok_or_else(|| MailError::Parse("failed to parse RFC 5322 message".to_owned()))?;
    build_parsed_message(&msg, bytes)
}

/// Splits UTF-8 mboxrd text into individual unescaped message strings.
pub fn split_mboxrd(input: &str) -> Vec<String> {
    split_mboxrd_bytes(input.as_bytes())
        .into_iter()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect()
}

/// Splits raw mbox/mboxrd bytes on authentic `From <sender> <date>` envelope
/// lines and strips exactly one leading `>` from every `>+From ` body line.
pub fn split_mboxrd_bytes(input: &[u8]) -> Vec<Vec<u8>> {
    let mut messages = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut seen_any_envelope = false;

    for raw_line in input.split_inclusive(|&b| b == b'\n') {
        let had_crlf = raw_line.ends_with(b"\r\n");
        let line_no_nl = raw_line
            .strip_suffix(b"\n")
            .unwrap_or(raw_line)
            .strip_suffix(b"\r")
            .unwrap_or_else(|| raw_line.strip_suffix(b"\n").unwrap_or(raw_line));

        if is_mbox_envelope_line(line_no_nl) {
            if !current.iter().all(|b| b.is_ascii_whitespace()) {
                trim_trailing_blank_lines(&mut current);
                if !current.is_empty() {
                    messages.push(std::mem::take(&mut current));
                }
            } else {
                current.clear();
            }
            seen_any_envelope = true;
            continue;
        }

        // Skip leading blank lines before the first envelope.
        if !seen_any_envelope
            && current.is_empty()
            && line_no_nl.iter().all(|b| b.is_ascii_whitespace())
        {
            continue;
        }

        let unescaped = unescape_mboxrd_from_bytes(line_no_nl);
        current.extend_from_slice(unescaped);
        if had_crlf {
            current.extend_from_slice(b"\r\n");
        } else if raw_line.ends_with(b"\n") {
            current.push(b'\n');
        }
    }

    trim_trailing_blank_lines(&mut current);
    if !current.is_empty() && !current.iter().all(|b| b.is_ascii_whitespace()) {
        messages.push(current);
    }
    messages
}

/// Detects genuine mbox envelope lines (`From <sender> <ctime/ISO-date>`) so
/// prose paragraphs starting with `"From "` after a blank line are not split,
/// while messages lacking a blank separator line are still split reliably.
fn is_mbox_envelope_line(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(b"From ") else {
        return false;
    };
    let tokens: Vec<&[u8]> = rest
        .split(|b| b.is_ascii_whitespace())
        .filter(|tok| !tok.is_empty())
        .collect();
    // Need at least `<sender> <date...>` (e.g. `From a@b Mon Dec 28 00:00:00 2026`
    // or `From a@b 2026-12-28 01:02:03 +0000`).
    if tokens.len() < 3 {
        return false;
    }
    let has_weekday = tokens[1..].iter().any(|tok| WEEKDAYS.contains(tok));
    let has_time = tokens[1..].iter().any(|tok| looks_like_hms(tok));
    let has_year = tokens[1..].iter().any(|tok| looks_like_year(tok));
    has_time && (has_weekday || has_year)
}

fn looks_like_hms(tok: &[u8]) -> bool {
    // Matches `HH:MM` or `HH:MM:SS`.
    let parts: Vec<&[u8]> = tok.split(|&b| b == b':').collect();
    if !(parts.len() == 2 || parts.len() == 3) {
        return false;
    }
    parts
        .iter()
        .all(|p| p.len() == 2 && p.iter().all(|b| b.is_ascii_digit()))
}

fn looks_like_year(tok: &[u8]) -> bool {
    // Matches `YYYY` or `YYYY-MM-DD`.
    if tok.len() == 4 && tok.iter().all(|b| b.is_ascii_digit()) {
        return tok.starts_with(b"19") || tok.starts_with(b"20");
    }
    tok.len() == 10
        && tok[4] == b'-'
        && tok[7] == b'-'
        && tok[..4].iter().all(|b| b.is_ascii_digit())
        && tok[5..7].iter().all(|b| b.is_ascii_digit())
        && tok[8..10].iter().all(|b| b.is_ascii_digit())
}

fn unescape_mboxrd_from_bytes(line: &[u8]) -> &[u8] {
    let gt_count = line.iter().take_while(|&&b| b == b'>').count();
    if gt_count > 0 && line[gt_count..].starts_with(b"From ") {
        // Strip exactly one leading `>` per mboxrd specification.
        &line[1..]
    } else {
        line
    }
}

fn trim_trailing_blank_lines(buf: &mut Vec<u8>) {
    while buf.ends_with(b"\r\n\r\n") {
        buf.truncate(buf.len() - 2);
    }
    while buf.ends_with(b"\n\n") {
        buf.pop();
    }
}

fn build_parsed_message(msg: &Message<'_>, raw_bytes: &[u8]) -> Result<ParsedMessage, MailError> {
    let subject = msg
        .subject()
        .map(collapse_whitespace)
        .unwrap_or_else(|| "(no subject)".to_owned());

    let message_id = msg
        .message_id()
        .and_then(normalize_message_id)
        .unwrap_or_else(|| {
            // Hash exact raw bytes (never lossy UTF-8) to prevent digest collisions.
            let digest = sha256_bytes_hex(raw_bytes);
            format!("missing-msgid-{}", &digest[..16])
        });

    let in_reply_to = collect_header_ids(msg.header_values(HeaderName::InReplyTo))
        .into_iter()
        .next();
    let references = dedup_preserve_order(collect_header_ids(
        msg.header_values(HeaderName::References),
    ));

    let (from_name, from_addr) = extract_primary_from(msg.from());
    let to = format_addresses_iter(msg.all_to());
    let cc = format_addresses_iter(msg.all_cc());
    let sent_at = msg.date().map(|d| d.to_timestamp()).unwrap_or(0);
    let body_text = extract_plain_body(msg);

    let quoted_lines: Vec<String> = body_text
        .lines()
        .filter(|line| line.trim_start().starts_with('>'))
        .map(str::to_owned)
        .collect();
    let trailers = extract_trailers(&body_text);
    let has_diff_hunk = detect_diff_hunk(&body_text);
    let series = parse_series_subject(&subject);
    let file_line_refs = extract_file_line_refs(&body_text);

    let series_external_id = canonical_anchor_series_external_id(&series, &from_addr);
    let metadata = StoredMailMetadata {
        message_id: &message_id,
        in_reply_to: in_reply_to.as_deref(),
        references: &references,
        subject: &subject,
        sent_at,
        is_reply: series.is_reply,
        has_patch_tag: series.has_patch_tag,
        is_cover_letter: series.is_cover_letter,
        has_diff_hunk,
        series_key: &series.series_key,
        series_external_id: series_external_id.as_deref(),
        trailers: &trailers,
        file_line_refs: &file_line_refs,
    };
    let raw_headers_json = serde_json::to_string(&metadata)?;

    Ok(ParsedMessage {
        message_id,
        in_reply_to,
        references,
        from_name,
        from_addr,
        to,
        cc,
        subject,
        sent_at,
        body_text,
        quoted_lines,
        trailers,
        has_diff_hunk,
        series,
        file_line_refs,
        raw_headers_json,
    })
}

/// Normalizes a `Message-ID` by trimming whitespace and stripping outer `<` / `>`.
pub fn normalize_message_id(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn collect_header_ids<'a>(values: impl Iterator<Item = &'a HeaderValue<'a>>) -> Vec<String> {
    let mut ids = Vec::new();
    for value in values {
        match value {
            HeaderValue::Text(text) => push_ids_from_text(text, &mut ids),
            HeaderValue::TextList(list) => {
                for item in list {
                    push_ids_from_text(item, &mut ids);
                }
            }
            _ => {}
        }
    }
    ids
}

fn push_ids_from_text(text: &str, out: &mut Vec<String>) {
    for token in text.split(|c: char| c.is_whitespace() || c == ',') {
        if let Some(id) = normalize_message_id(token) {
            out.push(id);
        }
    }
}

fn dedup_preserve_order(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    out
}

fn extract_primary_from(addr: Option<&Address<'_>>) -> (String, String) {
    let Some(first) = addr.and_then(|a| a.first()) else {
        return (String::new(), String::new());
    };
    let email = first.address().unwrap_or("").trim().to_owned();
    let name = first
        .name()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| email.clone());
    (name, email)
}

fn format_addresses_iter<'a>(addrs: impl Iterator<Item = &'a Address<'a>>) -> Vec<String> {
    let mut out = Vec::new();
    for addr in addrs {
        for entry in addr.iter() {
            let email = entry.address().unwrap_or("").trim();
            let name = entry.name().map(str::trim).unwrap_or("");
            if email.is_empty() && name.is_empty() {
                continue;
            }
            if !name.is_empty() && !email.is_empty() {
                out.push(format!("{} <{email}>", quote_display_name(name)));
            } else if !email.is_empty() {
                out.push(email.to_owned());
            } else {
                out.push(quote_display_name(name));
            }
        }
    }
    out
}

/// Quotes an RFC 5322 display name when it contains specials (commas, quotes,
/// semicolons, brackets, dots, etc.) so serialized recipient lists round-trip cleanly.
fn quote_display_name(name: &str) -> String {
    let needs_quotes = name.chars().any(|c| {
        matches!(
            c,
            ',' | ';' | ':' | '"' | '\\' | '<' | '>' | '(' | ')' | '[' | ']' | '@' | '.'
        )
    });
    if !needs_quotes {
        return name.to_owned();
    }
    let mut escaped = String::with_capacity(name.len() + 4);
    escaped.push('"');
    for ch in name.chars() {
        if ch == '"' || ch == '\\' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('"');
    escaped
}

fn extract_plain_body(msg: &Message<'_>) -> String {
    let mut parts = Vec::with_capacity(msg.text_body_count());
    for idx in 0..msg.text_body_count() {
        if let Some(body) = msg.body_text(idx) {
            if !body.is_empty() {
                parts.push(body);
            }
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() == 1 {
        return parts
            .pop()
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_default();
    }
    let mut out = String::new();
    for part in parts {
        if !out.is_empty() {
            if out.ends_with("\n\n") {
                // Already separated by a blank line.
            } else if out.ends_with('\n') {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }
        out.push_str(&part);
    }
    out
}

/// Extracts structured git/kernel trailers from non-quoted body lines before any
/// diff separator (`---` or `diff --git`).
pub fn extract_trailers(body: &str) -> Vec<MailTrailer> {
    let mut trailers = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed.starts_with("diff --git ") {
            break;
        }
        if trimmed.starts_with('>') {
            continue;
        }
        let Some((key_raw, val_raw)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key_raw.trim();
        let value = val_raw.trim();
        if value.is_empty() {
            continue;
        }
        if let Some(canonical) = KNOWN_TRAILER_KEYS
            .iter()
            .find(|known| known.eq_ignore_ascii_case(key))
        {
            trailers.push(MailTrailer {
                key: (*canonical).to_owned(),
                value: value.to_owned(),
            });
        }
    }
    trailers
}

/// Detects whether the email body contains a unified diff hunk.
pub fn detect_diff_hunk(body: &str) -> bool {
    body.lines().any(|line| {
        line.starts_with("diff --git ")
            || (line.starts_with("@@ -") && line[4..].contains(" +") && line.contains(" @@"))
    })
}

/// Parses patch-series tags such as `[PATCH]`, `[RFC PATCH v3 2/5]`,
/// `[PATCH net-next v2 0/4]`, and `Re: [PATCH v2 1/3] ...`.
pub fn parse_series_subject(raw_subject: &str) -> SeriesInfo {
    let mut rest = collapse_whitespace(raw_subject);
    let mut is_reply = false;
    let mut has_patch_tag = false;

    loop {
        let lower = rest.to_ascii_lowercase();
        if let Some(after) = strip_reply_prefix(&rest, &lower) {
            is_reply = true;
            rest = after.trim_start().to_owned();
        } else {
            break;
        }
    }

    let mut version = 1u32;
    let mut patch_index = None;
    let mut patch_total = None;

    // Scan consecutive leading `[tag]` prefixes; skip non-patch list prefixes
    // (e.g. `[Qemu-devel]`, `[linux-riscv]`, `[LKML]`) only when a patch tag
    // follows so non-patch subjects keep their leading brackets intact.
    let mut cursor = rest.as_str();
    let mut after_last_prefix = cursor;
    let mut saw_patch_tag = false;
    let mut deferred_reply = false;
    loop {
        if let Some(after_open) = cursor.strip_prefix('[') {
            let Some((tag, after_close)) = after_open.split_once(']') else {
                break;
            };
            if is_patch_tag(tag) {
                saw_patch_tag = true;
                has_patch_tag = true;
                if deferred_reply {
                    is_reply = true;
                }
                for tok in tag.split_whitespace() {
                    if let Some(v) = parse_version_token(tok) {
                        version = v;
                    } else if let Some((idx, total)) = parse_fraction_token(tok) {
                        patch_index = Some(idx);
                        patch_total = Some(total);
                    }
                }
                cursor = after_close.trim_start();
                after_last_prefix = cursor;
            } else if saw_patch_tag {
                // Preserve title brackets after a patch tag (e.g. `[PATCH] [API] rename`).
                break;
            } else {
                cursor = after_close.trim_start();
            }
        } else if !saw_patch_tag {
            let lower = cursor.to_ascii_lowercase();
            if let Some(after) = strip_reply_prefix(cursor, &lower) {
                deferred_reply = true;
                cursor = after.trim_start();
            } else {
                break;
            }
        } else {
            break;
        }
    }
    if saw_patch_tag {
        rest = after_last_prefix.to_owned();
    } else if deferred_reply {
        is_reply = true;
    }

    let base_subject = collapse_whitespace(&rest);
    let series_key = normalize_series_key(&base_subject);
    let is_cover_letter = patch_index == Some(0);

    SeriesInfo {
        is_reply,
        has_patch_tag,
        version,
        patch_index,
        patch_total,
        is_cover_letter,
        base_subject,
        series_key,
    }
}

fn strip_reply_prefix<'a>(original: &'a str, lower: &str) -> Option<&'a str> {
    for prefix in ["re:", "aw:", "fwd:"] {
        if lower.starts_with(prefix) {
            return Some(&original[prefix.len()..]);
        }
    }
    None
}

fn is_patch_tag(tag: &str) -> bool {
    tag.split_whitespace().any(|tok| {
        tok.eq_ignore_ascii_case("patch")
            || tok.eq_ignore_ascii_case("rfc")
            || tok.eq_ignore_ascii_case("resend")
            || parse_version_token(tok).is_some()
            || parse_fraction_token(tok).is_some()
    })
}

fn parse_version_token(tok: &str) -> Option<u32> {
    let digits = if let Some(rest) = tok.strip_prefix('v').or_else(|| tok.strip_prefix('V')) {
        rest
    } else if tok
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("patchv"))
    {
        &tok[6..]
    } else {
        return None;
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u32 = digits.parse().ok()?;
    if parsed == 0 {
        None
    } else {
        Some(parsed)
    }
}

fn parse_fraction_token(tok: &str) -> Option<(u32, u32)> {
    let (a, b) = tok.split_once('/')?;
    if a.is_empty()
        || b.is_empty()
        || !a.bytes().all(|c| c.is_ascii_digit())
        || !b.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let idx: u32 = a.parse().ok()?;
    let total: u32 = b.parse().ok()?;
    if total == 0 || idx > total {
        return None;
    }
    Some((idx, total))
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn normalize_series_key(base_subject: &str) -> String {
    collapse_whitespace(base_subject)
        .trim_end_matches(['.', ':', ';'])
        .to_ascii_lowercase()
}

/// Returns `true` when `series` represents a true series anchor: either a
/// cover letter (`0/N`) or a standalone single patch (no `X/Y` sub-patch index).
/// Multi-patch sub-patches (`1/N..N/N`) and replies are excluded so generic
/// sub-patch titles like `[PATCH 1/1] cleanup` never merge unrelated series.
pub fn is_series_anchor_subject(series: &SeriesInfo) -> bool {
    series.has_patch_tag
        && !series.is_reply
        && (series.is_cover_letter
            || (series.patch_index.is_none() && series.patch_total.is_none()))
}

/// Computes the canonical `series:<author>:<series_key>` external ID only for
/// true series anchors (cover letters or standalone single patches).
pub fn canonical_anchor_series_external_id(series: &SeriesInfo, from_addr: &str) -> Option<String> {
    if !is_series_anchor_subject(series) {
        return None;
    }
    canonical_series_external_id_for_parts(series, from_addr)
}

/// Computes the canonical `series:<author>:<series_key>` external ID for a
/// non-reply message with an explicit patch tag, meaningful subject, and sender email.
pub fn canonical_series_external_id_for_parts(
    series: &SeriesInfo,
    from_addr: &str,
) -> Option<String> {
    if !series.has_patch_tag || series.is_reply {
        return None;
    }
    let author = from_addr.trim().to_ascii_lowercase();
    let key = &series.series_key;
    if author.is_empty() || key.is_empty() || key == "(no subject)" {
        return None;
    }
    let raw_key = format!("{author}:{key}");
    if raw_key.len() <= 120 {
        Some(format!("series:{raw_key}"))
    } else {
        Some(format!(
            "series-sha:{}",
            &coranto_db::sha256_hex(&raw_key)[..24]
        ))
    }
}
