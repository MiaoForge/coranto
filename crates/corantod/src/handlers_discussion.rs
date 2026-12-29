use std::collections::{BTreeMap, HashMap, HashSet};

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use coranto_core::{DiscussionMessageDto, FileLineRef, ItemDiscussionResponse, ProtocolKind};
use coranto_db::inbox::get_inbox_item_summary_tx;
use coranto_db::store::{get_pr_record_tx, list_mail_messages_tx, list_pr_comments_tx};
use coranto_db::{DbError, MailMessageRecord, PrCommentRecord};
use coranto_mail::{build_thread_forest, extract_file_line_refs, ParsedMessage, SeriesInfo};
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::require_session;
use crate::server::AppState;

#[derive(Debug, Default, Deserialize)]
struct StoredMailMeta {
    #[serde(default)]
    is_reply: bool,
    #[serde(default)]
    file_line_refs: Vec<FileLineRef>,
}

fn map_db_error(err: DbError) -> HttpError {
    HttpError::internal("db_error", err.to_string())
}

/// `GET /api/v1/items/:item_id/discussion`
///
/// Returns deterministic DFS-ordered discussion floors with depth, parent linkage,
/// protocol metadata, and extracted `file:line` references for both Mailing List
/// series (cycle-safe via `coranto_mail::build_thread_forest`) and GitHub PRs
/// (PR body root, top-level issue comments, and nested review threads).
pub async fn get_item_discussion_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(item_id): Path<String>,
) -> Result<Json<ItemDiscussionResponse>, HttpError> {
    require_session(&state, &headers)?;
    // Execute all discussion reads in a single SQLite transaction so concurrent
    // sync writes can never produce a torn snapshot (e.g., v1 body + v2 comments).
    let mut tx = state.db.begin().await.map_err(map_db_error)?;
    let item = get_inbox_item_summary_tx(&mut tx, &item_id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let messages = match item.protocol {
        ProtocolKind::MailingList => {
            let mail_msgs = list_mail_messages_tx(&mut tx, &item.id)
                .await
                .map_err(map_db_error)?;
            build_mail_discussion(&mail_msgs)
        }
        ProtocolKind::GithubPr => {
            let pr_rec = get_pr_record_tx(&mut tx, &item.id)
                .await
                .map_err(map_db_error)?;
            let pr_comments = list_pr_comments_tx(&mut tx, &item.id)
                .await
                .map_err(map_db_error)?;
            let mut messages = build_github_discussion(&item, pr_rec.as_ref(), &pr_comments);
            let mut context = sqlx::query_as::<_,(String,Option<String>,Option<String>)>(
                "SELECT external_comment_id, review_id, diff_hunk FROM pr_comments WHERE item_id = ? AND (review_id IS NOT NULL OR diff_hunk IS NOT NULL)")
                .bind(&item.id).fetch_all(&mut *tx).await.map_err(|e|HttpError::internal("db_error",e.to_string()))?
                .into_iter().map(|(id,review,hunk)|(id,(review,hunk))).collect::<HashMap<_,_>>();
            for msg in &mut messages {
                if let Some((review, hunk)) = context.remove(&msg.id) {
                    msg.review_id = review;
                    msg.diff_hunk = hunk;
                }
            }
            messages
        }
    };
    tx.commit()
        .await
        .map_err(|err| HttpError::internal("db_error", err.to_string()))?;

    Ok(Json(ItemDiscussionResponse {
        item_id: item.id,
        protocol: item.protocol,
        messages,
    }))
}

fn build_mail_discussion(records: &[MailMessageRecord]) -> Vec<DiscussionMessageDto> {
    if records.is_empty() {
        return Vec::new();
    }

    let mut by_msg_id: BTreeMap<String, (&MailMessageRecord, StoredMailMeta)> = BTreeMap::new();
    let mut parsed = Vec::with_capacity(records.len());

    for rec in records {
        let meta: StoredMailMeta = serde_json::from_str(&rec.raw_headers_json).unwrap_or_default();
        if by_msg_id.contains_key(&rec.message_id) {
            continue;
        }
        let references: Vec<String> =
            serde_json::from_str(&rec.references_json).unwrap_or_default();
        parsed.push(ParsedMessage {
            message_id: rec.message_id.clone(),
            in_reply_to: rec.in_reply_to.clone(),
            references,
            from_name: rec.from_name.clone(),
            from_addr: rec.from_addr.clone(),
            to: Vec::new(),
            cc: Vec::new(),
            subject: rec.subject.clone(),
            sent_at: rec.sent_at,
            body_text: rec.body_text.clone(),
            quoted_lines: Vec::new(),
            trailers: Vec::new(),
            file_line_refs: Vec::new(),
            has_diff_hunk: false,
            series: SeriesInfo {
                is_reply: meta.is_reply,
                has_patch_tag: rec.patch_index.is_some(),
                version: rec
                    .series_version
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(1),
                patch_index: rec.patch_index.and_then(|v| u32::try_from(v).ok()),
                patch_total: rec.patch_total.and_then(|v| u32::try_from(v).ok()),
                is_cover_letter: rec.patch_index == Some(0),
                base_subject: String::new(),
                series_key: String::new(),
            },
            raw_headers_json: rec.raw_headers_json.clone(),
        });
        by_msg_id.insert(rec.message_id.clone(), (rec, meta));
    }

    let forest = build_thread_forest(&parsed);
    let mut out = Vec::with_capacity(by_msg_id.len());
    let mut visited = HashSet::new();

    // Iterative DFS preserving sibling chronological order and exact depth.
    for root in forest.roots.iter() {
        let mut stack: Vec<(String, Option<String>, u32)> = vec![(root.clone(), None, 0)];
        while let Some((msg_id, parent_id, depth)) = stack.pop() {
            if !visited.insert(msg_id.clone()) {
                continue;
            }
            let Some((rec, meta)) = by_msg_id.get(&msg_id) else {
                continue;
            };
            let file_refs = if meta.file_line_refs.is_empty() {
                extract_file_line_refs(&rec.body_text)
            } else {
                meta.file_line_refs.clone()
            };
            out.push(DiscussionMessageDto {
                review_id: None,
                diff_hunk: None,
                id: rec.message_id.clone(),
                message_id: Some(rec.message_id.clone()),
                parent_id,
                depth,
                author_name: rec.from_name.clone(),
                author_address: Some(rec.from_addr.clone()),
                author_login: None,
                subject: Some(rec.subject.clone()),
                body: rec.body_text.clone(),
                sent_at: rec.sent_at,
                revision: rec.series_version.map(|v| format!("v{v}")),
                patch_index: rec.patch_index,
                is_reply: meta.is_reply,
                thread_id: None,
                file_path: None,
                diff_side: None,
                start_line: None,
                end_line: None,
                is_resolved: false,
                is_outdated: false,
                file_refs,
            });

            if let Some(node) = forest.nodes.get(&msg_id) {
                for child in node.children.iter().rev() {
                    stack.push((child.clone(), Some(msg_id.clone()), depth.saturating_add(1)));
                }
            }
        }
    }

    out
}

fn build_github_discussion(
    item: &coranto_db::inbox::InboxItemRow,
    pr_rec: Option<&coranto_db::PrRecord>,
    comments: &[PrCommentRecord],
) -> Vec<DiscussionMessageDto> {
    let mut out = Vec::new();
    let root_id = pr_rec.map(|_| format!("pr-body:{}", item.id));
    let base_depth: u32 = if root_id.is_some() { 1 } else { 0 };

    if let Some(pr) = pr_rec {
        out.push(DiscussionMessageDto {
            review_id: None,
            diff_hunk: None,
            id: format!("pr-body:{}", item.id),
            message_id: None,
            parent_id: None,
            depth: 0,
            author_name: item.author_name.clone(),
            author_address: item.author_email.clone(),
            author_login: Some(pr.author_login.clone()),
            subject: Some(item.title.clone()),
            body: pr.body_markdown.clone(),
            sent_at: item.created_at,
            revision: Some(pr.head_sha.clone()),
            patch_index: None,
            is_reply: false,
            thread_id: None,
            file_path: None,
            diff_side: None,
            start_line: None,
            end_line: None,
            is_resolved: false,
            is_outdated: false,
            file_refs: extract_file_line_refs(&pr.body_markdown),
        });
    }

    let mut issue_comments: Vec<&PrCommentRecord> = Vec::new();
    let mut threads: BTreeMap<String, Vec<&PrCommentRecord>> = BTreeMap::new();
    for comment in comments {
        match comment.thread_id.as_deref().filter(|s| !s.is_empty()) {
            Some(tid) => threads.entry(tid.to_owned()).or_default().push(comment),
            None => issue_comments.push(comment),
        }
    }

    // Build chronological groups of top-level issue comments and review threads.
    enum TopLevelEntry<'a> {
        Issue(&'a PrCommentRecord),
        Thread {
            thread_id: String,
            comments: Vec<&'a PrCommentRecord>,
            first_ts: i64,
        },
    }

    let mut top_level: Vec<TopLevelEntry<'_>> = Vec::new();
    for c in issue_comments {
        top_level.push(TopLevelEntry::Issue(c));
    }
    for (tid, mut list) in threads {
        list.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.external_comment_id.cmp(&b.external_comment_id))
        });
        let first_ts = list.first().map(|c| c.created_at).unwrap_or(0);
        top_level.push(TopLevelEntry::Thread {
            thread_id: tid,
            comments: list,
            first_ts,
        });
    }

    top_level.sort_by(|a, b| {
        let ka = match a {
            TopLevelEntry::Issue(c) => (c.created_at, c.external_comment_id.as_str()),
            TopLevelEntry::Thread {
                thread_id,
                first_ts,
                ..
            } => (*first_ts, thread_id.as_str()),
        };
        let kb = match b {
            TopLevelEntry::Issue(c) => (c.created_at, c.external_comment_id.as_str()),
            TopLevelEntry::Thread {
                thread_id,
                first_ts,
                ..
            } => (*first_ts, thread_id.as_str()),
        };
        ka.cmp(&kb)
    });

    for entry in top_level {
        match entry {
            TopLevelEntry::Issue(c) => {
                out.push(comment_to_dto(
                    c,
                    root_id.clone(),
                    base_depth,
                    root_id.is_some(),
                ));
            }
            TopLevelEntry::Thread { comments: list, .. } => {
                let mut by_ext: HashMap<&str, &PrCommentRecord> = HashMap::new();
                for c in &list {
                    by_ext.insert(c.external_comment_id.as_str(), c);
                }

                // Preserve ALL valid explicit `in_reply_to_id` edges first before
                // deciding roots so equal-timestamp threads respect explicit parentage.
                let mut parent_of: BTreeMap<String, Option<String>> = BTreeMap::new();
                for c in &list {
                    let cid = c.external_comment_id.as_str();
                    let explicit_parent = c
                        .in_reply_to_id
                        .as_deref()
                        .filter(|p| *p != cid && by_ext.contains_key(p))
                        .map(str::to_owned);
                    parent_of.insert(cid.to_owned(), explicit_parent);
                }

                // Break only genuine cycles deterministically in `(created_at, id)` order.
                for c in &list {
                    let cid = c.external_comment_id.as_str();
                    if let Some(parent) = parent_of.get(cid).cloned().flatten() {
                        if creates_thread_cycle(cid, &parent, &parent_of) {
                            parent_of.insert(cid.to_owned(), None);
                        }
                    }
                }

                let mut children_of: BTreeMap<String, Vec<&PrCommentRecord>> = BTreeMap::new();
                let mut thread_roots: Vec<&PrCommentRecord> = Vec::new();
                for c in &list {
                    let cid = c.external_comment_id.as_str();
                    match parent_of.get(cid).and_then(Option::as_deref) {
                        Some(p) if by_ext.contains_key(p) => {
                            children_of.entry(p.to_owned()).or_default().push(c);
                        }
                        _ => thread_roots.push(c),
                    }
                }

                thread_roots.sort_by(|a, b| {
                    a.created_at
                        .cmp(&b.created_at)
                        .then_with(|| a.external_comment_id.cmp(&b.external_comment_id))
                });
                // Group orphaned replies (whose `in_reply_to_id` references a
                // missing/deleted comment) under the thread's canonical root
                // instead of detaching them to the PR body root.
                if thread_roots.len() > 1 {
                    let canonical_root_id = thread_roots
                        .iter()
                        .find(|c| c.in_reply_to_id.is_none())
                        .or_else(|| thread_roots.first())
                        .map(|c| c.external_comment_id.clone());
                    if let Some(canonical_id) = canonical_root_id {
                        let mut kept_roots = Vec::with_capacity(thread_roots.len());
                        for c in thread_roots {
                            let is_orphan_reply = c.external_comment_id != canonical_id
                                && c.in_reply_to_id
                                    .as_deref()
                                    .is_some_and(|p| !by_ext.contains_key(p));
                            if is_orphan_reply {
                                children_of.entry(canonical_id.clone()).or_default().push(c);
                            } else {
                                kept_roots.push(c);
                            }
                        }
                        thread_roots = kept_roots;
                    }
                }
                for children in children_of.values_mut() {
                    children.sort_by(|a, b| {
                        a.created_at
                            .cmp(&b.created_at)
                            .then_with(|| a.external_comment_id.cmp(&b.external_comment_id))
                    });
                }

                let mut visited = HashSet::new();
                for tr in thread_roots {
                    let mut stack: Vec<(&PrCommentRecord, Option<String>, u32)> =
                        vec![(tr, root_id.clone(), base_depth)];
                    while let Some((curr, parent_id, depth)) = stack.pop() {
                        if !visited.insert(curr.external_comment_id.clone()) {
                            continue;
                        }
                        let is_reply = depth > base_depth || root_id.is_some();
                        out.push(comment_to_dto(curr, parent_id, depth, is_reply));
                        if let Some(children) = children_of.get(&curr.external_comment_id) {
                            for child in children.iter().rev() {
                                stack.push((
                                    child,
                                    Some(curr.external_comment_id.clone()),
                                    depth.saturating_add(1),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    out
}

fn creates_thread_cycle(
    node_id: &str,
    candidate_parent: &str,
    parent_of: &BTreeMap<String, Option<String>>,
) -> bool {
    let mut seen = HashSet::new();
    let mut curr = Some(candidate_parent);
    while let Some(id) = curr {
        if id == node_id {
            return true;
        }
        if !seen.insert(id) {
            return false;
        }
        curr = parent_of.get(id).and_then(Option::as_deref);
    }
    false
}

fn comment_to_dto(
    c: &PrCommentRecord,
    parent_id: Option<String>,
    depth: u32,
    is_reply: bool,
) -> DiscussionMessageDto {
    DiscussionMessageDto {
        review_id: None,
        diff_hunk: None,
        id: c.external_comment_id.clone(),
        message_id: None,
        parent_id,
        depth,
        author_name: c.author_login.clone(),
        author_address: None,
        author_login: Some(c.author_login.clone()),
        subject: None,
        body: c.body_markdown.clone(),
        sent_at: c.created_at,
        revision: None,
        patch_index: None,
        is_reply,
        thread_id: c.thread_id.clone(),
        file_path: c.file_path.clone(),
        diff_side: c.diff_side.clone(),
        start_line: c.start_line,
        end_line: c.end_line,
        is_resolved: c.is_resolved,
        is_outdated: c.is_outdated,
        file_refs: extract_file_line_refs(&c.body_markdown),
    }
}
