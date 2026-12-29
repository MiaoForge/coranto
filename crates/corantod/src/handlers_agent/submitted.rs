//! Reconstruct publication from immutable review receipts, never from the
//! current editable draft or a similar-looking GitHub discussion.
use crate::handlers_reply::review_payload;
use coranto_core::{
    AgentReviewCommentDto, AgentReviewSide, DraftInlineCommentDto, GithubDiffSide, ReplyDraftDto,
};
use sqlx::{Row, SqliteConnection};
use std::collections::HashMap;

#[derive(serde::Deserialize)]
struct DraftEdit {
    draft: ReplyDraftDto,
}

fn same_anchor(c: &DraftInlineCommentDto, a: &AgentReviewCommentDto) -> bool {
    c.file_path == a.file_path
        && c.start_line == a.line_start
        && c.end_line.unwrap_or(c.start_line) == a.line_end
        && matches!(
            (c.diff_side, a.side),
            (GithubDiffSide::Left, AgentReviewSide::Old)
                | (GithubDiffSide::Right, AgentReviewSide::New)
        )
}

fn source<'a>(
    comment: &DraftInlineCommentDto,
    adopted: &'a [AgentReviewCommentDto],
) -> Option<&'a str> {
    if comment.origin.as_deref() != Some("ai") {
        return None;
    }
    let mut candidates = adopted.iter().filter(|a| {
        same_anchor(comment, a)
            && match &comment.source_suggestion_id {
                Some(id) => id == &a.suggestion_id,
                // Legacy drafts did not store the source ID. Never guess between
                // two adopted findings on the same side, range and provider.
                None => comment.source_label.as_deref() == Some(a.provider.as_str()),
            }
    });
    let first = candidates.next()?;
    candidates
        .next()
        .is_none()
        .then_some(first.suggestion_id.as_str())
}

pub(super) struct Receipt {
    pub url: Option<String>,
    pub body: String,
    pub author: Option<String>,
    pub created_at: Option<i64>,
}

pub(super) async fn receipts(
    conn: &mut SqliteConnection,
    item: &str,
    revision: &str,
) -> Result<HashMap<String, Receipt>, sqlx::Error> {
    let mut receipts = HashMap::new();
    let rows = sqlx::query(
        r#"
        SELECT g.repo_slug,g.pr_number,g.github_review_id,g.payload_sha256,
               d.id AS draft_id,d.payload_json
        FROM github_review_submissions g
        JOIN approval_tokens t ON t.id=g.approval_token_id
        JOIN audit_log d ON d.id=(
          SELECT MAX(id) FROM audit_log WHERE item_id=g.item_id
          AND event_type='human_draft_edit' AND id<t.dry_run_audit_id
        )
        WHERE g.item_id=? AND g.head_sha=? AND g.status='submitted'
          AND g.inline_comment_count>0 ORDER BY d.id
    "#,
    )
    .bind(item)
    .bind(revision)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let Ok(DraftEdit { draft }) = serde_json::from_str(row.try_get("payload_json")?) else {
            continue;
        };
        let repo: String = row.try_get("repo_slug")?;
        let number: i64 = row.try_get("pr_number")?;
        let payload = review_payload(&draft, repo.clone(), number as u64, revision.to_owned());
        if draft.item_id != item
            || draft.target_revision.as_deref() != Some(revision)
            || coranto_approval::canonical_payload_sha256(&payload)
                != row.try_get::<String, _>("payload_sha256")?
        {
            continue;
        }
        let cutoff: i64 = row.try_get("draft_id")?;
        let adopted: Vec<AgentReviewCommentDto> = sqlx::query_scalar::<_, String>(
            r#"
            WITH decisions AS (
              SELECT json_extract(payload_json,'$.suggestion_id') AS sid, MAX(id) AS last_id
              FROM audit_log WHERE item_id=?1 AND event_type='human_edit' AND id<?2
              GROUP BY sid
            )
            SELECT a.payload_json FROM audit_log a
            JOIN decisions ON decisions.sid=json_extract(a.payload_json,'$.suggestion_id')
            JOIN audit_log e ON e.id=decisions.last_id
            WHERE a.item_id=?1 AND a.event_type='ai_suggestion' AND a.id<e.id
              AND json_extract(e.payload_json,'$.status')='adopted'
        "#,
        )
        .bind(item)
        .bind(cutoff)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .filter_map(|s| serde_json::from_str::<AgentReviewCommentDto>(s).ok())
        .filter(|a| a.revision == revision)
        .collect();
        let pr = format!("https://github.com/{repo}/pull/{number}");
        let review = row
            .try_get::<Option<String>, _>("github_review_id")?
            .map(|id| format!("{pr}#pullrequestreview-{id}"));
        for comment in &draft.inline_comments {
            let Some(id) = source(comment, &adopted) else {
                continue;
            };
            let matches = sqlx::query_as::<_, (String, String, i64)>(
                r#"
                SELECT comment_url, author_login, created_at FROM pr_comments WHERE item_id=? AND review_url=?
                AND file_path=? AND diff_side=? AND start_line=? AND end_line=?
                AND in_reply_to_id IS NULL AND comment_url IS NOT NULL AND body_markdown=?
                LIMIT 2
            "#,
            )
            .bind(item)
            .bind(&review)
            .bind(&comment.file_path)
            .bind(comment.diff_side.as_str())
            .bind(comment.start_line)
            .bind(comment.end_line.unwrap_or(comment.start_line))
            .bind(&comment.body)
            .fetch_all(&mut *conn)
            .await?;
            let (link, author, created_at) = match matches.as_slice() {
                [(url, login, time)] if url.starts_with(&format!("{pr}#discussion_r")) => {
                    (Some(url.clone()), Some(login.clone()), Some(*time))
                }
                _ => (review.clone(), None, None),
            };
            // Use the exact outbound Markdown even before sync or after a remote edit.
            receipts.insert(
                id.to_owned(),
                Receipt {
                    url: link,
                    author,
                    created_at,
                    body: comment.body.clone(),
                },
            );
        }
    }
    Ok(receipts)
}
