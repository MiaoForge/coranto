use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::SandboxError;

/// Validated canonical filesystem paths allowed read-write inside a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSandboxPaths {
    pub wt_root: PathBuf,
    pub worktree_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub cwd: PathBuf,
}

/// Host credential directories, runtime socket directories, and credential files
/// to mask in mount-namespace backends (`bwrap`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SensitivePaths {
    /// Existing canonical directories to mask with read-only empty tmpfs.
    /// Includes credential dirs (`~/.ssh`, `~/.gnupg`, `~/.config/gh`, `~/.aws`)
    /// and runtime Unix socket dirs (`/run/user/<uid>`, `$XDG_RUNTIME_DIR`).
    pub dirs: BTreeSet<PathBuf>,
    /// Existing canonical files to mask with read-only empty content.
    pub files: BTreeSet<PathBuf>,
    /// Canonical Coranto state directories (always includes `<home_dir>/.coranto`
    /// when it exists, plus any explicit `coranto_home` override). Tracked
    /// separately so `bwrap` can mask state dirs while still re-binding an item
    /// worktree located under `~/.coranto/wt/<repo>/<item-id>/`.
    pub coranto_homes: BTreeSet<PathBuf>,
}

/// Inputs used to locate host credential and runtime socket paths.
#[derive(Debug, Clone, Copy, Default)]
pub struct SensitivePathRoots<'a> {
    pub home_dir: Option<&'a Path>,
    pub coranto_home: Option<&'a Path>,
    pub xdg_config_home: Option<&'a Path>,
    pub xdg_runtime_dir: Option<&'a Path>,
}

/// Directories strictly protected from ever being used as a writable sandbox target.
fn credential_dir_candidates(roots: SensitivePathRoots<'_>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(h) = roots.home_dir {
        dirs.push(h.join(".ssh"));
        dirs.push(h.join(".gnupg"));
        dirs.push(h.join(".config").join("gh"));
        dirs.push(h.join(".aws"));
    }
    if let Some(xdg) = roots.xdg_config_home {
        dirs.push(xdg.join("gh"));
    }
    #[cfg(unix)]
    {
        // SAFETY: `getuid` has no preconditions and always succeeds.
        let uid = unsafe { libc::getuid() };
        dirs.push(PathBuf::from(format!("/run/user/{uid}")));
    }
    if let Some(runtime) = roots.xdg_runtime_dir {
        dirs.push(runtime.to_path_buf());
    }
    dirs
}

fn credential_file_candidates(roots: SensitivePathRoots<'_>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(h) = roots.home_dir {
        files.push(h.join(".gitconfig"));
        files.push(h.join(".msmtprc"));
        files.push(h.join(".netrc"));
        files.push(h.join(".git-credentials"));
        files.push(h.join(".config").join("git").join("config"));
        files.push(h.join(".config").join("git").join("credentials"));
    }
    if let Some(xdg) = roots.xdg_config_home {
        files.push(xdg.join("git").join("config"));
        files.push(xdg.join("git").join("credentials"));
    }
    files
}

/// Discovers existing sensitive credential paths and runtime socket directories
/// relative to `home_dir`, `coranto_home`, `XDG_CONFIG_HOME`, and `XDG_RUNTIME_DIR`.
///
/// Always includes the default `<home_dir>/.coranto` directory (when it exists)
/// even when `coranto_home` is overridden to a different path.
pub fn discover_sensitive_paths(
    home_dir: Option<&Path>,
    coranto_home: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> SensitivePaths {
    let env_runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    discover_sensitive_paths_with_roots(SensitivePathRoots {
        home_dir,
        coranto_home,
        xdg_config_home,
        xdg_runtime_dir: env_runtime.as_deref(),
    })
}

/// Discovers existing sensitive paths using explicit root directories (deterministic for tests).
pub fn discover_sensitive_paths_with_roots(roots: SensitivePathRoots<'_>) -> SensitivePaths {
    let mut out = SensitivePaths::default();

    for candidate in credential_dir_candidates(roots) {
        if let Ok(canon) = fs::canonicalize(&candidate) {
            if canon.is_dir() && canon != Path::new("/") {
                out.dirs.insert(canon);
            }
        }
    }

    // Always mask default `<home_dir>/.coranto` even when `coranto_home` is overridden.
    let mut coranto_candidates = Vec::new();
    if let Some(h) = roots.home_dir {
        coranto_candidates.push(h.join(".coranto"));
    }
    if let Some(explicit) = roots.coranto_home {
        coranto_candidates.push(explicit.to_path_buf());
    }
    for candidate in coranto_candidates {
        if let Ok(canon) = fs::canonicalize(&candidate) {
            if canon.is_dir() && canon != Path::new("/") {
                out.coranto_homes.insert(canon);
            }
        }
    }

    for candidate in credential_file_candidates(roots) {
        if let Ok(canon) = fs::canonicalize(&candidate) {
            if canon.is_file() {
                out.files.insert(canon);
            }
        }
    }

    out
}

/// Validates that `wt_root` and `worktree_dir` form a canonical, non-symlink,
/// non-traversal item worktree strictly inside `wt_root` and disjoint from all
/// protected credential dirs, credential files, runtime socket dirs, and Coranto state dirs.
pub fn validate_worktree_dir(
    wt_root: &Path,
    worktree_dir: &Path,
    home_dir: Option<&Path>,
    coranto_home: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> Result<(PathBuf, PathBuf), SandboxError> {
    let env_runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    validate_worktree_dir_with_roots(
        wt_root,
        worktree_dir,
        SensitivePathRoots {
            home_dir,
            coranto_home,
            xdg_config_home,
            xdg_runtime_dir: env_runtime.as_deref(),
        },
    )
}

/// Validates `wt_root` and `worktree_dir` against explicit [`SensitivePathRoots`].
pub fn validate_worktree_dir_with_roots(
    wt_root: &Path,
    worktree_dir: &Path,
    roots: SensitivePathRoots<'_>,
) -> Result<(PathBuf, PathBuf), SandboxError> {
    reject_parent_dir_components(worktree_dir).map_err(|reason| {
        SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason,
        }
    })?;
    reject_parent_dir_components(wt_root).map_err(|reason| SandboxError::InvalidWorktreePath {
        path: wt_root.to_path_buf(),
        reason,
    })?;

    let wt_root_meta =
        fs::symlink_metadata(wt_root).map_err(|err| SandboxError::InvalidWorktreePath {
            path: wt_root.to_path_buf(),
            reason: format!("worktree root inaccessible: {err}"),
        })?;
    if !wt_root_meta.file_type().is_dir() {
        return Err(SandboxError::InvalidWorktreePath {
            path: wt_root.to_path_buf(),
            reason: "worktree root must be an existing directory".to_owned(),
        });
    }
    let canon_wt_root =
        fs::canonicalize(wt_root).map_err(|err| SandboxError::InvalidWorktreePath {
            path: wt_root.to_path_buf(),
            reason: format!("failed to canonicalize worktree root: {err}"),
        })?;

    if canon_wt_root == Path::new("/") {
        return Err(SandboxError::InvalidWorktreePath {
            path: wt_root.to_path_buf(),
            reason: "worktree root cannot be filesystem root `/`".to_owned(),
        });
    }

    let wt_meta =
        fs::symlink_metadata(worktree_dir).map_err(|err| SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason: format!("worktree directory inaccessible: {err}"),
        })?;
    if wt_meta.file_type().is_symlink() {
        return Err(SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason: "worktree directory must not be a symlink".to_owned(),
        });
    }
    if !wt_meta.file_type().is_dir() {
        return Err(SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason: "worktree path must be an existing directory".to_owned(),
        });
    }

    // Reject symlinked intermediate components between `wt_root` and `worktree_dir`
    // when the caller passes a path nested under the lexical or canonical `wt_root`.
    if let Ok(rel) = worktree_dir.strip_prefix(wt_root) {
        reject_symlink_ancestors(wt_root, rel).map_err(|reason| {
            SandboxError::InvalidWorktreePath {
                path: worktree_dir.to_path_buf(),
                reason,
            }
        })?;
    } else if let Ok(rel) = worktree_dir.strip_prefix(&canon_wt_root) {
        reject_symlink_ancestors(&canon_wt_root, rel).map_err(|reason| {
            SandboxError::InvalidWorktreePath {
                path: worktree_dir.to_path_buf(),
                reason,
            }
        })?;
    }

    let canon_wt =
        fs::canonicalize(worktree_dir).map_err(|err| SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason: format!("failed to canonicalize worktree directory: {err}"),
        })?;

    if !canon_wt.starts_with(&canon_wt_root) || canon_wt == canon_wt_root {
        return Err(SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason: format!(
                "worktree directory `{}` must be strictly inside worktree root `{}`",
                canon_wt.display(),
                canon_wt_root.display()
            ),
        });
    }

    let sensitive = discover_sensitive_paths_with_roots(roots);
    check_sensitive_overlap(&canon_wt, worktree_dir, &sensitive, roots.home_dir, true).map_err(
        |reason| SandboxError::InvalidWorktreePath {
            path: worktree_dir.to_path_buf(),
            reason,
        },
    )?;

    Ok((canon_wt_root, canon_wt))
}

/// Validates that `temp_dir` is an existing, non-symlink directory that does not
/// overlap protected credential directories, credential files, runtime socket
/// directories, Coranto state dirs, or `HOME` itself.
pub fn validate_temp_dir(
    temp_dir: &Path,
    home_dir: Option<&Path>,
    coranto_home: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> Result<PathBuf, SandboxError> {
    let env_runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    validate_temp_dir_with_roots(
        temp_dir,
        SensitivePathRoots {
            home_dir,
            coranto_home,
            xdg_config_home,
            xdg_runtime_dir: env_runtime.as_deref(),
        },
    )
}

/// Validates `temp_dir` against explicit [`SensitivePathRoots`].
pub fn validate_temp_dir_with_roots(
    temp_dir: &Path,
    roots: SensitivePathRoots<'_>,
) -> Result<PathBuf, SandboxError> {
    reject_parent_dir_components(temp_dir).map_err(|reason| SandboxError::InvalidTempDir {
        path: temp_dir.to_path_buf(),
        reason,
    })?;

    let meta = fs::symlink_metadata(temp_dir).map_err(|err| SandboxError::InvalidTempDir {
        path: temp_dir.to_path_buf(),
        reason: format!("temp directory inaccessible: {err}"),
    })?;
    if meta.file_type().is_symlink() {
        return Err(SandboxError::InvalidTempDir {
            path: temp_dir.to_path_buf(),
            reason: "temp directory must not be a symlink".to_owned(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(SandboxError::InvalidTempDir {
            path: temp_dir.to_path_buf(),
            reason: "temp path must be an existing directory".to_owned(),
        });
    }

    let canon = fs::canonicalize(temp_dir).map_err(|err| SandboxError::InvalidTempDir {
        path: temp_dir.to_path_buf(),
        reason: format!("failed to canonicalize temp directory: {err}"),
    })?;

    if canon == Path::new("/")
        || ["/tmp", "/var/tmp"]
            .iter()
            .any(|p| fs::canonicalize(p).is_ok_and(|root| root == canon))
    {
        return Err(SandboxError::InvalidTempDir {
            path: temp_dir.to_path_buf(),
            reason:
                "temp directory must be an isolated subdirectory, not `/`, `/tmp`, or `/var/tmp`"
                    .to_owned(),
        });
    }

    let sensitive = discover_sensitive_paths_with_roots(roots);
    check_sensitive_overlap(&canon, temp_dir, &sensitive, roots.home_dir, false).map_err(
        |reason| SandboxError::InvalidTempDir {
            path: temp_dir.to_path_buf(),
            reason,
        },
    )?;

    Ok(canon)
}

fn check_sensitive_overlap(
    canon: &Path,
    lexical: &Path,
    sensitive: &SensitivePaths,
    home_dir: Option<&Path>,
    allow_inside_coranto_home: bool,
) -> Result<(), String> {
    for cred_dir in &sensitive.dirs {
        if canon.starts_with(cred_dir)
            || cred_dir.starts_with(canon)
            || lexical.starts_with(cred_dir)
            || cred_dir.starts_with(lexical)
        {
            return Err(format!(
                "directory overlaps protected credential/runtime directory `{}`",
                cred_dir.display()
            ));
        }
    }

    for cred_file in &sensitive.files {
        if cred_file == canon
            || cred_file.starts_with(canon)
            || cred_file == lexical
            || cred_file.starts_with(lexical)
        {
            return Err(format!(
                "directory contains or equals protected credential file `{}`",
                cred_file.display()
            ));
        }
    }

    for coranto in &sensitive.coranto_homes {
        if allow_inside_coranto_home {
            if canon == coranto || coranto.starts_with(canon) {
                return Err(format!(
                    "directory cannot be or contain Coranto state directory `{}`",
                    coranto.display()
                ));
            }
        } else if canon.starts_with(coranto) || coranto.starts_with(canon) {
            return Err(format!(
                "directory overlaps Coranto state directory `{}`",
                coranto.display()
            ));
        }
    }

    if let Some(home) = home_dir {
        if let Ok(canon_home) = fs::canonicalize(home) {
            if canon == canon_home || canon_home.starts_with(canon) {
                return Err("directory cannot be or contain HOME".to_owned());
            }
        }
    }

    Ok(())
}

/// Validates that an optional `cwd` resides inside `worktree_dir` or `temp_dir`.
pub fn validate_cwd(
    cwd: Option<&Path>,
    worktree_dir: &Path,
    temp_dir: &Path,
) -> Result<PathBuf, SandboxError> {
    let Some(requested) = cwd else {
        return Ok(worktree_dir.to_path_buf());
    };
    reject_parent_dir_components(requested).map_err(|reason| SandboxError::InvalidCwd {
        path: requested.to_path_buf(),
        reason,
    })?;
    let canon = fs::canonicalize(requested).map_err(|err| SandboxError::InvalidCwd {
        path: requested.to_path_buf(),
        reason: format!("working directory inaccessible: {err}"),
    })?;
    if !canon.is_dir() {
        return Err(SandboxError::InvalidCwd {
            path: requested.to_path_buf(),
            reason: "working directory must be a directory".to_owned(),
        });
    }
    if !canon.starts_with(worktree_dir) && !canon.starts_with(temp_dir) {
        return Err(SandboxError::InvalidCwd {
            path: requested.to_path_buf(),
            reason: "working directory must be inside worktree_dir or temp_dir".to_owned(),
        });
    }
    Ok(canon)
}

fn reject_parent_dir_components(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("path must not be empty".to_owned());
    }
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err("path must not contain NUL bytes".to_owned());
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err("path must not contain `..` traversal components".to_owned());
        }
    }
    Ok(())
}

fn reject_symlink_ancestors(base: &Path, rel: &Path) -> Result<(), String> {
    let mut cur = base.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                cur.push(part);
                let meta = fs::symlink_metadata(&cur)
                    .map_err(|err| format!("failed to stat `{}`: {err}", cur.display()))?;
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "symlink component `{}` is not allowed under worktree root",
                        cur.display()
                    ));
                }
            }
            Component::CurDir => {}
            other => {
                return Err(format!("unexpected path component `{other:?}`"));
            }
        }
    }
    Ok(())
}
