use coranto_cli::CliError;

/// Details describing a concurrent PR push detected during multi-step `gh` sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMismatchDetails {
    pub repo: String,
    pub number: u64,
    pub expected_base: String,
    pub expected_head: String,
    pub actual_base: String,
    pub actual_head: String,
}

impl std::fmt::Display for SnapshotMismatchDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pull request {}#{} changed during sync (expected base={} head={}, got base={} head={})",
            self.repo,
            self.number,
            self.expected_base,
            self.expected_head,
            self.actual_base,
            self.actual_head
        )
    }
}

/// Typed errors returned by `coranto-github`.
#[derive(Debug, thiserror::Error)]
pub enum GithubError {
    #[error("GitHub authentication required: {0}")]
    AuthRequired(String),
    #[error("GitHub API rate limit exceeded: {0}")]
    RateLimited(String),
    #[error("GitHub resource not found: {0}")]
    NotFound(String),
    #[error("invalid GitHub input or configuration: {0}")]
    InvalidInput(String),
    #[error("pagination limit exceeded for `{resource}` (max_pages={max_pages})")]
    PaginationLimitExceeded {
        resource: &'static str,
        max_pages: usize,
    },
    #[error("{0}")]
    SnapshotMismatch(Box<SnapshotMismatchDetails>),
    #[error("GitHub CLI timed out: {0}")]
    Timeout(String),
    #[error("GitHub CLI operation cancelled: {0}")]
    Cancelled(String),
    #[error("GitHub CLI `{program}` failed (exit_code={}): {stderr}", .exit_code.map_or_else(|| "unknown".to_owned(), |n| n.to_string()))]
    CliFailed {
        program: String,
        exit_code: Option<i32>,
        stderr: String,
    },
    #[error("failed to parse GitHub response: {0}")]
    ParseFailed(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] coranto_db::DbError),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<CliError> for GithubError {
    fn from(err: CliError) -> Self {
        match err {
            CliError::Timeout {
                program, timeout, ..
            } => Self::Timeout(format!("`{program}` exceeded {timeout:?}")),
            CliError::Cancelled { program, .. } => Self::Cancelled(format!("`{program}`")),
            CliError::Spawn { program, source } => Self::CliFailed {
                program,
                exit_code: None,
                stderr: source.to_string(),
            },
            CliError::Io { program, source } => Self::CliFailed {
                program,
                exit_code: None,
                stderr: source.to_string(),
            },
            CliError::NonZeroExit {
                program,
                exit_code,
                stderr,
                stdout,
                ..
            } => {
                let err_text = String::from_utf8_lossy(&stderr).trim().to_owned();
                let out_text = String::from_utf8_lossy(&stdout).trim().to_owned();
                classify_non_zero_exit(program, exit_code, err_text, out_text)
            }
        }
    }
}

fn classify_non_zero_exit(
    program: String,
    exit_code: Option<i32>,
    err_text: String,
    out_text: String,
) -> GithubError {
    // Inspect structured JSON payloads on stdout first (and stderr second) so
    // generic stderr like "exit status 1" does not mask GraphQL/REST errors.
    let stdout_err = parse_structured_error_json(&out_text);
    if let Some(classified) = stdout_err {
        if !matches!(classified, GithubError::ParseFailed(_)) {
            return classified;
        }
    }

    if let Some(classified) = parse_structured_error_json(&err_text) {
        if !matches!(classified, GithubError::ParseFailed(_)) {
            return classified;
        }
    }

    let message = if !err_text.is_empty() {
        err_text
    } else if !out_text.is_empty() {
        out_text
    } else if exit_code == Some(4) {
        "gh exited with status 4 (authentication required)".to_owned()
    } else {
        String::new()
    };

    let classified = classify_cli_failure(program, exit_code, message.clone());
    if exit_code == Some(4) && matches!(classified, GithubError::CliFailed { .. }) {
        return GithubError::AuthRequired(message);
    }
    classified
}

fn parse_structured_error_json(text: &str) -> Option<GithubError> {
    if text.is_empty() || !text.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(errors) = val.get("errors").and_then(|v| v.as_array()) {
        for err in errors {
            let Some(msg) = err.get("message").and_then(|v| v.as_str()) else {
                continue;
            };
            let kind = err.get("type").and_then(|v| v.as_str());
            let classified = classify_graphql_error(kind, msg);
            if !matches!(classified, GithubError::ParseFailed(_)) {
                return Some(classified);
            }
        }
        if let Some(first_msg) = errors
            .first()
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
        {
            return Some(GithubError::ParseFailed(format!(
                "GraphQL error: {first_msg}"
            )));
        }
    }
    if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
        let lower = msg.to_ascii_lowercase();
        let status = rest_status_code(&val);
        if is_rate_limit_message(&lower) {
            return Some(GithubError::RateLimited(msg.to_owned()));
        }
        if is_auth_error_message(&lower) {
            return Some(GithubError::AuthRequired(msg.to_owned()));
        }
        if is_not_found_message(&lower) || status == Some(404) {
            return Some(GithubError::NotFound(msg.to_owned()));
        }
    }
    None
}

fn rest_status_code(val: &serde_json::Value) -> Option<u64> {
    let status = val.get("status")?;
    status
        .as_u64()
        .or_else(|| status.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

/// Classifies `gh` CLI error diagnostics into typed auth, rate-limit, not-found,
/// or generic failure errors.
pub(crate) fn classify_cli_failure(
    program: String,
    exit_code: Option<i32>,
    message: String,
) -> GithubError {
    let lower = message.to_ascii_lowercase();
    if is_rate_limit_message(&lower) {
        return GithubError::RateLimited(message);
    }
    if is_auth_error_message(&lower) {
        return GithubError::AuthRequired(message);
    }
    if is_not_found_message(&lower) {
        return GithubError::NotFound(message);
    }
    GithubError::CliFailed {
        program,
        exit_code,
        stderr: message,
    }
}

pub(crate) fn classify_graphql_error(error_type: Option<&str>, message: &str) -> GithubError {
    let kind = error_type.unwrap_or("").to_ascii_uppercase();
    let lower = message.to_ascii_lowercase();
    if kind == "RATE_LIMITED" || is_rate_limit_message(&lower) {
        return GithubError::RateLimited(message.to_owned());
    }
    if kind == "FORBIDDEN" || kind == "UNAUTHORIZED" || is_auth_error_message(&lower) {
        return GithubError::AuthRequired(message.to_owned());
    }
    if kind == "NOT_FOUND" || is_not_found_message(&lower) {
        return GithubError::NotFound(message.to_owned());
    }
    GithubError::ParseFailed(format!("GraphQL error: {message}"))
}

fn is_auth_error_message(lower: &str) -> bool {
    lower.contains("gh auth login")
        || lower.contains("not logged into")
        || lower.contains("bad credentials")
        || lower.contains("requires authentication")
        || lower.contains("http 401")
        || lower.contains("401 unauthorized")
        || lower.contains("authentication failed")
}

fn is_rate_limit_message(lower: &str) -> bool {
    lower.contains("rate limit")
        || lower.contains("secondary rate limit")
        || lower.contains("api rate limit exceeded")
        || lower.contains("abuse detection")
        || lower.contains("http 429")
        || lower.contains("429 too many")
}

fn is_not_found_message(lower: &str) -> bool {
    lower.contains("could not resolve to a pullrequest")
        || lower.contains("could not resolve to a repository")
        || lower.contains("http 404")
        || lower.contains("404 not found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_404_string_and_numeric_status_classify_as_not_found() {
        let str_status = classify_non_zero_exit(
            "gh".to_owned(),
            Some(1),
            "gh: exit status 1".to_owned(),
            r#"{"message":"Not Found","status":"404"}"#.to_owned(),
        );
        assert!(matches!(str_status, GithubError::NotFound(msg) if msg == "Not Found"));

        let num_status = classify_non_zero_exit(
            "gh".to_owned(),
            Some(1),
            "gh: exit status 1".to_owned(),
            r#"{"message":"Not Found","status":404}"#.to_owned(),
        );
        assert!(matches!(num_status, GithubError::NotFound(msg) if msg == "Not Found"));
    }
}
