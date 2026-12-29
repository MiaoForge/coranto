use coranto_core::EnsembleDiffTruncationDto;

/// Maximum raw diff byte budget embedded into each Ensemble review prompt.
pub const MAX_DIFF_PROMPT_BYTES: usize = 64_000;

/// Maximum number of omitted file paths retained on `EnsembleDiffTruncationDto`.
pub const MAX_OMITTED_FILE_PATHS: usize = 50;

/// Result of bounding a unified diff to a prompt byte budget without cutting
/// mid-UTF-8 character or silently omitting files/hunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedEnsembleDiff {
    pub included_diff: String,
    pub truncation: EnsembleDiffTruncationDto,
    pub omitted_bytes: u64,
}

impl BoundedEnsembleDiff {
    /// Returns an explicit prompt disclosure banner when input was truncated,
    /// or `None` when the full diff fit within the byte budget.
    pub fn prompt_disclosure(&self) -> Option<String> {
        if !self.truncation.truncated {
            return None;
        }
        let mut msg = format!(
            "WARNING: PARTIAL DIFF — {} of {} bytes included ({} bytes omitted across {} file(s)).\n\
             Do NOT claim full-diff coverage or that omitted files have no defects. Review only the included diff below.",
            self.truncation.included_bytes,
            self.truncation.total_bytes,
            self.omitted_bytes,
            self.truncation.omitted_file_count,
        );
        if !self.truncation.omitted_files.is_empty() {
            msg.push_str("\nOmitted or partially omitted files: ");
            msg.push_str(&self.truncation.omitted_files.join(", "));
            let remaining = self.truncation.omitted_file_count.saturating_sub(
                u32::try_from(self.truncation.omitted_files.len()).unwrap_or(u32::MAX),
            );
            if remaining > 0 {
                msg.push_str(&format!(", (+{remaining} more)"));
            }
        }
        Some(msg)
    }
}

struct DiffFileSection<'a> {
    path: String,
    text: &'a str,
}

/// Bounds `diff_text` to at most `max_bytes`, preferring whole-file boundaries,
/// then whole-hunk (`\n@@ `) boundaries, then whole-line (`\n`) boundaries, and
/// always respecting UTF-8 char boundaries.
pub fn prepare_bounded_ensemble_diff(diff_text: &str, max_bytes: usize) -> BoundedEnsembleDiff {
    let total_bytes = diff_text.len();
    if total_bytes <= max_bytes {
        return BoundedEnsembleDiff {
            included_diff: diff_text.to_owned(),
            truncation: EnsembleDiffTruncationDto {
                truncated: false,
                included_bytes: u64::try_from(total_bytes).unwrap_or(u64::MAX),
                total_bytes: u64::try_from(total_bytes).unwrap_or(u64::MAX),
                omitted_file_count: 0,
                omitted_files: Vec::new(),
            },
            omitted_bytes: 0,
        };
    }

    let sections = split_diff_file_sections(diff_text);
    let mut included = String::new();
    let mut omitted_all: Vec<String> = Vec::new();
    let mut stopped = false;

    for section in &sections {
        if stopped {
            push_unique(&mut omitted_all, &section.path);
            continue;
        }
        let needed = section.text.len();
        if included.len().saturating_add(needed) <= max_bytes {
            included.push_str(section.text);
            continue;
        }

        // First section that does not fit completely: include as many complete
        // hunks (or complete lines if no complete hunk fits yet) as fit cleanly.
        let remaining = max_bytes.saturating_sub(included.len());
        if remaining > 0 {
            let partial = take_clean_section_prefix(section.text, remaining, included.is_empty());
            if !partial.is_empty() {
                included.push_str(partial);
            }
        }
        push_unique(&mut omitted_all, &section.path);
        stopped = true;
    }

    // Defensive fallback if splitting produced nothing usable and budget allows content.
    if included.is_empty() && max_bytes > 0 {
        included.push_str(take_utf8_line_prefix(diff_text, max_bytes));
    }

    let included_bytes = included.len();
    let omitted_bytes = total_bytes.saturating_sub(included_bytes);
    let omitted_file_count = u32::try_from(omitted_all.len()).unwrap_or(u32::MAX);
    let omitted_files = omitted_all
        .into_iter()
        .take(MAX_OMITTED_FILE_PATHS)
        .collect();

    BoundedEnsembleDiff {
        included_diff: included,
        truncation: EnsembleDiffTruncationDto {
            truncated: true,
            included_bytes: u64::try_from(included_bytes).unwrap_or(u64::MAX),
            total_bytes: u64::try_from(total_bytes).unwrap_or(u64::MAX),
            omitted_file_count,
            omitted_files,
        },
        omitted_bytes: u64::try_from(omitted_bytes).unwrap_or(u64::MAX),
    }
}

fn push_unique(list: &mut Vec<String>, path: &str) {
    if !path.is_empty() && !list.iter().any(|p| p == path) {
        list.push(path.to_owned());
    }
}

fn split_diff_file_sections(diff_text: &str) -> Vec<DiffFileSection<'_>> {
    let mut starts: Vec<usize> = Vec::new();
    let mut offset = 0usize;
    for line in diff_text.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }

    if starts.is_empty() {
        // Fall back to `--- ` headers when input lacks `diff --git ` prefixes.
        let mut fallback_starts: Vec<usize> = Vec::new();
        let mut off = 0usize;
        for line in diff_text.split_inclusive('\n') {
            if line.starts_with("--- ") {
                fallback_starts.push(off);
            }
            off += line.len();
        }
        if fallback_starts.is_empty() {
            return vec![DiffFileSection {
                path: "(diff)".to_owned(),
                text: diff_text,
            }];
        }
        return build_sections_from_starts(diff_text, &fallback_starts);
    }

    build_sections_from_starts(diff_text, &starts)
}

fn build_sections_from_starts<'a>(
    diff_text: &'a str,
    starts: &[usize],
) -> Vec<DiffFileSection<'a>> {
    let mut out = Vec::with_capacity(starts.len() + 1);
    if starts[0] > 0 {
        let preamble = &diff_text[..starts[0]];
        if !preamble.is_empty() {
            out.push(DiffFileSection {
                path: extract_file_path_from_section(preamble)
                    .unwrap_or_else(|| "(preamble)".to_owned()),
                text: preamble,
            });
        }
    }
    for (i, &start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(diff_text.len());
        let text = &diff_text[start..end];
        let path =
            extract_file_path_from_section(text).unwrap_or_else(|| format!("(section {})", i + 1));
        out.push(DiffFileSection { path, text });
    }
    out
}

fn extract_file_path_from_section(section: &str) -> Option<String> {
    let mut first_old: Option<&str> = None;
    for line in section.lines().take(12) {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let mut parts = rest.split_whitespace();
            let _a = parts.next();
            if let Some(b_path) = parts.next() {
                let cleaned = b_path.strip_prefix("b/").unwrap_or(b_path);
                if !cleaned.is_empty() && cleaned != "/dev/null" {
                    return Some(cleaned.to_owned());
                }
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            let p = rest.trim().split('\t').next().unwrap_or("").trim();
            let cleaned = p.strip_prefix("b/").unwrap_or(p);
            if !cleaned.is_empty() && cleaned != "/dev/null" {
                return Some(cleaned.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("--- ") {
            let p = rest.trim().split('\t').next().unwrap_or("").trim();
            let cleaned = p.strip_prefix("a/").unwrap_or(p);
            if !cleaned.is_empty() && cleaned != "/dev/null" {
                first_old = Some(cleaned);
            }
        }
    }
    first_old.map(str::to_owned)
}

fn take_clean_section_prefix(section: &str, max_bytes: usize, allow_line_fallback: bool) -> &str {
    // First prefer cutting cleanly right before a hunk header (`\n@@ `) so we
    // never leave a half-written hunk.
    let mut best_hunk_end: Option<usize> = None;
    let mut offset = 0usize;
    let mut saw_first_hunk = false;
    for line in section.split_inclusive('\n') {
        if line.starts_with("@@ ") {
            if saw_first_hunk && offset <= max_bytes {
                best_hunk_end = Some(offset);
            }
            saw_first_hunk = true;
        }
        offset += line.len();
        if offset > max_bytes {
            break;
        }
    }

    if let Some(end) = best_hunk_end {
        return &section[..end];
    }

    if allow_line_fallback {
        return take_utf8_line_prefix(section, max_bytes);
    }

    ""
}

fn take_utf8_line_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &text[..end];
    if let Some(nl) = slice.rfind('\n') {
        return &text[..=nl];
    }
    slice
}
