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

/// Remote diagnostics can include credentials, commands and private paths.
/// Only forward fixed categories and numeric exit codes to activity logs.
pub fn git_failure_reason(stderr: &str, code: Option<i64>) -> String {
    format_git_failure(git_diagnostic(stderr), code)
}

pub fn git_diagnostic(stderr: &str) -> Option<&'static str> {
    let lower = stderr.to_ascii_lowercase();
    [
        ("not a git repository", "当前目录无法访问 Git 仓库"),
        ("dubious ownership", "Git 不信任仓库目录的所有者"),
        ("couldn't find remote ref", "远端没有该引用"),
        ("could not resolve host", "远端域名解析失败"),
        ("failed to connect", "无法连接远端"),
        ("authentication failed", "远端认证失败"),
        ("repository not found", "仓库不存在或无权访问"),
        ("permission denied", "访问被拒绝"),
        ("read-only file system", "文件系统只读"),
        ("no space left", "磁盘空间不足"),
        ("index.lock", "Git 索引已锁定"),
        ("unknown revision", "无法解析版本"),
        ("bad revision", "版本无效或对象缺失"),
        ("bad object", "缺少 Git 对象"),
        ("invalid object", "对象或引用无效"),
        ("not a valid object", "对象或引用无效"),
        ("bad tree", "缺少目录树对象"),
        ("does not exist in", "指定版本中不存在该路径"),
        ("exists on disk, but not in", "指定版本中不存在该路径"),
        ("pathspec", "路径未匹配"),
        ("unknown option", "当前 Git 不支持该选项"),
        ("no such file", "文件或目录不存在"),
        ("timed out", "操作超时"),
        ("conflict", "存在合并冲突"),
    ]
    .into_iter()
    .find_map(|(needle, label)| lower.contains(needle).then_some(label))
}

pub fn format_git_failure(reason: Option<&str>, code: Option<i64>) -> String {
    match (reason, code) {
        (Some(r), Some(c)) => format!("{r}（退出码 {c}）"),
        (Some(r), None) => r.to_owned(),
        (None, Some(c)) => format!("退出码 {c}，未识别到具体原因"),
        _ => "未获得可安全展示的诊断".into(),
    }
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
