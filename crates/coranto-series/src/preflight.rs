use std::fs;
use std::path::{Path, PathBuf};

use coranto_approval::pre_send_dry_run;
use coranto_cli::CliRunner;
use coranto_core::{
    CoverLetterDraftDto, MailingListPatchDto, OutboundPayloadDto, PreSendValidationOptionsDto,
    SeriesCheckpatchResponse, SeriesMaintainersResponse, SeriesPreflightResponse,
};
use coranto_db::Database;

use crate::checkpatch::run_checkpatch;
use crate::cover::{format_cover_letter_body, validate_cover_letter_draft};
use crate::error::SeriesError;
use crate::git_ops::{format_patches_to_dir, list_series_commits, resolve_commit_oid};
use crate::maintainers::run_get_maintainer;
use crate::SeriesConfig;

/// Input bundle for running full immutable series preflight dry-run preview.
#[derive(Debug, Clone)]
pub struct SeriesPreflightInput<'a> {
    pub item_id: &'a str,
    pub canonical_worktree: &'a Path,
    pub base_ref: &'a str,
    pub cover_letter: &'a CoverLetterDraftDto,
    pub options: PreSendValidationOptionsDto,
    pub include_maintainers: bool,
    pub include_checkpatch: bool,
    pub actor: &'a str,
    pub now_unix_secs: i64,
}

/// Builds the canonical `OutboundPayloadDto::MailingListSeries` from a draft
/// and formatted patch files on disk.
pub fn build_series_payload(
    item_id: &str,
    cover_letter: &CoverLetterDraftDto,
    patch_files: &[PathBuf],
    target_revision: Option<String>,
) -> Result<OutboundPayloadDto, SeriesError> {
    let mut patches = Vec::with_capacity(patch_files.len());
    for (idx, path) in patch_files.iter().enumerate() {
        let content = fs::read_to_string(path)?;
        let subject = extract_patch_subject(&content).unwrap_or_else(|| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("patch-{}", idx + 1))
        });
        patches.push(MailingListPatchDto {
            index: u32::try_from(idx + 1).unwrap_or(u32::MAX),
            subject,
            body: content,
        });
    }

    let formatted_cover = format_cover_letter_body(cover_letter, patches.len());
    Ok(OutboundPayloadDto::MailingListSeries {
        item_id: item_id.to_owned(),
        cover_letter: formatted_cover,
        patches,
        to: cover_letter.to.clone(),
        cc: cover_letter.cc.clone(),
        trailers: cover_letter.trailers.clone(),
        target_revision,
    })
}

/// Runs complete series preflight (format-patch, optional `get_maintainer.pl`,
/// optional `checkpatch.pl --strict`, and `coranto-approval::pre_send_dry_run`)
/// and persists an immutable `AuditEventKind::DryRunSnapshot` row in SQLite.
///
/// Guarantees ZERO outbound transmission (`git send-email` and `b4 send` are
/// never invoked).
pub async fn run_series_preflight(
    runner: &CliRunner,
    config: &SeriesConfig,
    db: &Database,
    input: SeriesPreflightInput<'_>,
) -> Result<SeriesPreflightResponse, SeriesError> {
    let _cover_warnings = validate_cover_letter_draft(input.cover_letter)?;
    let _commits =
        list_series_commits(runner, config, input.canonical_worktree, input.base_ref).await?;
    let head_oid = resolve_commit_oid(runner, config, input.canonical_worktree, "HEAD").await?;

    let (_temp_dir, patch_files) = format_patches_to_dir(
        runner,
        config,
        input.canonical_worktree,
        input.base_ref,
        input.cover_letter.version,
    )
    .await?;

    let maintainers: Option<SeriesMaintainersResponse> = if input.include_maintainers {
        Some(run_get_maintainer(runner, config, input.canonical_worktree, &patch_files).await?)
    } else {
        None
    };

    let checkpatch: Option<SeriesCheckpatchResponse> = if input.include_checkpatch {
        Some(run_checkpatch(runner, config, input.canonical_worktree, &patch_files).await?)
    } else {
        None
    };

    let payload = build_series_payload(
        input.item_id,
        input.cover_letter,
        &patch_files,
        Some(head_oid),
    )?;

    // No daemon-verified build evidence in M3.3a, matching handlers_outbound.rs.
    let dry_run = pre_send_dry_run(
        db,
        &payload,
        input.options,
        None,
        Some(input.item_id),
        input.actor,
        input.now_unix_secs,
    )
    .await?;

    Ok(SeriesPreflightResponse {
        ok: dry_run.report.ok,
        payload_sha256: dry_run.report.payload_sha256,
        dry_run_audit_id: dry_run.dry_run_audit_id,
        errors: dry_run.report.errors,
        warnings: dry_run.report.warnings,
        payload,
        maintainers,
        checkpatch,
    })
}

fn extract_patch_subject(patch_text: &str) -> Option<String> {
    let mut lines = patch_text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix("Subject:") {
            let mut subject = rest.trim().to_owned();
            while let Some(next) = lines.peek() {
                if next.starts_with(' ') || next.starts_with('\t') {
                    subject.push(' ');
                    subject.push_str(next.trim());
                    lines.next();
                } else {
                    break;
                }
            }
            if !subject.is_empty() {
                return Some(subject);
            }
        }
    }
    None
}
