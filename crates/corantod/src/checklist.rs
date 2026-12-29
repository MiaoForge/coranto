use coranto_core::{
    AuthorChecklistEntryDto, AuthorFeedbackChecklistDto, AuthorFeedbackKind, FileLineRef,
    ProtocolKind,
};
use coranto_db::{Database, DbError, ItemRecord};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
struct StoredMailMetaPartial {
    #[serde(default)]
    is_reply: bool,
    #[serde(default)]
    file_line_refs: Vec<FileLineRef>,
}

fn is_failing_conclusion(conclusion: Option<&str>) -> bool {
    let lower = conclusion.unwrap_or("").to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "failure" | "error" | "timed_out" | "action_required" | "startup_failure"
    )
}

/// Builds the author feedback checklist for an item directly from SQLite without
/// coupling to HTTP request or error types.
pub async fn build_author_checklist(
    db: &Database,
    item: &ItemRecord,
) -> Result<AuthorFeedbackChecklistDto, DbError> {
    let mut entries = Vec::new();
    let mut failing_check_count = 0u32;
    let mut feedback_comment_count = 0u32;

    match item.protocol {
        ProtocolKind::GithubPr => {
            let pr_rec = db.get_pr_record(&item.id).await?;
            // Compare reviewer comments strictly against the stored stable `author_login`
            // (never against display name `item.author_name`).
            let pr_author_login = pr_rec
                .as_ref()
                .map(|p| p.author_login.trim().to_owned())
                .filter(|s| !s.is_empty());

            let checks = db.list_pr_checks(&item.id).await?;
            for check in checks {
                if !is_failing_conclusion(check.conclusion.as_deref()) {
                    continue;
                }
                failing_check_count = failing_check_count.saturating_add(1);
                let conclusion = check.conclusion.unwrap_or_else(|| "failure".to_owned());
                entries.push(AuthorChecklistEntryDto {
                    id: format!("check:{}", check.id),
                    kind: AuthorFeedbackKind::FailingCheck,
                    title: format!("CI failed: {}", check.name),
                    author: None,
                    body: format!("status={} conclusion={conclusion}", check.status),
                    source_id: check.external_check_id,
                    file_path: None,
                    start_line: None,
                    end_line: None,
                    details_url: check.details_url,
                    is_resolved: false,
                    is_outdated: false,
                    file_refs: Vec::new(),
                    timestamp: check.updated_at,
                });
            }

            let comments = db.list_pr_comments(&item.id).await?;
            for comment in comments {
                // The connector updates this one status post in place. Its actual
                // findings arrive as separate comments and remain actionable.
                let is_status = comment.file_path.is_none()
                    && matches!(
                        comment.author_login.as_str(),
                        "chatgpt-codex-connector" | "chatgpt-codex-connector[bot]"
                    )
                    && comment
                        .body_markdown
                        .trim_start()
                        .starts_with("<!-- codex-pull-request-review-summary -->");
                if comment.is_resolved || is_status {
                    continue;
                }
                if pr_author_login
                    .as_deref()
                    .is_some_and(|login| comment.author_login.eq_ignore_ascii_case(login))
                {
                    continue;
                }
                feedback_comment_count = feedback_comment_count.saturating_add(1);
                let title = match (&comment.file_path, comment.start_line) {
                    (Some(path), Some(line)) => {
                        format!("{} on {path}:{line}", comment.author_login)
                    }
                    (Some(path), None) => format!("{} on {path}", comment.author_login),
                    _ => format!("{} commented", comment.author_login),
                };
                entries.push(AuthorChecklistEntryDto {
                    id: format!("comment:{}", comment.id),
                    kind: AuthorFeedbackKind::ReviewerComment,
                    title,
                    author: Some(comment.author_login),
                    body: comment.body_markdown,
                    source_id: comment.external_comment_id,
                    file_path: comment.file_path,
                    start_line: comment.start_line,
                    end_line: comment.end_line,
                    details_url: None,
                    is_resolved: comment.is_resolved,
                    is_outdated: comment.is_outdated,
                    file_refs: Vec::new(),
                    timestamp: comment.updated_at,
                });
            }
        }
        ProtocolKind::MailingList => {
            let messages = db.list_mail_messages(&item.id).await?;
            let author_email_lower = item
                .author_email
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase());
            let author_name_lower = item.author_name.trim().to_ascii_lowercase();

            for msg in messages {
                let is_author = match &author_email_lower {
                    Some(email) if !email.is_empty() && !msg.from_addr.trim().is_empty() => {
                        msg.from_addr.trim().eq_ignore_ascii_case(email)
                    }
                    _ => msg.from_name.trim().to_ascii_lowercase() == author_name_lower,
                };
                if is_author {
                    continue;
                }

                let meta: StoredMailMetaPartial =
                    serde_json::from_str(&msg.raw_headers_json).unwrap_or_default();
                let is_feedback_reply =
                    msg.in_reply_to.is_some() || meta.is_reply || msg.patch_index.is_none();
                if !is_feedback_reply {
                    continue;
                }

                feedback_comment_count = feedback_comment_count.saturating_add(1);
                let sender = if !msg.from_name.trim().is_empty() {
                    msg.from_name.clone()
                } else {
                    msg.from_addr.clone()
                };
                entries.push(AuthorChecklistEntryDto {
                    id: format!("mail:{}", msg.id),
                    kind: AuthorFeedbackKind::ReviewerReply,
                    title: format!("Reply from {sender}: {}", msg.subject),
                    author: Some(sender),
                    body: msg.body_text,
                    source_id: msg.message_id,
                    file_path: meta.file_line_refs.first().map(|r| r.path.clone()),
                    start_line: meta.file_line_refs.first().map(|r| i64::from(r.start_line)),
                    end_line: meta
                        .file_line_refs
                        .first()
                        .and_then(|r| r.end_line.map(i64::from)),
                    details_url: None,
                    is_resolved: false,
                    is_outdated: false,
                    file_refs: meta.file_line_refs,
                    timestamp: msg.sent_at,
                });
            }
        }
    }

    Ok(AuthorFeedbackChecklistDto {
        item_id: item.id.clone(),
        protocol: item.protocol,
        entries,
        failing_check_count,
        feedback_comment_count,
    })
}
