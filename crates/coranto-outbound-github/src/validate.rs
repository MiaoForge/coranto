use coranto_core::{
    GithubDiffSide, GithubInlineCommentDto, GithubReviewDecision, OutboundPayloadDto,
};
use coranto_github::GithubRepoSlug;
use serde::Serialize;

use crate::error::GithubOutboundError;

pub const COMMIT_SHA_HEX_LEN: usize = 40;

/// Validated fields extracted from an [`OutboundPayloadDto::GithubPrReview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedGithubReview {
    pub item_id: String,
    pub repo_slug: GithubRepoSlug,
    pub pr_number: u64,
    pub head_sha: String,
    pub decision: GithubReviewDecision,
    pub summary: String,
    pub inline_comments: Vec<GithubInlineCommentDto>,
}

/// JSON request body piped on stdin to
/// `gh api --method POST repos/{owner}/{name}/pulls/{number}/reviews --input -`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GithubReviewApiBody {
    pub commit_id: String,
    pub event: &'static str,
    pub body: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GithubReviewApiComment>,
}

/// Single inline thread comment entry inside [`GithubReviewApiBody`].
///
/// Multi-line comments (`start_line < line`) set both `start_line` and
/// `start_side`. Single-line comments omit them so GitHub's REST API accepts
/// single-line anchors without returning 422.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GithubReviewApiComment {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_side: Option<&'static str>,
    pub line: u32,
    pub side: &'static str,
    pub body: String,
}

/// Strictly validates a 40-character hexadecimal Git commit SHA and returns its
/// lowercase canonical form.
pub fn validate_commit_sha_40(raw: &str) -> Result<String, GithubOutboundError> {
    if raw.len() != COMMIT_SHA_HEX_LEN || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GithubOutboundError::InvalidInput(
            "head_sha must be a 40-character hexadecimal commit SHA".to_owned(),
        ));
    }
    Ok(raw.to_ascii_lowercase())
}

/// Strictly validates a GitHub PR review outbound payload prior to dry-run,
/// token verification, or calling `gh`.
pub fn validate_github_review_input(
    payload: &OutboundPayloadDto,
) -> Result<ValidatedGithubReview, GithubOutboundError> {
    let OutboundPayloadDto::GithubPrReview {
        item_id,
        repo_slug,
        pr_number,
        head_sha,
        decision,
        summary,
        inline_comments,
    } = payload
    else {
        return Err(GithubOutboundError::WrongActionKind);
    };

    if item_id.trim().is_empty()
        || item_id
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20 || b == 0x7f)
    {
        return Err(GithubOutboundError::InvalidInput(
            "item_id must be non-empty without control characters".to_owned(),
        ));
    }

    if repo_slug
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b < 0x20 || b == 0x7f)
    {
        return Err(GithubOutboundError::InvalidInput(
            "repo_slug must not contain whitespace or control characters".to_owned(),
        ));
    }
    let parsed_slug = GithubRepoSlug::parse(repo_slug)
        .map_err(|err| GithubOutboundError::InvalidInput(err.to_string()))?;

    if *pr_number == 0 {
        return Err(GithubOutboundError::InvalidInput(
            "pr_number must be >= 1".to_owned(),
        ));
    }

    let normalized_sha = validate_commit_sha_40(head_sha)?;

    if summary.trim().is_empty() && inline_comments.is_empty() {
        return Err(GithubOutboundError::InvalidInput(
            "GitHub PR review must include a summary or at least one inline comment".to_owned(),
        ));
    }

    for (idx, comment) in inline_comments.iter().enumerate() {
        validate_safe_repo_path(idx, &comment.file_path)?;
        if comment.start_line == 0 {
            return Err(GithubOutboundError::InvalidInput(format!(
                "inline_comments[{idx}].start_line must be >= 1"
            )));
        }
        if let Some(end_line) = comment.end_line {
            if end_line == 0 || end_line < comment.start_line {
                return Err(GithubOutboundError::InvalidInput(format!(
                    "inline_comments[{idx}].end_line must be >= start_line"
                )));
            }
        }
        if comment.body.trim().is_empty() {
            return Err(GithubOutboundError::InvalidInput(format!(
                "inline_comments[{idx}].body must not be empty"
            )));
        }
    }

    Ok(ValidatedGithubReview {
        item_id: item_id.clone(),
        repo_slug: parsed_slug,
        pr_number: *pr_number,
        head_sha: normalized_sha,
        decision: *decision,
        summary: summary.clone(),
        inline_comments: inline_comments.clone(),
    })
}

/// Builds the exact GitHub REST API review submission payload.
///
/// Preserves `@mention` text inside `summary` and every inline comment `body`.
pub fn build_github_review_api_body(review: &ValidatedGithubReview) -> GithubReviewApiBody {
    let event = match review.decision {
        GithubReviewDecision::Comment => "COMMENT",
        GithubReviewDecision::Approve => "APPROVE",
        GithubReviewDecision::RequestChanges => "REQUEST_CHANGES",
    };

    let comments = review
        .inline_comments
        .iter()
        .map(|c| {
            let side = diff_side_str(c.diff_side);
            match c.end_line {
                Some(end_line) if end_line > c.start_line => GithubReviewApiComment {
                    path: c.file_path.clone(),
                    start_line: Some(c.start_line),
                    start_side: Some(side),
                    line: end_line,
                    side,
                    body: c.body.clone(),
                },
                _ => GithubReviewApiComment {
                    path: c.file_path.clone(),
                    start_line: None,
                    start_side: None,
                    line: c.start_line,
                    side,
                    body: c.body.clone(),
                },
            }
        })
        .collect();

    GithubReviewApiBody {
        commit_id: review.head_sha.clone(),
        event,
        body: review.summary.clone(),
        comments,
    }
}

const fn diff_side_str(side: GithubDiffSide) -> &'static str {
    match side {
        GithubDiffSide::Left => "LEFT",
        GithubDiffSide::Right => "RIGHT",
    }
}

fn validate_safe_repo_path(idx: usize, path: &str) -> Result<(), GithubOutboundError> {
    if path.trim().is_empty()
        || path
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20 || b == 0x7f)
    {
        return Err(GithubOutboundError::InvalidInput(format!(
            "inline_comments[{idx}].file_path must be non-empty without control characters"
        )));
    }
    if path.contains('\\')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(GithubOutboundError::InvalidInput(format!(
            "inline_comments[{idx}].file_path must be a normalized repository-relative path"
        )));
    }
    Ok(())
}
