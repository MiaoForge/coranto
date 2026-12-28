use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use coranto_cli::CliSpec;
use coranto_sandbox::{PreparedSandbox, SandboxSpec};

use crate::error::SeriesError;
use crate::SeriesConfig;

/// Verifies a worktree path is absolute, contains no NUL bytes or `..`
/// components, is not a symlink, exists as a directory, and (when `wt_root` is
/// supplied) lies strictly inside the canonicalized `wt_root` with zero symlink
/// components along the relative path.
pub fn verify_worktree_dir(
    worktree_path: &Path,
    wt_root: Option<&Path>,
) -> Result<PathBuf, SeriesError> {
    let raw = worktree_path.as_os_str().to_string_lossy();
    if raw.is_empty() || raw.contains('\0') {
        return Err(SeriesError::PathEscape {
            path: worktree_path.to_path_buf(),
            reason: "worktree path must be non-empty without NUL bytes".to_owned(),
        });
    }
    if !worktree_path.is_absolute() {
        return Err(SeriesError::PathEscape {
            path: worktree_path.to_path_buf(),
            reason: "worktree path must be absolute".to_owned(),
        });
    }
    if worktree_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(SeriesError::PathEscape {
            path: worktree_path.to_path_buf(),
            reason: "worktree path must not contain '..' components".to_owned(),
        });
    }

    let meta = fs::symlink_metadata(worktree_path).map_err(|err| SeriesError::PathEscape {
        path: worktree_path.to_path_buf(),
        reason: format!("cannot stat worktree path: {err}"),
    })?;
    if meta.file_type().is_symlink() {
        return Err(SeriesError::PathEscape {
            path: worktree_path.to_path_buf(),
            reason: "worktree path must not be a symlink".to_owned(),
        });
    }
    if !meta.is_dir() {
        return Err(SeriesError::PathEscape {
            path: worktree_path.to_path_buf(),
            reason: "worktree path is not a directory".to_owned(),
        });
    }

    let canon_wt = fs::canonicalize(worktree_path).map_err(|err| SeriesError::PathEscape {
        path: worktree_path.to_path_buf(),
        reason: format!("cannot canonicalize worktree path: {err}"),
    })?;

    if let Some(root) = wt_root {
        let root_raw = root.as_os_str().to_string_lossy();
        if root_raw.is_empty() || root_raw.contains('\0') || !root.is_absolute() {
            return Err(SeriesError::PathEscape {
                path: worktree_path.to_path_buf(),
                reason: "configured worktree root must be absolute without NUL bytes".to_owned(),
            });
        }
        let root_meta = fs::symlink_metadata(root).map_err(|err| SeriesError::PathEscape {
            path: root.to_path_buf(),
            reason: format!("cannot stat worktree root: {err}"),
        })?;
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            return Err(SeriesError::PathEscape {
                path: root.to_path_buf(),
                reason: "worktree root must be a non-symlink directory".to_owned(),
            });
        }
        let canon_root = fs::canonicalize(root).map_err(|err| SeriesError::PathEscape {
            path: root.to_path_buf(),
            reason: format!("cannot canonicalize worktree root: {err}"),
        })?;

        let rel = worktree_path
            .strip_prefix(&canon_root)
            .or_else(|_| worktree_path.strip_prefix(root))
            .map_err(|_| SeriesError::PathEscape {
                path: worktree_path.to_path_buf(),
                reason: "worktree path is outside configured worktree root".to_owned(),
            })?;

        let mut cur = canon_root.clone();
        let mut depth = 0usize;
        for component in rel.components() {
            match component {
                Component::Normal(part) => {
                    cur.push(part);
                    depth += 1;
                    let step_meta =
                        fs::symlink_metadata(&cur).map_err(|err| SeriesError::PathEscape {
                            path: cur.clone(),
                            reason: format!("cannot stat path component: {err}"),
                        })?;
                    if step_meta.file_type().is_symlink() {
                        return Err(SeriesError::PathEscape {
                            path: cur,
                            reason: "symlink component detected inside worktree root".to_owned(),
                        });
                    }
                }
                Component::CurDir => {}
                _ => {
                    return Err(SeriesError::PathEscape {
                        path: worktree_path.to_path_buf(),
                        reason: "unexpected component inside worktree root".to_owned(),
                    });
                }
            }
        }
        if depth == 0 || !canon_wt.starts_with(&canon_root) || canon_wt == canon_root {
            return Err(SeriesError::PathEscape {
                path: canon_wt,
                reason: "canonical worktree escapes configured worktree root".to_owned(),
            });
        }
    }

    Ok(canon_wt)
}

/// Resolves a relative helper script (such as `scripts/get_maintainer.pl` or
/// `scripts/checkpatch.pl`) strictly inside `canonical_worktree`, rejecting
/// absolute paths, `..`, NUL bytes, leading `-`, and symlinks anywhere along
/// the path. Returns `Ok(None)` if the script is absent.
pub fn resolve_confined_script(
    canonical_worktree: &Path,
    relative_script: &str,
) -> Result<Option<PathBuf>, SeriesError> {
    if relative_script.is_empty()
        || relative_script.contains('\0')
        || relative_script.contains('\\')
        || relative_script.starts_with('/')
        || relative_script.starts_with('-')
    {
        return Err(SeriesError::PathEscape {
            path: PathBuf::from(relative_script),
            reason: "script path must be a safe worktree-relative path".to_owned(),
        });
    }

    let mut cur = canonical_worktree.to_path_buf();
    let mut parts = 0usize;
    for seg in relative_script.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('-') {
            return Err(SeriesError::PathEscape {
                path: PathBuf::from(relative_script),
                reason: "script path contains forbidden segment".to_owned(),
            });
        }
        cur.push(seg);
        parts += 1;
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(SeriesError::PathEscape {
                        path: cur,
                        reason: "symlink detected while resolving worktree script".to_owned(),
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(SeriesError::Io(err)),
        }
    }
    if parts == 0 {
        return Ok(None);
    }

    let meta = fs::symlink_metadata(&cur)?;
    if !meta.is_file() {
        return Err(SeriesError::PathEscape {
            path: cur,
            reason: "worktree script path is not a regular file".to_owned(),
        });
    }

    let canon_script = fs::canonicalize(&cur)?;
    if !canon_script.starts_with(canonical_worktree) || canon_script == canonical_worktree {
        return Err(SeriesError::PathEscape {
            path: canon_script,
            reason: "resolved script escapes worktree directory".to_owned(),
        });
    }
    Ok(Some(canon_script))
}

/// Validates a git ref strictly to block CLI option injection and traversal.
pub fn validate_git_ref_strict(raw: &str) -> Result<String, SeriesError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(SeriesError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "must be non-empty and at most 200 bytes".to_owned(),
        });
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') {
        return Err(SeriesError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "must not start with '-' or '.'".to_owned(),
        });
    }
    if trimmed.contains("..") || trimmed.contains(':') || trimmed.contains('\0') {
        return Err(SeriesError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "contains forbidden sequence ('..', ':', or NUL)".to_owned(),
        });
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-' | b'~' | b'^'))
    {
        return Err(SeriesError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "contains illegal characters".to_owned(),
        });
    }
    Ok(trimmed.to_owned())
}

/// Validates a full or abbreviated git commit OID (7..=64 ASCII hex chars).
pub fn validate_commit_oid(raw: &str) -> Result<String, SeriesError> {
    let trimmed = raw.trim();
    if !(7..=64).contains(&trimmed.len()) || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SeriesError::InvalidReorder(format!(
            "invalid commit OID `{raw}` (expected 7-64 hex characters)"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Builds a [`CliSpec`] with git override variables, interactive editors, and
/// outbound credentials stripped.
pub fn base_cli_spec(program: impl AsRef<Path>, cwd: &Path, timeout: Duration) -> CliSpec {
    let mut spec = CliSpec::new(program.as_ref())
        .cwd(cwd)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("GPG_AGENT_INFO")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("SMTP_USER")
        .env_remove("SMTP_PASSWORD")
        .env_remove("SMTP_PASS")
        .env_remove("GIT_SEND_EMAIL_SMTP_USER")
        .env_remove("GIT_SEND_EMAIL_SMTP_PASS")
        .env_remove("GIT_PAGER")
        .env_remove("PAGER")
        .env_remove("EDITOR")
        .env_remove("VISUAL")
        .env_remove("GIT_EDITOR")
        .env_remove("GIT_SEQUENCE_EDITOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_SYSTEM")
        .env_remove("PERL5OPT")
        .env_remove("PERL5LIB")
        .env_remove("PERLLIB")
        .timeout(timeout);

    for (key, _) in std::env::vars_os() {
        if let Some(name) = key.to_str() {
            if name.starts_with("GIT_CONFIG_KEY_")
                || name.starts_with("GIT_CONFIG_VALUE_")
                || name.starts_with("SMTP_")
                || name.starts_with("GIT_SEND_EMAIL_")
            {
                spec = spec.env_remove(key);
            }
        }
    }
    spec
}

/// Wraps a worktree-provided Perl helper (`scripts/get_maintainer.pl` or
/// `scripts/checkpatch.pl`) inside `coranto-sandbox` using fail-closed Linux
/// read-only worktree confinement and credential stripping.
///
/// If all `patch_files` reside under a single directory outside
/// `canonical_worktree` (such as the private `TempDir` created by
/// `format_patches_to_dir`), that directory is bound strictly **read-only**
/// while `SandboxSpec::prepare` allocates a separate private `0700` writable
/// scratch directory owned by the returned [`PreparedSandbox`]. Helpers can
/// read the formatted patches and write scratch files only to that separate
/// scratch directory, never modifying or unlinking any patch file.
pub fn wrap_perl_helper_in_sandbox(
    config: &SeriesConfig,
    canonical_worktree: &Path,
    inner_spec: &CliSpec,
    patch_files: &[PathBuf],
) -> Result<PreparedSandbox, SeriesError> {
    let wt_root = config.wt_root.as_deref().ok_or_else(|| {
        SeriesError::InvalidConfig(
            "worktree root is required to sandbox worktree Perl helpers".to_owned(),
        )
    })?;

    let mut sandbox_spec = SandboxSpec::new(config.sandbox.clone(), wt_root, canonical_worktree)
        .read_only_worktree(true);
    if let Some(patch_dir) = shared_external_parent(canonical_worktree, patch_files) {
        sandbox_spec = sandbox_spec.read_only_dir(patch_dir);
    }

    Ok(sandbox_spec.wrap_cli_spec(inner_spec)?)
}

/// Validates `<canonical_worktree>/.git` before invoking host-side `git`.
///
/// Rejects:
/// - missing or symlinked `.git`,
/// - malformed gitfiles (non-`gitdir:` format, extra lines, control chars),
/// - gitfile targets that are symlinks, missing, non-directories, or reside
///   inside `canonical_worktree` (defeating attacker-controlled in-worktree
///   `gitdir:` redirects such as injected `core.fsmonitor` config).
///
/// Regular non-symlink `.git` directories (used by standalone test repos) and
/// detached linked-worktree gitfiles pointing to a real directory outside
/// `canonical_worktree` are permitted.
pub fn verify_worktree_git_metadata(canonical_worktree: &Path) -> Result<(), SeriesError> {
    let git_entry = canonical_worktree.join(".git");
    let meta = fs::symlink_metadata(&git_entry).map_err(|err| SeriesError::PathEscape {
        path: git_entry.clone(),
        reason: format!("cannot stat worktree .git metadata: {err}"),
    })?;

    if meta.file_type().is_symlink() {
        return Err(SeriesError::PathEscape {
            path: git_entry,
            reason: "worktree .git must not be a symlink".to_owned(),
        });
    }

    if meta.is_dir() {
        return Ok(());
    }

    if !meta.is_file() {
        return Err(SeriesError::PathEscape {
            path: git_entry,
            reason: "worktree .git must be a regular file or directory".to_owned(),
        });
    }

    let raw = fs::read_to_string(&git_entry).map_err(|err| SeriesError::PathEscape {
        path: git_entry.clone(),
        reason: format!("cannot read worktree .git gitfile: {err}"),
    })?;
    if raw.contains('\0') {
        return Err(SeriesError::PathEscape {
            path: git_entry,
            reason: "worktree .git gitfile contains NUL byte".to_owned(),
        });
    }
    let lines: Vec<&str> = raw.lines().collect();
    if lines.len() != 1 {
        return Err(SeriesError::PathEscape {
            path: git_entry,
            reason: "worktree .git gitfile must contain exactly one line".to_owned(),
        });
    }
    let Some(target_raw) = lines[0].strip_prefix("gitdir:").map(str::trim) else {
        return Err(SeriesError::PathEscape {
            path: git_entry,
            reason: "worktree .git gitfile must start with `gitdir:`".to_owned(),
        });
    };
    if target_raw.is_empty()
        || target_raw
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20 || b == 0x7f)
    {
        return Err(SeriesError::PathEscape {
            path: git_entry,
            reason: "worktree .git gitdir target is empty or contains control characters"
                .to_owned(),
        });
    }

    let target_path = Path::new(target_raw);
    let resolved_lexical = if target_path.is_absolute() {
        target_path.to_path_buf()
    } else {
        canonical_worktree.join(target_path)
    };

    let target_meta =
        fs::symlink_metadata(&resolved_lexical).map_err(|err| SeriesError::PathEscape {
            path: resolved_lexical.clone(),
            reason: format!("gitdir target cannot be stated: {err}"),
        })?;
    if target_meta.file_type().is_symlink() {
        return Err(SeriesError::PathEscape {
            path: resolved_lexical,
            reason: "gitdir target must not be a symlink".to_owned(),
        });
    }
    if !target_meta.is_dir() {
        return Err(SeriesError::PathEscape {
            path: resolved_lexical,
            reason: "gitdir target is not a directory".to_owned(),
        });
    }

    let canon_target =
        fs::canonicalize(&resolved_lexical).map_err(|err| SeriesError::PathEscape {
            path: resolved_lexical.clone(),
            reason: format!("cannot canonicalize gitdir target: {err}"),
        })?;
    let canon_wt = fs::canonicalize(canonical_worktree).map_err(|err| SeriesError::PathEscape {
        path: canonical_worktree.to_path_buf(),
        reason: format!("cannot canonicalize worktree directory: {err}"),
    })?;
    if canon_target.starts_with(&canon_wt) {
        return Err(SeriesError::PathEscape {
            path: canon_target,
            reason: "gitdir target must not reside inside the worktree".to_owned(),
        });
    }

    Ok(())
}

/// Validates `<canonical_worktree>/.git` and builds a hardened `git` [`CliSpec`]
/// disabling `fsmonitor`, `untrackedCache`, hooks, external helpers, signing,
/// pagers, and `ext::` protocol execution on every invocation.
pub fn build_hardened_git_spec(
    config: &SeriesConfig,
    canonical_worktree: &Path,
) -> Result<CliSpec, SeriesError> {
    verify_worktree_git_metadata(canonical_worktree)?;
    Ok(
        base_cli_spec(&config.git_bin, canonical_worktree, config.timeout).args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.sshCommand=/bin/false",
            "-c",
            "core.askPass=/bin/false",
            "-c",
            "core.editor=/bin/false",
            "-c",
            "core.pager=cat",
            "-c",
            "diff.external=",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "commit.gpgsign=false",
        ]),
    )
}

fn shared_external_parent(canonical_worktree: &Path, files: &[PathBuf]) -> Option<PathBuf> {
    let first_parent = files.first()?.parent()?;
    if first_parent.starts_with(canonical_worktree) {
        return None;
    }
    if files.iter().all(|f| f.parent() == Some(first_parent)) {
        Some(first_parent.to_path_buf())
    } else {
        None
    }
}
