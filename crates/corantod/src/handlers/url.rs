use coranto_core::{ProtocolKind, SubscriptionKind};

use crate::error::HttpError;

/// Validates `local_git_path` strictly as a local filesystem path, rejecting URL
/// schemes (`://`), scp-style credential prefixes, and embedded NUL bytes.
pub(crate) fn validate_local_git_path(raw: Option<String>) -> Result<Option<String>, HttpError> {
    let Some(path) = raw else {
        return Ok(None);
    };
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(HttpError::bad_request(
            "invalid_local_git_path",
            "local_git_path must not be empty or contain NUL bytes",
        ));
    }
    if trimmed.contains("://") || has_scp_userinfo(trimmed) || has_url_userinfo(trimmed) {
        return Err(HttpError::bad_request(
            "invalid_local_git_path",
            "local_git_path must be a local filesystem path, not a URL or credential-bearing remote",
        ));
    }
    // Resolve the daemon user's home before inspection or persistence. A path
    // component match leaves literal names like "~project" untouched.
    if let Ok(rest) = std::path::Path::new(trimmed).strip_prefix("~") {
        let mut home = std::env::home_dir()
            .filter(|p| p.is_absolute())
            .ok_or_else(|| {
                HttpError::bad_request(
                    "invalid_local_git_path",
                    "cannot resolve home directory; use an absolute path",
                )
            })?;
        if !rest.as_os_str().is_empty() {
            home.push(rest);
        }
        return home.into_os_string().into_string().map(Some).map_err(|_| {
            HttpError::bad_request(
                "invalid_local_git_path",
                "home directory must be valid UTF-8",
            )
        });
    }
    Ok(Some(trimmed.to_owned()))
}

pub(super) fn has_scp_userinfo(raw: &str) -> bool {
    if raw.starts_with('/') || raw.starts_with('.') {
        return false;
    }
    if let Some((prefix, _rest)) = raw.split_once(':') {
        return prefix.contains('@') && !prefix.contains('/');
    }
    false
}

/// Detects URL userinfo (`scheme://user[:pass]@host`) anywhere in `raw`.
pub(super) fn has_url_userinfo(raw: &str) -> bool {
    for token in raw.split_whitespace() {
        let mut cursor = token;
        while let Some(pos) = cursor.find("://") {
            let after_scheme = &cursor[pos + 3..];
            let authority_end = after_scheme
                .find(['/', '?', '#'])
                .unwrap_or(after_scheme.len());
            let authority = &after_scheme[..authority_end];
            if authority.contains('@') {
                return true;
            }
            cursor = &after_scheme[authority_end..];
        }
    }
    false
}

/// Percent-decodes `%XX` hex escapes and `+` inside URL query parameter names.
pub(super) fn percent_decode_query_key(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn is_sensitive_query_param(raw_key: &str) -> bool {
    let decoded = percent_decode_query_key(raw_key);
    let normalized: String = decoded
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.'))
        .collect();
    if matches!(
        normalized.as_str(),
        "token"
            | "accesstoken"
            | "auth"
            | "authtoken"
            | "apikey"
            | "key"
            | "secret"
            | "password"
            | "passwd"
            | "pwd"
            | "credential"
            | "credentials"
            | "privatetoken"
            | "signature"
            | "sig"
            | "session"
            | "cookie"
            | "jwt"
            | "bearer"
            | "csrf"
            | "xsrf"
    ) {
        return true;
    }
    normalized.contains("token")
        || normalized.contains("secret")
        || normalized.contains("password")
        || normalized.contains("passwd")
        || normalized.contains("apikey")
        || normalized.contains("credential")
        || normalized.contains("csrf")
        || normalized.contains("xsrf")
}

/// Detects sensitive query parameters (case-insensitive, percent-decoded) in any URL inside `raw`.
pub(super) fn has_sensitive_url_query(raw: &str) -> bool {
    for token in raw.split_whitespace() {
        let mut cursor = token;
        while let Some(pos) = cursor.find("://") {
            let after_scheme = &cursor[pos + 3..];
            if let Some(q_start) = after_scheme.find('?') {
                let after_q = &after_scheme[q_start + 1..];
                let q_end = after_q.find('#').unwrap_or(after_q.len());
                let query = &after_q[..q_end];
                for pair in query.split('&') {
                    let key = pair.split('=').next().unwrap_or(pair);
                    if !key.is_empty() && is_sensitive_query_param(key) {
                        return true;
                    }
                }
                cursor = &after_q[q_end..];
            } else {
                break;
            }
        }
    }
    false
}

/// Defensively redacts credential userinfo and sensitive query parameter values
/// inside URLs when exporting legacy DB rows.
pub(crate) fn redact_sensitive_url_parts(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find("://") {
        out.push_str(&rest[..pos + 3]);
        let after_scheme = &rest[pos + 3..];
        let authority_end = after_scheme
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        let after_auth = &after_scheme[authority_end..];
        let url_end = after_auth
            .find(char::is_whitespace)
            .unwrap_or(after_auth.len());
        let tail = &after_auth[..url_end];
        if let Some(q_pos) = tail.find('?') {
            out.push_str(&tail[..q_pos + 1]);
            let after_q = &tail[q_pos + 1..];
            let (query, frag) = match after_q.find('#') {
                Some(h) => (&after_q[..h], &after_q[h..]),
                None => (after_q, ""),
            };
            for (idx, pair) in query.split('&').enumerate() {
                if idx > 0 {
                    out.push('&');
                }
                if let Some((key, _val)) = pair.split_once('=') {
                    if is_sensitive_query_param(key) {
                        out.push_str(key);
                        out.push_str("=[REDACTED]");
                    } else {
                        out.push_str(pair);
                    }
                } else {
                    out.push_str(pair);
                }
            }
            out.push_str(frag);
        } else {
            out.push_str(tail);
        }
        rest = &after_auth[url_end..];
    }
    out.push_str(rest);
    out
}

pub(super) fn validate_subscription_query(
    repo_protocol: ProtocolKind,
    kind: SubscriptionKind,
    raw_query: &str,
) -> Result<String, HttpError> {
    if kind.protocol() != repo_protocol {
        return Err(HttpError::bad_request(
            "subscription_protocol_mismatch",
            format!(
                "subscription kind `{kind}` is incompatible with repository protocol `{repo_protocol}`"
            ),
        ));
    }
    let trimmed = raw_query.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(HttpError::bad_request(
            "invalid_subscription_query",
            "subscription query must not be empty or contain NUL bytes",
        ));
    }
    if kind == SubscriptionKind::GithubPrQuery {
        // Leading negation qualifiers (e.g. `-is:draft -label:wip`) are valid
        // GitHub search syntax and are passed safely as `--search=<query>`.
        if trimmed.len() > coranto_github::MAX_PR_SEARCH_QUERY_LEN
            || trimmed.chars().any(char::is_control)
        {
            return Err(HttpError::bad_request(
                "invalid_subscription_query",
                format!(
                    "github_pr_query must be at most {} bytes and must not contain control characters",
                    coranto_github::MAX_PR_SEARCH_QUERY_LEN
                ),
            ));
        }
    } else if trimmed.starts_with('-') {
        return Err(HttpError::bad_request(
            "invalid_subscription_query",
            "subscription query must not start with '-'",
        ));
    }
    if has_url_userinfo(trimmed) || has_sensitive_url_query(trimmed) {
        return Err(HttpError::bad_request(
            "credentials_not_allowed",
            "subscription query must not contain credentials or sensitive token parameters in a URL",
        ));
    }
    if kind == SubscriptionKind::GithubPrNumber {
        let num: u64 = trimmed.parse().map_err(|_| {
            HttpError::bad_request(
                "invalid_pr_number",
                format!("github_pr_number query `{trimmed}` must be a positive integer"),
            )
        })?;
        if num == 0 {
            return Err(HttpError::bad_request(
                "invalid_pr_number",
                "github_pr_number must be > 0",
            ));
        }
    }
    Ok(trimmed.to_owned())
}
