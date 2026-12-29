use coranto_core::AgentProviderChoice;

use crate::error::McpError;

/// Maximum line width for Mailing List plain-text replies.
pub const MAILING_LIST_WRAP_COLS: usize = 72;

/// Validates `provider` against the session's bound [`AgentProviderChoice`].
///
/// Rejects control chars/whitespace/empty values, forbids spoofing `"human"` or
/// another provider on single-provider sessions, and restricts `Ensemble` sessions
/// strictly to canonical known providers (`codex`, `omp`, `agy`, `generic_acp`).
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
        AgentProviderChoice::GenericAcp => raw == "generic_acp",
        AgentProviderChoice::Ensemble => matches!(raw, "codex" | "omp" | "agy" | "generic_acp"),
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

/// Validates a repository-relative file path supplied by an agent tool call.
///
/// Delegates to the shared `coranto-guardrail` validator so MCP tools and
/// Ensemble findings enforce identical containment rules.
pub fn validate_relative_path(raw: &str) -> Result<String, McpError> {
    coranto_guardrail::validate_relative_repo_path(raw).map_err(|reason| {
        McpError::InvalidArgument {
            field: "file_path",
            reason,
        }
    })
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

/// Scans `text` for agent-written `Signed-off-by:` or `Tested-by:` trailers
/// using the shared strict Gate 2 normalizer in `coranto-guardrail` (covering
/// `>` quotes, `+` diff prefixes, quoted keys, zero-width characters, Unicode
/// dashes, fullwidth colons, and Unicode line breaks).
pub fn check_no_forbidden_trailers(field: &'static str, text: &str) -> Result<(), McpError> {
    if let Err(violation) = coranto_guardrail::check_agent_forbidden_trailers(text) {
        let trailer = match violation {
            coranto_guardrail::GuardrailViolation::AgentSignedOffByForbidden { .. } => {
                "Signed-off-by:"
            }
            coranto_guardrail::GuardrailViolation::TestedByRejected { .. } => "Tested-by:",
            _ => "forbidden-trailer:",
        };
        return Err(McpError::ForbiddenTrailer {
            field,
            trailer: trailer.to_owned(),
        });
    }
    Ok(())
}

/// Removes any agent-written `Signed-off-by:` or `Tested-by:` lines (including
/// quoted, diff-added, Unicode-obfuscated, and folded continuation lines) from
/// `text`, returning `(cleaned_text, stripped_any)`.
pub fn strip_forbidden_trailers(text: &str) -> (String, bool) {
    coranto_guardrail::strip_agent_forbidden_trailers(text)
}

/// Wraps plain-text Mailing List prose to at most 72 columns per line while
/// preserving blank lines, inline `>` quotes (even when longer than 72 cols),
/// `[...]` trim markers, standalone URLs, trailer-like lines, leading
/// indentation, and repeated internal spaces on lines that fit within 72 cols.
pub fn wrap_72_columns(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut out_lines: Vec<String> = Vec::new();

    for raw_line in normalized.split('\n') {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.is_empty() {
            out_lines.push(String::new());
            continue;
        }

        let trimmed = trimmed_end.trim();
        // Match frontend `wrap72`: keep quoted lines (`>`), lines that already
        // fit within 72 columns (preserving repeated internal spaces), `[...]`
        // trim markers, standalone URLs, and trailer-like lines verbatim.
        if trimmed.starts_with('>')
            || trimmed_end.chars().count() <= MAILING_LIST_WRAP_COLS
            || trimmed == "[...]"
            || is_standalone_url(trimmed)
            || is_trailer_like_line(trimmed)
        {
            out_lines.push(trimmed_end.to_owned());
            continue;
        }

        let leading_ws = &trimmed_end[..trimmed_end.len() - trimmed_end.trim_start().len()];
        let max_content = MAILING_LIST_WRAP_COLS
            .saturating_sub(leading_ws.chars().count())
            .max(16);
        let words: Vec<&str> = trimmed.split_whitespace().collect();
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
                out_lines.push(format!("{leading_ws}{current}"));
                current.clear();
                current.push_str(word);
            }
        }
        if !current.is_empty() {
            out_lines.push(format!("{leading_ws}{current}"));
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

fn is_standalone_url(trimmed: &str) -> bool {
    let has_scheme = trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
    has_scheme && !trimmed.chars().any(char::is_whitespace)
}

fn is_trailer_like_line(trimmed: &str) -> bool {
    let Some((key, rest)) = trimmed.split_once(':') else {
        return false;
    };
    let mut key_chars = key.chars();
    let Some(first) = key_chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() || !key_chars.all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return false;
    }
    rest.chars().next().is_some_and(char::is_whitespace) && !rest.trim().is_empty()
}
