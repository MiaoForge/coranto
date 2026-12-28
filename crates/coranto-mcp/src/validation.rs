use coranto_core::AgentProviderChoice;

use crate::error::McpError;

/// Maximum line width for Mailing List plain-text replies.
pub const MAILING_LIST_WRAP_COLS: usize = 72;

/// Validates `provider` against the session's bound [`AgentProviderChoice`].
///
/// Rejects control chars/whitespace/empty values, forbids spoofing `"human"` or
/// another provider on single-provider sessions, and restricts `Ensemble` sessions
/// strictly to canonical known providers (`codex`, `omp`, `agy`).
pub fn validate_provider_for_binding(
    raw: &str,
    bound: AgentProviderChoice,
) -> Result<String, McpError> {
    if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(McpError::InvalidArgument {
            field: "provider",
            reason: "provider must be a canonical lowercase provider id without whitespace or control chars".to_owned(),
        });
    }
    let allowed = match bound {
        AgentProviderChoice::Codex => raw == "codex",
        AgentProviderChoice::Omp => raw == "omp",
        AgentProviderChoice::Agy => raw == "agy",
        AgentProviderChoice::Ensemble => matches!(raw, "codex" | "omp" | "agy"),
    };
    if !allowed {
        return Err(McpError::InvalidArgument {
            field: "provider",
            reason: format!(
                "provider `{raw}` is not allowed for bound session `{}`",
                bound.as_str()
            ),
        });
    }
    Ok(raw.to_owned())
}

/// Invisible Unicode format characters stripped before scanning for trailers so
/// zero-width spaces or bidi controls cannot disguise `Signed-off-by:` / `Tested-by:`.
fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

/// Validates a repository-relative file path supplied by an agent tool call.
///
/// Rejects empty paths, NUL bytes, control characters, backslashes, absolute
/// paths, Windows drive prefixes, `.` alone, and `..` traversal components.
pub fn validate_relative_path(raw: &str) -> Result<String, McpError> {
    if raw.trim().is_empty() {
        return Err(McpError::InvalidArgument {
            field: "file_path",
            reason: "file_path must not be empty".to_owned(),
        });
    }
    if raw.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err(McpError::InvalidArgument {
            field: "file_path",
            reason: "file_path must not contain NUL or control bytes".to_owned(),
        });
    }
    if raw.starts_with('/') || raw.contains('\\') {
        return Err(McpError::InvalidArgument {
            field: "file_path",
            reason: "file_path must be a clean POSIX repository-relative path".to_owned(),
        });
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(McpError::InvalidArgument {
            field: "file_path",
            reason: "file_path must not include a drive prefix".to_owned(),
        });
    }

    let mut clean_segments = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() {
            return Err(McpError::InvalidArgument {
                field: "file_path",
                reason: "file_path must not contain empty path segments".to_owned(),
            });
        }
        if seg == ".." {
            return Err(McpError::InvalidArgument {
                field: "file_path",
                reason: "file_path must not contain `..` traversal segments".to_owned(),
            });
        }
        if seg == "." {
            continue;
        }
        clean_segments.push(seg);
    }

    if clean_segments.is_empty() {
        return Err(McpError::InvalidArgument {
            field: "file_path",
            reason: "file_path must point to a file".to_owned(),
        });
    }

    Ok(clean_segments.join("/"))
}

/// Validates a 1-based inclusive line range.
pub fn validate_line_range(line_start: u32, line_end: u32) -> Result<(), McpError> {
    if line_start < 1 {
        return Err(McpError::InvalidArgument {
            field: "line_start",
            reason: "line_start must be >= 1".to_owned(),
        });
    }
    if line_end < line_start {
        return Err(McpError::InvalidArgument {
            field: "line_end",
            reason: format!("line_end ({line_end}) must be >= line_start ({line_start})"),
        });
    }
    Ok(())
}

/// Validates a required non-empty string argument and rejects NUL bytes.
pub fn validate_non_empty(field: &'static str, value: &str) -> Result<String, McpError> {
    if value.trim().is_empty() {
        return Err(McpError::InvalidArgument {
            field,
            reason: format!("{field} must not be empty"),
        });
    }
    if value.contains('\0') {
        return Err(McpError::InvalidArgument {
            field,
            reason: format!("{field} must not contain NUL bytes"),
        });
    }
    Ok(value.to_owned())
}

/// Returns the forbidden trailer key if `raw_line` introduces `Signed-off-by:`
/// or `Tested-by:` outside of a quoted `>` line.
fn forbidden_trailer_in_line(raw_line: &str) -> Option<&'static str> {
    let stripped: String = raw_line
        .chars()
        .filter(|&c| !is_invisible_format_char(c))
        .collect();
    let trimmed = stripped.trim_start();
    if trimmed.starts_with('>') {
        return None;
    }
    let (key, _val) = trimmed.split_once(':')?;
    let normalized = key.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "signed-off-by" => Some("Signed-off-by:"),
        "tested-by" => Some("Tested-by:"),
        _ => None,
    }
}

/// Scans `text` for unquoted agent-written `Signed-off-by:` or `Tested-by:` trailers.
pub fn check_no_forbidden_trailers(field: &'static str, text: &str) -> Result<(), McpError> {
    let normalized = text.replace("\r\n", "\n");
    for raw_line in normalized.split([
        '\n', '\r', '\x0b', '\x0c', '\u{0085}', '\u{2028}', '\u{2029}',
    ]) {
        if let Some(trailer) = forbidden_trailer_in_line(raw_line) {
            return Err(McpError::ForbiddenTrailer {
                field,
                trailer: trailer.to_owned(),
            });
        }
    }
    Ok(())
}

/// Removes any unquoted `Signed-off-by:` or `Tested-by:` lines from `text`,
/// returning `(cleaned_text, stripped_any)`.
pub fn strip_forbidden_trailers(text: &str) -> (String, bool) {
    let normalized = text.replace("\r\n", "\n");
    let mut kept = Vec::new();
    let mut stripped_any = false;
    for raw_line in normalized.split([
        '\n', '\r', '\x0b', '\x0c', '\u{0085}', '\u{2028}', '\u{2029}',
    ]) {
        if forbidden_trailer_in_line(raw_line).is_some() {
            stripped_any = true;
            continue;
        }
        kept.push(raw_line);
    }
    (kept.join("\n").trim_end().to_owned(), stripped_any)
}

/// Wraps plain-text Mailing List prose to at most 72 columns per line while
/// preserving blank lines, inline `>` quote prefixes, and long single tokens
/// (such as URLs or Message-IDs).
pub fn wrap_72_columns(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut out_lines: Vec<String> = Vec::new();

    for raw_line in normalized.split('\n') {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.is_empty() {
            out_lines.push(String::new());
            continue;
        }

        // Preserve leading `>` quote markers verbatim without re-wrapping quoted lines
        // that already carry email citation prefixes.
        let (prefix, content) = split_quote_prefix(trimmed_end);
        if !prefix.is_empty() && content.trim().is_empty() {
            out_lines.push(prefix.trim_end().to_owned());
            continue;
        }

        let max_content = MAILING_LIST_WRAP_COLS.saturating_sub(prefix.chars().count());
        let max_content = max_content.max(16);
        let words: Vec<&str> = content.split_whitespace().collect();
        if words.is_empty() {
            out_lines.push(String::new());
            continue;
        }

        let mut current = String::new();
        for word in words {
            if current.is_empty() {
                current.push_str(word);
            } else if current.chars().count() + 1 + word.chars().count() <= max_content {
                current.push(' ');
                current.push_str(word);
            } else {
                out_lines.push(format!("{prefix}{current}"));
                current.clear();
                current.push_str(word);
            }
        }
        if !current.is_empty() {
            out_lines.push(format!("{prefix}{current}"));
        }
    }

    out_lines.join("\n")
}

/// Strips forbidden trailers before and after 72-column wrapping in a bounded
/// fixed-point loop so wrapping can never synthesize a standalone unquoted
/// `Signed-off-by:` or `Tested-by:` line at the start of a wrapped line.
pub fn sanitize_and_wrap_72_columns(text: &str) -> (String, bool) {
    let mut current = text.to_owned();
    let mut stripped_any = false;
    for _ in 0..8 {
        let (cleaned, stripped) = strip_forbidden_trailers(&current);
        stripped_any |= stripped;
        let wrapped = wrap_72_columns(&cleaned);
        let (recleaned, restripped) = strip_forbidden_trailers(&wrapped);
        stripped_any |= restripped;
        if !restripped {
            return (wrapped, stripped_any);
        }
        current = recleaned;
    }
    let (cleaned, stripped) = strip_forbidden_trailers(&current);
    stripped_any |= stripped;
    (cleaned, stripped_any)
}

fn split_quote_prefix(line: &str) -> (&str, &str) {
    let mut idx = 0;
    let bytes = line.as_bytes();
    while idx < bytes.len() {
        if bytes[idx] == b'>' {
            idx += 1;
            if idx < bytes.len() && bytes[idx] == b' ' {
                idx += 1;
            }
        } else {
            break;
        }
    }
    (&line[..idx], &line[idx..])
}
