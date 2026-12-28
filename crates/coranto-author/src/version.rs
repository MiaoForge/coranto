use coranto_core::{
    AuthorFeedbackSelectionDto, AuthorVerificationOutcomeDto, AuthorVersionBumpDto, ProtocolKind,
};

/// Computes the next version label for an author iteration.
///
/// - Mailing List: `v1 -> v2`, `v2 -> v3`, `v3 -> v4` (unversioned defaults to `v1 -> v2`).
/// - GitHub PR: advances commit iteration index (`Commit #N -> Commit #(N+1)`) and
///   records the new local `HEAD` SHA when available.
pub fn compute_version_bump(
    protocol: ProtocolKind,
    current_revision: &str,
    current_commit_index: Option<u32>,
    new_head_sha: Option<String>,
) -> AuthorVersionBumpDto {
    match protocol {
        ProtocolKind::MailingList => {
            let current_num = parse_series_version(current_revision).unwrap_or(1).max(1);
            let next_num = current_num.saturating_add(1);
            AuthorVersionBumpDto {
                protocol,
                previous_revision: format!("v{current_num}"),
                next_revision: format!("v{next_num}"),
                previous_commit_index: None,
                next_commit_index: None,
                new_head_sha,
            }
        }
        ProtocolKind::GithubPr => {
            let prev_idx = current_commit_index
                .or_else(|| parse_commit_index(current_revision))
                .unwrap_or(1)
                .max(1);
            let next_idx = prev_idx.saturating_add(1);
            let trimmed = current_revision.trim();
            let previous_revision = if trimmed.is_empty() {
                format!("Commit #{prev_idx}")
            } else {
                trimmed.to_owned()
            };
            AuthorVersionBumpDto {
                protocol,
                previous_revision,
                next_revision: format!("Commit #{next_idx}"),
                previous_commit_index: Some(prev_idx),
                next_commit_index: Some(next_idx),
                new_head_sha,
            }
        }
    }
}

fn parse_series_version(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok().filter(|v| *v >= 1)
}

fn parse_commit_index(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let after_hash = trimmed.rsplit('#').next()?;
    if trimmed.contains('#')
        && !after_hash.is_empty()
        && after_hash.bytes().all(|b| b.is_ascii_digit())
    {
        after_hash.parse::<u32>().ok().filter(|v| *v >= 1)
    } else {
        None
    }
}

/// Generates a structured cross-version changelog mapping addressed reviewer
/// feedback items with attribution, modified files, and local verification status.
///
/// Intentionally never emits `Signed-off-by:` or `Tested-by:` trailers.
pub fn generate_changelog(
    bump: &AuthorVersionBumpDto,
    feedback: &[AuthorFeedbackSelectionDto],
    modified_files: &[String],
    verification: Option<&AuthorVerificationOutcomeDto>,
    agent_summary: &str,
) -> String {
    let mut lines = Vec::new();
    match bump.protocol {
        ProtocolKind::MailingList => {
            lines.push(format!("Changes since {}:", bump.previous_revision));
        }
        ProtocolKind::GithubPr => {
            if let Some(next_idx) = bump.next_commit_index {
                lines.push(format!(
                    "Changes since {} (Commit #{}):",
                    bump.previous_revision, next_idx
                ));
            } else {
                lines.push(format!("Changes since {}:", bump.previous_revision));
            }
        }
    }

    if feedback.is_empty() {
        lines.push(" - Apply requested author iteration updates.".to_owned());
    } else {
        for item in feedback {
            let mut attribution = Vec::new();
            if let Some(author) = item
                .author
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                attribution.push(author.to_owned());
            }
            if let Some(path) = item
                .file_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let loc = match (item.start_line, item.end_line) {
                    (Some(s), Some(e)) if e != s => format!("{path}:{s}-{e}"),
                    (Some(s), _) => format!("{path}:{s}"),
                    _ => path.to_owned(),
                };
                attribution.push(loc);
            }
            if attribution.is_empty() {
                lines.push(format!(" - {}", item.title.trim()));
            } else {
                lines.push(format!(
                    " - {} ({})",
                    item.title.trim(),
                    attribution.join(", ")
                ));
            }
        }
    }

    if !modified_files.is_empty() {
        lines.push(String::new());
        lines.push(format!("Modified files ({}):", modified_files.len()));
        for path in modified_files {
            lines.push(format!(" - {path}"));
        }
    }

    let summary_trimmed = agent_summary.trim();
    if !summary_trimmed.is_empty() {
        lines.push(String::new());
        lines.push("Summary:".to_owned());
        for line in summary_trimmed.lines() {
            let l = line.trim_end();
            // Never copy trailer-like lines into the generated changelog.
            let lower = l.trim_start().to_ascii_lowercase();
            if lower.starts_with("signed-off-by:") || lower.starts_with("tested-by:") {
                continue;
            }
            lines.push(format!(" {l}"));
        }
    }

    if let Some(ver) = verification {
        let status = if ver.passed { "passed" } else { "failed" };
        let exit = ver
            .exit_code
            .map(|c| format!("exit {c}"))
            .unwrap_or_else(|| "no exit code".to_owned());
        lines.push(String::new());
        lines.push(format!(
            "Local verification ({status}, {exit}, digest {}): {}",
            &ver.digest_sha256[..ver.digest_sha256.len().min(12)],
            ver.command_label
        ));
    }

    if let Some(head) = bump.new_head_sha.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("Local HEAD: {}", &head[..head.len().min(12)]));
    }

    lines.join("\n")
}
