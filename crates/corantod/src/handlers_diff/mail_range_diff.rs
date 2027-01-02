use std::collections::{HashMap, HashSet};

use axum::Json;
use coranto_core::{
    DiffLineKind, RangeDiffEntryDto, RangeDiffEntryStatus, RangeDiffResponse, UnavailableReason,
};
use coranto_db::MailMessageRecord;
use coranto_mail::parse_series_subject;

use crate::diff_parser::parse_unified_diff;

pub(super) fn unavailable_range_diff(
    item_id: String,
    from_revision: String,
    to_revision: String,
    reason: UnavailableReason,
    message: String,
) -> Json<RangeDiffResponse> {
    Json(RangeDiffResponse {
        available: false,
        item_id,
        from_revision,
        to_revision,
        from_range: None,
        to_range: None,
        entries: Vec::new(),
        raw_output: String::new(),
        unavailable_reason: Some(reason),
        unavailable_message: Some(message),
    })
}

pub(super) struct MailPatchSnapshot {
    index: u32,
    title: String,
    norm_title: String,
    canonical_diff: String,
    diff_lines: Vec<String>,
}

pub(super) fn build_mail_patch_snapshot(
    msg: &MailMessageRecord,
    fallback_index: u32,
) -> MailPatchSnapshot {
    let parsed_subject = parse_series_subject(&msg.subject);
    let title = if parsed_subject.base_subject.is_empty() {
        msg.subject.clone()
    } else {
        parsed_subject.base_subject
    };
    let norm_title = parsed_subject.series_key;
    let index = msg
        .patch_index
        .and_then(|i| u32::try_from(i).ok())
        .filter(|&i| i >= 1)
        .unwrap_or(fallback_index);

    let files = parse_unified_diff(&msg.body_text);
    let mut canonical_diff = String::new();
    let mut diff_lines = Vec::new();
    for file in &files {
        let header = format!(
            "diff --git a/{} b/{} ({:?})",
            file.old_path.as_deref().unwrap_or("/dev/null"),
            file.new_path.as_deref().unwrap_or("/dev/null"),
            file.status
        );
        canonical_diff.push_str(&header);
        canonical_diff.push('\n');
        diff_lines.push(format!("file {} ({:?})", file.display_path, file.status));
        for hunk in &file.hunks {
            for line in &hunk.lines {
                let prefix = match line.kind {
                    DiffLineKind::Context => ' ',
                    DiffLineKind::Deletion => '-',
                    DiffLineKind::Addition => '+',
                };
                canonical_diff.push(prefix);
                canonical_diff.push_str(&line.content);
                canonical_diff.push('\n');
                if line.kind != DiffLineKind::Context {
                    diff_lines.push(format!("{}: {prefix}{}", file.display_path, line.content));
                }
            }
        }
    }

    MailPatchSnapshot {
        index,
        title,
        norm_title,
        canonical_diff,
        diff_lines,
    }
}

pub(super) fn render_mail_patch_delta(old_lines: &[String], new_lines: &[String]) -> String {
    let mut out = Vec::new();
    let mut old_counts: HashMap<&str, usize> = HashMap::new();
    let mut new_counts: HashMap<&str, usize> = HashMap::new();
    for l in old_lines {
        *old_counts.entry(l.as_str()).or_insert(0) += 1;
    }
    for l in new_lines {
        *new_counts.entry(l.as_str()).or_insert(0) += 1;
    }
    let mut rem_old = old_counts;
    let mut rem_new = new_counts;
    for l in old_lines {
        let n_avail = rem_new.get_mut(l.as_str()).copied().unwrap_or(0);
        if n_avail > 0 {
            if let Some(v) = rem_new.get_mut(l.as_str()) {
                *v -= 1;
            }
        } else {
            out.push(format!("- {l}"));
        }
    }
    for l in new_lines {
        let o_avail = rem_old.get_mut(l.as_str()).copied().unwrap_or(0);
        if o_avail > 0 {
            if let Some(v) = rem_old.get_mut(l.as_str()) {
                *v -= 1;
            }
        } else {
            out.push(format!("+ {l}"));
        }
    }
    const MAX_DELTA_LINES: usize = 200;
    if out.len() > MAX_DELTA_LINES {
        out.truncate(MAX_DELTA_LINES);
        out.push("... (delta truncated)".to_owned());
    }
    out.join("\n")
}

pub(super) fn compute_mail_range_diff_entries(
    from_patches: &[MailPatchSnapshot],
    to_patches: &[MailPatchSnapshot],
) -> (Vec<RangeDiffEntryDto>, String) {
    let mut old_matched = vec![false; from_patches.len()];
    let mut new_matched = vec![false; to_patches.len()];
    let mut entries = Vec::new();

    // Pass 1: exact canonical diff equality (preferring identical normalized title).
    for (ni, np) in to_patches.iter().enumerate() {
        let found = from_patches
            .iter()
            .enumerate()
            .filter(|(oi, op)| {
                !old_matched[*oi]
                    && op.canonical_diff == np.canonical_diff
                    && (!np.canonical_diff.is_empty() || op.norm_title == np.norm_title)
            })
            .min_by_key(|(_, op)| {
                let title_penalty = u8::from(op.norm_title != np.norm_title);
                let dist = op.index.abs_diff(np.index);
                (title_penalty, dist)
            })
            .map(|(oi, _)| oi);
        if let Some(oi) = found {
            old_matched[oi] = true;
            new_matched[ni] = true;
            let op = &from_patches[oi];
            entries.push(RangeDiffEntryDto {
                old_index: Some(op.index),
                old_sha: None,
                new_index: Some(np.index),
                new_sha: None,
                status: RangeDiffEntryStatus::Equal,
                title: np.title.clone(),
                raw_diff: String::new(),
            });
        }
    }

    // Pass 2: match remaining patches with identical normalized title as Modified.
    for (ni, np) in to_patches.iter().enumerate() {
        if new_matched[ni] {
            continue;
        }
        let found = from_patches
            .iter()
            .enumerate()
            .filter(|(oi, op)| {
                !old_matched[*oi] && !np.norm_title.is_empty() && op.norm_title == np.norm_title
            })
            .min_by_key(|(_, op)| op.index.abs_diff(np.index))
            .map(|(oi, _)| oi);
        if let Some(oi) = found {
            old_matched[oi] = true;
            new_matched[ni] = true;
            let op = &from_patches[oi];
            entries.push(RangeDiffEntryDto {
                old_index: Some(op.index),
                old_sha: None,
                new_index: Some(np.index),
                new_sha: None,
                status: RangeDiffEntryStatus::Modified,
                title: np.title.clone(),
                raw_diff: render_mail_patch_delta(&op.diff_lines, &np.diff_lines),
            });
        }
    }

    for (oi, op) in from_patches.iter().enumerate() {
        if !old_matched[oi] {
            entries.push(RangeDiffEntryDto {
                old_index: Some(op.index),
                old_sha: None,
                new_index: None,
                new_sha: None,
                status: RangeDiffEntryStatus::Removed,
                title: op.title.clone(),
                raw_diff: String::new(),
            });
        }
    }

    for (ni, np) in to_patches.iter().enumerate() {
        if !new_matched[ni] {
            entries.push(RangeDiffEntryDto {
                old_index: None,
                old_sha: None,
                new_index: Some(np.index),
                new_sha: None,
                status: RangeDiffEntryStatus::Added,
                title: np.title.clone(),
                raw_diff: String::new(),
            });
        }
    }

    entries.sort_by(|a, b| {
        a.new_index
            .unwrap_or(u32::MAX)
            .cmp(&b.new_index.unwrap_or(u32::MAX))
            .then_with(|| {
                a.old_index
                    .unwrap_or(u32::MAX)
                    .cmp(&b.old_index.unwrap_or(u32::MAX))
            })
            .then_with(|| a.title.cmp(&b.title))
    });

    let mut raw_lines = Vec::with_capacity(entries.len());
    for entry in &entries {
        let old_idx = entry
            .old_index
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        let new_idx = entry
            .new_index
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        let sym = match entry.status {
            RangeDiffEntryStatus::Equal => '=',
            RangeDiffEntryStatus::Modified => '!',
            RangeDiffEntryStatus::Removed => '<',
            RangeDiffEntryStatus::Added => '>',
        };
        raw_lines.push(format!(
            "{old_idx}:  ------- {sym} {new_idx}:  ------- {}",
            entry.title
        ));
        if !entry.raw_diff.is_empty() {
            for line in entry.raw_diff.lines() {
                raw_lines.push(format!("    {line}"));
            }
        }
    }

    (entries, raw_lines.join("\n"))
}

pub(super) fn ref_is_allowed(candidate: &str, allowed_lower: &HashSet<String>) -> bool {
    let lower = candidate.trim().to_ascii_lowercase();
    !lower.is_empty() && allowed_lower.contains(&lower)
}
