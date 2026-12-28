use std::path::Path;
use std::time::Duration;

use coranto_cli::{CliRunner, CliSpec};
use coranto_core::{DiffContextLineDto, UnavailableReason};
use tokio_util::sync::CancellationToken;

/// Hard upper bound on git blob size read into memory for context expansion (4 MiB).
pub const MAX_CONTEXT_BLOB_BYTES: u64 = 4 * 1024 * 1024;

/// Validates a single git ref / SHA / commit expression strictly to prevent
/// CLI option injection or path traversal.
pub fn validate_git_ref(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err("git ref must be non-empty and at most 200 bytes".to_owned());
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') {
        return Err(format!(
            "git ref `{trimmed}` must not start with '-' or '.'"
        ));
    }
    if trimmed.contains("..") || trimmed.contains(':') || trimmed.contains('\0') {
        return Err(format!(
            "git ref `{trimmed}` contains forbidden sequence ('..', ':', or NUL)"
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-' | b'~' | b'^'))
    {
        return Err(format!("git ref `{trimmed}` contains illegal characters"));
    }
    Ok(trimmed.to_owned())
}

/// Validates a repository-relative file path for read-only git object lookups
/// and `Viewed` persistence. Allows valid UTF-8 characters and spaces while
/// preserving legitimate leading/trailing spaces inside quoted git filenames.
pub fn validate_repo_relative_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.contains('\\') {
        return Err("file_path must be non-empty without backslashes".to_owned());
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("file_path must not contain control characters or NUL bytes".to_owned());
    }
    if raw.starts_with('/') || raw.starts_with('-') {
        return Err(format!(
            "file_path `{raw}` must be relative and not start with '-'"
        ));
    }
    if raw
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!(
            "file_path `{raw}` must not contain empty, '.', or '..' segments"
        ));
    }
    Ok(raw.to_owned())
}

fn read_only_git_spec(git_bin: &Path, repo_path: &Path, timeout: Duration) -> CliSpec {
    CliSpec::new(git_bin)
        .arg("-C")
        .arg(repo_path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("GIT_PAGER")
        .env_remove("PAGER")
        .env_remove("GH_TOKEN")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("GPG_AGENT_INFO")
        .timeout(timeout)
}

/// Verifies `local_git_path` is set, exists on disk, and is a valid git repository.
pub async fn ensure_local_git_repo<'a>(
    git_bin: &Path,
    runner: &CliRunner,
    local_git_path: Option<&'a str>,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<&'a Path, (UnavailableReason, String)> {
    let Some(raw) = local_git_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err((
            UnavailableReason::LocalRepoUnset,
            "repository has no configured local_git_path".to_owned(),
        ));
    };
    let path = Path::new(raw);
    if !path.exists() {
        return Err((
            UnavailableReason::LocalRepoMissing,
            format!("local_git_path `{raw}` does not exist"),
        ));
    }
    let spec = read_only_git_spec(git_bin, path, timeout).args(["rev-parse", "--git-dir"]);
    match runner.run_checked_with_cancel(&spec, cancel).await {
        Ok(_) => Ok(path),
        Err(_) => Err((
            UnavailableReason::NotGitRepository,
            format!("local_git_path `{raw}` is not a git repository"),
        )),
    }
}

/// Computes `git merge-base <base_sha> <head_sha>` without modifying the repo or fetching.
pub async fn resolve_merge_base(
    git_bin: &Path,
    runner: &CliRunner,
    repo_path: &Path,
    base_sha: &str,
    head_sha: &str,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<String, (UnavailableReason, String)> {
    let spec =
        read_only_git_spec(git_bin, repo_path, timeout).args(["merge-base", base_sha, head_sha]);
    let output = runner
        .run_checked_with_cancel(&spec, cancel)
        .await
        .map_err(|_| {
            (
                UnavailableReason::MissingGitObjects,
                format!("cannot compute merge-base for `{base_sha}` and `{head_sha}` locally"),
            )
        })?;
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    validate_git_ref(&sha).map_err(|_| {
        (
            UnavailableReason::MissingGitObjects,
            "git merge-base returned an invalid commit identifier".to_owned(),
        )
    })
}

/// Reads a bounded range of 1-indexed lines from a local git **blob** object
/// (`<oid>` or `<commit>:<path>`), verifying object type (`blob`) and byte size
/// cap before reading contents into memory.
#[allow(clippy::too_many_arguments)]
pub async fn read_git_blob_lines(
    git_bin: &Path,
    runner: &CliRunner,
    repo_path: &Path,
    object_spec: &str,
    start_line: u32,
    end_line: u32,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<(Vec<DiffContextLineDto>, u32), (UnavailableReason, String)> {
    // 1. Verify object exists locally and is strictly a `blob` (never a tree or commit).
    let type_spec =
        read_only_git_spec(git_bin, repo_path, timeout).args(["cat-file", "-t", object_spec]);
    let type_out = runner
        .run_checked_with_cancel(&type_spec, cancel.clone())
        .await
        .map_err(|_| {
            (
                UnavailableReason::MissingGitObjects,
                format!("git object `{object_spec}` not found in local repository"),
            )
        })?;
    let obj_type = String::from_utf8_lossy(&type_out.stdout).trim().to_owned();
    if obj_type != "blob" {
        return Err((
            UnavailableReason::MissingGitObjects,
            format!("git object `{object_spec}` is `{obj_type}`, expected `blob`"),
        ));
    }

    // 2. Enforce size cap before reading blob bytes into memory.
    let size_spec =
        read_only_git_spec(git_bin, repo_path, timeout).args(["cat-file", "-s", object_spec]);
    let size_out = runner
        .run_checked_with_cancel(&size_spec, cancel.clone())
        .await
        .map_err(|_| {
            (
                UnavailableReason::MissingGitObjects,
                format!("failed to read size of git object `{object_spec}`"),
            )
        })?;
    let size_bytes: u64 = String::from_utf8_lossy(&size_out.stdout)
        .trim()
        .parse()
        .map_err(|_| {
            (
                UnavailableReason::GitCommandFailed,
                "invalid byte size returned by git cat-file -s".to_owned(),
            )
        })?;
    if size_bytes > MAX_CONTEXT_BLOB_BYTES {
        return Err((
            UnavailableReason::FileTooLarge,
            format!(
                "file size ({size_bytes} bytes) exceeds context expansion limit ({MAX_CONTEXT_BLOB_BYTES} bytes)"
            ),
        ));
    }

    // 3. Read blob contents strictly from local object store (GIT_NO_LAZY_FETCH=1).
    let spec =
        read_only_git_spec(git_bin, repo_path, timeout).args(["cat-file", "-p", object_spec]);
    let output = runner
        .run_checked_with_cancel(&spec, cancel)
        .await
        .map_err(|_| {
            (
                UnavailableReason::MissingGitObjects,
                format!("git object `{object_spec}` not found in local repository"),
            )
        })?;

    let sample_len = output.stdout.len().min(8192);
    if output.stdout[..sample_len].contains(&0) {
        return Err((
            UnavailableReason::BinaryFile,
            "cannot expand context for a binary git object".to_owned(),
        ));
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let all_lines: Vec<&str> = text.lines().collect();
    let total_lines = u32::try_from(all_lines.len()).unwrap_or(u32::MAX);
    if total_lines == 0 || start_line == 0 || start_line > total_lines {
        return Ok((Vec::new(), total_lines));
    }

    let clamped_end = end_line.min(total_lines);
    if clamped_end < start_line {
        return Ok((Vec::new(), total_lines));
    }

    let mut out = Vec::with_capacity((clamped_end - start_line + 1) as usize);
    for line_no in start_line..=clamped_end {
        let idx = (line_no - 1) as usize;
        out.push(DiffContextLineDto {
            line_number: line_no,
            content: all_lines[idx].to_owned(),
        });
    }
    Ok((out, total_lines))
}

/// Runs strictly read-only `git range-diff --no-color <from_range> <to_range>`.
#[allow(clippy::too_many_arguments)]
pub async fn run_git_range_diff(
    git_bin: &Path,
    runner: &CliRunner,
    repo_path: &Path,
    from_base: &str,
    from_head: &str,
    to_base: &str,
    to_head: &str,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<String, (UnavailableReason, String)> {
    // Verify all 4 endpoints exist locally before running range-diff so missing
    // commits return typed `MissingGitObjects` without lazy fetching.
    for commit in [from_base, from_head, to_base, to_head] {
        let verify_spec = read_only_git_spec(git_bin, repo_path, timeout).args([
            "cat-file",
            "-e",
            &format!("{commit}^{{commit}}"),
        ]);
        runner
            .run_checked_with_cancel(&verify_spec, cancel.clone())
            .await
            .map_err(|_| {
                (
                    UnavailableReason::MissingGitObjects,
                    format!("commit `{commit}` not found in local repository"),
                )
            })?;
    }

    let from_range = format!("{from_base}..{from_head}");
    let to_range = format!("{to_base}..{to_head}");
    let spec = read_only_git_spec(git_bin, repo_path, timeout).args([
        "range-diff",
        "--no-color",
        &from_range,
        &to_range,
    ]);
    let output = runner
        .run_checked_with_cancel(&spec, cancel)
        .await
        .map_err(|err| (UnavailableReason::GitCommandFailed, err.to_string()))?;

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_refs_and_paths_against_injection() {
        assert!(validate_git_ref("abc123def").is_ok());
        assert!(validate_git_ref("refs/heads/main").is_ok());
        assert!(validate_git_ref("HEAD~2").is_ok());

        for bad in ["-x", "--exec=id", "../main", "a..b", "a b", "a:b", "a\0b"] {
            assert!(validate_git_ref(bad).is_err(), "must reject ref `{bad}`");
        }

        assert!(validate_repo_relative_path("arch/riscv/mm/tlbflush.c").is_ok());
        assert!(validate_repo_relative_path("docs/测试 文件.md").is_ok());
        assert!(validate_repo_relative_path(" lead.txt").is_ok());
        for bad in [
            "",
            "/etc/passwd",
            "-flag",
            "../a.c",
            "a/../b.c",
            "a//b.c",
            "a\\b.c",
            "a\nb.c",
            "a\0b.c",
        ] {
            assert!(
                validate_repo_relative_path(bad).is_err(),
                "must reject path `{bad}`"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_non_blob_and_oversized_blob_without_reading_contents() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let mock_git = dir.path().join("mock-git.sh");
        let read_marker = dir.path().join("cat-file-p-called");
        std::fs::write(
            &mock_git,
            format!(
                "#!/bin/sh\nif [ \"$GIT_NO_LAZY_FETCH\" != \"1\" ]; then exit 99; fi\nif [ \"$4\" = \"-t\" ]; then\n  case \"$5\" in\n    tree_obj) echo tree ;;\n    *) echo blob ;;\n  esac\n  exit 0\nfi\nif [ \"$4\" = \"-s\" ]; then\n  echo {}\n  exit 0\nfi\nif [ \"$4\" = \"-p\" ]; then\n  echo hit > \"{}\"\n  exit 0\nfi\nexit 1\n",
                MAX_CONTEXT_BLOB_BYTES + 1,
                read_marker.display()
            ),
        )
        .expect("write mock");
        let mut perms = std::fs::metadata(&mock_git).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&mock_git, perms).expect("chmod");

        let runner = CliRunner::new();
        let (tree_reason, _) = read_git_blob_lines(
            &mock_git,
            &runner,
            dir.path(),
            "tree_obj",
            1,
            10,
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .expect_err("tree must be rejected");
        assert_eq!(tree_reason, UnavailableReason::MissingGitObjects);

        let (size_reason, _) = read_git_blob_lines(
            &mock_git,
            &runner,
            dir.path(),
            "huge_blob",
            1,
            10,
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .expect_err("oversized blob must be rejected");
        assert_eq!(size_reason, UnavailableReason::FileTooLarge);
        assert!(
            !read_marker.exists(),
            "git cat-file -p must not run for oversized or non-blob objects"
        );
    }
}
