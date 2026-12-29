use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use coranto_core::{
    ContextExpandDirection, DiffContextResponse, DiffContextSide, DiffFileDto, DiffFileStatus,
    DiffLineKind, ItemDiffResponse, ProtocolKind, RangeDiffEntryDto, RangeDiffEntryStatus,
    RangeDiffResponse, SetFileViewedRequest, SetFileViewedResponse, UnavailableReason,
    WsServerEvent,
};
use coranto_db::store::{get_item_tx, set_file_viewed_tx};
use coranto_db::{DbError, FileViewedStateRecord, MailMessageRecord};
use coranto_mail::parse_series_subject;
use serde::Deserialize;

use crate::diff_parser::{parse_range_diff, parse_unified_diff};
use crate::error::HttpError;
use crate::git_read::{
    ensure_local_git_repo, read_git_blob_lines, resolve_merge_base, run_git_range_diff,
    validate_git_ref, validate_repo_relative_path,
};
use crate::handlers::{require_mutation_auth, require_session};
use crate::server::AppState;
use crate::session::unix_secs_now;

const DEFAULT_CONTEXT_LINES: u32 = 20;
const MAX_CONTEXT_LINES: u32 = 200;

#[derive(Debug, Default, Deserialize)]
pub struct DiffQuery {
    pub revision: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DiffContextQuery {
    pub revision: Option<String>,
    pub file_path: String,
    pub side: Option<String>,
    pub direction: Option<String>,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub lines: Option<u32>,
    pub message_id: Option<String>,
    pub patch_index: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RangeDiffQuery {
    pub from_revision: Option<String>,
    pub to_revision: Option<String>,
    pub from_base: Option<String>,
    pub from_head: Option<String>,
    pub to_base: Option<String>,
    pub to_head: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MailMetaFlags {
    #[serde(default)]
    is_reply: bool,
    #[serde(default)]
    has_patch_tag: Option<bool>,
    #[serde(default)]
    is_cover_letter: bool,
}

fn parse_mail_meta(raw_headers_json: &str) -> MailMetaFlags {
    serde_json::from_str(raw_headers_json).unwrap_or_default()
}

fn is_non_reply_patch(meta: &MailMetaFlags) -> bool {
    !meta.is_reply && meta.has_patch_tag != Some(false)
}

fn is_cover_letter_message(msg: &MailMessageRecord, meta: &MailMetaFlags) -> bool {
    meta.is_cover_letter || (msg.patch_index == Some(0) && msg.patch_total.is_some_and(|t| t > 0))
}

fn parse_canonical_mail_version(rev: &str) -> Option<i64> {
    let digits = rev.strip_prefix('v')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ver: i64 = digits.parse().ok()?;
    if ver >= 1 && format!("v{ver}") == rev {
        Some(ver)
    } else {
        None
    }
}

fn map_db_err(err: DbError) -> HttpError {
    if err.is_foreign_key_violation() {
        return HttpError::bad_request("foreign_key_violation", err.to_string());
    }
    HttpError::internal("db_error", err.to_string())
}

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

async fn load_item_diff_files(
    state: &AppState,
    item_id: &str,
    protocol: ProtocolKind,
    latest_revision: &str,
    requested_revision: Option<&str>,
) -> Result<(String, Vec<String>, Vec<DiffFileDto>, Option<String>), HttpError> {
    match protocol {
        ProtocolKind::GithubPr => {
            let metas = state
                .db
                .list_pr_diff_metas(item_id)
                .await
                .map_err(map_db_err)?;
            let available: Vec<String> = metas.iter().map(|m| m.head_sha.clone()).collect();
            let revision = match requested_revision {
                Some("") => {
                    return Err(HttpError::bad_request(
                        "invalid_revision",
                        "revision must not be empty",
                    ));
                }
                Some(rev) => {
                    if !available.iter().any(|r| r == rev) {
                        return Err(HttpError::not_found(
                            "revision_not_found",
                            format!("revision `{rev}` not found for item `{item_id}`"),
                        ));
                    }
                    rev.to_owned()
                }
                None if available.iter().any(|m| m == latest_revision) => {
                    latest_revision.to_owned()
                }
                None => match available.last() {
                    Some(last) => last.clone(),
                    None => {
                        return Ok((latest_revision.to_owned(), available, Vec::new(), None));
                    }
                },
            };
            let diff_opt = state
                .db
                .get_pr_diff(item_id, &revision)
                .await
                .map_err(map_db_err)?;
            let (files, base_sha) = match diff_opt {
                Some(diff) => {
                    let base = if diff.base_sha.trim().is_empty() {
                        None
                    } else {
                        Some(diff.base_sha)
                    };
                    (parse_unified_diff(&diff.raw_diff), base)
                }
                None => (Vec::new(), None),
            };
            Ok((revision, available, files, base_sha))
        }
        ProtocolKind::MailingList => {
            let messages = state
                .db
                .list_mail_messages(item_id)
                .await
                .map_err(map_db_err)?;
            let mut versions = BTreeSet::new();
            for msg in &messages {
                let meta = parse_mail_meta(&msg.raw_headers_json);
                if !is_non_reply_patch(&meta) {
                    continue;
                }
                if let Some(v) = msg.series_version {
                    versions.insert(v);
                }
            }
            let available: Vec<String> = versions.iter().map(|v| format!("v{v}")).collect();
            let revision = match requested_revision {
                Some("") => {
                    return Err(HttpError::bad_request(
                        "invalid_revision",
                        "revision must not be empty",
                    ));
                }
                Some(rev) => {
                    // Strict exact match against canonical `available_revisions` so
                    // typos (`typo`) or non-canonical spellings (`V2`, `v02`) cannot
                    // concatenate all revisions or split `Viewed` keys.
                    if !available.iter().any(|v| v == rev) {
                        return Err(HttpError::not_found(
                            "revision_not_found",
                            format!("revision `{rev}` not found for item `{item_id}`"),
                        ));
                    }
                    rev.to_owned()
                }
                None if available.iter().any(|v| v == latest_revision) => {
                    latest_revision.to_owned()
                }
                None => match available.last() {
                    Some(last) => last.clone(),
                    None => {
                        return Ok((latest_revision.to_owned(), available, Vec::new(), None));
                    }
                },
            };
            let target_ver: i64 = parse_canonical_mail_version(&revision).ok_or_else(|| {
                HttpError::not_found(
                    "revision_not_found",
                    format!("revision `{revision}` not found for item `{item_id}`"),
                )
            })?;

            let mut patch_msgs: Vec<&MailMessageRecord> = messages
                .iter()
                .filter(|m| {
                    let meta = parse_mail_meta(&m.raw_headers_json);
                    is_non_reply_patch(&meta)
                        && !is_cover_letter_message(m, &meta)
                        && m.series_version == Some(target_ver)
                })
                .collect();
            patch_msgs.sort_by(|a, b| {
                a.patch_index
                    .unwrap_or(i64::MAX)
                    .cmp(&b.patch_index.unwrap_or(i64::MAX))
                    .then_with(|| a.sent_at.cmp(&b.sent_at))
                    .then_with(|| a.message_id.cmp(&b.message_id))
            });

            let mut files = Vec::new();
            for msg in patch_msgs {
                let mut parsed = parse_unified_diff(&msg.body_text);
                for f in &mut parsed {
                    f.patch_index = msg.patch_index;
                    f.message_id = Some(msg.message_id.clone());
                }
                files.extend(parsed);
            }
            Ok((revision, available, files, None))
        }
    }
}

/// `GET /api/v1/items/:item_id/diff`
pub async fn get_item_diff_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<ItemDiffResponse>, HttpError> {
    require_session(&state, &headers)?;
    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let (revision, available_revisions, mut files, _base_sha) = load_item_diff_files(
        &state,
        &item.id,
        item.protocol,
        &item.latest_revision,
        query.revision.as_deref(),
    )
    .await?;

    let viewed_rows = state
        .db
        .list_file_viewed_states(&item.id, &revision)
        .await
        .map_err(map_db_err)?;
    let viewed_map: HashMap<String, bool> = viewed_rows
        .into_iter()
        .map(|v| (v.file_path, v.viewed))
        .collect();

    let mut total_additions = 0u32;
    let mut total_deletions = 0u32;
    let mut viewed_count = 0u32;
    for file in &mut files {
        total_additions = total_additions.saturating_add(file.additions);
        total_deletions = total_deletions.saturating_add(file.deletions);
        let is_viewed = viewed_map.get(&file.display_path).copied().unwrap_or(false);
        file.viewed = is_viewed;
        if is_viewed {
            viewed_count = viewed_count.saturating_add(1);
        }
    }

    Ok(Json(ItemDiffResponse {
        item_id: item.id,
        protocol: item.protocol,
        revision,
        available_revisions,
        files,
        total_additions,
        total_deletions,
        viewed_count,
    }))
}

fn unavailable_context(
    item_id: String,
    revision: String,
    file_path: String,
    side: DiffContextSide,
    reason: UnavailableReason,
    message: String,
) -> Json<DiffContextResponse> {
    Json(DiffContextResponse {
        available: false,
        item_id,
        revision,
        file_path,
        side,
        start_line: 0,
        end_line: 0,
        has_more: false,
        lines: Vec::new(),
        unavailable_reason: Some(reason),
        unavailable_message: Some(message),
    })
}

/// `GET /api/v1/items/:item_id/diff/context`
pub async fn get_diff_context_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<DiffContextQuery>,
) -> Result<Json<DiffContextResponse>, HttpError> {
    require_session(&state, &headers)?;

    let file_path = validate_repo_relative_path(&query.file_path)
        .map_err(|msg| HttpError::bad_request("invalid_file_path", msg))?;
    let side = match query.side.as_deref() {
        None | Some("new") => DiffContextSide::New,
        Some("old") => DiffContextSide::Old,
        Some(other) => {
            return Err(HttpError::bad_request(
                "invalid_side",
                format!("unknown side `{other}` (expected `old` or `new`)"),
            ));
        }
    };
    let direction = match query.direction.as_deref() {
        None => None,
        Some("up") => Some(ContextExpandDirection::Up),
        Some("down") => Some(ContextExpandDirection::Down),
        Some(other) => {
            return Err(HttpError::bad_request(
                "invalid_direction",
                format!("unknown direction `{other}` (expected `up` or `down`)"),
            ));
        }
    };
    let line_count = query
        .lines
        .unwrap_or(DEFAULT_CONTEXT_LINES)
        .clamp(1, MAX_CONTEXT_LINES);

    let (start_line, end_line) = match (query.start_line, query.end_line, direction) {
        (Some(s), Some(e), None) => {
            if s == 0 || e < s {
                return Err(HttpError::bad_request(
                    "invalid_line_range",
                    "start_line must be >= 1 and end_line >= start_line",
                ));
            }
            (s, e.min(s.saturating_add(MAX_CONTEXT_LINES - 1)))
        }
        (s_opt, e_opt, Some(ContextExpandDirection::Up)) => {
            let anchor = e_opt.or(s_opt).unwrap_or(0);
            if anchor == 0 {
                return Err(HttpError::bad_request(
                    "invalid_line_range",
                    "direction=up requires start_line or end_line >= 1",
                ));
            }
            let start = anchor.saturating_sub(line_count - 1).max(1);
            (start, anchor)
        }
        (s_opt, e_opt, _) => {
            let anchor = s_opt.or(e_opt).unwrap_or(1);
            if anchor == 0 {
                return Err(HttpError::bad_request(
                    "invalid_line_range",
                    "start_line must be >= 1",
                ));
            }
            (anchor, anchor.saturating_add(line_count - 1))
        }
    };

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;
    let repo = state
        .db
        .get_repository(&item.repo_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{}` not found", item.repo_id),
            )
        })?;

    // Strict validation: revision MUST exist in stored revisions for this item.
    let (revision, _available_revs, files, pr_base_sha) = load_item_diff_files(
        &state,
        &item.id,
        item.protocol,
        &item.latest_revision,
        query.revision.as_deref(),
    )
    .await?;

    // Strict validation: file_path MUST belong to this revision's diff.
    let matches: Vec<&DiffFileDto> = files
        .iter()
        .filter(|f| {
            let path_ok = f.display_path == file_path
                || f.new_path.as_deref() == Some(file_path.as_str())
                || f.old_path.as_deref() == Some(file_path.as_str());
            if !path_ok {
                return false;
            }
            if let Some(ref mid) = query.message_id {
                if f.message_id.as_deref() != Some(mid.as_str()) {
                    return false;
                }
            }
            if let Some(pidx) = query.patch_index {
                if f.patch_index != Some(pidx) {
                    return false;
                }
            }
            true
        })
        .collect();

    if matches.is_empty() {
        return Err(HttpError::not_found(
            "file_not_found_in_revision",
            format!("file `{file_path}` is not present in revision `{revision}`"),
        ));
    }
    if matches.len() > 1 {
        return Err(HttpError::bad_request(
            "ambiguous_patch_file",
            format!(
                "file `{file_path}` is modified by multiple patches in revision `{revision}`; pass `message_id` or `patch_index` to disambiguate"
            ),
        ));
    }
    let matched_file = matches[0];

    if matched_file.status == DiffFileStatus::Binary {
        return Ok(unavailable_context(
            item.id,
            revision,
            file_path,
            side,
            UnavailableReason::BinaryFile,
            "cannot expand context for a binary file".to_owned(),
        ));
    }
    match side {
        DiffContextSide::Old
            if matched_file.status == DiffFileStatus::Added || matched_file.old_path.is_none() =>
        {
            return Ok(unavailable_context(
                item.id,
                revision,
                file_path,
                side,
                UnavailableReason::SideUnavailable,
                "old side does not exist for an added file".to_owned(),
            ));
        }
        DiffContextSide::New
            if matched_file.status == DiffFileStatus::Deleted
                || matched_file.new_path.is_none() =>
        {
            return Ok(unavailable_context(
                item.id,
                revision,
                file_path,
                side,
                UnavailableReason::SideUnavailable,
                "new side does not exist for a deleted file".to_owned(),
            ));
        }
        _ => {}
    }

    let repo_path = match ensure_local_git_repo(
        &state.git_bin,
        &state.cli_runner,
        repo.local_git_path.as_deref(),
        state.cli_timeout,
        state.shutdown.child_token(),
    )
    .await
    {
        Ok(p) => p,
        Err((reason, msg)) => {
            return Ok(unavailable_context(
                item.id, revision, file_path, side, reason, msg,
            ));
        }
    };

    // Build safe candidate git blob specs:
    // 1. Direct validated hex blob OID from `index <old>..<new>`.
    // 2. For GitHub PR `new` side: `<head_sha>:<new_path>`.
    // 3. For GitHub PR `old` side: `<merge-base(base_sha, head_sha)>:<old_path>`
    //    (never read from an advanced `base_sha` tip!).
    let mut candidates = Vec::new();
    let oid_opt = match side {
        DiffContextSide::Old => matched_file.old_oid.as_deref(),
        DiffContextSide::New => matched_file.new_oid.as_deref(),
    };
    if let Some(oid) = oid_opt {
        if validate_git_ref(oid).is_ok() {
            candidates.push(oid.to_owned());
        }
    }

    let mut merge_base_err: Option<(UnavailableReason, String)> = None;
    if item.protocol == ProtocolKind::GithubPr {
        let path_for_commit = match side {
            DiffContextSide::Old => matched_file.old_path.as_deref(),
            DiffContextSide::New => matched_file.new_path.as_deref(),
        };
        if let Some(p) = path_for_commit {
            if validate_repo_relative_path(p).is_ok() {
                match side {
                    DiffContextSide::New => {
                        if validate_git_ref(&revision).is_ok() {
                            candidates.push(format!("{revision}:{p}"));
                        }
                    }
                    DiffContextSide::Old => {
                        if let Some(base_sha) = pr_base_sha.as_deref() {
                            if validate_git_ref(base_sha).is_ok()
                                && validate_git_ref(&revision).is_ok()
                            {
                                match resolve_merge_base(
                                    &state.git_bin,
                                    &state.cli_runner,
                                    repo_path,
                                    base_sha,
                                    &revision,
                                    state.cli_timeout,
                                    state.shutdown.child_token(),
                                )
                                .await
                                {
                                    Ok(mb) => candidates.push(format!("{mb}:{p}")),
                                    Err(err) => merge_base_err = Some(err),
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if candidates.is_empty() {
        let (reason, msg) = merge_base_err.unwrap_or((
            UnavailableReason::MissingGitObjects,
            "no git blob OID or commit reference available for this file".to_owned(),
        ));
        return Ok(unavailable_context(
            item.id, revision, file_path, side, reason, msg,
        ));
    }

    let mut last_err = merge_base_err.unwrap_or((
        UnavailableReason::MissingGitObjects,
        "requested git object not found in local repository".to_owned(),
    ));
    for spec in candidates {
        match read_git_blob_lines(
            &state.git_bin,
            &state.cli_runner,
            repo_path,
            &spec,
            start_line,
            end_line,
            state.cli_timeout,
            state.shutdown.child_token(),
        )
        .await
        {
            Ok((lines, total_lines)) => {
                if lines.is_empty() {
                    return Ok(Json(DiffContextResponse {
                        available: true,
                        item_id: item.id,
                        revision,
                        file_path,
                        side,
                        start_line: 0,
                        end_line: 0,
                        has_more: false,
                        lines,
                        unavailable_reason: None,
                        unavailable_message: None,
                    }));
                }
                let actual_start = lines.first().map(|l| l.line_number).unwrap_or(0);
                let actual_end = lines.last().map(|l| l.line_number).unwrap_or(0);
                let has_more = match direction {
                    Some(ContextExpandDirection::Up) => actual_start > 1,
                    Some(ContextExpandDirection::Down) => actual_end < total_lines,
                    None => actual_start > 1 || actual_end < total_lines,
                };
                return Ok(Json(DiffContextResponse {
                    available: true,
                    item_id: item.id,
                    revision,
                    file_path,
                    side,
                    start_line: actual_start,
                    end_line: actual_end,
                    has_more,
                    lines,
                    unavailable_reason: None,
                    unavailable_message: None,
                }));
            }
            Err(err @ (UnavailableReason::BinaryFile | UnavailableReason::FileTooLarge, _)) => {
                return Ok(unavailable_context(
                    item.id, revision, file_path, side, err.0, err.1,
                ));
            }
            Err(err) => last_err = err,
        }
    }

    Ok(unavailable_context(
        item.id, revision, file_path, side, last_err.0, last_err.1,
    ))
}

fn unavailable_range_diff(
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

struct MailPatchSnapshot {
    index: u32,
    title: String,
    norm_title: String,
    canonical_diff: String,
    diff_lines: Vec<String>,
}

fn build_mail_patch_snapshot(msg: &MailMessageRecord, fallback_index: u32) -> MailPatchSnapshot {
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

fn render_mail_patch_delta(old_lines: &[String], new_lines: &[String]) -> String {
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

fn compute_mail_range_diff_entries(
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

fn ref_is_allowed(candidate: &str, allowed_lower: &HashSet<String>) -> bool {
    let lower = candidate.trim().to_ascii_lowercase();
    !lower.is_empty() && allowed_lower.contains(&lower)
}

/// `GET /api/v1/items/:item_id/range-diff`
pub async fn get_range_diff_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Query(query): Query<RangeDiffQuery>,
) -> Result<Json<RangeDiffResponse>, HttpError> {
    require_session(&state, &headers)?;

    let from_rev_opt = validate_opt_ref(query.from_revision.as_deref(), "invalid_revision")?;
    let to_rev_opt = validate_opt_ref(query.to_revision.as_deref(), "invalid_revision")?;
    if matches!(query.from_revision.as_deref(), Some(""))
        || matches!(query.to_revision.as_deref(), Some(""))
    {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "from_revision and to_revision must not be empty",
        ));
    }
    let from_base_override = validate_opt_ref(query.from_base.as_deref(), "invalid_base")?;
    let from_head_override = validate_opt_ref(query.from_head.as_deref(), "invalid_head")?;
    let to_base_override = validate_opt_ref(query.to_base.as_deref(), "invalid_base")?;
    let to_head_override = validate_opt_ref(query.to_head.as_deref(), "invalid_head")?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    if item.protocol == ProtocolKind::MailingList {
        let override_count = [
            from_base_override.is_some(),
            from_head_override.is_some(),
            to_base_override.is_some(),
            to_head_override.is_some(),
        ]
        .into_iter()
        .filter(|&b| b)
        .count();

        if override_count > 0 {
            if override_count != 4 {
                return Err(HttpError::bad_request(
                    "incomplete_range_override",
                    "all four git endpoints (from_base, from_head, to_base, to_head) are required when overriding mailing list range-diff",
                ));
            }
            let (Some(from_base), Some(from_head), Some(to_base), Some(to_head)) = (
                from_base_override,
                from_head_override,
                to_base_override,
                to_head_override,
            ) else {
                unreachable!("override_count == 4");
            };

            let mut allowed = HashSet::new();
            if let Some(wt) = state
                .db
                .get_worktree_by_item(&item.id)
                .await
                .map_err(map_db_err)?
            {
                let base = wt.base_commit.trim().to_ascii_lowercase();
                if !base.is_empty() {
                    allowed.insert(base);
                }
            }
            for endpoint in [&from_base, &from_head, &to_base, &to_head] {
                if !ref_is_allowed(endpoint, &allowed) {
                    return Err(HttpError::bad_request(
                        "revision_not_in_item",
                        format!(
                            "git ref `{endpoint}` does not belong to mailing list item `{}`",
                            item.id
                        ),
                    ));
                }
            }

            let repo = state
                .db
                .get_repository(&item.repo_id)
                .await
                .map_err(map_db_err)?
                .ok_or_else(|| {
                    HttpError::not_found(
                        "repo_not_found",
                        format!("repository `{}` not found", item.repo_id),
                    )
                })?;
            let from_rev = from_rev_opt.unwrap_or_else(|| from_head.clone());
            let to_rev = to_rev_opt.unwrap_or_else(|| to_head.clone());
            let repo_path = match ensure_local_git_repo(
                &state.git_bin,
                &state.cli_runner,
                repo.local_git_path.as_deref(),
                state.cli_timeout,
                state.shutdown.child_token(),
            )
            .await
            {
                Ok(p) => p,
                Err((reason, msg)) => {
                    return Ok(unavailable_range_diff(
                        item.id, from_rev, to_rev, reason, msg,
                    ));
                }
            };
            return match run_git_range_diff(
                &state.git_bin,
                &state.cli_runner,
                repo_path,
                &from_base,
                &from_head,
                &to_base,
                &to_head,
                state.cli_timeout,
                state.shutdown.child_token(),
            )
            .await
            {
                Ok(raw_output) => {
                    let entries = parse_range_diff(&raw_output);
                    Ok(Json(RangeDiffResponse {
                        available: true,
                        item_id: item.id,
                        from_revision: from_rev,
                        to_revision: to_rev,
                        from_range: Some(format!("{from_base}..{from_head}")),
                        to_range: Some(format!("{to_base}..{to_head}")),
                        entries,
                        raw_output,
                        unavailable_reason: None,
                        unavailable_message: None,
                    }))
                }
                Err((reason, msg)) => Ok(unavailable_range_diff(
                    item.id, from_rev, to_rev, reason, msg,
                )),
            };
        }

        // Standard offline deterministic patch-level range-diff from stored mail messages.
        let messages = state
            .db
            .list_mail_messages(&item.id)
            .await
            .map_err(map_db_err)?;
        let mut by_ver: BTreeMap<i64, Vec<&MailMessageRecord>> = BTreeMap::new();
        for msg in &messages {
            let meta = parse_mail_meta(&msg.raw_headers_json);
            if !is_non_reply_patch(&meta) || is_cover_letter_message(msg, &meta) {
                continue;
            }
            if let Some(v) = msg.series_version {
                by_ver.entry(v).or_default().push(msg);
            }
        }
        for list in by_ver.values_mut() {
            list.sort_by(|a, b| {
                a.patch_index
                    .unwrap_or(i64::MAX)
                    .cmp(&b.patch_index.unwrap_or(i64::MAX))
                    .then_with(|| a.sent_at.cmp(&b.sent_at))
                    .then_with(|| a.message_id.cmp(&b.message_id))
            });
        }

        let (from_ver, to_ver) = match (from_rev_opt.as_deref(), to_rev_opt.as_deref()) {
            (Some(f), Some(t)) => {
                let Some(fv) = parse_canonical_mail_version(f) else {
                    return Ok(unavailable_range_diff(
                        item.id,
                        f.to_owned(),
                        t.to_owned(),
                        UnavailableReason::InvalidRevision,
                        format!("invalid mailing list revision `{f}` (expected `v<N>`)"),
                    ));
                };
                let Some(tv) = parse_canonical_mail_version(t) else {
                    return Ok(unavailable_range_diff(
                        item.id,
                        f.to_owned(),
                        t.to_owned(),
                        UnavailableReason::InvalidRevision,
                        format!("invalid mailing list revision `{t}` (expected `v<N>`)"),
                    ));
                };
                (fv, tv)
            }
            (None, None) => {
                let vers: Vec<i64> = by_ver.keys().copied().collect();
                if vers.len() < 2 {
                    let only = vers
                        .last()
                        .map(|v| format!("v{v}"))
                        .unwrap_or_else(|| item.latest_revision.clone());
                    return Ok(unavailable_range_diff(
                        item.id,
                        only.clone(),
                        only,
                        UnavailableReason::MissingRangeMetadata,
                        "fewer than two stored patch revisions available for mailing list range-diff"
                            .to_owned(),
                    ));
                }
                (vers[vers.len() - 2], vers[vers.len() - 1])
            }
            _ => {
                return Err(HttpError::bad_request(
                    "invalid_revision",
                    "specify both from_revision and to_revision, or omit both to compare the latest two versions",
                ));
            }
        };

        let from_label = format!("v{from_ver}");
        let to_label = format!("v{to_ver}");
        let (Some(from_msgs), Some(to_msgs)) = (by_ver.get(&from_ver), by_ver.get(&to_ver)) else {
            return Ok(unavailable_range_diff(
                item.id,
                from_label,
                to_label,
                UnavailableReason::MissingRangeMetadata,
                format!("missing stored patch messages for revision `v{from_ver}` or `v{to_ver}`"),
            ));
        };

        let from_snaps: Vec<MailPatchSnapshot> = from_msgs
            .iter()
            .enumerate()
            .map(|(i, m)| build_mail_patch_snapshot(m, u32::try_from(i + 1).unwrap_or(u32::MAX)))
            .collect();
        let to_snaps: Vec<MailPatchSnapshot> = to_msgs
            .iter()
            .enumerate()
            .map(|(i, m)| build_mail_patch_snapshot(m, u32::try_from(i + 1).unwrap_or(u32::MAX)))
            .collect();

        let (entries, raw_output) = compute_mail_range_diff_entries(&from_snaps, &to_snaps);
        return Ok(Json(RangeDiffResponse {
            available: true,
            item_id: item.id,
            from_revision: from_label,
            to_revision: to_label,
            from_range: Some(format!("v{from_ver} ({} patch(es))", from_snaps.len())),
            to_range: Some(format!("v{to_ver} ({} patch(es))", to_snaps.len())),
            entries,
            raw_output,
            unavailable_reason: None,
            unavailable_message: None,
        }));
    }

    // GitHub PR mode: require explicit from/to revisions and restrict every
    // git ref endpoint strictly to SHAs stored for this PR item.
    let (Some(from_rev), Some(to_rev)) = (from_rev_opt, to_rev_opt) else {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "from_revision and to_revision are required for GitHub PR range-diff",
        ));
    };

    let metas = state
        .db
        .list_pr_diff_metas(&item.id)
        .await
        .map_err(map_db_err)?;
    let pr_commits = state
        .db
        .list_pr_commits(&item.id)
        .await
        .map_err(map_db_err)?;
    let mut allowed_shas = HashSet::new();
    if !item.latest_revision.trim().is_empty() {
        allowed_shas.insert(item.latest_revision.trim().to_ascii_lowercase());
    }
    for m in &metas {
        if !m.head_sha.trim().is_empty() {
            allowed_shas.insert(m.head_sha.trim().to_ascii_lowercase());
        }
        if !m.base_sha.trim().is_empty() {
            allowed_shas.insert(m.base_sha.trim().to_ascii_lowercase());
        }
    }
    for c in &pr_commits {
        if !c.commit_sha.trim().is_empty() {
            allowed_shas.insert(c.commit_sha.trim().to_ascii_lowercase());
        }
    }

    let from_base = from_base_override.or_else(|| {
        metas
            .iter()
            .find(|m| m.head_sha == from_rev)
            .map(|m| m.base_sha.clone())
            .filter(|s| !s.trim().is_empty())
    });
    let to_base = to_base_override.or_else(|| {
        metas
            .iter()
            .find(|m| m.head_sha == to_rev)
            .map(|m| m.base_sha.clone())
            .filter(|s| !s.trim().is_empty())
    });
    let from_head = from_head_override.unwrap_or_else(|| from_rev.clone());
    let to_head = to_head_override.unwrap_or_else(|| to_rev.clone());

    let (Some(from_base), Some(to_base)) = (from_base, to_base) else {
        return Ok(unavailable_range_diff(
            item.id,
            from_rev,
            to_rev,
            UnavailableReason::MissingRangeMetadata,
            "missing explicit git base/head commit metadata for range-diff".to_owned(),
        ));
    };

    for endpoint in [&from_base, &from_head, &to_base, &to_head] {
        if !ref_is_allowed(endpoint, &allowed_shas) {
            return Err(HttpError::bad_request(
                "revision_not_in_item",
                format!(
                    "git ref `{endpoint}` does not belong to GitHub PR item `{}`",
                    item.id
                ),
            ));
        }
    }

    let repo = state
        .db
        .get_repository(&item.repo_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{}` not found", item.repo_id),
            )
        })?;

    let repo_path = match ensure_local_git_repo(
        &state.git_bin,
        &state.cli_runner,
        repo.local_git_path.as_deref(),
        state.cli_timeout,
        state.shutdown.child_token(),
    )
    .await
    {
        Ok(p) => p,
        Err((reason, msg)) => {
            return Ok(unavailable_range_diff(
                item.id, from_rev, to_rev, reason, msg,
            ));
        }
    };

    if let Err(msg) = validate_git_ref(&from_base)
        .and_then(|_| validate_git_ref(&from_head))
        .and_then(|_| validate_git_ref(&to_base))
        .and_then(|_| validate_git_ref(&to_head))
    {
        return Ok(unavailable_range_diff(
            item.id,
            from_rev,
            to_rev,
            UnavailableReason::InvalidRevision,
            msg,
        ));
    }

    match run_git_range_diff(
        &state.git_bin,
        &state.cli_runner,
        repo_path,
        &from_base,
        &from_head,
        &to_base,
        &to_head,
        state.cli_timeout,
        state.shutdown.child_token(),
    )
    .await
    {
        Ok(raw_output) => {
            let entries = parse_range_diff(&raw_output);
            Ok(Json(RangeDiffResponse {
                available: true,
                item_id: item.id,
                from_revision: from_rev,
                to_revision: to_rev,
                from_range: Some(format!("{from_base}..{from_head}")),
                to_range: Some(format!("{to_base}..{to_head}")),
                entries,
                raw_output,
                unavailable_reason: None,
                unavailable_message: None,
            }))
        }
        Err((reason, msg)) => Ok(unavailable_range_diff(
            item.id, from_rev, to_rev, reason, msg,
        )),
    }
}

fn validate_opt_ref(raw: Option<&str>, code: &'static str) -> Result<Option<String>, HttpError> {
    match raw.filter(|s| !s.trim().is_empty()) {
        Some(val) => validate_git_ref(val)
            .map(Some)
            .map_err(|msg| HttpError::bad_request(code, msg)),
        None => Ok(None),
    }
}

/// `PUT /api/v1/items/:item_id/viewed`
///
/// Validates both `revision` and `file_path` against the item's actual stored
/// diff before persisting so ghost `Viewed` entries cannot be created.
pub async fn set_file_viewed_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
    Json(req): Json<SetFileViewedRequest>,
) -> Result<Json<SetFileViewedResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;

    if req.revision.is_empty() || req.revision.contains('\0') {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "revision must be non-empty and must not contain NUL bytes",
        ));
    }
    let file_path = validate_repo_relative_path(&req.file_path)
        .map_err(|msg| HttpError::bad_request("invalid_file_path", msg))?;

    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let (canonical_rev, _avail, files, _base) = load_item_diff_files(
        &state,
        &item.id,
        item.protocol,
        &item.latest_revision,
        Some(&req.revision),
    )
    .await?;

    let canonical_path = if let Some(exact) = files.iter().find(|f| f.display_path == file_path) {
        exact.display_path.clone()
    } else {
        let mut fallback_matches: Vec<&str> = files
            .iter()
            .filter(|f| {
                f.new_path.as_deref() == Some(file_path.as_str())
                    || f.old_path.as_deref() == Some(file_path.as_str())
            })
            .map(|f| f.display_path.as_str())
            .collect();
        fallback_matches.sort_unstable();
        fallback_matches.dedup();
        match fallback_matches.as_slice() {
            [single] => (*single).to_owned(),
            [] => {
                return Err(HttpError::not_found(
                    "file_not_found_in_revision",
                    format!("file `{file_path}` is not present in revision `{canonical_rev}`"),
                ));
            }
            _ => {
                return Err(HttpError::bad_request(
                    "ambiguous_file_path",
                    format!(
                        "file `{file_path}` matches multiple diff entries in revision `{canonical_rev}`; use exact display_path"
                    ),
                ));
            }
        }
    };

    let updated_at = now_i64();
    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let persisted_item = get_item_tx(&mut tx, &item.id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    set_file_viewed_tx(
        &mut tx,
        &FileViewedStateRecord {
            item_id: persisted_item.id.clone(),
            revision: canonical_rev.clone(),
            file_path: canonical_path.clone(),
            viewed: req.viewed,
            updated_at,
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|e| map_db_err(DbError::from(e)))?;

    state.events.publish(WsServerEvent::FileViewedUpdated {
        item_id: persisted_item.id.clone(),
        repo_id: persisted_item.repo_id,
        revision: canonical_rev.clone(),
        file_path: canonical_path.clone(),
        viewed: req.viewed,
        updated_at,
    });

    Ok(Json(SetFileViewedResponse {
        item_id: persisted_item.id,
        revision: canonical_rev,
        file_path: canonical_path,
        viewed: req.viewed,
        updated_at,
    }))
}
