use coranto_core::{
    has_header_control_chars, strip_patch_subject_prefix, CoverLetterDraftDto, PreSendIssueDto,
    PreSendIssueSeverity,
};

use crate::error::SeriesError;
use crate::path::validate_git_ref_strict;

pub const COVER_LETTER_WRAP_COLS: usize = 72;

/// Rejects header-injection control bytes (`\r`, `\n`, `\0`, C0, DEL) and
/// Unicode line separators (`U+0085`, `U+2028`, `U+2029`) in a single-line header.
pub fn validate_single_line_header(field: &str, value: &str) -> Result<(), SeriesError> {
    if has_header_control_chars(value) {
        return Err(SeriesError::HeaderInjection {
            source_name: field.to_owned(),
            reason: "contains CRLF, NUL, control characters, or Unicode line separators".to_owned(),
        });
    }
    Ok(())
}

/// Validates a single recipient header line (`Name <email>` or `email`),
/// rejecting header injection, Unicode line separators, and leading `-`.
pub fn validate_recipient_line(field: &str, value: &str) -> Result<(), SeriesError> {
    validate_single_line_header(field, value)?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(SeriesError::InvalidCoverLetter(format!(
            "{field} must not be empty"
        )));
    }
    if trimmed.starts_with('-') {
        return Err(SeriesError::HeaderInjection {
            source_name: field.to_owned(),
            reason: "recipient must not start with '-'".to_owned(),
        });
    }
    if let Some(lt) = trimmed.find('<') {
        if !trimmed.ends_with('>')
            || trimmed.bytes().filter(|&b| b == b'<').count() != 1
            || trimmed.bytes().filter(|&b| b == b'>').count() != 1
        {
            return Err(SeriesError::HeaderInjection {
                source_name: field.to_owned(),
                reason: "malformed angle-bracket recipient".to_owned(),
            });
        }
        let display = trimmed[..lt].trim_end();
        let email = trimmed[lt + 1..trimmed.len() - 1].trim();
        if !display.is_empty() && !crate::maintainers::is_valid_display_name(display) {
            return Err(SeriesError::HeaderInjection {
                source_name: field.to_owned(),
                reason: "malformed recipient display name".to_owned(),
            });
        }
        if !crate::maintainers::is_valid_email(email) {
            return Err(SeriesError::HeaderInjection {
                source_name: field.to_owned(),
                reason: format!("invalid email address `{email}`"),
            });
        }
    } else if !crate::maintainers::is_valid_email(trimmed) {
        return Err(SeriesError::HeaderInjection {
            source_name: field.to_owned(),
            reason: format!("invalid email address `{trimmed}`"),
        });
    }
    Ok(())
}

/// Validates a Cover Letter draft and returns soft 72-column wrapping warnings.
pub fn validate_cover_letter_draft(
    draft: &CoverLetterDraftDto,
) -> Result<Vec<PreSendIssueDto>, SeriesError> {
    if draft.version == 0 {
        return Err(SeriesError::InvalidCoverLetter(
            "series version must be >= 1".to_owned(),
        ));
    }
    validate_single_line_header("subject", &draft.subject)?;
    if draft.body_72col.contains('\0') {
        return Err(SeriesError::InvalidCoverLetter(
            "body_72col must not contain NUL bytes".to_owned(),
        ));
    }
    for (idx, addr) in draft.to.iter().enumerate() {
        validate_recipient_line(&format!("to[{idx}]"), addr)?;
    }
    for (idx, addr) in draft.cc.iter().enumerate() {
        validate_recipient_line(&format!("cc[{idx}]"), addr)?;
    }
    for (idx, trailer) in draft.trailers.iter().enumerate() {
        validate_single_line_header(&format!("trailers[{idx}].key"), &trailer.key)?;
        validate_single_line_header(&format!("trailers[{idx}].value"), &trailer.value)?;
    }
    for (idx, entry) in draft.changelog.iter().enumerate() {
        validate_single_line_header(&format!("changelog[{idx}].version"), &entry.version)?;
        if entry.notes.contains('\0') {
            return Err(SeriesError::InvalidCoverLetter(format!(
                "changelog[{idx}].notes must not contain NUL bytes"
            )));
        }
    }
    if let Some(base_ref) = draft.base_ref.as_deref().filter(|s| !s.trim().is_empty()) {
        validate_git_ref_strict(base_ref)?;
    }

    let mut warnings = Vec::new();
    for (line_idx, line) in draft.body_72col.lines().enumerate() {
        let trimmed = line.trim_end_matches('\r');
        if is_url_only_line(trimmed) {
            continue;
        }
        let cols = trimmed.chars().count();
        if cols > COVER_LETTER_WRAP_COLS {
            warnings.push(PreSendIssueDto {
                code: "line_exceeds_72_cols".to_owned(),
                field: format!("body_72col:line_{}", line_idx + 1),
                severity: PreSendIssueSeverity::Warning,
                message: format!(
                    "line is {cols} columns (recommended <= {COVER_LETTER_WRAP_COLS})"
                ),
            });
        }
    }

    Ok(warnings)
}

/// Renders the plain-text cover letter body including any cross-version changelog
/// section suitable for `OutboundPayloadDto::MailingListSeries.cover_letter`.
pub fn format_cover_letter_body(draft: &CoverLetterDraftDto, patch_total: usize) -> Option<String> {
    let body_trimmed = draft.body_72col.trim_end();
    let has_subject = !draft.subject.trim().is_empty();
    let has_body = !body_trimmed.is_empty();
    let has_changelog = draft
        .changelog
        .iter()
        .any(|c| !c.version.trim().is_empty() || !c.notes.trim().is_empty());

    if !has_subject && !has_body && !has_changelog {
        return None;
    }

    let mut out = String::new();
    if has_subject {
        let version_tag = if draft.version > 1 {
            format!("v{} ", draft.version)
        } else {
            String::new()
        };
        let stripped = strip_patch_subject_prefix(&draft.subject);
        let base_subject = if stripped.is_empty() {
            draft.subject.trim()
        } else {
            stripped.as_str()
        };
        out.push_str(&format!(
            "Subject: [PATCH {version_tag}0/{patch_total}] {base_subject}\n\n"
        ));
    }

    if has_body {
        out.push_str(body_trimmed);
        out.push('\n');
    }

    if has_changelog {
        if !out.is_empty() && !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str("Changes:\n");
        for entry in &draft.changelog {
            let ver = entry.version.trim();
            let notes = entry.notes.trim();
            if ver.is_empty() && notes.is_empty() {
                continue;
            }
            if !ver.is_empty() {
                out.push_str(&format!("  {ver}:\n"));
            }
            for line in notes.lines() {
                let line_trimmed = line.trim_end();
                if !line_trimmed.is_empty() {
                    out.push_str(&format!("    {line_trimmed}\n"));
                }
            }
        }
    }

    Some(out)
}

fn is_url_only_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.contains(char::is_whitespace)
        && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
}
