use std::fmt;
use std::str::FromStr;

use crate::error::GithubError;

/// Validated `owner/repo` GitHub repository identifier.
///
/// Fields are private so unvalidated slugs cannot be constructed directly.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GithubRepoSlug {
    owner: String,
    repo: String,
}

impl GithubRepoSlug {
    /// Strictly validates an `owner/repo` slug, rejecting leading dashes,
    /// whitespace, path traversal, or unexpected punctuation.
    pub fn parse(raw: &str) -> Result<Self, GithubError> {
        let trimmed = raw.trim();
        let Some((owner, repo)) = trimmed.split_once('/') else {
            return Err(GithubError::InvalidInput(format!(
                "repository slug `{raw}` must be in `owner/repo` form"
            )));
        };
        if repo.contains('/') {
            return Err(GithubError::InvalidInput(format!(
                "repository slug `{raw}` must contain exactly one '/'"
            )));
        }
        validate_slug_segment("owner", owner)?;
        validate_slug_segment("repo", repo)?;
        Ok(Self {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
        })
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

impl FromStr for GithubRepoSlug {
    type Err = GithubError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for GithubRepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.repo)
    }
}

fn validate_slug_segment(label: &str, seg: &str) -> Result<(), GithubError> {
    if seg.is_empty() || seg == "." || seg == ".." || seg.contains("..") {
        return Err(GithubError::InvalidInput(format!(
            "invalid GitHub {label} segment `{seg}`"
        )));
    }
    if seg.starts_with('-') {
        return Err(GithubError::InvalidInput(format!(
            "GitHub {label} segment `{seg}` must not start with '-'"
        )));
    }
    if !seg
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(GithubError::InvalidInput(format!(
            "GitHub {label} segment `{seg}` contains illegal characters"
        )));
    }
    Ok(())
}

/// Complete read-only snapshot of a GitHub pull request fetched via `gh`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedPullRequest {
    pub repo: GithubRepoSlug,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: String,
    pub is_draft: bool,
    pub author_login: String,
    pub author_name: Option<String>,
    pub base_ref: String,
    pub base_sha: String,
    pub head_ref: String,
    pub head_sha: String,
    pub mergeable: Option<String>,
    pub review_decision: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    pub labels: Vec<String>,
    pub label_colors: std::collections::BTreeMap<String, String>,
    pub review_requests: Vec<String>,
    pub approval_count: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub commits: Vec<FetchedPrCommit>,
    pub raw_diff: String,
    pub reviews: Vec<FetchedReview>,
    pub review_threads: Vec<FetchedReviewThread>,
    pub issue_comments: Vec<FetchedIssueComment>,
    pub checks: Vec<FetchedCheck>,
    pub ci_summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedReview {
    pub id: String,
    pub database_id: Option<i64>,
    pub author_login: String,
    pub body: String,
    pub state: String,
    pub submitted_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub commit_oid: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedPrCommit {
    pub oid: String,
    pub headline: String,
    pub body: String,
    pub author_name: String,
    pub author_email: Option<String>,
    pub committed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedReviewThread {
    pub id: String,
    pub path: Option<String>,
    pub diff_side: Option<String>,
    pub start_line: Option<i64>,
    pub line: Option<i64>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub comments: Vec<FetchedReviewComment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedReviewComment {
    pub review_url: Option<String>,
    pub comment_url: Option<String>,
    pub review_id: Option<String>,
    pub diff_hunk: Option<String>,
    pub id: String,
    pub reply_to_id: Option<String>,
    pub author_login: String,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedIssueComment {
    pub id: String,
    pub author_login: String,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedCheck {
    pub external_check_id: String,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub details_url: Option<String>,
    pub updated_at: i64,
}

/// Summary row returned by read-only `gh pr list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestSummary {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub is_draft: bool,
    pub author_login: String,
    pub updated_at: i64,
}

/// Computes the number of distinct reviewers whose latest decision-bearing
/// review (`APPROVED`, `CHANGES_REQUESTED`, or `DISMISSED`) is `APPROVED`.
///
/// `COMMENTED` reviews do not clear or override an earlier approval decision.
pub fn compute_approval_count(reviews: &[FetchedReview]) -> u64 {
    use std::collections::HashMap;

    let mut latest_by_reviewer: HashMap<String, ((i64, i64, &str), &str)> = HashMap::new();
    for review in reviews {
        let state = review.state.to_ascii_uppercase();
        if !matches!(
            state.as_str(),
            "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
        ) {
            continue;
        }
        let reviewer_key = review.author_login.trim().to_ascii_lowercase();
        if reviewer_key.is_empty() {
            continue;
        }
        let sort_key = (
            review.submitted_at.unwrap_or(review.created_at),
            review.updated_at,
            review.id.as_str(),
        );
        let state_ref = match state.as_str() {
            "APPROVED" => "APPROVED",
            "CHANGES_REQUESTED" => "CHANGES_REQUESTED",
            _ => "DISMISSED",
        };
        match latest_by_reviewer.get(&reviewer_key) {
            Some((prev_key, _)) if *prev_key > sort_key => {}
            _ => {
                latest_by_reviewer.insert(reviewer_key, (sort_key, state_ref));
            }
        }
    }

    latest_by_reviewer
        .values()
        .filter(|(_, state)| *state == "APPROVED")
        .count() as u64
}

/// Computes a deterministic human-readable CI summary string from normalized checks.
pub fn summarize_checks(checks: &[FetchedCheck]) -> String {
    if checks.is_empty() {
        return "none".to_owned();
    }
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut pending = 0usize;
    let mut other = 0usize;

    for check in checks {
        let status = check.status.to_ascii_lowercase();
        let conclusion = check
            .conclusion
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if status != "completed" && !status.is_empty() {
            pending += 1;
        } else if matches!(conclusion.as_str(), "success" | "neutral" | "skipped") {
            passed += 1;
        } else if matches!(
            conclusion.as_str(),
            "failure" | "error" | "timed_out" | "action_required" | "startup_failure"
        ) {
            failed += 1;
        } else if status == "completed" {
            other += 1;
        } else {
            pending += 1;
        }
    }

    let total = checks.len();
    if failed > 0 {
        format!("failed ({failed} failed, {passed} passed, {pending} pending)")
    } else if pending > 0 {
        format!("pending ({pending} pending, {passed} passed)")
    } else if other > 0 {
        format!("mixed ({passed}/{total} passed, {other} other)")
    } else {
        format!("passed ({passed}/{total})")
    }
}

/// Parses an RFC 3339 timestamp string (`YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)`)
/// into Unix seconds without pulling in external date crates.
pub fn parse_rfc3339_unix_secs(raw: &str) -> Result<i64, GithubError> {
    let s = raw.trim();
    if !s.is_ascii() || s.len() < 20 {
        return Err(GithubError::ParseFailed(format!(
            "invalid RFC 3339 timestamp `{raw}`"
        )));
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ') {
        return Err(GithubError::ParseFailed(format!(
            "invalid RFC 3339 date separator in `{raw}`"
        )));
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return Err(GithubError::ParseFailed(format!(
            "invalid RFC 3339 time separator in `{raw}`"
        )));
    }

    let year: i64 = parse_ascii_int(&s[0..4], raw)?;
    let month: u32 = parse_ascii_int(&s[5..7], raw)? as u32;
    let day: u32 = parse_ascii_int(&s[8..10], raw)? as u32;
    let hour: i64 = parse_ascii_int(&s[11..13], raw)?;
    let minute: i64 = parse_ascii_int(&s[14..16], raw)?;
    let second: i64 = parse_ascii_int(&s[17..19], raw)?;

    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return Err(GithubError::ParseFailed(format!(
            "out-of-range RFC 3339 component in `{raw}`"
        )));
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return Err(GithubError::ParseFailed(format!(
                "empty fractional seconds in RFC 3339 timestamp `{raw}`"
            )));
        }
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if let Some(tz) = rest.strip_prefix('+') {
        parse_tz_offset_secs(tz, raw)?
    } else if let Some(tz) = rest.strip_prefix('-') {
        -parse_tz_offset_secs(tz, raw)?
    } else {
        return Err(GithubError::ParseFailed(format!(
            "missing or invalid timezone offset in `{raw}`"
        )));
    };

    let days = days_from_civil(year, month, day);
    let local_secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Ok(local_secs - offset_secs)
}

fn parse_ascii_int(slice: &str, full: &str) -> Result<i64, GithubError> {
    if slice.is_empty() || !slice.bytes().all(|b| b.is_ascii_digit()) {
        return Err(GithubError::ParseFailed(format!(
            "non-numeric field `{slice}` in timestamp `{full}`"
        )));
    }
    slice
        .parse::<i64>()
        .map_err(|_| GithubError::ParseFailed(format!("invalid integer `{slice}` in `{full}`")))
}

fn parse_tz_offset_secs(tz: &str, full: &str) -> Result<i64, GithubError> {
    if tz.len() != 5 || tz.as_bytes()[2] != b':' {
        return Err(GithubError::ParseFailed(format!(
            "invalid timezone offset `{tz}` in `{full}`"
        )));
    }
    let hh = parse_ascii_int(&tz[0..2], full)?;
    let mm = parse_ascii_int(&tz[3..5], full)?;
    if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) {
        return Err(GithubError::ParseFailed(format!(
            "out-of-range timezone offset `{tz}` in `{full}`"
        )));
    }
    Ok(hh * 3_600 + mm * 60)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
