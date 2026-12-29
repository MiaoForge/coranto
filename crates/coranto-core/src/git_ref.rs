/// Maximum allowed length in bytes for a validated git ref or commit expression.
pub const MAX_GIT_REF_LEN: usize = 200;

/// Validates a git ref or commit expression strictly to prevent CLI option
/// injection, path traversal, and malformed ref syntax.
///
/// Allows commit-navigation operators (`~` and `^`) so callers accepting
/// expressions like `HEAD~2` or `main^` continue to work while rejecting
/// option injection, traversal, control characters, whitespace, `.lock`
/// suffixes, consecutive slashes, and refspec/glob metacharacters.
pub fn validate_git_ref(raw: &str) -> Result<String, String> {
    validate_git_ref_with_mode(raw, true)
}

/// Validates a strict git ref name (branch, tag, or commit OID) rejecting
/// revision-navigation operators (`~` and `^`) in addition to all rules of
/// [`validate_git_ref`].
pub fn validate_git_ref_strict(raw: &str) -> Result<String, String> {
    validate_git_ref_with_mode(raw, false)
}

fn validate_git_ref_with_mode(raw: &str, allow_rev_operators: bool) -> Result<String, String> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("git ref must not contain control characters or NUL bytes".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_GIT_REF_LEN {
        return Err(format!(
            "git ref must be non-empty and at most {MAX_GIT_REF_LEN} bytes"
        ));
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') || trimmed.starts_with('/') {
        return Err(format!(
            "git ref `{trimmed}` must not start with '-', '.', or '/'"
        ));
    }
    if trimmed.ends_with('.') || trimmed.ends_with('/') || trimmed.ends_with(".lock") {
        return Err(format!(
            "git ref `{trimmed}` must not end with '.', '/', or '.lock'"
        ));
    }
    for forbidden in ["..", "@{", "//", "\\", ":", "?", "*", "["] {
        if trimmed.contains(forbidden) {
            return Err(format!(
                "git ref `{trimmed}` contains forbidden sequence `{forbidden}`"
            ));
        }
    }
    if trimmed
        .split('/')
        .any(|seg| seg.is_empty() || seg.starts_with('.') || seg.ends_with(".lock"))
    {
        return Err(format!(
            "git ref `{trimmed}` contains an invalid path component"
        ));
    }
    let valid_bytes = trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'.' | b'_' | b'/' | b'-')
            || (allow_rev_operators && matches!(b, b'~' | b'^'))
    });
    if !valid_bytes {
        return Err(format!("git ref `{trimmed}` contains illegal characters"));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_refs_and_rejects_injection_and_traversal() {
        for good in [
            "abc123def",
            "refs/heads/main",
            "refs/tags/v1.2.3-rc1",
            "feature/my_branch",
            "HEAD",
        ] {
            assert_eq!(validate_git_ref(good).as_deref(), Ok(good));
            assert_eq!(validate_git_ref_strict(good).as_deref(), Ok(good));
        }

        for rev_expr in ["HEAD~2", "main^", "HEAD~1^2"] {
            assert_eq!(validate_git_ref(rev_expr).as_deref(), Ok(rev_expr));
            assert!(
                validate_git_ref_strict(rev_expr).is_err(),
                "strict mode must reject `{rev_expr}`"
            );
        }

        let too_long = "a".repeat(MAX_GIT_REF_LEN + 1);
        for bad in [
            "",
            "   ",
            "-x",
            "--exec=id",
            ".hidden",
            "/refs/heads/main",
            "refs/.hidden/main",
            "main.",
            "main/",
            "main.lock",
            "refs/heads/main.lock/sub",
            "../main",
            "a..b",
            "main@{0}",
            "refs//heads/main",
            "a\\b",
            "a b",
            "a\tb",
            "a:b",
            "a?b",
            "a*b",
            "a[0]",
            "a\0b",
            "\nHEAD",
            "HEAD\n",
            too_long.as_str(),
        ] {
            assert!(validate_git_ref(bad).is_err(), "must reject ref `{bad:?}`");
            assert!(
                validate_git_ref_strict(bad).is_err(),
                "strict mode must reject ref `{bad:?}`"
            );
        }
    }
}
