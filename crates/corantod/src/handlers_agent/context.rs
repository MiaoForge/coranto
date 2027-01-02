use std::path::{Path, PathBuf};

use coranto_core::{AgentContextAttachment, ProtocolKind};
use coranto_db::build::{list_verification_run_steps, list_verification_runs_for_item};
use coranto_db::{ItemRecord, MailMessageRecord};
use coranto_mcp::{truncate_utf8_bounded, MountedContextSection, MAX_MOUNTED_CONTEXT_BYTES};
use serde::Deserialize;

use crate::revision::{extract_mail_series_versions, resolve_mail_version};
use crate::server::AppState;

#[derive(Debug, Default, Deserialize)]
pub(super) struct MailMetaReplyFlag {
    #[serde(default)]
    is_reply: bool,
}

pub(super) async fn resolve_mounted_contexts(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
    worktree_path: Option<&Path>,
    requested: &[AgentContextAttachment],
) -> Vec<MountedContextSection> {
    let effective: Vec<AgentContextAttachment> = if requested.is_empty() {
        vec![AgentContextAttachment::CurrentDiff]
    } else {
        requested.to_vec()
    };

    let mut sections = Vec::with_capacity(effective.len());
    for attachment in effective {
        let section = match attachment {
            AgentContextAttachment::CurrentDiff => {
                resolve_current_diff_context(state, item, revision).await
            }
            AgentContextAttachment::WorktreeLogs => {
                resolve_worktree_logs_context(state, item, revision).await
            }
            AgentContextAttachment::InterVersionDiff => {
                resolve_inter_version_diff_context(state, item, revision).await
            }
            AgentContextAttachment::RepoSymbolIndex => match worktree_path {
                Some(wt_path) => {
                    let wt = wt_path.to_path_buf();
                    tokio::task::spawn_blocking(move || resolve_repo_symbol_index_context(&wt))
                        .await
                        .unwrap_or_else(|err| MountedContextSection {
                            attachment: AgentContextAttachment::RepoSymbolIndex,
                            content: None,
                            note: Some(format!("symbol index scan task failed: {err}")),
                            truncated: false,
                            total_bytes: 0,
                        })
                }
                None => MountedContextSection {
                    attachment: AgentContextAttachment::RepoSymbolIndex,
                    content: None,
                    note: Some(
                        "no prepared isolated worktree is available for repository symbol indexing"
                            .to_owned(),
                    ),
                    truncated: false,
                    total_bytes: 0,
                },
            },
        };
        sections.push(section);
    }
    sections
}

pub(super) fn bounded_section(
    attachment: AgentContextAttachment,
    raw: String,
    empty_note: &str,
) -> MountedContextSection {
    if raw.trim().is_empty() {
        return MountedContextSection {
            attachment,
            content: None,
            note: Some(empty_note.to_owned()),
            truncated: false,
            total_bytes: 0,
        };
    }
    let total_bytes = raw.len();
    let (bounded, truncated) = truncate_utf8_bounded(&raw, MAX_MOUNTED_CONTEXT_BYTES);
    MountedContextSection {
        attachment,
        content: Some(bounded),
        note: None,
        truncated,
        total_bytes,
    }
}

pub(super) async fn resolve_current_diff_context(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
) -> MountedContextSection {
    match item.protocol {
        ProtocolKind::GithubPr => match state.db.get_pr_diff(&item.id, revision).await {
            Ok(Some(diff)) => bounded_section(
                AgentContextAttachment::CurrentDiff,
                diff.raw_diff,
                "stored PR diff is empty for this revision",
            ),
            Ok(None) => MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: None,
                note: Some(format!("no stored PR diff found for revision `{revision}`")),
                truncated: false,
                total_bytes: 0,
            },
            Err(err) => MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: None,
                note: Some(format!("failed to read stored PR diff: {err}")),
                truncated: false,
                total_bytes: 0,
            },
        },
        ProtocolKind::MailingList => match state.db.list_mail_messages(&item.id).await {
            Ok(messages) => {
                let target_ver = resolve_mail_version(
                    &item.id,
                    &messages,
                    &item.latest_revision,
                    Some(revision),
                    true,
                )
                .ok()
                .and_then(|(_, v)| v);
                let mut patches: Vec<&MailMessageRecord> = messages
                    .iter()
                    .filter(|m| {
                        let meta: MailMetaReplyFlag =
                            serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
                        !meta.is_reply && m.series_version == target_ver
                    })
                    .collect();
                patches.sort_by(|a, b| {
                    a.patch_index
                        .unwrap_or(i64::MAX)
                        .cmp(&b.patch_index.unwrap_or(i64::MAX))
                        .then_with(|| a.sent_at.cmp(&b.sent_at))
                        .then_with(|| a.message_id.cmp(&b.message_id))
                });
                let mut combined = String::new();
                for patch in patches {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(&patch.body_text);
                }
                bounded_section(
                    AgentContextAttachment::CurrentDiff,
                    combined,
                    "no stored patch diff found for this mailing-list revision",
                )
            }
            Err(err) => MountedContextSection {
                attachment: AgentContextAttachment::CurrentDiff,
                content: None,
                note: Some(format!("failed to read mailing-list messages: {err}")),
                truncated: false,
                total_bytes: 0,
            },
        },
    }
}

pub(super) async fn resolve_worktree_logs_context(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
) -> MountedContextSection {
    let runs = match list_verification_runs_for_item(state.db.pool(), &item.id).await {
        Ok(runs) => runs,
        Err(err) => {
            return MountedContextSection {
                attachment: AgentContextAttachment::WorktreeLogs,
                content: None,
                note: Some(format!("failed to load build logs: {err}")),
                truncated: false,
                total_bytes: 0,
            };
        }
    };

    let Some(run) = runs
        .iter()
        .find(|r| r.revision == revision)
        .or_else(|| runs.first())
    else {
        return MountedContextSection {
            attachment: AgentContextAttachment::WorktreeLogs,
            content: None,
            note: Some("no build/verification runs recorded for this item".to_owned()),
            truncated: false,
            total_bytes: 0,
        };
    };

    let mut out = format!(
        "Build run {} (recipe={}, revision={}, status={})\n",
        run.id, run.recipe_name, run.revision, run.status
    );
    if !run.summary_text.trim().is_empty() {
        out.push_str(&format!("Summary: {}\n", run.summary_text.trim()));
    }
    if let Ok(steps) = list_verification_run_steps(state.db.pool(), &run.id).await {
        for step in steps {
            out.push_str(&format!(
                "\n--- Step {} ({}) [status={}, exit_code={:?}] ---\n",
                step.name, step.program, step.status, step.exit_code
            ));
            if !step.stdout_log.trim().is_empty() {
                out.push_str("stdout:\n");
                out.push_str(step.stdout_log.trim_end());
                out.push('\n');
            }
            if !step.stderr_log.trim().is_empty() {
                out.push_str("stderr:\n");
                out.push_str(step.stderr_log.trim_end());
                out.push('\n');
            }
        }
    }

    bounded_section(
        AgentContextAttachment::WorktreeLogs,
        out,
        "build run recorded no output logs",
    )
}

pub(super) async fn resolve_inter_version_diff_context(
    state: &AppState,
    item: &ItemRecord,
    revision: &str,
) -> MountedContextSection {
    match item.protocol {
        ProtocolKind::GithubPr => {
            let metas = match state.db.list_pr_diff_metas(&item.id).await {
                Ok(m) => m,
                Err(err) => {
                    return MountedContextSection {
                        attachment: AgentContextAttachment::InterVersionDiff,
                        content: None,
                        note: Some(format!("failed to list PR revisions: {err}")),
                        truncated: false,
                        total_bytes: 0,
                    };
                }
            };
            let prev = metas
                .iter()
                .rev()
                .find(|m| !m.head_sha.trim().is_empty() && m.head_sha != revision);
            let Some(prev_meta) = prev else {
                return MountedContextSection {
                    attachment: AgentContextAttachment::InterVersionDiff,
                    content: None,
                    note: Some(
                        "no previous PR revision stored for inter-version comparison".to_owned(),
                    ),
                    truncated: false,
                    total_bytes: 0,
                };
            };
            let prev_diff = state
                .db
                .get_pr_diff(&item.id, &prev_meta.head_sha)
                .await
                .ok()
                .flatten();
            let curr_diff = state
                .db
                .get_pr_diff(&item.id, revision)
                .await
                .ok()
                .flatten();
            let prev_files = prev_diff
                .as_ref()
                .map(|d| extract_diff_file_headers(&d.raw_diff))
                .unwrap_or_default();
            let curr_files = curr_diff
                .as_ref()
                .map(|d| extract_diff_file_headers(&d.raw_diff))
                .unwrap_or_default();
            let text = format!(
                "Comparing previous revision `{}` ({} bytes) -> current revision `{}` ({} bytes)\n\
                 Previous files: {}\n\
                 Current files: {}\n",
                prev_meta.head_sha,
                prev_diff.as_ref().map_or(0, |d| d.raw_diff.len()),
                revision,
                curr_diff.as_ref().map_or(0, |d| d.raw_diff.len()),
                if prev_files.is_empty() {
                    "(none)".to_owned()
                } else {
                    prev_files.join(", ")
                },
                if curr_files.is_empty() {
                    "(none)".to_owned()
                } else {
                    curr_files.join(", ")
                },
            );
            bounded_section(
                AgentContextAttachment::InterVersionDiff,
                text,
                "no inter-version comparison data available",
            )
        }
        ProtocolKind::MailingList => {
            let messages = match state.db.list_mail_messages(&item.id).await {
                Ok(m) => m,
                Err(err) => {
                    return MountedContextSection {
                        attachment: AgentContextAttachment::InterVersionDiff,
                        content: None,
                        note: Some(format!("failed to list mailing-list messages: {err}")),
                        truncated: false,
                        total_bytes: 0,
                    };
                }
            };
            let versions = extract_mail_series_versions(&messages);
            let cur_ver = revision
                .strip_prefix('v')
                .and_then(|d| d.parse::<i64>().ok());
            let prev_ver = cur_ver.and_then(|cv| versions.range(..cv).next_back().copied());
            let (Some(prev_v), Some(curr_v)) = (prev_ver, cur_ver) else {
                return MountedContextSection {
                    attachment: AgentContextAttachment::InterVersionDiff,
                    content: None,
                    note: Some(
                        "no earlier series version stored for inter-version comparison".to_owned(),
                    ),
                    truncated: false,
                    total_bytes: 0,
                };
            };
            let format_version = |ver: i64| -> String {
                let mut lines: Vec<String> = messages
                    .iter()
                    .filter(|m| {
                        let meta: MailMetaReplyFlag =
                            serde_json::from_str(&m.raw_headers_json).unwrap_or_default();
                        !meta.is_reply && m.series_version == Some(ver)
                    })
                    .map(|m| {
                        let files = extract_diff_file_headers(&m.body_text);
                        if files.is_empty() {
                            format!("- {}", m.subject)
                        } else {
                            format!("- {} [files: {}]", m.subject, files.join(", "))
                        }
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push("- (no patches)".to_owned());
                }
                lines.join("\n")
            };
            let text = format!(
                "Inter-version summary: v{prev_v} -> v{curr_v}\n\n\
                 Previous (v{prev_v}):\n{}\n\n\
                 Current (v{curr_v}):\n{}\n",
                format_version(prev_v),
                format_version(curr_v),
            );
            bounded_section(
                AgentContextAttachment::InterVersionDiff,
                text,
                "no inter-version comparison data available",
            )
        }
    }
}

pub(super) fn extract_diff_file_headers(diff_text: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in diff_text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(b_path) = rest.split_whitespace().nth(1) {
                let cleaned = b_path.strip_prefix("b/").unwrap_or(b_path);
                if !cleaned.is_empty() && !files.iter().any(|f: &String| f == cleaned) {
                    files.push(cleaned.to_owned());
                }
            }
        }
    }
    files
}

pub(super) fn resolve_repo_symbol_index_context(worktree_path: &Path) -> MountedContextSection {
    const MAX_FILES: usize = 200;
    const MAX_SYMBOLS_PER_FILE: usize = 20;
    const MAX_FILE_READ_BYTES: u64 = 128 * 1024;

    let mut stack = vec![worktree_path.to_path_buf()];
    let mut file_count = 0usize;
    let mut lines = Vec::new();

    while let Some(dir) = stack.pop() {
        if file_count >= MAX_FILES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .collect();
        children.sort();
        for path in children {
            if file_count >= MAX_FILES {
                break;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if meta.is_dir() {
                if matches!(
                    name,
                    ".git" | "target" | "node_modules" | ".coranto" | "dist"
                ) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            file_count += 1;
            let rel = path
                .strip_prefix(worktree_path)
                .unwrap_or(&path)
                .display()
                .to_string();
            let mut symbols = Vec::new();
            if meta.len() <= MAX_FILE_READ_BYTES {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    for line in text.lines() {
                        let trimmed = line.trim_start();
                        if is_symbol_declaration_line(trimmed) {
                            let short = trimmed.chars().take(100).collect::<String>();
                            symbols.push(short);
                            if symbols.len() >= MAX_SYMBOLS_PER_FILE {
                                break;
                            }
                        }
                    }
                }
            }
            if symbols.is_empty() {
                lines.push(rel);
            } else {
                lines.push(format!("{rel}: {}", symbols.join(" | ")));
            }
        }
    }

    bounded_section(
        AgentContextAttachment::RepoSymbolIndex,
        lines.join("\n"),
        "worktree contains no indexable files",
    )
}

pub(super) fn is_symbol_declaration_line(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "pub fn ",
        "pub async fn ",
        "fn ",
        "async fn ",
        "pub struct ",
        "struct ",
        "pub enum ",
        "enum ",
        "pub trait ",
        "trait ",
        "impl ",
        "export function ",
        "export class ",
        "export interface ",
        "export type ",
        "function ",
        "class ",
        "def ",
    ];
    PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
}
